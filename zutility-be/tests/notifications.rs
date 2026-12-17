#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use hmac::{Hmac, Mac};
use rust_decimal::Decimal;
use secrecy::SecretString;
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::PgPool;
use tower::util::ServiceExt;
use uuid::Uuid;

use zutility_be::db;

mod support;

async fn post_json(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("build request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

async fn create_order_with_user(pool: &PgPool) -> (support::Session, Uuid) {
    let session = support::session(pool).await.expect("session");
    let app = support::authed_app(pool.clone(), &session);
    let phone = format!("080{:08}", Uuid::new_v4().as_u128() % 100_000_000);
    let (status, body) = post_json(
        &app,
        "/api/v1/orders/create",
        json!({
            "utility_type": "airtime",
            "utility_slug": "mtn",
            "service_ref": phone,
            "settlement": {"currency": "NGN", "amount": "1000"},
            "zec_address_type": "shielded",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let order_id = Uuid::parse_str(
        body.get("order_id")
            .and_then(Value::as_str)
            .expect("order id"),
    )
    .expect("order uuid");
    (session, order_id)
}

async fn insert_dispatching_order(pool: &PgPool, user_id: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    let address = format!("zu-notify-{}", Uuid::new_v4().simple());
    let rate_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO rate_snapshots (id, zec_ngn, zec_usd, usd_ngn, sources_used, fetched_at)
         VALUES ($1, 1000000, 50, 2000, $2, now())",
    )
    .bind(rate_id)
    .bind(vec![String::from("test")])
    .execute(pool)
    .await
    .expect("rate snapshot");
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
            required_confs, expires_at, provider, vtpass_request_id, metadata, user_id
         ) VALUES (
            $1, 'utility_dispatching', 'dispatch-hash', 'airtime', 'mtn', $2,
            100, 'NG', $3, 'shielded', $4, $5, 2, now() + interval '2 hours',
            'vtpass', $6, '{}', $7
         )",
    )
    .bind(id)
    .bind(format!("0801{}", &id.simple().to_string()[..7]))
    .bind(&address)
    .bind(Decimal::new(1, 4))
    .bind(rate_id)
    .bind(id.to_string())
    .bind(user_id)
    .execute(pool)
    .await
    .expect("dispatching order");
    id
}

#[tokio::test]
async fn notifications_dedupe_and_enqueue_completed_email_once() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let (session, order_id) = create_order_with_user(&pool).await;

    db::create_notification(
        &pool,
        session.user_id,
        Some(order_id),
        "payment_detected",
        "Payment seen",
        "First body",
        json!({"source": "worker"}),
    )
    .await
    .expect("first notification");
    db::create_notification(
        &pool,
        session.user_id,
        Some(order_id),
        "payment_detected",
        "Payment seen again",
        "Second body",
        json!({"source": "webhook"}),
    )
    .await
    .expect("duplicate notification");

    let notifications: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notifications WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&pool)
            .await
            .expect("notification count");
    assert_eq!(notifications, 1);
    let emails: i64 = sqlx::query_scalar("SELECT count(*) FROM order_emails WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(&pool)
        .await
        .expect("email count");
    assert_eq!(emails, 0, "payment_detected must not enqueue an email");

    db::create_notification(
        &pool,
        session.user_id,
        Some(order_id),
        "order_completed",
        "Order completed",
        "Delivered",
        json!({}),
    )
    .await
    .expect("completed notification");
    db::create_notification(
        &pool,
        session.user_id,
        Some(order_id),
        "order_completed",
        "Order completed again",
        "Delivered again",
        json!({}),
    )
    .await
    .expect("duplicate completed notification");

    let notifications: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notifications WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&pool)
            .await
            .expect("notification count");
    assert_eq!(notifications, 2);
    let email: (String, String, String) =
        sqlx::query_as("SELECT email_type, to_email, status FROM order_emails WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&pool)
            .await
            .expect("outbox row");
    let expected_email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(session.user_id)
        .fetch_one(&pool)
        .await
        .expect("user email");
    assert_eq!(email.0, "completed");
    assert_eq!(email.1, expected_email);
    assert_eq!(email.2, "pending");

    db::create_notification(
        &pool,
        session.user_id,
        Some(order_id),
        "order_expired",
        "Order expired",
        "Expired",
        json!({}),
    )
    .await
    .expect("unmapped notification");
    db::create_notification(
        &pool,
        session.user_id,
        Some(order_id),
        "order_failed",
        "Order failed",
        "Failed",
        json!({}),
    )
    .await
    .expect("failed notification");
    let emails: i64 = sqlx::query_scalar("SELECT count(*) FROM order_emails WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(&pool)
        .await
        .expect("email count");
    assert_eq!(emails, 1);
}

#[tokio::test]
async fn order_email_outbox_retries_requeues_and_guards_terminal_updates() {
    let Some(pool) = support::pool().await else {
        return;
    };
    sqlx::query("DELETE FROM order_emails")
        .execute(&pool)
        .await
        .expect("clear outbox");
    let (session, order_id) = create_order_with_user(&pool).await;
    db::create_notification(
        &pool,
        session.user_id,
        Some(order_id),
        "order_completed",
        "Order completed",
        "Delivered",
        json!({}),
    )
    .await
    .expect("completed notification");

    let email_id: Uuid = sqlx::query_scalar("SELECT id FROM order_emails WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(&pool)
        .await
        .expect("email row");

    let delays = [60.0, 300.0, 900.0, 3600.0];
    for (index, expected_delay) in delays.iter().enumerate() {
        sqlx::query("UPDATE order_emails SET next_attempt_at = now() WHERE id = $1")
            .bind(email_id)
            .execute(&pool)
            .await
            .expect("make due");
        let mail = db::claim_order_email(&pool)
            .await
            .expect("claim")
            .expect("claimable email");
        assert_eq!(mail.id, email_id);
        assert_eq!(mail.attempts, i32::try_from(index + 1).expect("attempts"));

        if index == 0 {
            assert!(
                db::claim_order_email(&pool)
                    .await
                    .expect("second claim")
                    .is_none(),
                "leased email was claimed twice"
            );
        }

        db::mark_order_email_failed(&pool, email_id, "provider rejected")
            .await
            .expect("mark failed");
        let (status, delay): (String, f64) = sqlx::query_as(
            "SELECT status, EXTRACT(EPOCH FROM (next_attempt_at - now()))::float8
             FROM order_emails WHERE id = $1",
        )
        .bind(email_id)
        .fetch_one(&pool)
        .await
        .expect("outbox row");
        assert_eq!(status, "pending");
        assert!(
            (delay - expected_delay).abs() < 30.0,
            "attempt {} delay was {delay}",
            index + 1
        );
    }

    sqlx::query("UPDATE order_emails SET next_attempt_at = now() WHERE id = $1")
        .bind(email_id)
        .execute(&pool)
        .await
        .expect("make due");
    let mail = db::claim_order_email(&pool)
        .await
        .expect("claim")
        .expect("final attempt");
    assert_eq!(mail.attempts, 5);
    db::mark_order_email_failed(&pool, email_id, "provider rejected 5")
        .await
        .expect("mark failed");
    let status: String = sqlx::query_scalar("SELECT status FROM order_emails WHERE id = $1")
        .bind(email_id)
        .fetch_one(&pool)
        .await
        .expect("outbox status");
    assert_eq!(status, "failed");

    let second_id: Uuid = sqlx::query_scalar(
        "INSERT INTO order_emails (order_id, email_type, to_email, subject, body)
         VALUES ($1, 'legacy_failed', 'probe@example.com', 'subject', 'body')
         RETURNING id",
    )
    .bind(order_id)
    .fetch_one(&pool)
    .await
    .expect("second email");
    let second = db::claim_order_email(&pool)
        .await
        .expect("claim")
        .expect("second email claimed");
    assert_eq!(second.id, second_id);
    sqlx::query("UPDATE order_emails SET lease_until = now() - interval '1 minute' WHERE id = $1")
        .bind(second_id)
        .execute(&pool)
        .await
        .expect("expire lease");
    assert!(
        db::requeue_stale_order_emails(&pool)
            .await
            .expect("requeue")
            >= 1
    );
    let status: String = sqlx::query_scalar("SELECT status FROM order_emails WHERE id = $1")
        .bind(second_id)
        .fetch_one(&pool)
        .await
        .expect("requeued status");
    assert_eq!(status, "pending");

    let second = db::claim_order_email(&pool)
        .await
        .expect("claim")
        .expect("requeued email claimed");
    db::mark_order_email_sent(&pool, second_id)
        .await
        .expect("mark sent");
    db::mark_order_email_failed(&pool, second_id, "late failure")
        .await
        .expect("late failure");
    let (status, last_error): (String, Option<String>) =
        sqlx::query_as("SELECT status, last_error FROM order_emails WHERE id = $1")
            .bind(second_id)
            .fetch_one(&pool)
            .await
            .expect("sent row");
    assert_eq!(status, "sent");
    assert!(last_error.is_none());
    assert_eq!(second.attempts, 2);

    let third_id: Uuid = sqlx::query_scalar(
        "INSERT INTO order_emails (order_id, email_type, to_email, subject, body)
         VALUES ($1, 'legacy_flagged', 'probe@example.com', 'subject', 'body')
         RETURNING id",
    )
    .bind(order_id)
    .fetch_one(&pool)
    .await
    .expect("third email");
    db::mark_order_email_sent(&pool, third_id)
        .await
        .expect("mark pending sent");
    let status: String = sqlx::query_scalar("SELECT status FROM order_emails WHERE id = $1")
        .bind(third_id)
        .fetch_one(&pool)
        .await
        .expect("pending row");
    assert_eq!(status, "pending");
}

#[tokio::test]
async fn notifications_migration_keeps_oldest_and_allows_null_orders() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let schema = format!("notif_migration_{}", Uuid::new_v4().simple());
    let mut tx = pool.begin().await.expect("begin migration test");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(tx.as_mut())
        .await
        .expect("create schema");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SET LOCAL search_path TO {schema}, public"
    )))
    .execute(tx.as_mut())
    .await
    .expect("search path");
    sqlx::raw_sql(
        "CREATE TABLE users (id UUID PRIMARY KEY);
         CREATE TABLE orders (id UUID PRIMARY KEY);",
    )
    .execute(tx.as_mut())
    .await
    .expect("stub tables");
    sqlx::raw_sql(include_str!(
        "../migrations/20260520000000_add_notifications.sql"
    ))
    .execute(tx.as_mut())
    .await
    .expect("old notifications schema");

    let user_id = Uuid::new_v4();
    let order_id = Uuid::new_v4();
    let oldest_id = Uuid::new_v4();
    let duplicate_id = Uuid::new_v4();
    let other_type_id = Uuid::new_v4();
    let null_old_id = Uuid::new_v4();
    let null_new_id = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id) VALUES ($1)")
        .bind(user_id)
        .execute(tx.as_mut())
        .await
        .expect("user");
    sqlx::query("INSERT INTO orders (id) VALUES ($1)")
        .bind(order_id)
        .execute(tx.as_mut())
        .await
        .expect("order");

    let rows = [
        (
            oldest_id,
            Some(order_id),
            "order_completed",
            "2026-01-01T00:00:00Z",
        ),
        (
            duplicate_id,
            Some(order_id),
            "order_completed",
            "2026-01-02T00:00:00Z",
        ),
        (
            other_type_id,
            Some(order_id),
            "order_failed",
            "2026-01-01T00:00:00Z",
        ),
        (null_old_id, None, "order_completed", "2026-01-01T00:00:00Z"),
        (null_new_id, None, "order_completed", "2026-01-02T00:00:00Z"),
    ];
    for (id, order, notification_type, created_at) in rows {
        sqlx::query(
            "INSERT INTO notifications (id, user_id, order_id, type, title, body, created_at)
             VALUES ($1, $2, $3, $4, 'title', 'body', $5::timestamptz)",
        )
        .bind(id)
        .bind(user_id)
        .bind(order)
        .bind(notification_type)
        .bind(created_at)
        .execute(tx.as_mut())
        .await
        .expect("legacy notification");
    }

    sqlx::raw_sql(include_str!(
        "../migrations/20261215130000_notifications_outbox.sql"
    ))
    .execute(tx.as_mut())
    .await
    .expect("outbox migration");

    let remaining: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM notifications")
        .fetch_all(tx.as_mut())
        .await
        .expect("remaining notifications");
    assert_eq!(remaining.len(), 4, "{remaining:?}");
    assert!(remaining.contains(&oldest_id));
    assert!(!remaining.contains(&duplicate_id));
    assert!(remaining.contains(&other_type_id));
    assert!(remaining.contains(&null_old_id));
    assert!(remaining.contains(&null_new_id));

    let index: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_indexes WHERE schemaname = $1 AND indexname = $2",
    )
    .bind(&schema)
    .bind("ux_notifications_order_type")
    .fetch_one(tx.as_mut())
    .await
    .expect("index lookup");
    assert_eq!(index, 1);
    let outbox: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.tables
         WHERE table_schema = $1 AND table_name = 'order_emails'",
    )
    .bind(&schema)
    .fetch_one(tx.as_mut())
    .await
    .expect("outbox lookup");
    assert_eq!(outbox, 1);

    let inserted = sqlx::query(
        "INSERT INTO notifications (user_id, order_id, type, title, body)
         VALUES ($1, $2, 'order_completed', 'title', 'body')
         ON CONFLICT (order_id, type) DO NOTHING",
    )
    .bind(user_id)
    .bind(order_id)
    .execute(tx.as_mut())
    .await
    .expect("duplicate attempt");
    assert_eq!(inserted.rows_affected(), 0);

    tx.rollback().await.expect("rollback migration test");
}

