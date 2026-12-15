#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use tower::util::ServiceExt;
use uuid::Uuid;
use zutility_be::http;

mod support;

#[tokio::test]
async fn create_and_get_order_with_valid_token() {
    let Some(app) = support::authed_router().await else {
        return;
    };

    let create_req = Request::builder()
        .method("POST")
        .uri("/api/v1/orders/create")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"utility_type":"airtime","utility_slug":"mtn","service_ref":"08000000000","settlement":{"currency":"NGN","amount":"5000"},"zec_address_type":"shielded"}"#,
        ))
        .expect("build request");

    let create_res = app.clone().oneshot(create_req).await.expect("response");
    assert_eq!(create_res.status(), StatusCode::OK);

    let create_body = to_bytes(create_res.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let create_json: Value = serde_json::from_slice(&create_body).expect("json parse");

    let order_id = create_json
        .get("order_id")
        .and_then(Value::as_str)
        .expect("order id in response");
    let get_req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/orders/{order_id}"))
        .body(Body::empty())
        .expect("build get request");

    let get_res = app.oneshot(get_req).await.expect("get response");
    assert_eq!(get_res.status(), StatusCode::OK);

    let get_body = to_bytes(get_res.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let get_json: Value = serde_json::from_slice(&get_body).expect("json parse");

    assert_eq!(
        get_json.get("status").and_then(Value::as_str),
        Some("awaiting_payment")
    );
    assert_eq!(get_json.get("total_received"), Some(&Value::Null));
    assert_eq!(get_json.get("completed_at"), Some(&Value::Null));
    assert_eq!(get_json.get("delivery_token"), Some(&Value::Null));
    assert_eq!(
        get_json
            .get("settlement")
            .and_then(|settlement| settlement.get("currency"))
            .and_then(Value::as_str),
        Some("NGN")
    );
    assert_eq!(
        get_json
            .get("settlement")
            .and_then(|settlement| settlement.get("amount"))
            .and_then(Value::as_str),
        Some("5000.00")
    );
    assert_eq!(
        get_json.get("fulfilment_kind").and_then(Value::as_str),
        Some("payment")
    );
}

#[tokio::test]
async fn get_order_for_another_user_is_forbidden() {
    let Some(app) = support::authed_router().await else {
        return;
    };

    let create_req = Request::builder()
        .method("POST")
        .uri("/api/v1/orders/create")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"utility_type":"airtime","utility_slug":"mtn","service_ref":"08000000000","settlement":{"currency":"NGN","amount":"5000"},"zec_address_type":"shielded"}"#,
        ))
        .expect("build request");

    let create_res = app.clone().oneshot(create_req).await.expect("response");
    let create_body = to_bytes(create_res.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let create_json: Value = serde_json::from_slice(&create_body).expect("json parse");
    let order_id = create_json
        .get("order_id")
        .and_then(Value::as_str)
        .expect("order id in response");

    let get_req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/orders/{order_id}"))
        .body(Body::empty())
        .expect("build request");

    let Some(other) = support::authed_router().await else {
        return;
    };
    let get_res = other.oneshot(get_req).await.expect("response");
    assert_eq!(get_res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn cancel_order_changes_status() {
    let Some(app) = support::authed_router().await else {
        return;
    };

    let create_req = Request::builder()
        .method("POST")
        .uri("/api/v1/orders/create")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"utility_type":"airtime","utility_slug":"airtel","service_ref":"08011111111","settlement":{"currency":"NGN","amount":"7000"},"zec_address_type":"shielded"}"#,
        ))
        .expect("build request");

    let create_res = app.clone().oneshot(create_req).await.expect("response");
    let create_body = to_bytes(create_res.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let create_json: Value = serde_json::from_slice(&create_body).expect("json parse");

    let order_id = create_json
        .get("order_id")
        .and_then(Value::as_str)
        .expect("order id in response");
    let cancel_req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/orders/{order_id}/cancel"))
        .body(Body::empty())
        .expect("build request");

    let cancel_res = app.clone().oneshot(cancel_req).await.expect("response");
    assert_eq!(cancel_res.status(), StatusCode::OK);

    let get_req = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/orders/{order_id}"))
        .body(Body::empty())
        .expect("build request");

    let get_res = app.oneshot(get_req).await.expect("response");
    let get_body = to_bytes(get_res.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let get_json: Value = serde_json::from_slice(&get_body).expect("json parse");
    assert_eq!(
        get_json.get("status").and_then(Value::as_str),
        Some("cancelled")
    );
}

#[tokio::test]
async fn create_order_response_matches_frontend_contract_shape() {
    let Some(app) = support::authed_router().await else {
        return;
    };

    let create_req = Request::builder()
        .method("POST")
        .uri("/api/v1/orders/create")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"utility_type":"airtime","utility_slug":"mtn","service_ref":"08011110000","settlement":{"currency":"NGN","amount":"5000"},"zec_address_type":"shielded"}"#,
        ))
        .expect("build request");

    let create_res = app.oneshot(create_req).await.expect("response");
    assert_eq!(create_res.status(), StatusCode::OK);

    let create_body = to_bytes(create_res.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let create_json: Value = serde_json::from_slice(&create_body).expect("json parse");

    assert!(
        create_json
            .get("order_id")
            .and_then(Value::as_str)
            .is_some()
    );
    assert!(create_json.get("order_access_token").is_none());
    assert!(
        create_json
            .get("deposit_address")
            .and_then(Value::as_str)
            .is_some()
    );
    assert!(
        create_json
            .get("zec_amount")
            .and_then(Value::as_str)
            .is_some()
    );
    assert!(
        create_json
            .get("expires_at")
            .and_then(Value::as_str)
            .is_some()
    );
    let qr_data = create_json
        .get("qr_data")
        .and_then(Value::as_str)
        .expect("qr_data");
    assert!(qr_data.starts_with("zcash:"));
    assert!(qr_data.contains("?amount="));
    assert!(
        create_json
            .get("required_confirmations")
            .and_then(Value::as_u64)
            .is_some()
    );
}

