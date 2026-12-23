use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use sqlx::PgPool;
use tokio::time::interval;
use uuid::Uuid;

use crate::{
    config::AppConfig,
    db,
    dispatch::client::DispatchClient,
    dispatch::sealed,
    domain::{
        gift::{GiftStatus, HeldGiftOutcome, held_gift_outcome},
        order::{OrderStatus, OrderStatusTransition, ThresholdPolicy},
        remedy::{RemedyKind, RemedyReason, RemedySpec},
    },
    http::handlers::HttpState,
    integrations::{
        dtone::PROVIDER_NAME as DTONE_PROVIDER_NAME,
        provider_dispatcher::warn_unconfigured_providers,
        rates::RateOracle,
        utility_provider::{
            ProviderContext, ProviderErrorKind, ProviderKind, ProviderTxnStatus,
            UtilityPurchaseRequest,
        },
        zcash::{ReceivedNote, group_notes_by_address},
    },
    jobs::{
        address_pool::AddressPoolManager, catalogue_refresher::CatalogueRefresher,
        rate_refresher::RateRefresher, secrets_maintenance,
    },
    ws::WsOrderEvent,
};

pub const DTONE_DISPATCH_TIMEOUT_FLAG: &str = "dtone_dispatch_timeout";
pub const DTONE_RESOLUTION_TIMEOUT_HOURS: i64 = 24;
pub const DEFAULT_OPS_ALERT_EMAIL: &str = "apathy@zutility.xyz";

const SCAN_CHECKPOINT: &str = "payment_scan";
const SCAN_OVERLAP_SECONDS: i64 = 900;
const SCAN_BACKFILL_SECONDS: i64 = 30 * 24 * 60 * 60;
const SCAN_CHECKPOINT_LAG_SECONDS: i64 = 7_200;

pub fn start_background_workers(state: HttpState, config: AppConfig, pool: PgPool) {
    start_http_heartbeat(&state);
    start_rate_refresher(state.clone(), config.clone(), pool.clone());
    start_catalogue_refresher(state.clone(), config.clone(), pool.clone());
    start_order_orchestrator(state.clone(), pool.clone());
    start_address_pool_refill(state.clone(), config.clone(), pool.clone());
    start_ops_alert_dispatcher(state.clone(), config.clone(), pool.clone());
    start_order_email_dispatcher(state.clone(), pool.clone());
    start_secrets_maintenance(state, config, pool);
}

pub fn start_http_heartbeat(state: &HttpState) {
    let jobs = state.observability.jobs();
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(60));
        loop {
            ticker.tick().await;
            jobs.mark_alive("http_server");
        }
    });
}

fn start_rate_refresher(state: HttpState, config: AppConfig, pool: PgPool) {
    let jobs = state.observability.jobs();
    tokio::spawn(async move {
        let oracle = match RateOracle::new(Duration::from_millis(config.rate_source_timeout_ms)) {
            Ok(oracle) => oracle,
            Err(error) => {
                tracing::error!(error = %error, "failed to initialize rate oracle");
                return;
            }
        };

        let refresher = RateRefresher::new(oracle.clone(), state.rate_cache.clone());
        let mut ticker = interval(Duration::from_secs(60));

        loop {
            ticker.tick().await;
            jobs.mark_alive("rate_refresher");

            if let Err(error) = refresher.refresh_once(&pool).await {
                tracing::warn!(error = %error, "rate refresh iteration failed");
            }
        }
    });
}

fn start_catalogue_refresher(state: HttpState, config: AppConfig, pool: PgPool) {
    let jobs = state.observability.jobs();
    tokio::spawn(async move {
        let Some(client) = state.dispatch_client.clone() else {
            tracing::info!("no dispatch client — catalogue refresher disabled");
            return;
        };

        match client.configured_providers().await {
            Ok(providers)
                if providers
                    .iter()
                    .any(|provider| provider == DTONE_PROVIDER_NAME) => {}
            Ok(_) => {
                tracing::info!("dtone is not configured — catalogue refresher disabled");
                return;
            }
            Err(error) => {
                tracing::warn!(error = %error, "could not read provider configuration — starting catalogue refresher anyway");
            }
        }

        let refresher = CatalogueRefresher::new(client);
        let seconds = config.catalogue_refresh_seconds.max(60);
        let mut ticker = interval(Duration::from_secs(seconds));

        loop {
            ticker.tick().await;
            jobs.mark_alive("catalogue_refresher");

            match refresher.refresh_once(&pool).await {
                Ok(updated) => {
                    tracing::info!(updated, "catalogue refresh iteration finished");
                }
                Err(error) => {
                    tracing::warn!(error = %error, "catalogue refresh iteration failed");
                }
            }
        }
    });
}

fn start_order_orchestrator(state: HttpState, pool: PgPool) {
    let jobs = state.observability.jobs();
    tokio::spawn(async move {
        let Some(dispatcher) = state.dispatch_client.clone() else {
            tracing::error!("no dispatch client — order orchestrator disabled");
            return;
        };

        match db::list_configured_product_providers(&pool).await {
            Ok(rows) => match dispatcher.configured_providers().await {
                Ok(providers) => warn_unconfigured_providers(&rows, &providers),
                Err(error) => {
                    tracing::warn!(error = %error, "could not read provider configuration from the gateway");
                }
            },
            Err(error) => {
                tracing::warn!(error = %error, "could not check product provider configuration");
            }
        }

        let mut ticker = interval(Duration::from_secs(25));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut consecutive_sync_failures: u32 = 0;
        loop {
            ticker.tick().await;
            jobs.mark_alive("confirmation_watcher");
            jobs.mark_alive("utility_dispatcher");
            jobs.mark_alive("order_timeout_reaper");
            jobs.mark_alive("gift_claim_expiry");

            if let Some(client) = state.zcash_client.as_ref() {
                match client.sync().await {
                    Ok(()) => {
                        if consecutive_sync_failures > 0 {
                            tracing::info!(
                                previous_failures = consecutive_sync_failures,
                                "zcash wallet sync recovered after failures"
                            );
                        }
                        consecutive_sync_failures = 0;
                    }
                    Err(error) => {
                        consecutive_sync_failures += 1;
                        if consecutive_sync_failures >= 3 {
                            tracing::error!(
                                consecutive_failures = consecutive_sync_failures,
                                error = %error,
                                "zcash wallet sync has failed consecutively — indexer may be down"
                            );
                        } else {
                            tracing::warn!(
                                consecutive_failures = consecutive_sync_failures,
                                error = %error,
                                "zcash wallet sync failed during order processing cycle"
                            );
                        }
                    }
                }
            }

            match db::list_active_orders(&pool).await {
                Ok(orders) => {
                    let checkpoint = db::get_scan_checkpoint(&pool, SCAN_CHECKPOINT)
                        .await
                        .unwrap_or(None);
                    let active_since = orders
                        .iter()
                        .map(|order| order.created_at.timestamp().saturating_sub(600))
                        .min();
                    let since_timestamp =
                        match (active_since, checkpoint) {
                            (Some(active), Some(checkpoint)) => active
                                .min(checkpoint.timestamp().saturating_sub(SCAN_OVERLAP_SECONDS)),
                            (Some(active), None) => active
                                .min(Utc::now().timestamp().saturating_sub(SCAN_BACKFILL_SECONDS)),
                            (None, Some(checkpoint)) => {
                                checkpoint.timestamp().saturating_sub(SCAN_OVERLAP_SECONDS)
                            }
                            (None, None) => {
                                Utc::now().timestamp().saturating_sub(SCAN_BACKFILL_SECONDS)
                            }
                        };

                    let (payments, scan_ok) = if let Some(client) = state.zcash_client.as_ref() {
                        match client
                            .scan_payments(u32::try_from(since_timestamp).unwrap_or(0))
                            .await
                        {
                            Ok(notes) => (group_notes_by_address(notes), true),
                            Err(error) => {
                                tracing::warn!(error = %error, "wallet payment scan failed");
                                (HashMap::new(), false)
                            }
                        }
                    } else {
                        (HashMap::new(), false)
                    };

                    let mut reconciled_ok = scan_ok;
                    if scan_ok
                        && let Err(error) = reconcile_closed_order_payments(&pool, &payments).await
                    {
                        reconciled_ok = false;
                        tracing::warn!(error = %error, "closed order payment reconciliation failed");
                    }

                    for order in orders {
                        if let Err(error) =
                            process_order(&state, &dispatcher, &pool, &order, &payments, scan_ok)
                                .await
                        {
                            tracing::warn!(order_id = %order.id, error = %error, "order processing iteration failed");
                        }
                    }

                    if let Ok((failed, flagged)) = db::count_failed_and_flagged_orders(&pool).await
                    {
                        let metrics = state.observability.metrics();
                        metrics.set_failed_orders(failed);
                        metrics.set_flagged_orders(flagged);
                    }

                    // Keep a lag so notes surfaced late by the wallet stay inside the next window.
                    let checkpoint_through =
                        Utc::now() - chrono::Duration::seconds(SCAN_CHECKPOINT_LAG_SECONDS);
                    if reconciled_ok
                        && let Err(error) =
                            db::set_scan_checkpoint(&pool, SCAN_CHECKPOINT, checkpoint_through)
                                .await
                    {
                        tracing::warn!(error = %error, "failed to persist wallet scan checkpoint");
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %error, "failed to list active orders");
                }
            }

            if let Err(error) = db::inference::expire_inference_grants(&pool).await {
                tracing::warn!(error = %error, "inference credit expiry failed");
            }

            if let Err(error) = expire_claim_windows(&state).await {
                tracing::warn!(error = %error, "gift claim window expiry failed");
            }

            if let Some(client) = state.zcash_client.as_ref()
                && let Err(error) = client.save_wallet().await
            {
                tracing::warn!(error = %error, "zcash wallet save failed");
            }
        }
    });
}

