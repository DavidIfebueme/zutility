#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{collections::BTreeMap, os::unix::fs::PermissionsExt, path::Path};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    routing::post,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::util::ServiceExt;
use uuid::Uuid;

use zutility_be::dispatch::sealed::{
    AadFields, ENC_BYTES, SealedPlaintext, attestation_public_key, derive_public_key, seal,
};

mod support;

async fn mock_vtpass() -> String {
    async fn validate() -> Json<Value> {
        Json(json!({
            "code": "000",
            "response_description": "TRANSACTION SUCCESSFUL",
            "content": {"Customer_Name": "Ada Lovelace"}
        }))
    }

    async fn purchase() -> Json<Value> {
        Json(json!({
            "code": "000",
            "response_description": "TRANSACTION SUCCESSFUL",
            "request_id": "req-1",
            "content": {"transactionId": "vp-tx"},
            "token": "vp-token"
        }))
    }

    let app = Router::new()
        .route("/merchant-verify", post(validate))
        .route("/pay", post(purchase));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let address = listener.local_addr().expect("mock address");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve mock");
    });

    format!("http://{address}")
}

fn write_key(dir: &Path, name: &str, bytes: &[u8], private: bool) -> String {
    let path = dir.join(name);
    std::fs::write(&path, BASE64.encode(bytes)).expect("write key");
    let mut permissions = std::fs::metadata(&path)
        .expect("key metadata")
        .permissions();
    permissions.set_mode(if private { 0o400 } else { 0o600 });
    std::fs::set_permissions(&path, permissions).expect("key mode");
    path.to_string_lossy().into_owned()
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
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test]
async fn a_sealed_order_never_stores_the_identifier_in_plaintext() {
    let Some(pool) = support::pool().await else {
        return;
    };
    let Some(session) = support::session(&pool).await else {
        return;
    };
    let vtpass_url = mock_vtpass().await;

    let template_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM provider_products
         WHERE slug = 'ikeja-electric' AND country_iso2 = 'NG'
         LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .expect("ikeja product");

    let product_id = Uuid::new_v4();
    let slug = format!("ikeja-sealed-{}", product_id.simple());
    sqlx::query(
        "INSERT INTO provider_products (
            id, provider, failover_provider, provider_product_id, country_iso2,
            utility_type, utility_category, slug, name, descriptor, icon_key,
            service_ref_label, service_ref_placeholder, service_ref_pattern,
            quick_amounts, amount_kind, amount_min, amount_max, amount_increment,
            destination_currency, fulfilment_kind, wholesale_rate, wholesale_fee,
            retail_rate, retail_fee, required_fields, field_labels, operator_id,
            operator_name, enabled, synced_at, sealed_dispatch
         )
         SELECT $1, 'vtpass', NULL, $3, country_iso2,
                utility_type, utility_category, $4, 'Ikeja sealed test',
                descriptor, icon_key, service_ref_label, service_ref_placeholder,
                service_ref_pattern, quick_amounts, amount_kind, amount_min, amount_max,
                amount_increment, destination_currency, fulfilment_kind, wholesale_rate,
                wholesale_fee, retail_rate, retail_fee, required_fields, field_labels,
                operator_id, operator_name, true, now(), true
         FROM provider_products WHERE id = $2",
    )
    .bind(product_id)
    .bind(template_id)
    .bind(format!("sealed-{product_id}"))
    .bind(&slug)
    .execute(&pool)
    .await
    .expect("insert sealed test product");

    let dir = std::env::temp_dir().join(format!("zu-sealed-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("key dir");

    let seal_private = [7u8; 32];
    let attest_private = [3u8; 32];
    let seal_public = derive_public_key(&seal_private).expect("seal public");
    let attest_public = attestation_public_key(&attest_private);
    let kid = format!("test-{}", Uuid::new_v4());

    let mut config = support::app_config(None, 1440);
    config.vtpass_base_url = vtpass_url;
    config.dispatch_seal_key_file = Some(write_key(&dir, "seal.key", &seal_private, true));
    config.dispatch_attest_key_file = Some(write_key(&dir, "attest.key", &attest_private, true));
    config.dispatch_seal_public_key_file = Some(write_key(&dir, "seal.pub", &seal_public, false));
    config.dispatch_attest_public_key_file =
        Some(write_key(&dir, "attest.pub", &attest_public, false));
    config.dispatch_seal_kid = Some(kid.clone());

    let gateway = support::start_gateway(&config).await;
    config.dispatch_socket = gateway.socket_path.to_string_lossy().into_owned();

    zutility_be::http::seed_dispatch_keys(&config, &pool).await;
    let app = support::authed_app_with_config(pool.clone(), &config, &session);

    let (status, intent) = post_json(
        &app,
        "/api/v1/orders/intent",
        json!({
            "product_id": product_id,
            "country_iso2": "NG",
            "amount_minor": 50000,
            "currency": "NGN",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "intent response: {intent}");

    let intent_id = intent["intent_id"]
        .as_str()
        .expect("intent id")
        .parse::<Uuid>()
        .expect("intent uuid");
    let nonce = intent["nonce"].as_str().expect("nonce").to_owned();
    let created_at = intent["intent_created_at"].as_i64().expect("created");
    let amount_minor = intent["amount_minor"].as_i64().expect("amount");

    let intent_id_text = intent_id.to_string();
    let user_id_text = session.user_id.to_string();
    let product_id_text = product_id.to_string();
    let aad = AadFields {
        intent_id: &intent_id_text,
        nonce_hex: &nonce,
        user_id: &user_id_text,
        product_id: &product_id_text,
        utility_slug: &slug,
        country_iso2: "NG",
        variation_code: None,
        meter_type: None,
        amount_minor,
        currency: "NGN",
        kid: &kid,
        intent_created_at: created_at,
    }
    .encode();

    let plaintext = serde_json::to_vec(&SealedPlaintext {
        service_ref: String::from("54012345678"),
        inputs: BTreeMap::new(),
    })
    .expect("plaintext");

    let blob = seal(&seal_public, &aad, &plaintext).expect("seal");
    let (enc, ciphertext) = blob.split_at(ENC_BYTES);
    let enc_b64 = BASE64.encode(enc);
    let ciphertext_b64 = BASE64.encode(ciphertext);

    let (status, validation) = post_json(
        &app,
        "/api/v1/dispatch/validate",
        json!({
            "intent_id": intent_id,
            "kid": kid,
            "enc": enc_b64,
            "ciphertext": ciphertext_b64,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "validate response: {validation}");
    assert_eq!(validation["valid"], json!(true));
    assert_eq!(validation["masked_name"], json!("A*a L******e"));
    assert_eq!(validation["masked_ref"], json!("540******78"));
    assert!(!validation.to_string().contains("54012345678"));

    let masked_ref = validation["masked_ref"]
        .as_str()
        .expect("masked ref")
        .to_owned();
    let masked_name = validation["masked_name"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let attestation = validation["attestation"]
        .as_str()
        .expect("attestation")
        .to_owned();

    let idempotency_key = Uuid::new_v4().to_string();
    let create_body = json!({
        "intent_id": intent_id,
        "kid": kid,
        "enc": enc_b64,
        "ciphertext": ciphertext_b64,
        "valid": true,
        "masked_ref": masked_ref,
        "masked_name": masked_name,
        "attestation": attestation,
        "zec_address_type": "shielded",
        "idempotency_key": idempotency_key,
    });

    let (status, order) = post_json(&app, "/api/v1/orders/create", create_body.clone()).await;
    assert_eq!(status, StatusCode::OK, "create response: {order}");
    let order_id = order["order_id"]
        .as_str()
        .expect("order id")
        .parse::<Uuid>()
        .expect("order uuid");

    let (status, replay) = post_json(&app, "/api/v1/orders/create", create_body.clone()).await;
    assert_eq!(status, StatusCode::OK, "replay response: {replay}");
    assert_eq!(
        replay["order_id"].as_str(),
        Some(order_id.to_string().as_str()),
        "idempotent sealed replay returned a different order"
    );

    let (service_ref, sealed, masked, dump): (
        Option<String>,
        Option<Vec<u8>>,
        Option<String>,
        String,
    ) = sqlx::query_as(
        "SELECT service_ref, sealed_blob, masked_service_ref,
                    row_to_json(orders)::text
             FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_one(&pool)
    .await
    .expect("order row");

    assert!(service_ref.is_none(), "plaintext service_ref was stored");
    assert!(sealed.is_some(), "sealed reference is missing");
    assert_eq!(masked.as_deref(), Some(masked_ref.as_str()));
    assert!(
        !dump.contains("54012345678"),
        "the order dump contains the plaintext identifier"
    );

    let mut consumed_body = create_body;
    consumed_body
        .as_object_mut()
        .expect("object")
        .remove("idempotency_key");
    let (status, _) = post_json(&app, "/api/v1/orders/create", consumed_body).await;
    assert_eq!(status, StatusCode::CONFLICT, "intent was reusable");

    let (status, _) = post_json(
        &app,
        "/api/v1/orders/create",
        json!({
            "intent_id": intent_id,
            "service_ref": "08012345678",
            "kid": kid,
            "enc": enc_b64,
            "ciphertext": ciphertext_b64,
            "valid": true,
            "masked_ref": masked_ref,
            "attestation": attestation,
            "zec_address_type": "shielded",
        }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "plaintext create was accepted"
    );

    let _ = sqlx::query("DELETE FROM audit_log WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM payments WHERE order_id = $1")
        .bind(order_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(order_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM order_intents WHERE id = $1")
        .bind(intent_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM provider_products WHERE id = $1")
        .bind(product_id)
        .execute(&pool)
        .await;
    let _ = std::fs::remove_dir_all(&dir);
}