#[tokio::test]
async fn validate_requires_authentication() {
    let app = http::router();

    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/utilities/mtn/validate")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"reference":"08000000000"}"#))
        .expect("build request");

    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn validate_fails_closed_when_the_provider_errors() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let Some(session) = support::session(&pool).await else {
        return;
    };

    let mut config = support::app_config(None, 1440);
    config.rate_source_timeout_ms = 100;
    let app = support::authed_app_with_config(pool, &config, &session);

    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/utilities/mtn/validate")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"reference":"08000000000"}"#))
        .expect("build request");

    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn rates_and_validate_endpoints_respond() {
    let app = http::router();

    let rates_req = Request::builder()
        .method("GET")
        .uri("/api/v1/rates/current")
        .body(Body::empty())
        .expect("build request");
    let rates_res = app.clone().oneshot(rates_req).await.expect("response");
    assert_eq!(rates_res.status(), StatusCode::OK);

    let Some(validate_app) = support::authed_router_without_provider().await else {
        return;
    };

    let validate_req = Request::builder()
        .method("POST")
        .uri("/api/v1/utilities/mtn/validate")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"reference":"08000000000"}"#))
        .expect("build request");
    let validate_res = validate_app.oneshot(validate_req).await.expect("response");
    assert_eq!(validate_res.status(), StatusCode::OK);
}

