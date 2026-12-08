#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    http::{HeaderMap, HeaderValue},
    routing::{get, post},
};
use hmac::{Hmac, Mac};
use rust_decimal::Decimal;
use secrecy::SecretString;
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::net::TcpListener;
use uuid::Uuid;

use zutility_be::{
    dispatch::{client::DispatchClient, server},
    domain::money::Money,
    integrations::{
        provider_dispatcher::{ProviderDispatcher, WebhookVerifier},
        utility_provider::{
            ProviderContext, ProviderErrorKind, ProviderTxnStatus, UtilityPurchaseRequest,
            ValidateRefRequest,
        },
        vtpass::VtpassClient,
    },
    observability::MetricsRegistry,
};

type Calls = Arc<Mutex<Vec<String>>>;

async fn mock_vtpass() -> (String, Calls) {
    async fn validate(calls: axum::extract::State<Calls>) -> Json<Value> {
        calls.0.lock().unwrap().push(String::from("validate"));
        Json(json!({
            "code": "000",
            "response_description": "TRANSACTION SUCCESSFUL",
            "content": {"Customer_Name": "Ada Lovelace"}
        }))
    }

    async fn purchase(calls: axum::extract::State<Calls>) -> Json<Value> {
        calls.0.lock().unwrap().push(String::from("purchase"));
        Json(json!({
            "code": "000",
            "response_description": "TRANSACTION SUCCESSFUL",
            "request_id": "req-1",
            "content": {"transactionId": "vp-tx"},
            "token": "vp-token"
        }))
    }

    async fn requery(calls: axum::extract::State<Calls>) -> Json<Value> {
        calls.0.lock().unwrap().push(String::from("requery"));
        Json(json!({
            "code": "000",
            "response_description": "TRANSACTION SUCCESSFUL",
            "request_id": "req-1",
            "content": {"transactionId": "vp-tx"},
            "token": "vp-token"
        }))
    }

    async fn variations(calls: axum::extract::State<Calls>) -> Json<Value> {
        calls.0.lock().unwrap().push(String::from("variations"));
        Json(json!({
            "content": {
                "variations": [
                    {"variation_code": "mtn-100", "name": "100MB", "variation_amount": 100}
                ]
            }
        }))
    }

    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/merchant-verify", post(validate))
        .route("/pay", post(purchase))
        .route("/requery", get(requery))
        .route("/service-variations", get(variations))
        .with_state(calls.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (format!("http://{address}"), calls)
}

fn vtpass(base_url: String) -> VtpassClient {
    VtpassClient::new(
        base_url,
        SecretString::from(String::from("key")),
        SecretString::from(String::from("secret")),
        SecretString::from(String::from("hmac")),
        Duration::from_secs(5),
    )
    .unwrap()
}

fn purchase_request() -> UtilityPurchaseRequest {
    UtilityPurchaseRequest {
        order_id: Uuid::new_v4(),
        request_id: String::from("vp-request"),
        context: ProviderContext {
            utility_type: String::from("airtime"),
            service_id: String::from("mtn"),
            billers_code: String::from("08030000000"),
            variation_code: None,
            meter_type: None,
            phone: Some(String::from("08030000000")),
        },
        cost_ngn: Money::from_ngn_whole(100).unwrap(),
        settlement: Money::from_ngn_whole(100).unwrap(),
        product_id: String::from("mtn-100"),
        external_id: String::from("external-1"),
        inputs: BTreeMap::new(),
        metadata: json!({}),
        zec_amount: Decimal::ONE,
    }
}

async fn start_gateway(
    base_url: String,
) -> (
    DispatchClient,
    std::path::PathBuf,
    tokio::task::JoinHandle<()>,
) {
    let dispatcher = ProviderDispatcher::new(vtpass(base_url), None, None, None, None)
        .with_metrics(Arc::new(MetricsRegistry::new()));
    let socket_path = std::env::temp_dir().join(format!("zu-dispatch-{}.sock", Uuid::new_v4()));
    let listener = server::bind(&socket_path).await.unwrap();
    let handle = tokio::spawn(server::serve(listener, dispatcher));
    let client = DispatchClient::new(socket_path.clone()).with_timeout(Duration::from_secs(5));
    (client, socket_path, handle)
}

#[tokio::test]
async fn gateway_round_trips_validate_purchase_requery_and_variations() {
    let (base_url, calls) = mock_vtpass().await;
    let (client, socket_path, handle) = start_gateway(base_url).await;

    client.health().await.expect("gateway health");

    let validation = client
        .validate_reference(
            "airtime",
            &ValidateRefRequest {
                service_id: String::from("mtn"),
                billers_code: String::from("08030000000"),
                meter_type: None,
            },
        )
        .await
        .expect("validate through the gateway");
    assert!(validation.is_valid);
    assert_eq!(
        validation.customer_name, None,
        "identifier-only products skip the provider call"
    );

    let meter = client
        .validate_reference(
            "electricity",
            &ValidateRefRequest {
                service_id: String::from("ikeja-electric"),
                billers_code: String::from("04123456789"),
                meter_type: Some(String::from("prepaid")),
            },
        )
        .await
        .expect("meter validation through the gateway");
    assert!(meter.is_valid);
    assert_eq!(meter.customer_name.as_deref(), Some("Ada Lovelace"));

    let variations = client
        .service_variations("airtime", "mtn")
        .await
        .expect("variations through the gateway");
    assert_eq!(variations.len(), 1);
    assert_eq!(variations[0].variation_code, "mtn-100");

    let purchase = client
        .pay("airtime", &purchase_request())
        .await
        .expect("purchase through the gateway");
    assert_eq!(purchase.status, ProviderTxnStatus::Delivered);
    assert_eq!(purchase.provider_reference, "vp-tx");

    let requery = client
        .requery("airtime", "req-1")
        .await
        .expect("requery through the gateway");
    assert_eq!(requery.status, ProviderTxnStatus::Delivered);
    assert_eq!(requery.provider_request_id, "req-1");

    let calls = calls.lock().unwrap().clone();
    assert!(calls.iter().any(|call| call == "validate"));
    assert!(calls.iter().any(|call| call == "variations"));
    assert!(calls.iter().any(|call| call == "purchase"));
    assert!(calls.iter().any(|call| call == "requery"));

    handle.abort();
    let _ = tokio::fs::remove_file(socket_path).await;
}

#[tokio::test]
async fn gateway_unavailable_returns_a_transient_provider_error() {
    let socket_path = std::env::temp_dir().join(format!("zu-missing-{}.sock", Uuid::new_v4()));
    let client = DispatchClient::new(socket_path).with_timeout(Duration::from_secs(2));

    let health = client.health().await.expect_err("gateway is not running");
    assert_eq!(health.kind, ProviderErrorKind::Transient);

    let validation = client
        .validate_reference(
            "school_fees",
            &ValidateRefRequest {
                service_id: String::from("school-fees"),
                billers_code: String::from("123456789012"),
                meter_type: None,
            },
        )
        .await
        .expect_err("gateway is not running");
    assert_eq!(validation.kind, ProviderErrorKind::Transient);
    assert!(validation.message.contains("unavailable"));
}

#[tokio::test]
async fn webhook_verification_works_without_a_running_gateway() {
    let verifier = WebhookVerifier::new(vtpass(String::from("http://127.0.0.1:1")), None, None);

    let order_id = Uuid::new_v4();
    let body = serde_json::to_vec(&json!({
        "request_id": order_id.to_string(),
        "code": "000",
        "token": "delivery-token"
    }))
    .unwrap();

    let mut mac = Hmac::<Sha256>::new_from_slice(b"hmac").unwrap();
    mac.update(&body);
    let signature = hex::encode(mac.finalize().into_bytes());

    let mut headers = HeaderMap::new();
    headers.insert(
        "x-vtpass-signature",
        HeaderValue::from_str(&signature).unwrap(),
    );

    assert!(verifier.verify_webhook("airtime", &headers, &body));

    let event = verifier
        .parse_webhook_event("airtime", &body)
        .expect("webhook event parses locally");
    assert_eq!(event.provider_request_id, order_id.to_string());
    assert_eq!(event.status, ProviderTxnStatus::Delivered);
    assert_eq!(event.token.as_deref(), Some("delivery-token"));
}

#[test]
fn gateway_sources_do_not_depend_on_a_database() {
    for source in [
        include_str!("../src/bin/dispatch.rs"),
        include_str!("../src/dispatch/server.rs"),
        include_str!("../src/dispatch/protocol.rs"),
    ] {
        assert!(!source.contains("PgPool"));
        assert!(!source.contains("sqlx"));
    }
}