fn expiry_transition(
    status: OrderStatus,
    expires_at: chrono::DateTime<Utc>,
    now: chrono::DateTime<Utc>,
) -> Result<Option<OrderStatusTransition>> {
    let grace = chrono::Duration::minutes(i64::from(
        ThresholdPolicy::default().late_payment_grace_minutes,
    ));
    let deadline = match status {
        OrderStatus::AwaitingPayment => expires_at,
        OrderStatus::PaymentDetected => expires_at + grace,
        _ => return Ok(None),
    };

    if deadline > now {
        return Ok(None);
    }

    Ok(Some(OrderStatusTransition::new(
        status,
        OrderStatus::Expired,
    )?))
}

fn material_overpay(expected: Decimal, received: Decimal) -> Option<Decimal> {
    let excess = received - expected;
    if excess <= Decimal::ZERO {
        return None;
    }

    let relative = expected * Decimal::new(5, 3);
    let dust = Decimal::new(1_000, 8);
    let threshold = if relative > dust { relative } else { dust };

    if excess >= threshold {
        Some(excess)
    } else {
        None
    }
}

async fn process_order(
    state: &HttpState,
    dispatcher: &DispatchClient,
    pool: &PgPool,
    order: &db::OrderRow,
    payments: &HashMap<String, Vec<ReceivedNote>>,
    scan_ok: bool,
) -> Result<()> {
    let now = Utc::now();
    let order_status = order.status()?;

    if matches!(
        order_status,
        OrderStatus::Completed
            | OrderStatus::Failed
            | OrderStatus::Expired
            | OrderStatus::Cancelled
    ) {
        return Ok(());
    }

    if let Some(transition) = expiry_transition(order_status, order.expires_at, now)? {
        let received = order.total_received.unwrap_or(Decimal::ZERO);
        let remedy = (received > Decimal::ZERO).then(|| RemedySpec {
            kind: RemedyKind::Delivery,
            reason: RemedyReason::PaymentBeforeExpiry,
            amount_zec: Some(received),
            detail: serde_json::json!({
                "expired_at": now,
                "received": received.to_string(),
                "txid": order.txid,
            }),
        });
        let expired = db::update_order_status_cas_with_remedy(
            pool,
            order.id,
            transition.from.as_db(),
            transition.to.as_db(),
            "order_expired",
            serde_json::json!({ "expired_at": now }),
            remedy.as_ref(),
        )
        .await?;
        if expired {
            state
                .observability
                .metrics()
                .record_state_transition(transition.from.as_db(), transition.to.as_db());
            let _ = state
                .ws_hub
                .broadcast_event(order.id, &WsOrderEvent::Expired)
                .await;
            notify_order(
                pool,
                order,
                "order_expired",
                "Order Expired",
                &format!("Your {} order has expired.", order.utility_slug),
                serde_json::json!({ "utility_slug": order.utility_slug }),
            )
            .await;
        }
        return Ok(());
    }

    if matches!(
        order_status,
        OrderStatus::AwaitingPayment | OrderStatus::PaymentDetected
    ) && state.zcash_client.is_some()
    {
        detect_payment_and_progress(state, pool, order, payments, scan_ok).await?;
    }

    let refreshed = db::get_order_by_id(pool, order.id).await?;
    let Some(updated) = refreshed else {
        return Ok(());
    };
    let updated_status = updated.status()?;

    if updated_status == OrderStatus::AwaitingClaim {
        resolve_held_gift(state, &updated).await?;
        return Ok(());
    }

    if updated_status == OrderStatus::FlaggedForReview {
        if updated.flag_reason.as_deref() == Some(DTONE_DISPATCH_TIMEOUT_FLAG) {
            requery_utility_dispatch(state, dispatcher, pool, &updated).await?;
        }
        return Ok(());
    }

    if updated_status == OrderStatus::PaymentConfirmed {
        dispatch_utility(state, dispatcher, pool, &updated).await?;
    } else if updated_status == OrderStatus::UtilityDispatching {
        requery_utility_dispatch(state, dispatcher, pool, &updated).await?;
    }

    Ok(())
}

async fn expire_claim_windows(state: &HttpState) -> Result<()> {
    let now = Utc::now();
    for gift in db::list_expired_open_gifts(&state.pool, now).await? {
        if let Err(error) = expire_one_gift(state, gift).await {
            tracing::warn!(error = %error, "gift expiry iteration failed");
        }
    }

    Ok(())
}

async fn expire_one_gift(state: &HttpState, gift: db::GiftRow) -> Result<()> {
    let pool = &state.pool;
    let Some(order_id) = gift.order_id else {
        let _ = db::expire_gift_cas(pool, gift.id).await?;
        return Ok(());
    };
    let Some(order) = db::get_order_by_id(pool, order_id).await? else {
        let _ = db::expire_gift_cas(pool, gift.id).await?;
        return Ok(());
    };

    let status = order.status().ok();

    if matches!(
        status,
        Some(OrderStatus::AwaitingPayment)
            | Some(OrderStatus::PaymentDetected)
            | Some(OrderStatus::PaymentConfirmed)
    ) {
        return Ok(());
    }

    if !db::expire_gift_cas(pool, gift.id).await? {
        return Ok(());
    }

    if status == Some(OrderStatus::AwaitingClaim) {
        deliver_expired_gift(state, &gift, &order).await?;
    }

    Ok(())
}

