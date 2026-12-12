#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rust_decimal::Decimal;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;
use zutility_be::{
    db::{self, CancelOutcome},
    domain::remedy::{RemedyKind, RemedyReason, RemedySpec},
};

mod support;

async fn insert_rate_snapshot(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO rate_snapshots (id, zec_ngn, zec_usd, usd_ngn, sources_used, fetched_at)
         VALUES ($1, 1000000, 50, 2000, $2, $3)",
    )
    .bind(id)
    .bind(vec![String::from("test")])
    .bind(chrono::Utc::now())
    .execute(pool)
    .await
    .expect("rate snapshot");
    id
}

async fn insert_order(
    pool: &PgPool,
    status: &str,
    zec_amount: Decimal,
    total_received: Option<Decimal>,
) -> (Uuid, String) {
    let id = Uuid::new_v4();
    let address = format!("zu-recon-{}", Uuid::new_v4().simple());
    let rate_id = insert_rate_snapshot(pool).await;

    sqlx::query(
        "INSERT INTO deposit_addresses (address, address_type, network, used)
         VALUES ($1, 'shielded', 'testnet', true)",
    )
    .bind(&address)
    .execute(pool)
    .await
    .expect("deposit address");

    sqlx::query(
        "INSERT INTO orders (
            id, status, access_token_hash, utility_type, utility_slug, service_ref,
            amount_ngn, country_iso2, deposit_address, address_type, zec_amount, zec_rate_id,
            required_confs, expires_at, total_received
         ) VALUES (
            $1, $2, 'recon-hash', 'airtime', 'mtn-airtime', $7,
            100, 'NG', $3, 'shielded', $4, $5, 2, now() + interval '2 hours', $6
         )",
    )
    .bind(id)
    .bind(status)
    .bind(&address)
    .bind(zec_amount)
    .bind(rate_id)
    .bind(total_received)
    .bind(format!("recon-ref-{id}"))
    .execute(pool)
    .await
    .expect("order");

    (id, address)
}

