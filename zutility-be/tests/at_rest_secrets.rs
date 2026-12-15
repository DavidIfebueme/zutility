#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Path as AxPath, State},
    http::{Request, StatusCode},
    routing::{get, post},
};
use secrecy::SecretString;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;
use zutility_be::{
    db,
    dispatch::client::DispatchClient,
    domain::secrets::Secrets,
    jobs::secrets_maintenance::{SecretsBackfill, SecretsRetention},
    runtime,
};

mod support;

const SETTLEMENT_NGN: i64 = 250_000;
const PAYER_NAME: &str = "Ada Obi";

fn unique_rrr() -> String {
    Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(12)
        .map(|c| {
            let digit = c.to_digit(16).unwrap_or(0) % 10;
            char::from(b'0' + digit as u8)
        })
        .collect()
}

#[derive(Clone, Default)]
struct MockRemita {
    processed: Arc<AtomicBool>,
    process_bodies: Arc<std::sync::Mutex<Vec<Value>>>,
    rrr: Arc<std::sync::Mutex<Option<String>>>,
}

async fn spawn_remita(state: MockRemita) -> String {
    async fn lookup(State(state): State<MockRemita>, AxPath(rrr): AxPath<String>) -> Json<Value> {
        let paid = state.processed.load(Ordering::SeqCst);
        Json(json!({
            "status": "00",
            "message": "ok",
            "data": {
                "rrr": rrr,
                "amount": SETTLEMENT_NGN.to_string(),
                "status": if paid { "paid" } else { "pending" },
                "billerName": "State University",
                "name": PAYER_NAME
            }
        }))
    }

    async fn process(State(state): State<MockRemita>, Json(body): Json<Value>) -> Json<Value> {
        state.processed.store(true, Ordering::SeqCst);
        if let Some(rrr) = body.get("rrr").and_then(Value::as_str) {
            *state.rrr.lock().unwrap() = Some(rrr.to_owned());
        }
        state.process_bodies.lock().unwrap().push(body);
        Json(json!({
            "status": "00",
            "message": "ok",
            "data": {"transactionStatus": "paid"}
        }))
    }

    async fn query(State(state): State<MockRemita>, AxPath(_key): AxPath<String>) -> Json<Value> {
        let paid = state.processed.load(Ordering::SeqCst);
        let rrr = state.rrr.lock().unwrap().clone().unwrap_or_default();
        Json(json!({
            "status": "00",
            "message": "ok",
            "data": {
                "rrr": rrr,
                "status": if paid { "paid" } else { "pending" }
            }
        }))
    }

    let app = Router::new()
        .route("/biller/lookup/{rrr}", get(lookup))
        .route("/biller/process", post(process))
        .route("/biller/query/{key}", get(query))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind remita mock");
    let address = listener.local_addr().expect("remita mock address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    format!("http://{address}")
}

async fn pool() -> Option<PgPool> {
    support::pool().await
}

async fn school_fee_app(pool: &PgPool) -> (Router, support::RunningGateway, MockRemita) {
    let mock = MockRemita::default();
    let remita_url = spawn_remita(mock.clone()).await;

    let mut config = support::app_config(None, 1440);
    config.remita_collections_base_url = Some(remita_url);
    config.remita_collections_secret_key = Some(SecretString::from(String::from("secret")));
    let gateway = support::start_gateway(&config).await;
    config.dispatch_socket = gateway.socket_path.to_string_lossy().into_owned();

    let session = support::session(pool).await.expect("session");
    let app = support::authed_app_with_config(pool.clone(), &config, &session);
    (app, gateway, mock)
}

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

async fn get_json(app: &Router, uri: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .uri(uri)
        .body(Body::empty())
        .expect("build request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

fn create_payload(rrr: &str) -> Value {
    json!({
        "utility_type": "school_fees",
        "utility_slug": "school-fees",
        "service_ref": rrr,
        "zec_address_type": "shielded",
    })
}

async fn order_id_from(body: &Value) -> Uuid {
    Uuid::parse_str(
        body.get("order_id")
            .and_then(Value::as_str)
            .expect("order id"),
    )
    .expect("order id uuid")
}

async fn row_json(pool: &PgPool, order_id: Uuid) -> String {
    sqlx::query_scalar::<_, String>("SELECT row_to_json(o)::text FROM orders o WHERE o.id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .expect("order row json")
}

async fn load_order(pool: &PgPool, order_id: Uuid) -> db::OrderRow {
    db::get_order_by_id(pool, order_id)
        .await
        .expect("order lookup")
        .expect("order exists")
}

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

async fn insert_legacy_school_fee_order(
    pool: &PgPool,
    rrr: &str,
    token: Option<&str>,
    masked_name: Option<&str>,
) -> Uuid {
    let order_id = Uuid::new_v4();
    let address = format!("zu-legacy-{}", Uuid::new_v4().simple());
    let rate_id = insert_rate_snapshot(pool).await;

    sqlx::query(
        "INSERT INTO deposit_addresses (address, address_type, network, used)
         VALUES ($1, 'shielded', 'testnet', false)",
    )
    .bind(&address)
    .execute(pool)
    .await
    .expect("legacy deposit address");

    sqlx::query(
        "INSERT INTO orders (
            id, status, access_token_hash, utility_type, utility_slug, service_ref,
            amount_ngn, country_iso2, delivery_token, masked_customer_name, inputs,
            deposit_address, address_type, zec_amount, zec_rate_id, required_confs,
            expires_at, metadata, vtpass_request_id, provider_transaction_id
         ) VALUES (
            $1, 'awaiting_payment', 'legacy-hash', 'school_fees', 'school-fees', $2,
            $3, 'NG', $4, $5, $6::jsonb,
            $7, 'shielded', 1, $8, 2,
            now() + interval '20 minutes', '{}', $2, $2
         )",
    )
    .bind(order_id)
    .bind(rrr)
    .bind(SETTLEMENT_NGN)
    .bind(token)
    .bind(masked_name)
    .bind(json!({"matric_no": "ENG/21/0042"}).to_string())
    .bind(&address)
    .bind(rate_id)
    .execute(pool)
    .await
    .expect("legacy school fee order");

    sqlx::query(
        "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
         VALUES ($1, 'dispatch_started', NULL, 'utility_dispatching',
                 jsonb_build_object('provider', 'remita_collections', 'reference', $2))",
    )
    .bind(order_id)
    .bind(rrr)
    .execute(pool)
    .await
    .expect("legacy audit row");

    order_id
}

async fn delete_order(pool: &PgPool, order_id: Uuid) {
    sqlx::query("DELETE FROM audit_log WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .expect("clear audit rows");
    sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .expect("clear order");
    sqlx::query(
        "DELETE FROM deposit_addresses d
         WHERE d.used = false
           AND d.address LIKE 'zu-legacy-%'
           AND NOT EXISTS (SELECT 1 FROM orders o WHERE o.deposit_address = d.address)",
    )
    .execute(pool)
    .await
    .expect("clear legacy address");
}

#[tokio::test]
async fn a_school_fee_order_is_encrypted_at_rest_and_the_guard_uses_the_hmac() {
    let Some(pool) = pool().await else {
        return;
    };
    let rrr = unique_rrr();
    let (app, _gateway, _mock) = school_fee_app(&pool).await;
    let secrets = support::load_secrets();

    let (status, body) = post_json(&app, "/api/v1/orders/create", create_payload(&rrr)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let order_id = order_id_from(&body).await;

    let order = load_order(&pool, order_id).await;
    assert_eq!(order.service_ref, None);
    assert!(order.service_ref_secret.is_some());
    assert_eq!(
        order.service_ref_hmac.as_deref(),
        Some(secrets.blind_index(&rrr).as_slice())
    );
    assert_eq!(
        order
            .open_service_ref(Some(&secrets))
            .expect("open service ref")
            .as_deref(),
        Some(rrr.as_str())
    );

    let (status, body) = post_json(&app, "/api/v1/orders/create", create_payload(&rrr)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body.get("error").and_then(Value::as_str),
        Some("an open order already exists for this RRR")
    );

    let (status, body) = get_json(&app, &format!("/api/v1/orders/{order_id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body.get("service_ref").and_then(Value::as_str),
        Some(rrr.as_str())
    );
    assert_eq!(body.get("delivery_token"), Some(&Value::Null));

    let dump = row_json(&pool, order_id).await;
    assert!(
        !dump.contains(&rrr),
        "the orders row must not contain the RRR"
    );

    delete_order(&pool, order_id).await;
}

#[tokio::test]
async fn a_legacy_plaintext_row_still_blocks_a_new_school_fee_order() {
    let Some(pool) = pool().await else {
        return;
    };
    let rrr = unique_rrr();
    let legacy_id = insert_legacy_school_fee_order(&pool, &rrr, None, None).await;
    let (app, _gateway, _mock) = school_fee_app(&pool).await;

    let (status, body) = post_json(&app, "/api/v1/orders/create", create_payload(&rrr)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body.get("error").and_then(Value::as_str),
        Some("an open order already exists for this RRR")
    );

    delete_order(&pool, legacy_id).await;
}

#[tokio::test]
async fn school_fee_create_dispatch_and_requery_work_end_to_end() {
    let Some(pool) = pool().await else {
        return;
    };
    let rrr = unique_rrr();
    let (app, gateway, mock) = school_fee_app(&pool).await;
    let secrets = support::load_secrets();

    let (status, body) = post_json(&app, "/api/v1/orders/create", create_payload(&rrr)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let order_id = order_id_from(&body).await;

    sqlx::query("UPDATE orders SET status = 'payment_confirmed' WHERE id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("confirm payment");

    let product = db::find_product_by_country_slug(&pool, "NG", "school-fees")
        .await
        .expect("product lookup")
        .expect("school fees product exists");

    assert!(
        db::set_order_dispatching(
            &pool,
            order_id,
            &product.provider,
            Some(&order_id.to_string()),
            1,
        )
        .await
        .expect("set dispatching")
    );

    let order = load_order(&pool, order_id).await;
    let request = runtime::purchase_request_for(
        Some(&secrets),
        &order,
        Some(&product),
        None,
        &order_id.to_string(),
    )
    .expect("purchase request");
    assert_eq!(request.context.billers_code, rrr);
    assert_eq!(request.context.phone.as_deref(), Some(rrr.as_str()));

    let client = DispatchClient::new(gateway.socket_path.to_string_lossy().into_owned());
    let response = client
        .pay_for_product(
            &product.provider,
            product.failover_provider.as_deref(),
            &request,
        )
        .await
        .expect("school fee purchase");
    assert_eq!(
        response.status,
        zutility_be::integrations::utility_provider::ProviderTxnStatus::Delivered
    );
    assert_eq!(response.provider_request_id, order_id.to_string());
    assert_eq!(response.token.as_deref(), Some(rrr.as_str()));

    let process_bodies = mock.process_bodies.lock().unwrap().clone();
    let sent = process_bodies.last().expect("process request");
    assert_eq!(sent.get("rrr").and_then(Value::as_str), Some(rrr.as_str()));
    let order_id_string = order_id.to_string();
    assert_eq!(
        sent.get("paymentIdentifier").and_then(Value::as_str),
        Some(order_id_string.as_str())
    );

    db::mark_provider_accepted(&pool, order_id)
        .await
        .expect("mark accepted");

    let requery = client
        .query_transaction("school_fees", &order_id.to_string())
        .await
        .expect("school fee requery");
    assert_eq!(
        requery.status,
        zutility_be::integrations::utility_provider::ProviderTxnStatus::Delivered
    );
    assert!(
        db::complete_order(
            &pool,
            Some(&secrets),
            order_id,
            requery.token.as_deref(),
            Some(&order_id.to_string()),
        )
        .await
        .expect("complete order")
    );

    let order = load_order(&pool, order_id).await;
    assert_eq!(order.status, "completed");
    assert_eq!(order.delivery_token, None);
    assert!(order.delivery_token_secret.is_some());
    assert_eq!(
        order.vtpass_request_id.as_deref(),
        Some(order_id.to_string().as_str()),
        "the provider reference must be the order id, not the RRR"
    );
    assert_eq!(
        order
            .open_delivery_token(Some(&secrets))
            .expect("open token")
            .as_deref(),
        Some(rrr.as_str())
    );

    let (status, body) = get_json(&app, &format!("/api/v1/orders/{order_id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body.get("service_ref").and_then(Value::as_str),
        Some(rrr.as_str())
    );
    assert_eq!(
        body.get("delivery_token").and_then(Value::as_str),
        Some(rrr.as_str())
    );

    let dump = row_json(&pool, order_id).await;
    assert!(
        !dump.contains(&rrr),
        "the completed row must not contain the RRR"
    );

    delete_order(&pool, order_id).await;
}

#[tokio::test]
async fn the_backfill_encrypts_legacy_rows_once_and_survives_restarts() {
    let Some(pool) = pool().await else {
        return;
    };
    let secrets = support::load_secrets();
    let token = "INL|B2YWEG58JFE716T4PN7855V3Q";

    let first_rrr = unique_rrr();
    let second_rrr = unique_rrr();
    let first =
        insert_legacy_school_fee_order(&pool, &first_rrr, Some(token), Some(PAYER_NAME)).await;
    let second = insert_legacy_school_fee_order(&pool, &second_rrr, None, None).await;

    let backfill = SecretsBackfill::new(1);
    assert_eq!(
        backfill
            .run_once(&pool, &secrets)
            .await
            .expect("first batch"),
        1
    );
    assert_eq!(
        backfill
            .run_once(&pool, &secrets)
            .await
            .expect("second batch"),
        1
    );
    assert_eq!(
        backfill
            .run_once(&pool, &secrets)
            .await
            .expect("third pass"),
        0,
        "an emptied backlog stays empty"
    );

    for (order_id, rrr) in [(first, &first_rrr), (second, &second_rrr)] {
        let order = load_order(&pool, order_id).await;
        assert_eq!(order.service_ref, None);
        assert!(order.service_ref_secret.is_some());
        assert_eq!(
            order.service_ref_hmac.as_deref(),
            Some(secrets.blind_index(rrr).as_slice())
        );
        assert_eq!(
            order
                .open_service_ref(Some(&secrets))
                .expect("open service ref")
                .as_deref(),
            Some(rrr.as_str())
        );
    }

    let converted = load_order(&pool, first).await;
    assert_eq!(converted.delivery_token, None);
    assert!(converted.delivery_token_secret.is_some());
    assert_eq!(
        converted
            .open_delivery_token(Some(&secrets))
            .expect("open token")
            .as_deref(),
        Some(token)
    );
    assert_eq!(converted.masked_customer_name, None);
    assert!(converted.masked_customer_name_secret.is_some());
    assert_eq!(
        converted
            .open_masked_customer_name(Some(&secrets))
            .expect("open name")
            .as_deref(),
        Some(PAYER_NAME)
    );
    assert!(
        converted.inputs.is_empty(),
        "plaintext inputs are cleared after conversion"
    );
    assert_eq!(
        converted
            .open_inputs(Some(&secrets))
            .expect("open inputs")
            .get("matric_no")
            .map(String::as_str),
        Some("ENG/21/0042")
    );

    let dump = row_json(&pool, first).await;
    assert!(
        !dump.contains(&first_rrr),
        "the backfilled row must not contain the RRR"
    );
    assert!(
        !dump.contains(token),
        "the backfilled row must not contain the token"
    );
    assert!(
        !dump.contains(PAYER_NAME),
        "the backfilled row must not contain the name"
    );

    let audit: String = sqlx::query_scalar(
        "SELECT detail::text FROM audit_log WHERE order_id = $1 AND event = 'dispatch_started'",
    )
    .bind(first)
    .fetch_one(&pool)
    .await
    .expect("audit row");
    assert!(
        !audit.contains(&first_rrr),
        "the audit trail must not contain the RRR after backfill"
    );

    delete_order(&pool, first).await;
    delete_order(&pool, second).await;
}

#[tokio::test]
async fn the_backfill_leaves_already_encrypted_rows_alone() {
    let Some(pool) = pool().await else {
        return;
    };
    let rrr = unique_rrr();
    let (app, _gateway, _mock) = school_fee_app(&pool).await;
    let secrets = support::load_secrets();

    let (status, body) = post_json(&app, "/api/v1/orders/create", create_payload(&rrr)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let order_id = order_id_from(&body).await;
    let before = load_order(&pool, order_id).await;

    let backfill = SecretsBackfill::new(200);
    assert_eq!(
        backfill.run_once(&pool, &secrets).await.expect("backfill"),
        0,
        "a row sealed at create needs no conversion"
    );

    let after = load_order(&pool, order_id).await;
    assert_eq!(after.service_ref_secret, before.service_ref_secret);

    delete_order(&pool, order_id).await;
}

#[tokio::test]
async fn retention_shreds_past_dispute_orders_and_keeps_the_row() {
    let Some(pool) = pool().await else {
        return;
    };
    let secrets = support::load_secrets();
    let token = "INL|B2YWEG58JFE716T4PN7855V3Q";

    let rrr = unique_rrr();
    let order_id = insert_legacy_school_fee_order(&pool, &rrr, Some(token), Some(PAYER_NAME)).await;
    sqlx::query(
        "UPDATE orders SET status = 'completed', completed_at = now() - interval '31 days' WHERE id = $1",
    )
    .bind(order_id)
    .execute(&pool)
    .await
    .expect("age the order");

    SecretsBackfill::new(200)
        .run_once(&pool, &secrets)
        .await
        .expect("backfill");

    let retention = SecretsRetention::new(30);
    assert_eq!(retention.run_once(&pool).await.expect("shred"), 1);
    assert_eq!(
        retention.run_once(&pool).await.expect("shred again"),
        0,
        "a shredded row is never rewritten"
    );

    let order = load_order(&pool, order_id).await;
    assert_eq!(order.status, "completed");
    assert_eq!(order.amount_ngn, SETTLEMENT_NGN);
    assert!(order.secrets_shredded_at.is_some());
    assert_eq!(order.service_ref_secret, None);
    assert_eq!(order.service_ref_hmac, None);
    assert_eq!(order.delivery_token_secret, None);
    assert_eq!(order.masked_customer_name_secret, None);
    assert_eq!(order.inputs_secret, None);
    assert_eq!(
        order.vtpass_request_id, None,
        "the retention must clear the provider reference"
    );
    assert_eq!(
        order.provider_transaction_id, None,
        "the retention must clear the provider transaction id"
    );
    assert_eq!(
        order
            .open_service_ref(Some(&secrets))
            .expect("open service ref"),
        None,
        "a shredded value is gone"
    );
    assert_eq!(
        order
            .open_delivery_token(Some(&secrets))
            .expect("open token"),
        None
    );

    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_one(&pool)
        .await
        .expect("count rows");
    assert_eq!(count, 1, "the order row survives the shred");

    delete_order(&pool, order_id).await;
}

#[tokio::test]
async fn retention_clears_provider_references_without_a_backfill() {
    let Some(pool) = pool().await else {
        return;
    };
    let rrr = unique_rrr();
    let order_id = insert_legacy_school_fee_order(&pool, &rrr, None, None).await;
    sqlx::query(
        "UPDATE orders SET status = 'completed', completed_at = now() - interval '31 days' WHERE id = $1",
    )
    .bind(order_id)
    .execute(&pool)
    .await
    .expect("age the order");

    let retention = SecretsRetention::new(30);
    assert_eq!(retention.run_once(&pool).await.expect("shred"), 1);

    let order = load_order(&pool, order_id).await;
    assert_eq!(order.vtpass_request_id, None);
    assert_eq!(order.provider_transaction_id, None);

    delete_order(&pool, order_id).await;
}

#[tokio::test]
async fn retention_leaves_recent_orders_alone() {
    let Some(pool) = pool().await else {
        return;
    };
    let rrr = unique_rrr();
    let order_id = insert_legacy_school_fee_order(&pool, &rrr, Some("token-1"), None).await;
    sqlx::query("UPDATE orders SET status = 'completed', completed_at = now() WHERE id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("complete the order");

    let retention = SecretsRetention::new(30);
    assert_eq!(retention.run_once(&pool).await.expect("shred"), 0);

    let order = load_order(&pool, order_id).await;
    assert!(order.secrets_shredded_at.is_none());
    assert_eq!(order.service_ref.as_deref(), Some(rrr.as_str()));

    delete_order(&pool, order_id).await;
}

#[tokio::test]
async fn a_wrong_key_cannot_read_a_sealed_order() {
    let Some(pool) = pool().await else {
        return;
    };
    let rrr = unique_rrr();
    let (app, _gateway, _mock) = school_fee_app(&pool).await;

    let (status, body) = post_json(&app, "/api/v1/orders/create", create_payload(&rrr)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let order_id = order_id_from(&body).await;

    let wrong_keys = Secrets::new([9u8; 32], [13u8; 32]).expect("fixed keys");
    let order = load_order(&pool, order_id).await;
    assert!(
        order.open_service_ref(Some(&wrong_keys)).is_err(),
        "a value sealed under the configured key cannot open under another key"
    );

    delete_order(&pool, order_id).await;
}

#[tokio::test]
async fn the_backfill_encrypts_every_product_and_gift_rows() {
    let Some(pool) = pool().await else {
        return;
    };
    let secrets = support::load_secrets();
    let Some(session) = support::session(&pool).await else {
        return;
    };

    let order_id = Uuid::new_v4();
    let address = format!("zu-legacy-{}", Uuid::new_v4().simple());
    let rate_id = insert_rate_snapshot(&pool).await;

    sqlx::query(
        "INSERT INTO deposit_addresses (address, address_type, network, used)
         VALUES ($1, 'shielded', 'testnet', false)",
    )
    .bind(&address)
    .execute(&pool)
    .await
    .expect("legacy deposit address");

    sqlx::query(
        "INSERT INTO orders (
            id, status, access_token_hash, utility_type, utility_slug, service_ref,
            amount_ngn, country_iso2, delivery_token, masked_customer_name, customer_name,
            inputs, deposit_address, address_type, zec_amount, zec_rate_id, required_confs,
            expires_at, metadata
         ) VALUES (
            $1, 'completed', 'legacy-hash', 'airtime', 'mtn', $2,
            200, 'NG', $3, $4, $5,
            $6::jsonb, $7, 'shielded', 1, $8, 2,
            now() + interval '20 minutes', '{}'
         )",
    )
    .bind(order_id)
    .bind("09066033744")
    .bind("TOKEN-1234")
    .bind("Ada O.")
    .bind("Ada Obi")
    .bind(json!({"plan": "mtn-200"}).to_string())
    .bind(&address)
    .bind(rate_id)
    .execute(&pool)
    .await
    .expect("legacy airtime order");

    let gift_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO gift_invites (
            id, code_hash, sender_user_id, utility_type, utility_slug, amount_ngn,
            claim_window_hours, fallback_service_ref, status, claimed_service_ref,
            claimed_customer_name, claimed_at
         ) VALUES (
            $1, $2, $3, 'airtime', 'mtn', 200,
            24, $4, 'claimed', $5,
            $6, now()
         )",
    )
    .bind(gift_id)
    .bind(format!("legacy-gift-{}", gift_id.simple()))
    .bind(session.user_id)
    .bind("08012345678")
    .bind("08087654321")
    .bind("Bola")
    .execute(&pool)
    .await
    .expect("legacy gift");

    let converted = SecretsBackfill::new(50)
        .run_once(&pool, &secrets)
        .await
        .expect("backfill");
    assert!(converted >= 2, "{converted} rows converted");

    let order = load_order(&pool, order_id).await;
    assert_eq!(order.service_ref, None);
    assert_eq!(order.delivery_token, None);
    assert_eq!(order.customer_name, None);
    assert_eq!(
        order
            .open_service_ref(Some(&secrets))
            .expect("open reference")
            .as_deref(),
        Some("09066033744")
    );
    assert_eq!(
        order
            .open_delivery_token(Some(&secrets))
            .expect("open token")
            .as_deref(),
        Some("TOKEN-1234")
    );
    assert_eq!(
        order
            .open_customer_name(Some(&secrets))
            .expect("open name")
            .as_deref(),
        Some("Ada Obi")
    );

    let gift = db::find_gift_by_id(&pool, gift_id)
        .await
        .expect("gift lookup")
        .expect("gift exists");
    assert_eq!(gift.fallback_service_ref, None);
    assert_eq!(gift.claimed_service_ref, None);
    assert_eq!(gift.claimed_customer_name, None);
    assert_eq!(
        gift.open_fallback_service_ref(Some(&secrets))
            .expect("open fallback")
            .as_deref(),
        Some("08012345678")
    );
    assert_eq!(
        gift.open_claimed_service_ref(Some(&secrets))
            .expect("open claimed")
            .as_deref(),
        Some("08087654321")
    );

    sqlx::query("DELETE FROM gift_invites WHERE id = $1")
        .bind(gift_id)
        .execute(&pool)
        .await
        .expect("clear gift");
    delete_order(&pool, order_id).await;
}

async fn insert_remedy_order(
    pool: &PgPool,
    status: &str,
    request_id: Option<&str>,
) -> (Uuid, String) {
    let order_id = Uuid::new_v4();
    let address = format!("zu-remedy-{}", Uuid::new_v4().simple());
    let rate_id = insert_rate_snapshot(pool).await;

    sqlx::query(
        "INSERT INTO deposit_addresses (address, address_type, network, used)
         VALUES ($1, 'shielded', 'testnet', true)",
    )
    .bind(&address)
    .execute(pool)
    .await
    .expect("remedy deposit address");

    sqlx::query(
        "INSERT INTO orders (
            id, status, access_token_hash, utility_type, utility_slug, service_ref,
            amount_ngn, country_iso2, deposit_address, address_type, zec_amount,
            zec_rate_id, required_confs, expires_at, metadata, vtpass_request_id
         ) VALUES (
            $1, $2, 'remedy-hash', 'airtime', 'mtn', '08012345678',
            200, 'NG', $3, 'shielded', 1, $4, 2,
            now() + interval '20 minutes', '{}', $5
         )",
    )
    .bind(order_id)
    .bind(status)
    .bind(&address)
    .bind(rate_id)
    .bind(request_id)
    .execute(pool)
    .await
    .expect("remedy order");

    (order_id, address)
}

async fn delete_remedy_order(pool: &PgPool, order_id: Uuid, address: &str) {
    sqlx::query("DELETE FROM dispatch_attempts WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .expect("clear attempts");
    sqlx::query("DELETE FROM order_remedies WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .expect("clear remedy");
    sqlx::query("DELETE FROM audit_log WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .expect("clear audit");
    sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .expect("clear order");
    sqlx::query("DELETE FROM deposit_addresses WHERE address = $1")
        .bind(address)
        .execute(pool)
        .await
        .expect("clear address");
}

#[tokio::test]
async fn a_failed_order_creates_one_manual_remedy() {
    let Some(pool) = pool().await else {
        return;
    };
    let (order_id, address) =
        insert_remedy_order(&pool, "utility_dispatching", Some("req-1")).await;

    assert!(db::fail_order(&pool, order_id).await.expect("fail"));
    assert!(!db::fail_order(&pool, order_id).await.expect("fail again"));

    let (status, reason): (String, String) =
        sqlx::query_as("SELECT status, reason_code FROM order_remedies WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&pool)
            .await
            .expect("remedy row");
    assert_eq!(status, "manual_review");
    assert_eq!(reason, "provider_unknown");

    delete_remedy_order(&pool, order_id, &address).await;
}

#[tokio::test]
async fn flagging_an_order_creates_one_manual_remedy() {
    let Some(pool) = pool().await else {
        return;
    };
    let (order_id, address) = insert_remedy_order(&pool, "payment_detected", None).await;

    assert!(
        db::update_order_status_cas(
            &pool,
            order_id,
            "payment_detected",
            "flagged_for_review",
            "underpaid_flagged",
            json!({}),
        )
        .await
        .expect("flag")
    );
    assert!(
        !db::update_order_status_cas(
            &pool,
            order_id,
            "payment_detected",
            "flagged_for_review",
            "underpaid_flagged",
            json!({}),
        )
        .await
        .expect("flag again")
    );

    let (count, reason): (i64, String) =
        sqlx::query_as("SELECT count(*), max(reason_code) FROM order_remedies WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&pool)
            .await
            .expect("remedy row");
    assert_eq!(count, 1);
    assert_eq!(reason, "order_flagged");

    delete_remedy_order(&pool, order_id, &address).await;
}

#[tokio::test]
async fn provider_reference_never_overwrites_the_request_id() {
    let Some(pool) = pool().await else {
        return;
    };
    let (order_id, address) =
        insert_remedy_order(&pool, "utility_dispatching", Some("req-1")).await;

    db::store_provider_reference(&pool, order_id, "INL|REFERENCE")
        .await
        .expect("store reference");
    let order = load_order(&pool, order_id).await;
    assert_eq!(order.vtpass_request_id.as_deref(), Some("req-1"));
    assert_eq!(
        order.provider_transaction_id.as_deref(),
        Some("INL|REFERENCE")
    );

    db::complete_order(&pool, None, order_id, None, Some("INL|WEBHOOK"))
        .await
        .expect("complete");
    let order = load_order(&pool, order_id).await;
    assert_eq!(order.vtpass_request_id.as_deref(), Some("req-1"));
    assert_eq!(
        order.provider_transaction_id.as_deref(),
        Some("INL|WEBHOOK")
    );

    delete_remedy_order(&pool, order_id, &address).await;
}

#[tokio::test]
async fn dispatching_records_the_attempt_before_the_call() {
    let Some(pool) = pool().await else {
        return;
    };
    let (order_id, address) = insert_remedy_order(&pool, "payment_confirmed", None).await;

    assert!(
        db::set_order_dispatching(&pool, order_id, "inlomax", Some("inl-abc-a1-12345678"), 1,)
            .await
            .expect("dispatching")
    );

    let (request_id, status): (String, String) =
        sqlx::query_as("SELECT request_id, status FROM dispatch_attempts WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&pool)
            .await
            .expect("attempt row");
    assert_eq!(request_id, "inl-abc-a1-12345678");
    assert_eq!(status, "in_flight");

    assert!(
        db::complete_order(&pool, None, order_id, None, Some("INL|REF"))
            .await
            .expect("complete")
    );

    let (status, resolved, reference): (String, bool, Option<String>) = sqlx::query_as(
        "SELECT status, resolved_at IS NOT NULL, provider_reference
         FROM dispatch_attempts WHERE order_id = $1",
    )
    .bind(order_id)
    .fetch_one(&pool)
    .await
    .expect("resolved attempt");
    assert_eq!(status, "accepted");
    assert!(resolved);
    assert_eq!(reference.as_deref(), Some("INL|REF"));

    delete_remedy_order(&pool, order_id, &address).await;
}

#[tokio::test]
async fn failure_detail_is_scrubbed_and_the_user_message_stays_neutral() {
    let Some(pool) = pool().await else {
        return;
    };
    let request_id = format!("req-{}", Uuid::new_v4().simple());
    let (order_id, address) =
        insert_remedy_order(&pool, "utility_dispatching", Some(&request_id)).await;

    db::record_failure(
        &pool,
        order_id,
        "provider_failed",
        zutility_be::domain::order::USER_FAILURE_MESSAGE,
        Some("topup 0801 234 5678 failed ref INL|ABC123DEF"),
    )
    .await
    .expect("record failure");

    let order = load_order(&pool, order_id).await;
    assert_eq!(
        order.failure_message.as_deref(),
        Some(zutility_be::domain::order::USER_FAILURE_MESSAGE)
    );
    assert_eq!(
        order.failure_detail.as_deref(),
        Some("topup [redacted] failed ref INL|[redacted]")
    );

    delete_remedy_order(&pool, order_id, &address).await;
}