async fn resolve_held_gift(state: &HttpState, order: &db::OrderRow) -> Result<()> {
    let pool = &state.pool;
    let Some(gift) = db::find_gift_by_order_id(pool, order.id).await? else {
        return Ok(());
    };
    let Some(status) = gift.status() else {
        return Ok(());
    };

    match held_gift_outcome(status, gift.claim_expires_at, Utc::now()) {
        HeldGiftOutcome::KeepHeld => {}
        HeldGiftOutcome::ReleaseToDispatch => {
            db::update_order_status_cas(
                pool,
                order.id,
                "awaiting_claim",
                "payment_confirmed",
                "gift_claim_released",
                serde_json::json!({ "gift_id": gift.id }),
            )
            .await?;
        }
        HeldGiftOutcome::ResolveExpired => {
            if status == GiftStatus::Open && !db::expire_gift_cas(pool, gift.id).await? {
                return Ok(());
            }
            deliver_expired_gift(state, &gift, order).await?;
        }
        HeldGiftOutcome::FlagForReview => {
            let flagged = db::update_order_status_cas(
                pool,
                order.id,
                "awaiting_claim",
                "flagged_for_review",
                "gift_cancelled_while_held",
                serde_json::json!({ "gift_id": gift.id }),
            )
            .await?;
            if flagged {
                broadcast_flagged(state, order.id, "gift_cancelled_while_held").await;
            }
        }
    }

    Ok(())
}

async fn deliver_expired_gift(
    state: &HttpState,
    gift: &db::GiftRow,
    order: &db::OrderRow,
) -> Result<()> {
    let pool = &state.pool;
    let fallback = gift.open_fallback_service_ref(state.secrets.as_deref())?;
    let fallback = fallback
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    match fallback {
        Some(service_ref) => {
            db::update_order_service_ref(
                pool,
                state.secrets.as_deref(),
                order.id,
                service_ref,
                None,
            )
            .await?;
            db::update_order_status_cas(
                pool,
                order.id,
                "awaiting_claim",
                "payment_confirmed",
                "gift_expired_fallback",
                serde_json::json!({ "gift_id": gift.id }),
            )
            .await?;
            notify_order(
                pool,
                order,
                "gift_expired_fallback",
                "Gift Expired",
                "Nobody claimed the gift in time, so it was delivered to your backup account.",
                serde_json::json!({ "gift_id": gift.id, "utility_slug": gift.utility_slug }),
            )
            .await;
        }
        None => {
            let flagged = db::update_order_status_cas(
                pool,
                order.id,
                "awaiting_claim",
                "flagged_for_review",
                "gift_expired_unclaimed",
                serde_json::json!({ "gift_id": gift.id }),
            )
            .await?;
            if flagged {
                broadcast_flagged(state, order.id, "gift_expired_unclaimed").await;
                notify_order(
                    pool,
                    order,
                    "gift_expired_unclaimed",
                    "Gift Needs Attention",
                    "Nobody claimed the gift and no backup account was set. Support will follow up.",
                    serde_json::json!({ "gift_id": gift.id, "utility_slug": order.utility_slug }),
                ).await;
            }
        }
    }

    Ok(())
}

fn primary_txid(notes: &[ReceivedNote]) -> Option<String> {
    notes
        .iter()
        .max_by(|a, b| {
            (a.amount, a.confirmations, &a.txid).cmp(&(b.amount, b.confirmations, &b.txid))
        })
        .map(|note| note.txid.clone())
}

fn note_ordinals(notes: &[ReceivedNote]) -> Vec<i32> {
    let mut counts: HashMap<(String, String, String), i32> = HashMap::new();

    notes
        .iter()
        .map(|note| {
            let key = (
                note.txid.clone(),
                note.address.clone(),
                note.amount.to_string(),
            );
            let entry = counts.entry(key).or_insert(-1);
            *entry += 1;
            *entry
        })
        .collect()
}

async fn detect_payment_and_progress(
    state: &HttpState,
    pool: &PgPool,
    order: &db::OrderRow,
    payments: &HashMap<String, Vec<ReceivedNote>>,
    scan_ok: bool,
) -> Result<()> {
    let notes = payments
        .get(&order.deposit_address)
        .cloned()
        .unwrap_or_default();
    let total_received = notes
        .iter()
        .fold(Decimal::ZERO, |acc, note| acc + note.amount);
    let confirmations = u16::try_from(
        notes
            .iter()
            .map(|note| note.confirmations)
            .min()
            .unwrap_or(0),
    )
    .unwrap_or(u16::MAX);

    for (note, note_index) in notes.iter().zip(note_ordinals(&notes)) {
        if let Err(error) = db::record_payment(
            pool,
            order.id,
            &note.txid,
            &note.address,
            note.amount,
            note_index,
            i32::try_from(note.confirmations).unwrap_or(i32::MAX),
        )
        .await
        {
            tracing::warn!(
                order_id = %order.id,
                txid = %note.txid,
                error = %error,
                "failed to record payment"
            );
        }
    }

    let mut txids: Vec<String> = notes.iter().map(|note| note.txid.clone()).collect();
    txids.sort();
    txids.dedup();

    if scan_ok && let Err(error) = db::mark_missing_payments(pool, order.id, &txids).await {
        tracing::warn!(order_id = %order.id, error = %error, "failed to reconcile payments");
    }

    if total_received <= Decimal::ZERO {
        return Ok(());
    }

    let confirmations_i32 = i32::from(confirmations);
    let required_confs = order.required_confs;
    let primary_txid = primary_txid(&notes);

    db::update_order_payment(
        pool,
        order.id,
        confirmations_i32,
        total_received,
        primary_txid.as_deref(),
    )
    .await?;

    let mut events = Vec::new();
    let order_status = order.status()?;

    if order_status == OrderStatus::AwaitingPayment {
        let detected = db::update_order_status_cas(
            pool,
            order.id,
            "awaiting_payment",
            "payment_detected",
            "payment_detected",
            serde_json::json!({
                "confirmations": confirmations,
                "total_received": total_received.to_string(),
                "txids": &txids,
            }),
        )
        .await?;
        if detected {
            state
                .observability
                .metrics()
                .record_state_transition("awaiting_payment", "payment_detected");
        }
        events.push(WsOrderEvent::PaymentDetected {
            confirmations,
            required: u16::try_from(required_confs).unwrap_or(u16::MAX),
        });
        notify_order(
            pool,
            order,
            "payment_detected",
            "Payment Detected",
            &format!("We detected your ZEC payment for {}.", order.utility_slug),
            serde_json::json!({ "utility_slug": order.utility_slug, "confirmations": confirmations }),
        ).await;
    }

    if confirmations_i32 != order.confirmations {
        events.push(WsOrderEvent::Confirmation {
            confirmations,
            required: u16::try_from(required_confs).unwrap_or(u16::MAX),
        });
    }

    if confirmations_i32 >= required_confs {
        let threshold = order.zec_amount * Decimal::new(995, 3);
        if total_received < threshold {
            let shortfall = order.zec_amount - total_received;
            let remedy = RemedySpec {
                kind: RemedyKind::Delivery,
                reason: RemedyReason::Underpaid,
                amount_zec: Some(shortfall),
                detail: serde_json::json!({
                    "expected": order.zec_amount.to_string(),
                    "received": total_received.to_string(),
                    "shortfall": shortfall.to_string(),
                    "txids": &txids,
                }),
            };
            let flagged = db::update_order_status_cas_with_remedy(
                pool,
                order.id,
                "payment_detected",
                "flagged_for_review",
                "underpaid_flagged",
                serde_json::json!({
                    "expected": order.zec_amount.to_string(),
                    "received": total_received.to_string(),
                    "txids": &txids,
                }),
                Some(&remedy),
            )
            .await?;
            if flagged {
                state
                    .observability
                    .metrics()
                    .record_state_transition("payment_detected", "flagged_for_review");
            }
            events.push(WsOrderEvent::Flagged {
                reason: String::from("underpaid_flagged"),
            });
            notify_order(
                pool,
                order,
                "order_flagged",
                "Order Under Review",
                &format!(
                    "Your {} payment is being reviewed due to an underpayment.",
                    order.utility_slug
                ),
                serde_json::json!({ "utility_slug": order.utility_slug }),
            )
            .await;
        } else {
            let gift = db::find_gift_by_order_id(pool, order.id).await?;
            let hold_for_claim = matches!(
                gift.as_ref().and_then(|row| row.status()),
                Some(crate::domain::gift::GiftStatus::Open)
            );

            if hold_for_claim && let Some(ref gift) = gift {
                let claim_expires_at =
                    Utc::now() + chrono::Duration::hours(i64::from(gift.claim_window_hours));
                db::set_gift_claim_expiry(pool, gift.id, claim_expires_at).await?;
            }

            let (next_status, event_name) = if hold_for_claim {
                ("awaiting_claim", "gift_awaiting_claim")
            } else {
                ("payment_confirmed", "payment_confirmed")
            };

            let remedy =
                material_overpay(order.zec_amount, total_received).map(|excess| RemedySpec {
                    kind: RemedyKind::Overpayment,
                    reason: RemedyReason::Overpaid,
                    amount_zec: Some(excess),
                    detail: serde_json::json!({
                        "expected": order.zec_amount.to_string(),
                        "received": total_received.to_string(),
                        "excess": excess.to_string(),
                        "txids": &txids,
                    }),
                });

            let confirmed = db::update_order_status_cas_with_remedy(
                pool,
                order.id,
                "payment_detected",
                next_status,
                event_name,
                serde_json::json!({
                    "confirmations": confirmations,
                    "gift_hold": hold_for_claim,
                    "txids": &txids,
                }),
                remedy.as_ref(),
            )
            .await?;
            if confirmed {
                state
                    .observability
                    .metrics()
                    .record_state_transition("payment_detected", next_status);
            }

            if hold_for_claim {
                events.push(WsOrderEvent::AwaitingClaim);
                notify_order(
                    pool,
                    order,
                    "gift_awaiting_claim",
                    "Gift Ready to Claim",
                    &format!(
                        "Your {} gift is paid. Share the link so it can be claimed.",
                        order.utility_slug
                    ),
                    serde_json::json!({ "utility_slug": order.utility_slug }),
                )
                .await;
            } else {
                events.push(WsOrderEvent::PaymentConfirmed { confirmations });
                notify_order(
                    pool,
                    order,
                    "payment_confirmed",
                    "Payment Confirmed",
                    &format!(
                        "Your payment for {} has been confirmed. Processing your order...",
                        order.utility_slug
                    ),
                    serde_json::json!({ "utility_slug": order.utility_slug }),
                )
                .await;
            }
        }
    }

    for event in events {
        let _ = state.ws_hub.broadcast_event(order.id, &event).await;
    }

    Ok(())
}