#[tokio::test]
async fn service_ref_velocity_limit_returns_too_many_requests() {
    let Some(app) = support::authed_router().await else {
        return;
    };

    for _ in 0..8 {
        let create_req = Request::builder()
            .method("POST")
            .uri("/api/v1/orders/create")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"utility_type":"airtime","utility_slug":"mtn","service_ref":"08099999999","settlement":{"currency":"NGN","amount":"5000"},"zec_address_type":"shielded"}"#,
            ))
            .expect("build request");
        let create_res = app.clone().oneshot(create_req).await.expect("response");
        assert_eq!(create_res.status(), StatusCode::OK);
    }

    let blocked_req = Request::builder()
        .method("POST")
        .uri("/api/v1/orders/create")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"utility_type":"airtime","utility_slug":"mtn","service_ref":"08099999999","settlement":{"currency":"NGN","amount":"5000"},"zec_address_type":"shielded"}"#,
        ))
        .expect("build request");
    let blocked_res = app.oneshot(blocked_req).await.expect("response");
    assert_eq!(blocked_res.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn ops_endpoints_respond() {
    let app = http::router();

    let live = Request::builder()
        .method("GET")
        .uri("/ops/health/live")
        .body(Body::empty())
        .expect("build request");
    let live_res = app.clone().oneshot(live).await.expect("response");
    assert_eq!(live_res.status(), StatusCode::OK);

    let ready = Request::builder()
        .method("GET")
        .uri("/ops/health/ready")
        .body(Body::empty())
        .expect("build request");
    let ready_res = app.clone().oneshot(ready).await.expect("response");
    assert_eq!(ready_res.status(), StatusCode::OK);

    let metrics = Request::builder()
        .method("GET")
        .uri("/ops/metrics")
        .body(Body::empty())
        .expect("build request");
    let metrics_res = app.clone().oneshot(metrics).await.expect("response");
    assert_eq!(metrics_res.status(), StatusCode::UNAUTHORIZED);

    let metrics = Request::builder()
        .method("GET")
        .uri("/ops/metrics")
        .header("x-admin-secret", "dev_admin_secret")
        .body(Body::empty())
        .expect("build request");
    let metrics_res = app.clone().oneshot(metrics).await.expect("response");
    assert_eq!(metrics_res.status(), StatusCode::OK);

    let alerts = Request::builder()
        .method("GET")
        .uri("/ops/alerts")
        .body(Body::empty())
        .expect("build request");
    let alerts_res = app.clone().oneshot(alerts).await.expect("response");
    assert_eq!(alerts_res.status(), StatusCode::UNAUTHORIZED);

    let alerts = Request::builder()
        .method("GET")
        .uri("/ops/alerts")
        .header("x-admin-secret", "dev_admin_secret")
        .body(Body::empty())
        .expect("build request");
    let alerts_res = app.oneshot(alerts).await.expect("response");
    assert_eq!(alerts_res.status(), StatusCode::OK);
}

async fn post_json(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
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

fn unique_phone() -> String {
    format!("080{:08}", Uuid::new_v4().as_u128() % 100_000_000)
}

fn airtime_body(phone: &str, key: &str) -> Value {
    json!({
        "utility_type": "airtime",
        "utility_slug": "mtn",
        "service_ref": phone,
        "settlement": {"currency": "NGN", "amount": "5000"},
        "zec_address_type": "shielded",
        "idempotency_key": key,
    })
}

fn gift_body(key: &str) -> Value {
    json!({
        "utility_type": "airtime",
        "utility_slug": "mtn",
        "amount_ngn": 1000,
        "zec_address_type": "shielded",
        "claim_window_hours": 24,
        "idempotency_key": key,
    })
}

#[tokio::test]
async fn create_order_idempotency_key_returns_the_same_order() {
    let Some(app) = support::authed_router().await else {
        return;
    };

    let phone = unique_phone();
    let other_phone = unique_phone();
    let key = Uuid::new_v4().to_string();
    let other_key = Uuid::new_v4().to_string();

    let (status, first) =
        post_json(&app, "/api/v1/orders/create", airtime_body(&phone, &key)).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let first_id = first
        .get("order_id")
        .and_then(Value::as_str)
        .expect("first order id")
        .to_owned();

    let (status, replay) =
        post_json(&app, "/api/v1/orders/create", airtime_body(&phone, &key)).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(
        replay.get("order_id").and_then(Value::as_str),
        Some(first_id.as_str())
    );
    assert_eq!(replay.get("deposit_address"), first.get("deposit_address"));

    let (status, other) = post_json(
        &app,
        "/api/v1/orders/create",
        airtime_body(&other_phone, &other_key),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_ne!(
        other.get("order_id").and_then(Value::as_str),
        Some(first_id.as_str())
    );

    let (status, mismatch) = post_json(
        &app,
        "/api/v1/orders/create",
        airtime_body(&other_phone, &key),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{mismatch}");

    let (status, invalid) = post_json(
        &app,
        "/api/v1/orders/create",
        airtime_body(&phone, "bad key!"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
}

#[tokio::test]
async fn concurrent_order_create_with_the_same_key_returns_one_order() {
    let Some(app) = support::authed_router().await else {
        return;
    };

    let phone = unique_phone();
    let key = Uuid::new_v4().to_string();
    let body = airtime_body(&phone, &key);
    let left = app.clone();
    let right = app.clone();
    let ((left_status, left_body), (right_status, right_body)) = tokio::join!(
        post_json(&left, "/api/v1/orders/create", body.clone()),
        post_json(&right, "/api/v1/orders/create", body),
    );

    assert_eq!(left_status, StatusCode::OK, "{left_body}");
    assert_eq!(right_status, StatusCode::OK, "{right_body}");
    assert_eq!(
        left_body.get("order_id").and_then(Value::as_str),
        right_body.get("order_id").and_then(Value::as_str)
    );
}

#[tokio::test]
async fn create_gift_idempotency_key_returns_the_same_gift() {
    let Some(app) = support::authed_router().await else {
        return;
    };

    let key = Uuid::new_v4().to_string();
    let (status, first) = post_json(&app, "/api/v1/gifts", gift_body(&key)).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let gift_id = first
        .get("gift_id")
        .and_then(Value::as_str)
        .expect("gift id");
    let gift_code = first
        .get("gift_code")
        .and_then(Value::as_str)
        .expect("gift code");
    let order_id = first
        .pointer("/order/order_id")
        .and_then(Value::as_str)
        .expect("order id");

    let (status, replay) = post_json(&app, "/api/v1/gifts", gift_body(&key)).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay.get("gift_id").and_then(Value::as_str), Some(gift_id));
    assert_eq!(
        replay.get("gift_code").and_then(Value::as_str),
        Some(gift_code)
    );
    assert_eq!(
        replay.pointer("/order/order_id").and_then(Value::as_str),
        Some(order_id)
    );

    let mut changed = gift_body(&key);
    changed["amount_ngn"] = json!(2000);
    let (status, mismatch) = post_json(&app, "/api/v1/gifts", changed).await;
    assert_eq!(status, StatusCode::CONFLICT, "{mismatch}");

    let mut invalid = gift_body("bad key!");
    invalid["amount_ngn"] = json!(1500);
    let (status, invalid) = post_json(&app, "/api/v1/gifts", invalid).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
}