async fn cleanup(pool: &PgPool, id: Uuid, address: &str) {
    sqlx::query("DELETE FROM ops_alerts WHERE order_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .expect("delete alerts");
    sqlx::query("DELETE FROM dispatch_attempts WHERE order_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .expect("delete attempts");
    sqlx::query("DELETE FROM order_remedies WHERE order_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .expect("delete remedies");
    sqlx::query("DELETE FROM payments WHERE order_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .expect("delete payments");
    sqlx::query("DELETE FROM audit_log WHERE order_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .expect("delete audit");
    sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .expect("delete order");
    sqlx::query("DELETE FROM deposit_addresses WHERE address = $1")
        .bind(address)
        .execute(pool)
        .await
        .expect("delete address");
}

#[tokio::test]
async fn closed_order_payment_opens_a_remedy_and_an_alert() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (id, address) = insert_order(&pool, "expired", Decimal::new(1, 4), None).await;

    let recorded = db::record_closed_order_payment(
        &pool,
        id,
        Decimal::ZERO,
        Decimal::new(5, 5),
        "expired",
        Some("tx-late"),
        json!({ "txids": ["tx-late"] }),
    )
    .await
    .expect("record closed payment");
    assert!(recorded);

    let order = db::get_order_by_id(&pool, id)
        .await
        .expect("load order")
        .expect("order exists");
    assert_eq!(order.total_received, Some(Decimal::new(5, 5)));
    assert_eq!(order.txid.as_deref(), Some("tx-late"));

    let remedy = sqlx::query(
        "SELECT kind, reason_code, status, amount_zec
         FROM order_remedies WHERE order_id = $1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .expect("remedy row");
    assert_eq!(remedy.get::<String, _>("kind"), "payment_after_close");
    assert_eq!(
        remedy.get::<String, _>("reason_code"),
        "payment_after_close"
    );
    assert_eq!(remedy.get::<String, _>("status"), "manual_review");
    assert_eq!(
        remedy.get::<Option<Decimal>, _>("amount_zec"),
        Some(Decimal::new(5, 5))
    );

    let alert = sqlx::query("SELECT status, subject, body FROM ops_alerts WHERE order_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("alert row");
    assert_eq!(alert.get::<String, _>("status"), "pending");
    let body: String = alert.get("body");
    assert!(body.contains("payment_after_close"));
    assert!(body.contains(&id.to_string()));

    let again = db::record_closed_order_payment(
        &pool,
        id,
        Decimal::new(5, 5),
        Decimal::new(5, 5),
        "expired",
        None,
        json!({}),
    )
    .await
    .expect("replay closed payment");
    assert!(!again);

    let second = db::record_closed_order_payment(
        &pool,
        id,
        Decimal::new(5, 5),
        Decimal::new(7, 5),
        "expired",
        Some("tx-late-2"),
        json!({ "txids": ["tx-late-2"] }),
    )
    .await
    .expect("second closed payment");
    assert!(second);

    let accumulated: Option<Decimal> = sqlx::query_scalar(
        "SELECT amount_zec FROM order_remedies
         WHERE order_id = $1 AND kind = 'payment_after_close'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .expect("accumulated amount");
    assert_eq!(accumulated, Some(Decimal::new(7, 5)));

    let remedies: i64 =
        sqlx::query_scalar("SELECT count(*) FROM order_remedies WHERE order_id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("count remedies");
    let alerts: i64 = sqlx::query_scalar("SELECT count(*) FROM ops_alerts WHERE order_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("count alerts");
    assert_eq!(remedies, 1);
    assert_eq!(alerts, 1);

    cleanup(&pool, id, &address).await;
}

#[tokio::test]
async fn overpayment_records_the_excess_without_blocking_delivery() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (id, address) = insert_order(
        &pool,
        "payment_detected",
        Decimal::new(1, 4),
        Some(Decimal::new(1, 4)),
    )
    .await;

    let spec = RemedySpec {
        kind: RemedyKind::Overpayment,
        reason: RemedyReason::Overpaid,
        amount_zec: Some(Decimal::new(2, 5)),
        detail: json!({ "excess": "0.00002" }),
    };
    let moved = db::update_order_status_cas_with_remedy(
        &pool,
        id,
        "payment_detected",
        "payment_confirmed",
        "payment_confirmed",
        json!({}),
        Some(&spec),
    )
    .await
    .expect("confirm payment");
    assert!(moved);

    let order = db::get_order_by_id(&pool, id)
        .await
        .expect("load order")
        .expect("order exists");
    assert_eq!(order.status, "payment_confirmed");

    let remedy =
        sqlx::query("SELECT kind, reason_code, amount_zec FROM order_remedies WHERE order_id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("overpayment remedy");
    assert_eq!(remedy.get::<String, _>("kind"), "overpayment");
    assert_eq!(remedy.get::<String, _>("reason_code"), "overpaid");
    assert_eq!(
        remedy.get::<Option<Decimal>, _>("amount_zec"),
        Some(Decimal::new(2, 5))
    );

    let alerts: i64 = sqlx::query_scalar("SELECT count(*) FROM ops_alerts WHERE order_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("count alerts");
    assert_eq!(alerts, 1);

    cleanup(&pool, id, &address).await;
}

#[tokio::test]
async fn underpayment_records_the_shortfall_on_the_flag() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (id, address) = insert_order(
        &pool,
        "payment_detected",
        Decimal::new(1, 4),
        Some(Decimal::new(5, 5)),
    )
    .await;

    let spec = RemedySpec {
        kind: RemedyKind::Delivery,
        reason: RemedyReason::Underpaid,
        amount_zec: Some(Decimal::new(5, 5)),
        detail: json!({ "shortfall": "0.00005" }),
    };
    let flagged = db::update_order_status_cas_with_remedy(
        &pool,
        id,
        "payment_detected",
        "flagged_for_review",
        "underpaid_flagged",
        json!({}),
        Some(&spec),
    )
    .await
    .expect("flag underpayment");
    assert!(flagged);

    let remedy =
        sqlx::query("SELECT kind, reason_code, amount_zec FROM order_remedies WHERE order_id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("underpayment remedy");
    assert_eq!(remedy.get::<String, _>("kind"), "delivery");
    assert_eq!(remedy.get::<String, _>("reason_code"), "underpaid");
    assert_eq!(
        remedy.get::<Option<Decimal>, _>("amount_zec"),
        Some(Decimal::new(5, 5))
    );

    cleanup(&pool, id, &address).await;
}

#[tokio::test]
async fn cancel_refuses_after_a_payment_is_seen() {
    let Some(pool) = support::pool().await else {
        return;
    };

    let (id, address) = insert_order(&pool, "awaiting_payment", Decimal::new(1, 4), None).await;
    assert_eq!(
        db::cancel_unpaid_order(&pool, id).await.expect("cancel"),
        CancelOutcome::Cancelled
    );
    let order = db::get_order_by_id(&pool, id)
        .await
        .expect("load order")
        .expect("order exists");
    assert_eq!(order.status, "cancelled");
    cleanup(&pool, id, &address).await;

    let (id, address) = insert_order(
        &pool,
        "awaiting_payment",
        Decimal::new(1, 4),
        Some(Decimal::new(1, 5)),
    )
    .await;
    assert_eq!(
        db::cancel_unpaid_order(&pool, id).await.expect("cancel"),
        CancelOutcome::PaymentSeen
    );
    cleanup(&pool, id, &address).await;

    let (id, address) = insert_order(&pool, "awaiting_payment", Decimal::new(1, 4), None).await;
    sqlx::query(
        "INSERT INTO payments (order_id, txid, address, amount_zec, note_index, confirmations)
         VALUES ($1, 'tx-seen', $2, 0.00001, 0, 1)",
    )
    .bind(id)
    .bind(&address)
    .execute(&pool)
    .await
    .expect("payment row");
    assert_eq!(
        db::cancel_unpaid_order(&pool, id).await.expect("cancel"),
        CancelOutcome::PaymentSeen
    );
    cleanup(&pool, id, &address).await;
}

#[tokio::test]
async fn terminal_order_payment_fields_are_only_written_by_reconciliation() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (id, address) = insert_order(&pool, "cancelled", Decimal::new(1, 4), None).await;

    db::update_order_payment(&pool, id, 1, Decimal::new(5, 5), Some("tx-late"))
        .await
        .expect("update terminal payment");

    let order = db::get_order_by_id(&pool, id)
        .await
        .expect("load order")
        .expect("order exists");
    assert_eq!(order.total_received, None);
    assert_eq!(order.confirmations, 0);

    cleanup(&pool, id, &address).await;
}

#[tokio::test]
async fn ops_alert_is_claimed_once_and_backs_off_after_failure() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (id, address) = insert_order(&pool, "failed", Decimal::new(1, 4), None).await;

    sqlx::query("DELETE FROM ops_alerts")
        .execute(&pool)
        .await
        .expect("clear alerts");

    db::record_closed_order_payment(
        &pool,
        id,
        Decimal::ZERO,
        Decimal::new(5, 5),
        "failed",
        Some("tx-alert"),
        json!({ "txids": ["tx-alert"] }),
    )
    .await
    .expect("record closed payment");

    let claimed = db::claim_ops_alert(&pool)
        .await
        .expect("claim alert")
        .expect("alert available");
    assert!(claimed.subject.contains("manual review"));
    assert_eq!(claimed.attempts, 1);
    assert!(
        db::claim_ops_alert(&pool)
            .await
            .expect("second claim")
            .is_none()
    );

    db::mark_ops_alert_failed(&pool, claimed.id, "smtp down")
        .await
        .expect("mark failed");
    let row = sqlx::query(
        "SELECT status, attempts, next_attempt_at > now() AS delayed FROM ops_alerts WHERE id = $1",
    )
    .bind(claimed.id)
    .fetch_one(&pool)
    .await
    .expect("alert row");
    assert_eq!(row.get::<String, _>("status"), "pending");
    assert_eq!(row.get::<i32, _>("attempts"), 1);
    assert!(row.get::<bool, _>("delayed"));

    cleanup(&pool, id, &address).await;
}