#[tokio::test]
async fn vtpass_delivered_webhook_creates_terminal_notification_once() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let session = support::session(&pool).await.expect("session");
    let order_id = insert_dispatching_order(&pool, session.user_id).await;

    let mut config = support::app_config(None, 1440);
    config.signing_service_hmac_secret = SecretString::from(String::from("vtpass-webhook"));
    let app = support::authed_app_with_config(pool.clone(), &config, &session);

    let payload = json!({
        "request_id": order_id.to_string(),
        "code": "000",
        "response_description": "TRANSACTION SUCCESSFUL",
        "token": "token-123",
    });
    let raw = payload.to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(b"vtpass-webhook").expect("hmac");
    mac.update(raw.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    for attempt in 0..2 {
        let request = Request::builder()
            .method("POST")
            .uri("/api/v1/webhooks/vtpass")
            .header("content-type", "application/json")
            .header("x-vtpass-signature", &signature)
            .body(Body::from(raw.clone()))
            .expect("webhook request");
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK, "attempt {attempt}");
    }

    let notifications: Vec<(String, String)> = sqlx::query_as(
        "SELECT type, title FROM notifications WHERE order_id = $1 ORDER BY created_at",
    )
    .bind(order_id)
    .fetch_all(&pool)
    .await
    .expect("notifications");
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].0, "order_completed");

    let emails: Vec<(String, String)> =
        sqlx::query_as("SELECT email_type, status FROM order_emails WHERE order_id = $1")
            .bind(order_id)
            .fetch_all(&pool)
            .await
            .expect("emails");
    assert_eq!(emails.len(), 1);
    assert_eq!(emails[0].0, "completed");
    assert_eq!(emails[0].1, "pending");

    sqlx::query("DELETE FROM order_emails WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup emails");
    sqlx::query("DELETE FROM notifications WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup notifications");
    sqlx::query("DELETE FROM audit_log WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup audit");
    sqlx::query("DELETE FROM dispatch_attempts WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup attempts");
    let address: String = sqlx::query_scalar("SELECT deposit_address FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_one(&pool)
        .await
        .expect("cleanup address lookup");
    sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup order");
    sqlx::query("DELETE FROM deposit_addresses WHERE address = $1")
        .bind(address)
        .execute(&pool)
        .await
        .expect("cleanup deposit address");
}

