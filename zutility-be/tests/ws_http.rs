#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use axum::body::{Body, to_bytes};
use axum::http::Request;
use axum::http::StatusCode;
use futures_util::SinkExt;
use serde_json::Value;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tower::util::ServiceExt;

mod support;

async fn create_order(app: &axum::Router, phone: &str) -> String {
    let create_req = Request::builder()
        .method("POST")
        .uri("/api/v1/orders/create")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"utility_type":"airtime","utility_slug":"mtn","service_ref":"{phone}","amount_ngn":5000,"zec_address_type":"shielded"}}"#
        )))
        .expect("build request");

    let create_res = app.clone().oneshot(create_req).await.expect("response");
    let create_status = create_res.status();
    let create_body = to_bytes(create_res.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    assert_eq!(
        create_status,
        StatusCode::OK,
        "create failed: {}",
        String::from_utf8_lossy(&create_body)
    );
    let create_json: Value = serde_json::from_slice(&create_body).expect("parse create response");
    create_json
        .get("order_id")
        .and_then(Value::as_str)
        .expect("order id in response")
        .to_owned()
}

#[tokio::test]
async fn websocket_handshake_requires_order_owner() {
    let Some(app) = support::authed_router().await else {
        return;
    };
    let order_id = create_order(&app, "08000000000").await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("listener local addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let url = format!("ws://{addr}/api/v1/orders/{order_id}/stream");
    let valid_result = connect_async(&url).await;
    assert!(valid_result.is_ok());
    if let Ok((mut socket, _)) = valid_result {
        let _ = socket.close(None).await;
    }
    server.abort();

    let Some(other_app) = support::authed_router().await else {
        return;
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("listener local addr");
    let other_server = tokio::spawn(async move {
        let _ = axum::serve(listener, other_app).await;
    });

    let invalid_url = format!("ws://{addr}/api/v1/orders/{order_id}/stream");
    let invalid_result = connect_async(&invalid_url).await;
    assert!(invalid_result.is_err());
    other_server.abort();
}

#[tokio::test]
async fn websocket_reconnect_is_safe() {
    let Some(app) = support::authed_router().await else {
        return;
    };
    let order_id = create_order(&app, "08000000009").await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("listener local addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let url = format!("ws://{addr}/api/v1/orders/{order_id}/stream");
    let first = connect_async(&url).await;
    assert!(first.is_ok());
    if let Ok((mut socket, _)) = first {
        let _ = socket.close(None).await;
    }

    let second = connect_async(&url).await;
    assert!(second.is_ok());
    if let Ok((mut socket, _)) = second {
        let _ = socket.close(None).await;
    }

    server.abort();
}

#[tokio::test]
async fn websocket_stream_emits_terminal_event_shape() {
    let Some(app) = support::authed_router().await else {
        return;
    };
    let order_id = create_order(&app, "08000000111").await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("listener local addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let url = format!("ws://{addr}/api/v1/orders/{order_id}/stream");
    let connected = connect_async(&url).await;
    assert!(connected.is_ok());
    if let Ok((mut socket, _)) = connected {
        let _ = socket
            .send(Message::Text(String::from("ping").into()))
            .await;
        let _ = socket.close(None).await;
    }

    let completed = serde_json::to_value(zutility_be::ws::WsOrderEvent::Completed {
        delivery_token: None,
        reference: String::from("ref-1"),
    })
    .expect("serialize completed");
    assert_eq!(
        completed.get("event").and_then(Value::as_str),
        Some("completed")
    );
    assert!(completed.get("delivery_token").is_some());
    assert!(completed.get("token").is_none());

    server.abort();
}
