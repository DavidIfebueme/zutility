#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rust_decimal::Decimal;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;
use zutility_be::{
    db,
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

async fn insert_dispatching_order(
    pool: &PgPool,
    provider: &str,
    request_id: &str,
) -> (Uuid, String) {
    let id = Uuid::new_v4();
    let address = format!("zu-dispatch-{}", Uuid::new_v4().simple());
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
            required_confs, expires_at, provider, vtpass_request_id, metadata
         ) VALUES (
            $1, 'utility_dispatching', 'dispatch-hash', 'airtime', 'mtn-airtime', $2,
            100, 'NG', $3, 'shielded', $4, $5, 2, now() + interval '2 hours', $6, $7, '{}'
         )",
    )
    .bind(id)
    .bind(format!("0801{}", &id.simple().to_string()[..7]))
    .bind(&address)
    .bind(Decimal::new(1, 4))
    .bind(rate_id)
    .bind(provider)
    .bind(request_id)
    .execute(pool)
    .await
    .expect("dispatching order");

    sqlx::query(
        "INSERT INTO dispatch_attempts (order_id, attempt_no, request_id, status, call_deadline)
         VALUES ($1, 1, $2, 'in_flight', now() + interval '10 minutes')",
    )
    .bind(id)
    .bind(request_id)
    .execute(pool)
    .await
    .expect("dispatch attempt");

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
async fn vtpass_request_id_resolves_by_provider_reference() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (id, address) = insert_dispatching_order(&pool, "vtpass", "vp-abc123-a1-deadbeef").await;

    let found = db::find_order_by_provider_reference(&pool, "vp-abc123-a1-deadbeef")
        .await
        .expect("lookup")
        .expect("order resolved");
    assert_eq!(found.id, id);

    cleanup(&pool, id, &address).await;
}

#[tokio::test]
async fn fail_order_with_remedy_records_the_permanent_rejection() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (id, address) = insert_dispatching_order(&pool, "inlomax", "inl-abc-a1-1234").await;

    let remedy = RemedySpec {
        kind: RemedyKind::Delivery,
        reason: RemedyReason::ProviderNotAcceptedPermanent,
        amount_zec: None,
        detail: json!({ "reason": "provider rejected the account" }),
    };

    assert!(
        db::fail_order_with_remedy(&pool, id, Some(&remedy), "rejected")
            .await
            .expect("fail order")
    );

    let order = db::get_order_by_id(&pool, id)
        .await
        .expect("load order")
        .expect("order exists");
    assert_eq!(order.status, "failed");

    let row = sqlx::query("SELECT reason_code, status FROM order_remedies WHERE order_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("remedy");
    assert_eq!(
        row.get::<String, _>("reason_code"),
        "provider_not_accepted_permanent"
    );
    assert_eq!(row.get::<String, _>("status"), "manual_review");

    let attempt = sqlx::query("SELECT status FROM dispatch_attempts WHERE order_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("attempt");
    assert_eq!(attempt.get::<String, _>("status"), "rejected");

    let alerts: i64 = sqlx::query_scalar("SELECT count(*) FROM ops_alerts WHERE order_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("count alerts");
    assert_eq!(alerts, 1);

    cleanup(&pool, id, &address).await;
}

#[tokio::test]
async fn serving_provider_replaces_the_dispatch_primary() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (id, address) = insert_dispatching_order(&pool, "inlomax", "inl-abc-a1-5678").await;

    db::set_order_provider(&pool, id, "vtpass")
        .await
        .expect("set provider");

    let order = db::get_order_by_id(&pool, id)
        .await
        .expect("load order")
        .expect("order exists");
    assert_eq!(order.provider.as_deref(), Some("vtpass"));

    cleanup(&pool, id, &address).await;
}