#[tokio::test]
async fn inlomax_success_webhook_creates_terminal_notification() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let session = support::session(&pool).await.expect("session");
    let order_id = insert_dispatching_order(&pool, session.user_id).await;

    let mut config = support::app_config(None, 1440);
    config.inlomax_api_key = Some(SecretString::from(String::from("inlomax-key")));
    config.inlomax_webhook_secret = Some(SecretString::from(String::from("inlomax-webhook")));
    let app = support::authed_app_with_config(pool.clone(), &config, &session);

    let payload = json!({
        "data": {
            "reference": order_id.to_string(),
            "status": "success",
        }
    });
    let raw = payload.to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(b"inlomax-webhook").expect("hmac");
    mac.update(raw.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/webhooks/inlomax")
        .header("content-type", "application/json")
        .header("x-inlomax-signature", &signature)
        .body(Body::from(raw))
        .expect("webhook request");
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);

    let notifications: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications WHERE order_id = $1 AND type = 'order_completed'",
    )
    .bind(order_id)
    .fetch_one(&pool)
    .await
    .expect("notifications");
    assert_eq!(notifications, 1);

    sqlx::query("DELETE FROM order_emails WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup emails");
    sqlx::query("DELETE FROM notifications WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup notifications");
    sqlx::query("DELETE FROM audit_log WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup audit");
    sqlx::query("DELETE FROM dispatch_attempts WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup attempts");
    let address: String = sqlx::query_scalar("SELECT deposit_address FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_one(&pool)
        .await
        .expect("cleanup address lookup");
    sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("cleanup order");
    sqlx::query("DELETE FROM deposit_addresses WHERE address = $1")
        .bind(address)
        .execute(&pool)
        .await
        .expect("cleanup deposit address");
}