pub fn purchase_request_for(
    secrets: Option<&crate::domain::secrets::Secrets>,
    order: &db::OrderRow,
    product: Option<&db::ProductRow>,
    variation: Option<&db::ProductVariationRow>,
    request_id: &str,
) -> Result<UtilityPurchaseRequest> {
    let product_id = variation
        .map(|variation| variation.provider_product_id.clone())
        .or_else(|| product.map(|product| product.provider_product_id.clone()))
        .unwrap_or_default();

    let service_ref = order
        .open_service_ref(secrets)?
        .filter(|value| !value.trim().is_empty());
    let inputs = order.open_inputs(secrets)?;
    let customer_name = order.open_customer_name(secrets)?;

    let metadata = match product {
        Some(product) => serde_json::json!({
            "utility_type": order.utility_type,
            "customer_name": customer_name,
            "meter_type": order.metadata.get("meter_type"),
            "variation_code": order.variation_code,
            "amount_kind": product.amount_kind,
            "required_fields": product.required_fields,
            "fulfilment_kind": product.fulfilment_kind,
            "country_iso2": product.country_iso2,
        }),
        None => order.metadata.clone(),
    };

    Ok(UtilityPurchaseRequest {
        order_id: order.id,
        request_id: request_id.to_owned(),
        context: ProviderContext {
            utility_type: order.utility_type.clone(),
            service_id: order.utility_slug.clone(),
            billers_code: service_ref.clone().unwrap_or_default(),
            variation_code: order.variation_code.clone(),
            meter_type: order
                .metadata
                .get("meter_type")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned),
            phone: service_ref,
        },
        cost_ngn: order.cost()?,
        settlement: order.settlement()?,
        product_id,
        external_id: order.id.to_string(),
        inputs,
        metadata,
        zec_amount: order.zec_amount,
    })
}

async fn load_order_product(
    pool: &PgPool,
    order: &db::OrderRow,
) -> Result<(Option<db::ProductRow>, Option<db::ProductVariationRow>)> {
    let Some(product_id) = order.product_id else {
        return Ok((None, None));
    };

    let product = db::find_product_by_id(pool, product_id).await?;
    let variation = match (&product, order.variation_code.as_deref()) {
        (Some(product), Some(code)) => db::find_product_variation(pool, product.id, code).await?,
        _ => None,
    };

    Ok((product, variation))
}

fn minor_units(money: crate::domain::money::Money) -> i64 {
    let factor = Decimal::from(10u64.pow(money.currency().exponent()));
    (money.amount() * factor)
        .round()
        .to_i64()
        .unwrap_or(i64::MAX)
}

fn request_id_for(order: &db::OrderRow, provider_name: &str, attempt_no: i32) -> String {
    let compact = order.id.as_simple().to_string();
    let short = &compact[..12];
    let suffix: u32 = rand::random();

    match provider_name {
        DTONE_PROVIDER_NAME | "remita" | "remita_collections" => order.id.to_string(),
        "inlomax" => format!("inl-{short}-a{attempt_no}-{suffix:08x}"),
        _ => format!("vp-{short}-a{attempt_no}-{suffix:08x}"),
    }
}

