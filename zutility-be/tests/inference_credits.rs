#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use rust_decimal::Decimal;
use secrecy::SecretString;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;
use zutility_be::{db, domain::inference::InferenceKeyHasher};

mod support;

const PRODUCT_ID: &str = "d4d25310-9734-56bc-9f33-d166ce20bc0e";

#[derive(Clone, Default)]
struct MockOpenRouter {
    calls: Arc<Mutex<Vec<Value>>>,
    auth_headers: Arc<Mutex<Vec<String>>>,
}

async fn chat_handler(
    State(state): State<MockOpenRouter>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    state.calls.lock().unwrap().push(body);
    state.auth_headers.lock().unwrap().push(
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned(),
    );
    Json(json!({
        "id": "gen-test-1",
        "model": "test/upstream",
        "choices": [{
            "message": {"role": "assistant", "content": "hello from mock"},
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 50,
            "total_tokens": 150,
            "prompt_tokens_details": {"cached_tokens": 0},
            "cost": 0.00009
        }
    }))
}

async fn spawn_openrouter() -> (MockOpenRouter, String) {
    let state = MockOpenRouter::default();
    let app = Router::new()
        .route("/api/v1/chat/completions", post(chat_handler))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind openrouter mock");
    let address = listener.local_addr().expect("mock address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (state, format!("http://{address}/api/v1"))
}

async fn enable_ai_product(pool: &PgPool) {
    sqlx::query("UPDATE countries SET enabled = true WHERE iso2 = 'GX'")
        .execute(pool)
        .await
        .expect("enable global country");
    sqlx::query("UPDATE provider_products SET enabled = true WHERE id = $1")
        .bind(Uuid::parse_str(PRODUCT_ID).unwrap())
        .execute(pool)
        .await
        .expect("enable ai product");
}

async fn disable_ai_product(pool: &PgPool) {
    sqlx::query("UPDATE provider_products SET enabled = false WHERE id = $1")
        .bind(Uuid::parse_str(PRODUCT_ID).unwrap())
        .execute(pool)
        .await
        .expect("disable ai product");
}

async fn cleanup_user(pool: &PgPool, user_id: Uuid) {
    sqlx::query("DELETE FROM inference_credit_ledger WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await
        .expect("cleanup ledger");
    sqlx::query("DELETE FROM inference_requests WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await
        .expect("cleanup requests");
    sqlx::query("DELETE FROM inference_credit_grants WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await
        .expect("cleanup grants");
    sqlx::query("DELETE FROM inference_api_keys WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await
        .expect("cleanup keys");
    sqlx::query("DELETE FROM orders WHERE user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await
        .expect("cleanup orders");
}

async fn insert_model(pool: &PgPool, slug: &str) {
    let upstream_model = format!("test/{slug}");
    sqlx::query(
        "INSERT INTO inference_models (
            slug, upstream_model, display_name, input_micro_usd_per_mtok,
            output_micro_usd_per_mtok, context_window, max_output_tokens, enabled
         ) VALUES ($1, $2, 'Test Model', 300000, 1200000, 128000, 4096, true)",
    )
    .bind(slug)
    .bind(upstream_model)
    .execute(pool)
    .await
    .expect("insert model");
}

#[tokio::test]
async fn catalogue_lists_ai_credits_when_enabled() {
    let Some(pool) = support::pool().await else {
        return;
    };
    enable_ai_product(&pool).await;

    let app = support::authed_router().await.expect("app");
    let response = app
        .oneshot(
            axum::http::Request::builder()
                .uri("/api/v1/catalogue?country=GX")
                .body(axum::body::Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&body).expect("json");
    let product = body["countries"][0]["categories"]
        .as_array()
        .expect("categories")
        .iter()
        .find(|category| category["category"] == "ai")
        .and_then(|category| category["products"].as_array())
        .and_then(|products| products.first())
        .expect("ai product");
    assert_eq!(product["slug"], "ai-credits");
    assert_eq!(product["currency"], "USD");
    assert_eq!(product["requires_service_ref"], false);
    assert_eq!(
        product["variations"].as_array().expect("variations").len(),
        3
    );

    disable_ai_product(&pool).await;
}

#[tokio::test]
async fn ai_credit_order_grants_credits_and_proxies_inference() {
    let Some(pool) = support::pool().await else {
        return;
    };
    enable_ai_product(&pool).await;
    let session = support::session(&pool).await.expect("session");
    sqlx::query("UPDATE users SET email_verified = true WHERE id = $1")
        .bind(session.user_id)
        .execute(&pool)
        .await
        .expect("verify user");
    let model_slug = format!("test-model-{}", Uuid::new_v4().simple());
    insert_model(&pool, &model_slug).await;
    db::inference::refresh_inference_rates(&pool, Decimal::from(1500))
        .await
        .expect("refresh inference rates");
    let (mock, base_url) = spawn_openrouter().await;

    let mut config = support::app_config(None, 1440);
    config.openrouter_api_key = Some(SecretString::from(String::from("sk-or-test")));
    config.openrouter_base_url = Some(base_url);
    config.openrouter_timeout_seconds = 5;
    let gateway = support::start_gateway(&config).await;
    config.dispatch_socket = gateway.socket_path.to_string_lossy().into_owned();
    let app = support::authed_app_with_config(pool.clone(), &config, &session);

    let create_payload = json!({
        "utility_type": "ai_credit",
        "utility_slug": "ai-credits",
        "service_ref": "",
        "country_iso2": "GX",
        "product_id": PRODUCT_ID,
        "variation_code": "usd-5",
        "settlement": {"currency": "USD", "amount": "5"},
        "zec_address_type": "shielded"
    });
    let (status, body) = post_json(&app, "/api/v1/orders/create", create_payload).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["utility_slug"], "ai-credits");
    let order_id = body["order_id"].as_str().unwrap().parse::<Uuid>().unwrap();
    let order_amount: i64 = sqlx::query_scalar("SELECT amount_ngn FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_one(&pool)
        .await
        .expect("order amount");
    assert_eq!(order_amount, 10_500);

    sqlx::query("UPDATE orders SET status = 'payment_confirmed' WHERE id = $1")
        .bind(order_id)
        .execute(&pool)
        .await
        .expect("mark paid");
    let credits = db::inference::complete_inference_credit_order(&pool, order_id)
        .await
        .expect("complete credit order");
    assert_eq!(credits, Some(5_000_000));
    assert_eq!(
        db::inference::complete_inference_credit_order(&pool, order_id)
            .await
            .expect("idempotent completion"),
        None
    );

    let grant_id: Uuid =
        sqlx::query_scalar("SELECT id FROM inference_credit_grants WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&pool)
            .await
            .expect("grant");
    let remaining: i64 =
        sqlx::query_scalar("SELECT remaining_micros FROM inference_credit_grants WHERE id = $1")
            .bind(grant_id)
            .fetch_one(&pool)
            .await
            .expect("remaining");
    assert_eq!(remaining, 5_000_000);

    let (status, account) = get_json(&app, "/api/v1/inference/account").await;
    assert_eq!(status, StatusCode::OK, "{account}");
    assert_eq!(account["available_micros"], 5_000_000);
    assert_eq!(account["available_usd"], "5.000000");

    let (status, key_response) =
        post_json(&app, "/api/v1/inference/keys", json!({"label": "laptop"})).await;
    assert_eq!(status, StatusCode::OK, "{key_response}");
    let raw_key = key_response["key"].as_str().unwrap().to_owned();
    let key_id = key_response["id"].as_str().unwrap().to_owned();
    assert!(raw_key.starts_with("zu_live_"));
    let hasher = InferenceKeyHasher::new(
        config
            .inference_key_pepper
            .clone()
            .expect("pepper configured"),
    );
    let stored_hash: Vec<u8> =
        sqlx::query_scalar("SELECT key_hash FROM inference_api_keys WHERE id = $1")
            .bind(Uuid::parse_str(&key_id).unwrap())
            .fetch_one(&pool)
            .await
            .expect("stored key hash");
    assert!(hasher.verify(&raw_key, &stored_hash));
    assert_ne!(stored_hash.as_slice(), raw_key.as_bytes());

    let chat_response = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/inference/v1/chat/completions")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {raw_key}"))
                .body(axum::body::Body::from(
                    json!({
                        "model": model_slug,
                        "messages": [{"role": "user", "content": "hello"}],
                        "max_tokens": 100
                    })
                    .to_string(),
                ))
                .expect("chat request"),
        )
        .await
        .expect("chat response");
    assert_eq!(chat_response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(chat_response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let chat: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(chat["choices"][0]["message"]["content"], "hello from mock");
    assert_eq!(chat["usage"]["prompt_tokens"], 100);
    assert_eq!(chat["usage"]["completion_tokens"], 50);
    assert_eq!(chat["zutility"]["charged_micros"], 90);
    assert_eq!(chat["zutility"]["remaining_micros"], 4_999_910);
    assert_eq!(chat["zutility"]["model_slug"], model_slug);

    {
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["model"], format!("test/{model_slug}"));
        assert_eq!(calls[0]["max_tokens"], 100);
        assert_eq!(calls[0]["usage"]["include"], true);
        assert_eq!(calls[0]["messages"][0]["content"], "hello");
    }
    {
        let auth_headers = mock.auth_headers.lock().unwrap();
        assert_eq!(
            auth_headers.first().map(String::as_str),
            Some("Bearer sk-or-test")
        );
    }

    let remaining: i64 =
        sqlx::query_scalar("SELECT remaining_micros FROM inference_credit_grants WHERE id = $1")
            .bind(grant_id)
            .fetch_one(&pool)
            .await
            .expect("remaining");
    let reserved: i64 =
        sqlx::query_scalar("SELECT reserved_micros FROM inference_credit_grants WHERE id = $1")
            .bind(grant_id)
            .fetch_one(&pool)
            .await
            .expect("reserved");
    assert_eq!(remaining, 4_999_910);
    assert_eq!(reserved, 0);

    sqlx::query(
        "UPDATE inference_credit_grants SET expires_at = now() - interval '1 day' WHERE id = $1",
    )
    .bind(grant_id)
    .execute(&pool)
    .await
    .expect("expire fixture grant");
    assert!(
        db::inference::expire_inference_grants(&pool)
            .await
            .expect("expire grants")
            >= 1
    );
    let (status, remaining_after_expiry): (String, i64) = sqlx::query_as(
        "SELECT status, remaining_micros FROM inference_credit_grants WHERE id = $1",
    )
    .bind(grant_id)
    .fetch_one(&pool)
    .await
    .expect("expired grant");
    assert_eq!(status, "expired");
    assert_eq!(remaining_after_expiry, 0);
    let expired_ledger_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM inference_credit_ledger WHERE grant_id = $1 AND kind = 'expire'",
    )
    .bind(grant_id)
    .fetch_one(&pool)
    .await
    .expect("expire ledger");
    assert_eq!(expired_ledger_rows, 1);

    let exhausted = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/inference/v1/chat/completions")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {raw_key}"))
                .body(axum::body::Body::from(
                    json!({
                        "model": model_slug,
                        "messages": [{"role": "user", "content": "again"}],
                        "max_tokens": 10
                    })
                    .to_string(),
                ))
                .expect("chat request"),
        )
        .await
        .expect("chat response");
    assert_eq!(exhausted.status(), StatusCode::PAYMENT_REQUIRED);
    assert_eq!(mock.calls.lock().unwrap().len(), 1);

    let revoke = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/inference/keys/{key_id}"))
                .body(axum::body::Body::empty())
                .expect("revoke request"),
        )
        .await
        .expect("revoke response");
    assert_eq!(revoke.status(), StatusCode::OK);

    let revoked = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/inference/v1/chat/completions")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {raw_key}"))
                .body(axum::body::Body::from(
                    json!({
                        "model": model_slug,
                        "messages": [{"role": "user", "content": "hi"}],
                        "max_tokens": 10
                    })
                    .to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);

    cleanup_user(&pool, session.user_id).await;
    sqlx::query("DELETE FROM inference_models WHERE slug = $1")
        .bind(&model_slug)
        .execute(&pool)
        .await
        .expect("cleanup model");
    disable_ai_product(&pool).await;
}

async fn post_json(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .expect("build request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn get_json(app: &Router, uri: &str) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .uri(uri)
        .body(axum::body::Body::empty())
        .expect("build request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