async fn dispatch_utility(
    state: &HttpState,
    dispatcher: &DispatchClient,
    pool: &PgPool,
    order: &db::OrderRow,
) -> Result<()> {
    if order.fulfilment_kind.as_deref() == Some("api_credit") {
        match db::inference::complete_inference_credit_order(pool, order.id).await? {
            Some(credits) => {
                state
                    .observability
                    .metrics()
                    .record_state_transition("payment_confirmed", "completed");
                let _ = state
                    .ws_hub
                    .broadcast_event(
                        order.id,
                        &WsOrderEvent::Completed {
                            delivery_token: None,
                            reference: order.id.to_string(),
                        },
                    )
                    .await;
                notify_order(
                    pool,
                    order,
                    "order_completed",
                    "Order Completed",
                    &format!("{credits} micro-USD of AI inference credit is ready."),
                    serde_json::json!({
                        "utility_slug": order.utility_slug,
                        "credit_micros": credits,
                    }),
                )
                .await;
            }
            None => {
                tracing::warn!(
                    order_id = %order.id,
                    "api credit order could not be completed or was already settled"
                );
            }
        }
        return Ok(());
    }

    let (product, variation) = load_order_product(pool, order).await?;

    let provider_name = match &product {
        Some(product) => product.provider.clone(),
        None => match &order.provider {
            Some(provider) => provider.clone(),
            None => {
                let kind = dispatcher
                    .provider_kind_for(&order.utility_type)
                    .await
                    .unwrap_or(ProviderKind::Vtpass);
                format!("{kind:?}").to_lowercase()
            }
        },
    };

    let request_id = request_id_for(order, &provider_name, 1);

    let transitioned =
        db::set_order_dispatching(pool, order.id, &provider_name, Some(&request_id), 1).await?;
    if !transitioned {
        return Ok(());
    }

    let _ = state
        .ws_hub
        .broadcast_event(order.id, &WsOrderEvent::Dispatching)
        .await;

    notify_order(
        pool,
        order,
        "utility_dispatching",
        "Processing Your Order",
        &format!(
            "We're sending your {} payment for processing.",
            order.utility_slug
        ),
        serde_json::json!({ "utility_slug": order.utility_slug }),
    )
    .await;

    let request = purchase_request_for(
        state.secrets.as_deref(),
        order,
        product.as_ref(),
        variation.as_ref(),
        &request_id,
    )?;

    let response = if let (Some(blob), Some(aad), Some(kid)) =
        (&order.sealed_blob, &order.sealed_aad, &order.sealed_kid)
    {
        let key = db::find_dispatch_key(pool, kid).await?;
        match key {
            Some(key) if key.allows_dispatch_at(Utc::now()) => {
                let (enc, ciphertext) = sealed::split_blob(blob)
                    .map_err(|_| anyhow::anyhow!("stored sealed payload is malformed"))?;
                let (Some(product), _) = (&product, &variation) else {
                    anyhow::bail!("sealed order is missing its product");
                };
                let settlement = order.settlement()?;
                let relay = sealed::SealedPurchaseRelay {
                    order_id: order.id,
                    request_id: request_id.clone(),
                    provider: product.provider.clone(),
                    failover_provider: product.failover_provider.clone(),
                    provider_product_id: variation
                        .as_ref()
                        .map(|variation| variation.provider_product_id.clone())
                        .unwrap_or_else(|| product.provider_product_id.clone()),
                    utility_type: order.utility_type.clone(),
                    utility_slug: order.utility_slug.clone(),
                    variation_code: order.variation_code.clone(),
                    meter_type: order
                        .metadata
                        .get("meter_type")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned),
                    cost_ngn: order.cost()?,
                    settlement,
                    amount_minor: minor_units(settlement),
                    zec_amount: order.zec_amount,
                    external_id: order.id.to_string(),
                    aad: sealed::encode_base64(aad),
                    kid: kid.clone(),
                    enc: sealed::encode_base64(enc),
                    ciphertext: sealed::encode_base64(ciphertext),
                };
                dispatcher.sealed_purchase(&relay).await.map(|result| {
                    crate::integrations::utility_provider::UtilityPurchaseResponse {
                        provider: result.provider,
                        provider_reference: result.provider_reference,
                        provider_request_id: result.provider_request_id,
                        status: result.status,
                        token: result.token,
                        raw: serde_json::json!({ "safe_message": result.safe_message }),
                    }
                })
            }
            _ => Err(
                crate::integrations::utility_provider::ProviderError::permanent(
                    "the sealed key is no longer usable",
                ),
            ),
        }
    } else {
        match &product {
            Some(product) => {
                dispatcher
                    .pay_for_product(
                        &product.provider,
                        product.failover_provider.as_deref(),
                        &request,
                    )
                    .await
            }
            None => dispatcher.pay(&order.utility_type, &request).await,
        }
    };

    match response {
        Ok(result) => {
            if let Some(provider) = result.provider.clone()
                && let Err(error) = db::set_order_provider(pool, order.id, &provider).await
            {
                tracing::warn!(order_id = %order.id, error = %error, "failed to record the serving provider");
            }

            if result.status != ProviderTxnStatus::Failed
                && let Err(error) = db::mark_provider_accepted(pool, order.id).await
            {
                tracing::warn!(order_id = %order.id, error = %error, "failed to record provider acceptance");
            }

            if order.utility_type == "school_fees"
                && let Some(receipt_url) = result
                    .raw
                    .get("receipt_url")
                    .and_then(serde_json::Value::as_str)
                && let Err(error) = db::store_order_receipt_url(pool, order.id, receipt_url).await
            {
                tracing::warn!(order_id = %order.id, error = %error, "failed to store the remita receipt url");
            }

            if !result.provider_reference.is_empty()
                && result.provider_reference != result.provider_request_id
                && let Err(error) = db::store_provider_transaction_id(
                    pool,
                    order.id,
                    &result.provider_reference,
                    Some(&format!("{:?}", result.status).to_lowercase()),
                )
                .await
            {
                tracing::warn!(order_id = %order.id, error = %error, "failed to store provider transaction id");
            }

            if result.status == ProviderTxnStatus::Delivered {
                complete_order(
                    state,
                    pool,
                    order.id,
                    result.token.as_deref(),
                    Some(result.provider_request_id.as_str()),
                )
                .await;
            } else if result.status == ProviderTxnStatus::Failed {
                db::record_failure(
                    pool,
                    order.id,
                    "provider_failed",
                    crate::domain::order::USER_FAILURE_MESSAGE,
                    None,
                )
                .await?;
                fail_order(state, pool, order.id, "provider_failed").await;
            } else if !result.provider_request_id.is_empty()
                && let Err(error) =
                    db::store_provider_reference(pool, order.id, &result.provider_request_id).await
            {
                tracing::warn!(order_id = %order.id, error = %error, "failed to store provider reference for requery");
            }
        }
        Err(error)
            if order.utility_type == "school_fees"
                && matches!(error.kind, ProviderErrorKind::Permanent) =>
        {
            let transitioned = db::update_order_status_cas(
                pool,
                order.id,
                "utility_dispatching",
                "flagged_for_review",
                "provider_rejected",
                serde_json::json!({ "reason": crate::domain::privacy::scrub_failure_text(&error.message) }),
            )
            .await?;

            if transitioned {
                tracing::error!(order_id = %order.id, "provider rejected the RRR, flagged for review");
                broadcast_flagged(state, order.id, "provider_rejected").await;
                notify_order(
                    pool,
                    order,
                    "order_flagged",
                    "Order Under Review",
                    "The provider rejected this RRR. Support will follow up.",
                    serde_json::json!({ "utility_slug": order.utility_slug }),
                )
                .await;
            }
        }
        Err(error) if matches!(error.kind, ProviderErrorKind::Permanent) => {
            let detail = crate::domain::privacy::scrub_failure_text(&error.message);
            db::record_failure(
                pool,
                order.id,
                "provider_rejected",
                crate::domain::order::USER_FAILURE_MESSAGE,
                Some(&detail),
            )
            .await?;
            let remedy = RemedySpec {
                kind: RemedyKind::Delivery,
                reason: RemedyReason::ProviderNotAcceptedPermanent,
                amount_zec: None,
                detail: serde_json::json!({ "reason": detail }),
            };
            fail_order_with_remedy(
                state,
                pool,
                order.id,
                "provider_rejected",
                Some(&remedy),
                "rejected",
            )
            .await;
        }
        Err(error) => {
            tracing::warn!(order_id = %order.id, error = %error, "utility dispatch failed");
        }
    }

    Ok(())
}

async fn requery_utility_dispatch(
    state: &HttpState,
    dispatcher: &DispatchClient,
    pool: &PgPool,
    order: &db::OrderRow,
) -> Result<()> {
    let (product, _variation) = load_order_product(pool, order).await?;
    let provider_name = match &order.provider {
        Some(provider) => provider.clone(),
        None => match &product {
            Some(product) => product.provider.clone(),
            None => {
                let kind = dispatcher
                    .provider_kind_for(&order.utility_type)
                    .await
                    .unwrap_or(ProviderKind::Vtpass);
                format!("{kind:?}").to_lowercase()
            }
        },
    };

    let fallback_ref = order.id.to_string();
    let reference = if provider_name == DTONE_PROVIDER_NAME {
        order
            .provider_external_id
            .as_deref()
            .unwrap_or(&fallback_ref)
    } else {
        order.vtpass_request_id.as_deref().unwrap_or(&fallback_ref)
    };

    if order.vtpass_request_id.is_none() && order.provider_external_id.is_none() {
        tracing::warn!(order_id = %order.id, "requery has no stored provider reference, falling back to order ID");
    }

    let accepted = order
        .metadata
        .get("provider_accepted")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);

    let mut current_status = order.status().unwrap_or(OrderStatus::UtilityDispatching);

    if current_status == OrderStatus::UtilityDispatching {
        let started_at = db::dispatch_started_at(pool, order.id)
            .await?
            .unwrap_or_else(|| order.confirmed_at.unwrap_or(order.created_at));

        if provider_name == DTONE_PROVIDER_NAME
            && Utc::now() - started_at > chrono::Duration::minutes(120)
        {
            let transitioned = db::update_order_status_cas(
                pool,
                order.id,
                "utility_dispatching",
                "flagged_for_review",
                DTONE_DISPATCH_TIMEOUT_FLAG,
                serde_json::json!({ "reference": reference, "minutes": 120 }),
            )
            .await?;

            if transitioned {
                current_status = OrderStatus::FlaggedForReview;
                tracing::error!(order_id = %order.id, "dispatch stuck for 2 hours, flagged");
                broadcast_flagged(state, order.id, DTONE_DISPATCH_TIMEOUT_FLAG).await;
                notify_order(
                    pool,
                    order,
                    "order_flagged",
                    "Order Under Review",
                    "The provider has not confirmed this order. Support will follow up.",
                    serde_json::json!({ "utility_slug": order.utility_slug }),
                )
                .await;
            }
        } else if provider_name != DTONE_PROVIDER_NAME
            && Utc::now() - started_at > chrono::Duration::hours(DTONE_RESOLUTION_TIMEOUT_HOURS)
        {
            let remedy = RemedySpec {
                kind: RemedyKind::Delivery,
                reason: RemedyReason::ProviderAcceptedUnresolved,
                amount_zec: None,
                detail: serde_json::json!({
                    "reference": reference,
                    "hours": DTONE_RESOLUTION_TIMEOUT_HOURS,
                }),
            };
            let failed = db::update_order_status_cas_with_remedy(
                pool,
                order.id,
                "utility_dispatching",
                "failed",
                "dispatch_timeout",
                serde_json::json!({ "reference": reference, "hours": DTONE_RESOLUTION_TIMEOUT_HOURS }),
                Some(&remedy),
            )
            .await?;

            if failed {
                tracing::error!(order_id = %order.id, "dispatch unresolved for 24 hours, failed");
                db::record_failure(
                    pool,
                    order.id,
                    "dispatch_timeout",
                    crate::domain::order::USER_FAILURE_MESSAGE,
                    Some(
                        &serde_json::json!({
                            "reference": reference,
                            "hours": DTONE_RESOLUTION_TIMEOUT_HOURS,
                        })
                        .to_string(),
                    ),
                )
                .await?;
                notify_order(
                    pool,
                    order,
                    "order_failed",
                    "Order Failed",
                    &format!(
                        "Your {} payment could not be confirmed. Support will follow up.",
                        order.utility_slug
                    ),
                    serde_json::json!({ "utility_slug": order.utility_slug, "reason": "dispatch_timeout" }),
                ).await;
                let _ = state
                    .ws_hub
                    .broadcast_event(
                        order.id,
                        &WsOrderEvent::Failed {
                            reason: String::from("dispatch_timeout"),
                        },
                    )
                    .await;
            }
            return Ok(());
        }
    }

    if current_status == OrderStatus::FlaggedForReview
        && provider_name == DTONE_PROVIDER_NAME
        && Utc::now() - order.created_at > chrono::Duration::hours(DTONE_RESOLUTION_TIMEOUT_HOURS)
    {
        let remedy = RemedySpec {
            kind: RemedyKind::Delivery,
            reason: RemedyReason::ProviderAcceptedUnresolved,
            amount_zec: None,
            detail: serde_json::json!({
                "reference": reference,
                "hours": DTONE_RESOLUTION_TIMEOUT_HOURS,
            }),
        };
        let failed = db::update_order_status_cas_with_remedy(
            pool,
            order.id,
            "flagged_for_review",
            "failed",
            "dtone_resolution_timeout",
            serde_json::json!({ "reference": reference, "hours": DTONE_RESOLUTION_TIMEOUT_HOURS }),
            Some(&remedy),
        )
        .await?;

        if failed {
            tracing::error!(order_id = %order.id, "dt one order unresolved for 24 hours, failed");
            db::record_failure(
                pool,
                order.id,
                "dtone_resolution_timeout",
                crate::domain::order::USER_FAILURE_MESSAGE,
                Some(
                    &serde_json::json!({
                        "reference": reference,
                        "hours": DTONE_RESOLUTION_TIMEOUT_HOURS,
                    })
                    .to_string(),
                ),
            )
            .await?;
            notify_order(
                pool,
                order,
                "order_failed",
                "Order Failed",
                &format!(
                    "Your {} payment could not be confirmed. Support will follow up.",
                    order.utility_slug
                ),
                serde_json::json!({ "utility_slug": order.utility_slug, "reason": "dtone_resolution_timeout" }),
            ).await;
            let _ = state
                .ws_hub
                .broadcast_event(
                    order.id,
                    &WsOrderEvent::Failed {
                        reason: String::from("dtone_resolution_timeout"),
                    },
                )
                .await;
        }
        return Ok(());
    }

    let response = if order.utility_type == "school_fees" {
        dispatcher
            .query_transaction("school_fees", &order.id.to_string())
            .await
    } else {
        dispatcher
            .requery_for_product(&provider_name, reference)
            .await
    };

    match response {
        Ok(result) if result.status == ProviderTxnStatus::Delivered => {
            if order.utility_type == "school_fees" && !accepted {
                let transitioned = db::update_order_status_cas(
                    pool,
                    order.id,
                    "utility_dispatching",
                    "flagged_for_review",
                    "provider_paid_without_acceptance",
                    serde_json::json!({ "reference": reference }),
                )
                .await?;

                if transitioned {
                    tracing::error!(
                        order_id = %order.id,
                        "RRR paid without an accepted process call, flagged"
                    );
                    broadcast_flagged(state, order.id, "provider_paid_without_acceptance").await;
                    notify_order(
                        pool,
                        order,
                        "order_flagged",
                        "Order Under Review",
                        "The RRR was paid without our settlement acknowledgement. Support will follow up.",
                        serde_json::json!({ "utility_slug": order.utility_slug }),
                    ).await;
                }

                return Ok(());
            }

            complete_order(
                state,
                pool,
                order.id,
                result.token.as_deref(),
                Some(result.provider_request_id.as_str()),
            )
            .await;
        }
        Ok(result) if result.status == ProviderTxnStatus::Reversed => {
            let reversed = db::mark_order_reversed(
                pool,
                order.id,
                order.provider_status.as_deref().unwrap_or("80000"),
                None,
            )
            .await?;

            if reversed {
                tracing::error!(order_id = %order.id, "provider reported a reversal, order reversed");
                notify_order(
                    pool,
                    order,
                    "order_reversed",
                    "Order Reversed",
                    &format!(
                        "Your {} payment was reversed by the provider. Support will refund it to {}.",
                        order.utility_slug, order.deposit_address
                    ),
                    serde_json::json!({
                        "utility_slug": order.utility_slug,
                        "refund_address": order.deposit_address,
                    }),
                ).await;
                let _ = state
                    .ws_hub
                    .broadcast_event(order.id, &WsOrderEvent::Reversed)
                    .await;
            }
        }
        Ok(result) if result.status == ProviderTxnStatus::Failed => {
            if matches!(
                current_status,
                OrderStatus::UtilityDispatching | OrderStatus::FlaggedForReview
            ) {
                db::record_failure(
                    pool,
                    order.id,
                    "provider_failed",
                    crate::domain::order::USER_FAILURE_MESSAGE,
                    None,
                )
                .await?;
                fail_order(state, pool, order.id, "provider_failed").await;
            }
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(order_id = %order.id, error = %error, "utility requery failed");
        }
    }

    Ok(())
}

async fn broadcast_flagged(state: &HttpState, order_id: Uuid, reason: &str) {
    let _ = state
        .ws_hub
        .broadcast_event(
            order_id,
            &WsOrderEvent::Flagged {
                reason: reason.to_owned(),
            },
        )
        .await;
}

async fn notify_order(
    pool: &PgPool,
    order: &db::OrderRow,
    notification_type: &str,
    title: &str,
    body: &str,
    detail: serde_json::Value,
) {
    let Some(user_id) = order.user_id else {
        return;
    };
    if let Err(e) = db::create_notification(
        pool,
        user_id,
        Some(order.id),
        notification_type,
        title,
        body,
        detail,
    )
    .await
    {
        tracing::warn!(order_id = %order.id, error = %e, "failed to create notification");
    }
}

async fn complete_order(
    state: &HttpState,
    pool: &PgPool,
    order_id: Uuid,
    delivery_token: Option<&str>,
    vtpass_request_id: Option<&str>,
) {
    let previous_status = db::get_order_by_id(pool, order_id)
        .await
        .ok()
        .flatten()
        .map(|order| order.status)
        .unwrap_or_default();
    match db::complete_order(
        pool,
        state.secrets.as_deref(),
        order_id,
        delivery_token,
        vtpass_request_id,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!(order_id = %order_id, "complete_order matched no dispatching order");
            return;
        }
        Err(error) => {
            tracing::warn!(order_id = %order_id, error = %error, "failed to complete order in db");
            return;
        }
    }

    if !previous_status.is_empty() {
        state
            .observability
            .metrics()
            .record_state_transition(&previous_status, "completed");
    }

    let _ = state
        .ws_hub
        .broadcast_event(
            order_id,
            &WsOrderEvent::Completed {
                delivery_token: delivery_token.map(ToOwned::to_owned),
                reference: order_id.to_string(),
            },
        )
        .await;

    if let Ok(Some(order)) = db::get_order_by_id(pool, order_id).await {
        notify_order(
            pool,
            &order,
            "order_completed",
            "Order Completed",
            &format!(
                "Your {} payment was delivered successfully!",
                order.utility_slug
            ),
            serde_json::json!({ "utility_slug": order.utility_slug }),
        )
        .await;
    }
}

async fn fail_order(state: &HttpState, pool: &PgPool, order_id: Uuid, reason: &str) {
    fail_order_with_remedy(state, pool, order_id, reason, None, "unknown").await;
}

async fn fail_order_with_remedy(
    state: &HttpState,
    pool: &PgPool,
    order_id: Uuid,
    reason: &str,
    remedy: Option<&RemedySpec>,
    attempt_status: &str,
) {
    let previous_status = db::get_order_by_id(pool, order_id)
        .await
        .ok()
        .flatten()
        .map(|order| order.status)
        .unwrap_or_default();
    match db::fail_order_with_remedy(pool, order_id, remedy, attempt_status).await {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!(order_id = %order_id, "fail_order matched no dispatching order");
            return;
        }
        Err(error) => {
            tracing::warn!(order_id = %order_id, error = %error, "failed to mark order as failed in db");
            return;
        }
    }

    if !previous_status.is_empty() {
        state
            .observability
            .metrics()
            .record_state_transition(&previous_status, "failed");
    }

    let _ = state
        .ws_hub
        .broadcast_event(
            order_id,
            &WsOrderEvent::Failed {
                reason: reason.to_owned(),
            },
        )
        .await;

    if let Ok(Some(order)) = db::get_order_by_id(pool, order_id).await {
        notify_order(
            pool,
            &order,
            "order_failed",
            "Order Failed",
            &format!(
                "Your {} payment failed. Please contact support if needed.",
                order.utility_slug
            ),
            serde_json::json!({ "utility_slug": order.utility_slug, "reason": reason }),
        )
        .await;
    }
}

async fn reconcile_closed_order_payments(
    pool: &PgPool,
    payments: &HashMap<String, Vec<ReceivedNote>>,
) -> Result<()> {
    for (address, notes) in payments {
        let Some(order) = db::find_order_by_deposit_address(pool, address).await? else {
            continue;
        };
        let status = order.status()?;
        if !status.is_terminal() {
            continue;
        }

        for (note, note_index) in notes.iter().zip(note_ordinals(notes)) {
            if let Err(error) = db::record_payment(
                pool,
                order.id,
                &note.txid,
                &note.address,
                note.amount,
                note_index,
                i32::try_from(note.confirmations).unwrap_or(i32::MAX),
            )
            .await
            {
                tracing::warn!(
                    order_id = %order.id,
                    txid = %note.txid,
                    error = %error,
                    "failed to record closed order payment"
                );
            }
        }

        let previous_total = order.total_received.unwrap_or(Decimal::ZERO);
        let ledger_total = db::closed_order_payment_total(pool, order.id).await?;
        if ledger_total <= previous_total {
            continue;
        }

        let mut txids: Vec<String> = notes.iter().map(|note| note.txid.clone()).collect();
        txids.sort();
        txids.dedup();

        let detail = serde_json::json!({
            "previous_total": previous_total.to_string(),
            "received_total": ledger_total.to_string(),
            "txids": &txids,
        });

        match db::record_closed_order_payment(
            pool,
            order.id,
            previous_total,
            ledger_total,
            status.as_db(),
            txids.first().map(String::as_str),
            detail,
        )
        .await
        {
            Ok(true) => tracing::warn!(
                order_id = %order.id,
                status = status.as_db(),
                amount = %ledger_total,
                "payment received after order closed"
            ),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(order_id = %order.id, error = %error, "failed to reconcile closed order payment");
            }
        }
    }

    Ok(())
}

fn start_ops_alert_dispatcher(state: HttpState, config: AppConfig, pool: PgPool) {
    let Some(email) = state.email_client.clone() else {
        tracing::warn!("email client is not configured — manual review alerts will stay queued");
        return;
    };
    let to = config
        .ops_alert_email
        .clone()
        .unwrap_or_else(|| DEFAULT_OPS_ALERT_EMAIL.to_string());
    let jobs = state.observability.jobs();

    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(15));
        loop {
            ticker.tick().await;
            jobs.mark_alive("ops_alert_dispatcher");

            if let Err(error) = db::requeue_stale_ops_alerts(&pool).await {
                tracing::warn!(error = %error, "failed to requeue stale ops alerts");
            }

            loop {
                match db::claim_ops_alert(&pool).await {
                    Ok(Some(alert)) => {
                        match email.send_ops_alert(&to, &alert.subject, &alert.body).await {
                            Ok(()) => {
                                if let Err(error) = db::mark_ops_alert_sent(&pool, alert.id).await {
                                    tracing::warn!(alert_id = %alert.id, error = %error, "failed to mark ops alert sent");
                                }
                            }
                            Err(error) => {
                                let message = error.to_string();
                                tracing::warn!(
                                    alert_id = %alert.id,
                                    attempts = alert.attempts,
                                    error = %message,
                                    "manual review alert send failed"
                                );
                                if let Err(mark_error) =
                                    db::mark_ops_alert_failed(&pool, alert.id, &message).await
                                {
                                    tracing::warn!(alert_id = %alert.id, error = %mark_error, "failed to record ops alert failure");
                                }
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        tracing::warn!(error = %error, "failed to claim ops alert");
                        break;
                    }
                }
            }
        }
    });
}

fn start_order_email_dispatcher(state: HttpState, pool: PgPool) {
    let Some(email) = state.email_client.clone() else {
        tracing::warn!("email client is not configured — order emails will stay queued");
        return;
    };
    let jobs = state.observability.jobs();

    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(15));
        loop {
            ticker.tick().await;
            jobs.mark_alive("order_email_dispatcher");

            if let Err(error) = db::requeue_stale_order_emails(&pool).await {
                tracing::warn!(error = %error, "failed to requeue stale order emails");
            }

            loop {
                match db::claim_order_email(&pool).await {
                    Ok(Some(mail)) => {
                        match email
                            .send_order_email(&mail.to_email, &mail.subject, &mail.body)
                            .await
                        {
                            Ok(()) => {
                                if let Err(error) = db::mark_order_email_sent(&pool, mail.id).await
                                {
                                    tracing::warn!(email_id = %mail.id, error = %error, "failed to mark order email sent");
                                }
                            }
                            Err(error) => {
                                let message = error.to_string();
                                if mail.attempts >= 5 {
                                    tracing::error!(email_id = %mail.id, attempts = mail.attempts, error = %message, "order email failed permanently");
                                } else {
                                    tracing::warn!(email_id = %mail.id, attempts = mail.attempts, error = %message, "order email send failed");
                                }
                                if let Err(mark_error) =
                                    db::mark_order_email_failed(&pool, mail.id, &message).await
                                {
                                    tracing::warn!(email_id = %mail.id, error = %mark_error, "failed to record order email failure");
                                }
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        tracing::warn!(error = %error, "failed to claim order email");
                        break;
                    }
                }
            }
        }
    });
}

fn start_secrets_maintenance(state: HttpState, config: AppConfig, pool: PgPool) {
    let jobs = state.observability.jobs();
    let Some(secrets) = state.secrets.clone() else {
        tracing::warn!(
            "at-rest secrets keys are not configured — backfill and retention jobs are disabled"
        );
        return;
    };

    let backfill = if config.secrets_backfill {
        Some(secrets_maintenance::SecretsBackfill::new(200))
    } else {
        None
    };
    let retention =
        secrets_maintenance::SecretsRetention::new(config.secrets_retention_days.max(1));

    tokio::spawn(async move {
        let mut heartbeat = interval(Duration::from_secs(60));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut backfill_ticker = interval(Duration::from_secs(60));
        backfill_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut retention_ticker = interval(Duration::from_secs(600));
        retention_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    jobs.mark_alive("secrets_backfill");
                    jobs.mark_alive("secrets_retention");
                }
                _ = backfill_ticker.tick() => {
                    jobs.mark_alive("secrets_backfill");
                    if let Some(backfill) = &backfill {
                        match backfill.run_once(&pool, &secrets).await {
                            Ok(0) => {}
                            Ok(converted) => {
                                tracing::info!(converted, "secrets backfill batch finished");
                            }
                            Err(error) => {
                                tracing::warn!(error = %error, "secrets backfill failed");
                            }
                        }
                    }
                }
                _ = retention_ticker.tick() => {
                    jobs.mark_alive("secrets_retention");
                    match retention.run_once(&pool).await {
                        Ok(0) => {}
                        Ok(shredded) => {
                            tracing::info!(shredded, "past-dispute-window orders were shredded");
                        }
                        Err(error) => {
                            tracing::warn!(error = %error, "secrets retention failed");
                        }
                    }
                }
            }
        }
    });
}

fn start_address_pool_refill(state: HttpState, _config: AppConfig, pool: PgPool) {
    let jobs = state.observability.jobs();
    let network = state.zcash_network.as_str().to_owned();
    tokio::spawn(async move {
        let Some(client) = state.zcash_client.as_ref().cloned() else {
            tracing::info!("no zcash client — address pool refill disabled");
            return;
        };

        let manager = AddressPoolManager::default_policy();
        let mut ticker = interval(Duration::from_secs(60));
        let mut ticks_since_refill = 5u32;

        loop {
            ticker.tick().await;
            jobs.mark_alive("address_pool_refill");

            ticks_since_refill = ticks_since_refill.saturating_add(1);
            if ticks_since_refill < 5 {
                continue;
            }
            ticks_since_refill = 0;

            match manager.run_shielded_refill(&pool, &*client, &network).await {
                Ok(outcome) => {
                    state
                        .observability
                        .metrics()
                        .set_address_pool_depth("shielded", outcome.after);
                    if matches!(
                        outcome.alert_level,
                        crate::jobs::address_pool::PoolAlertLevel::Critical
                    ) {
                        tracing::error!(
                            after = outcome.after,
                            "address pool critically low after refill attempt"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %error, "address pool refill failed");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{expiry_transition, material_overpay, note_ordinals, primary_txid};
    use crate::domain::order::{OrderStatus, OrderStatusTransition};
    use crate::integrations::zcash::ReceivedNote;
    use chrono::Utc;
    use rust_decimal::Decimal;

    fn note(txid: &str, amount: i64) -> ReceivedNote {
        ReceivedNote {
            txid: txid.to_owned(),
            address: String::from("utest1example"),
            amount: Decimal::new(amount, 8),
            confirmations: 2,
            memo: None,
        }
    }

    #[test]
    fn underpay_threshold_matches_policy() {
        let expected = Decimal::new(100_000_000, 8);
        let threshold = expected * Decimal::new(995, 3);
        assert_eq!(threshold, Decimal::new(99_500_000, 8));
    }

    #[test]
    fn exact_payment_is_not_an_overpay() {
        assert!(material_overpay(Decimal::new(1_000_000, 8), Decimal::new(1_000_000, 8)).is_none());
    }

    #[test]
    fn overpay_below_the_dust_floor_is_ignored() {
        assert!(material_overpay(Decimal::new(1_000_000, 8), Decimal::new(1_000_005, 8)).is_none());
    }

    #[test]
    fn overpay_above_the_relative_band_is_material() {
        let excess = material_overpay(Decimal::new(1_000_000, 8), Decimal::new(1_010_000, 8));
        assert_eq!(excess, Some(Decimal::new(10_000, 8)));
    }

    #[test]
    fn overpay_between_the_band_and_the_dust_floor_is_ignored() {
        assert!(
            material_overpay(Decimal::new(100_000_000, 8), Decimal::new(100_200_000, 8)).is_none()
        );
    }

    #[test]
    fn primary_txid_is_the_largest_note() {
        let notes = vec![
            note("aa", 37_653),
            note("bb", 10_000_000),
            note("cc", 40_000),
        ];

        assert_eq!(primary_txid(&notes).as_deref(), Some("bb"));
    }

    #[test]
    fn primary_txid_is_none_without_notes() {
        assert!(primary_txid(&[]).is_none());
    }

    #[test]
    fn identical_notes_get_distinct_ordinals() {
        let notes = vec![note("aa", 10_000), note("aa", 10_000), note("bb", 20_000)];

        assert_eq!(note_ordinals(&notes), vec![0, 1, 0]);
    }

    #[test]
    fn expiry_covers_awaiting_payment_and_payment_detected() {
        let now = Utc::now();
        let past = now - chrono::Duration::minutes(1);
        let future = now + chrono::Duration::minutes(1);

        assert!(matches!(
            expiry_transition(OrderStatus::AwaitingPayment, past, now),
            Ok(Some(OrderStatusTransition {
                from: OrderStatus::AwaitingPayment,
                to: OrderStatus::Expired
            }))
        ));
        assert!(matches!(
            expiry_transition(OrderStatus::PaymentDetected, past, now),
            Ok(None)
        ));
        assert!(matches!(
            expiry_transition(
                OrderStatus::PaymentDetected,
                now - chrono::Duration::minutes(121),
                now
            ),
            Ok(Some(OrderStatusTransition {
                from: OrderStatus::PaymentDetected,
                to: OrderStatus::Expired
            }))
        ));
        assert!(matches!(
            expiry_transition(OrderStatus::PaymentConfirmed, past, now),
            Ok(None)
        ));
        assert!(matches!(
            expiry_transition(OrderStatus::AwaitingPayment, future, now),
            Ok(None)
        ));
    }
}
