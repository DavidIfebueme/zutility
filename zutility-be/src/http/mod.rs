use axum::http::{HeaderValue, header::HeaderName};
use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware,
    routing::{delete, get, post},
};
use sqlx::PgPool;
use tower_governor::{GovernorLayer, governor::GovernorConfigBuilder};
use tower_http::{
    cors::CorsLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    trace::TraceLayer,
};

pub mod admin_handlers;
pub mod auth;
pub mod auth_handlers;
pub mod catalogue;
pub mod docs;
pub mod error;
pub mod float_guard;
pub mod gift_handlers;
pub mod handlers;
pub mod inference_handlers;
pub mod mw;
pub mod notification_handlers;
pub mod rate_limit;
pub mod support_handlers;
pub mod types;
pub mod waitlist_handlers;

use crate::config::AppConfig;
use crate::integrations::rates::SharedRateCache;
use admin_handlers::wallet_balance;
use auth_handlers::{
    change_password, delete_account, forgot_password, get_me, get_order_history, login, logout,
    refresh, register, resend_verification, reset_password, update_profile, verify_email,
};
use catalogue::get_catalogue;
use docs::{docs_ui, openapi_json};
use gift_handlers::{cancel_gift, claim_gift, create_gift, get_gift, list_gifts, rotate_gift_code};
use handlers::{
    HttpState, alerts, cancel_order, create_order, create_order_intent, dispatch_keys,
    get_current_rate, get_order, health_live, health_ready, list_utility_variations, metrics,
    reveal_order, stream_order, validate_sealed_dispatch, validate_utility_reference,
    webhook_dtone, webhook_inlomax, webhook_vtpass,
};
use inference_handlers::{
    create_inference_chat_completion, create_inference_key, get_inference_account,
    list_inference_api_models, list_inference_keys, list_inference_usage, revoke_inference_key,
};
use notification_handlers::{
    get_unread_count, list_notifications, mark_all_notifications_read, mark_notification_read,
};
use rate_limit::ClientIpKeyExtractor;
use support_handlers::support_contact;
use waitlist_handlers::{waitlist_join, waitlist_resend, waitlist_stats, waitlist_verify};

pub async fn build_router(config: &AppConfig) -> Result<Router, anyhow::Error> {
    let pool = PgPool::connect(&config.database_url).await?;
    seed_dispatch_keys(config, &pool).await;
    let state = build_state(config, None, pool);
    Ok(build_router_from_state(state, true))
}

pub async fn build_router_with_rate_cache(
    config: &AppConfig,
    rate_cache: Option<SharedRateCache>,
    pool: PgPool,
) -> Router {
    seed_dispatch_keys(config, &pool).await;
    let state = build_state(config, rate_cache, pool);
    build_router_from_state(state, true)
}

pub async fn seed_dispatch_keys(config: &AppConfig, pool: &PgPool) {
    match crate::dispatch::keys::seed_from_config(config, pool).await {
        Ok(true) => {}
        Ok(false) => tracing::warn!("sealed dispatch public keys are not configured"),
        Err(error) => tracing::warn!(error = %error, "sealed dispatch key seeding failed"),
    }
}

pub fn build_state(
    config: &AppConfig,
    rate_cache: Option<SharedRateCache>,
    pool: PgPool,
) -> HttpState {
    let state = HttpState::new(
        config.order_token_hmac_secret.clone(),
        i64::from(config.order_expiry_minutes),
        i64::from(config.rate_lock_minutes),
        pool,
        config.jwt_secret.clone(),
        i64::from(config.access_token_ttl_minutes),
        i64::from(config.refresh_token_ttl_hours),
        config.app_base_url.clone(),
    )
    .with_ops_context(config);

    match rate_cache {
        Some(cache) => state.with_rate_cache(cache),
        None => state,
    }
}

pub fn build_router_from_state(state: HttpState, enable_rate_limits: bool) -> Router {
    build_router_with_state_and_limits(state, enable_rate_limits)
}

fn build_router_with_state_and_limits(state: HttpState, enable_rate_limits: bool) -> Router {
    let auth_middleware_state = mw::AuthMiddlewareState {
        pool: state.pool.clone(),
        jwt_secret: state.jwt_secret.clone(),
    };
    let app_base_url = state.app_base_url.clone();
    let frontend_url = state.frontend_url.clone();

    let auth_routes = Router::new()
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route(
            "/api/v1/auth/resend-verification",
            post(resend_verification),
        )
        .route("/api/v1/auth/forgot-password", post(forgot_password))
        .route("/api/v1/auth/reset-password", post(reset_password));

    let auth_routes = if enable_rate_limits {
        // Brute force protection, one request every 6 seconds with a burst of 20.
        match GovernorConfigBuilder::default()
            .per_second(6)
            .burst_size(20)
            .key_extractor(ClientIpKeyExtractor)
            .use_headers()
            .finish()
        {
            Some(config) => auth_routes.layer(GovernorLayer::new(config)),
            None => auth_routes,
        }
    } else {
        auth_routes
    };

    let waitlist_routes = Router::new()
        .route("/api/v1/waitlist/join", post(waitlist_join))
        .route("/api/v1/waitlist/verify", post(waitlist_verify))
        .route("/api/v1/waitlist/resend", post(waitlist_resend))
        .route("/api/v1/waitlist/stats", get(waitlist_stats));

    let waitlist_routes = if enable_rate_limits {
        match GovernorConfigBuilder::default()
            .per_second(6)
            .burst_size(5)
            .key_extractor(ClientIpKeyExtractor)
            .use_headers()
            .finish()
        {
            Some(config) => waitlist_routes.layer(GovernorLayer::new(config)),
            None => waitlist_routes,
        }
    } else {
        waitlist_routes
    };

    let public_routes = Router::new()
        .route("/api/v1/auth/refresh", post(refresh))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/verify-email", post(verify_email))
        .route("/api/v1/rates/current", get(get_current_rate))
        .route("/api/v1/catalogue", get(get_catalogue))
        .route("/api/v1/dispatch/keys", get(dispatch_keys))
        .route(
            "/api/v1/utilities/{slug}/variations",
            get(list_utility_variations),
        )
        .route(
            "/api/v1/webhooks/vtpass",
            post(webhook_vtpass).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/v1/webhooks/inlomax",
            post(webhook_inlomax).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/v1/webhooks/dtone",
            post(webhook_dtone).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route("/api/v1/gifts/{code}", get(get_gift))
        .route("/api/v1/gifts/{code}/claim", post(claim_gift))
        .route(
            "/api/v1/inference/v1/chat/completions",
            post(create_inference_chat_completion).layer(DefaultBodyLimit::max(
                crate::domain::inference::MAX_REQUEST_BYTES,
            )),
        )
        .route(
            "/api/v1/inference/v1/models",
            get(list_inference_api_models),
        )
        .route("/ops/openapi.json", get(openapi_json))
        .route("/ops/docs", get(docs_ui))
        .route("/api/v1/support", post(support_contact))
        .merge(waitlist_routes)
        .merge(auth_routes)
        .with_state(state.clone());

    let health_routes = Router::new()
        .route("/ops/health/live", get(health_live))
        .route("/ops/health/ready", get(health_ready))
        .with_state(state.clone());

    let admin_secret_for_mw = state.admin_secret.clone();
    let protected_routes = Router::new()
        .route("/api/v1/orders/create", post(create_order))
        .route("/api/v1/orders/intent", post(create_order_intent))
        .route("/api/v1/dispatch/validate", post(validate_sealed_dispatch))
        .route(
            "/api/v1/utilities/{slug}/validate",
            post(validate_utility_reference),
        )
        .route(
            "/api/v1/inference/keys",
            post(create_inference_key).get(list_inference_keys),
        )
        .route(
            "/api/v1/inference/keys/{key_id}",
            delete(revoke_inference_key),
        )
        .route("/api/v1/inference/account", get(get_inference_account))
        .route("/api/v1/inference/usage", get(list_inference_usage))
        .route("/api/v1/orders/{order_id}", get(get_order))
        .route("/api/v1/orders/{order_id}/stream", get(stream_order))
        .route("/api/v1/orders/{order_id}/cancel", post(cancel_order))
        .route("/api/v1/auth/me", get(get_me))
        .route("/api/v1/auth/profile", post(update_profile))
        .route("/api/v1/auth/change-password", post(change_password))
        .route("/api/v1/auth/delete-account", post(delete_account))
        .route("/api/v1/notifications", get(list_notifications))
        .route("/api/v1/notifications/unread-count", get(get_unread_count))
        .route(
            "/api/v1/notifications/{id}/read",
            post(mark_notification_read),
        )
        .route(
            "/api/v1/notifications/mark-all-read",
            post(mark_all_notifications_read),
        )
        .route("/api/v1/orders/history", get(get_order_history))
        .route("/api/v1/gifts", post(create_gift).get(list_gifts))
        .route("/api/v1/gifts/{gift_id}/cancel", post(cancel_gift))
        .route(
            "/api/v1/gifts/{gift_id}/rotate-code",
            post(rotate_gift_code),
        )
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(
            auth_middleware_state,
            mw::auth_middleware,
        ));

    let admin_routes = Router::new()
        .route("/ops/admin/wallet/balance", get(wallet_balance))
        .route("/ops/orders/{order_id}/reveal", post(reveal_order))
        .route("/ops/metrics", get(metrics))
        .route("/ops/alerts", get(alerts))
        .with_state(state)
        .layer(middleware::from_fn_with_state(
            admin_secret_for_mw,
            mw::admin_middleware,
        ));

    let app = public_routes.merge(protected_routes).merge(admin_routes);

    let app = if enable_rate_limits {
        // per_second(n) is one token every n seconds, not n per second.
        let config = GovernorConfigBuilder::default()
            .per_millisecond(33)
            .burst_size(200)
            .key_extractor(ClientIpKeyExtractor)
            .use_headers()
            .finish();

        match config {
            Some(config) => app.layer(GovernorLayer::new(config)),
            None => {
                tracing::error!("invalid rate limit configuration, rate limiting disabled");
                app
            }
        }
    } else {
        app
    };

    let cors = CorsLayer::new()
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers([
            axum::http::header::CONTENT_TYPE,
            axum::http::header::ACCEPT,
            axum::http::header::AUTHORIZATION,
            HeaderName::from_static("x-csrf-token"),
            HeaderName::from_static("x-request-id"),
        ])
        .allow_credentials(true)
        .expose_headers([HeaderName::from_static("x-request-id")]);
    let origins = build_allowed_origins(&app_base_url, frontend_url.as_deref());

    app.merge(health_routes)
        .layer(cors.allow_origin(origins))
        .layer(PropagateRequestIdLayer::new(HeaderName::from_static(
            "x-request-id",
        )))
        .layer(SetRequestIdLayer::new(
            HeaderName::from_static("x-request-id"),
            MakeRequestUuid,
        ))
        .layer(TraceLayer::new_for_http())
}

fn build_allowed_origins(app_base_url: &str, frontend_url: Option<&str>) -> Vec<HeaderValue> {
    let mut origins = vec![
        app_base_url.to_owned(),
        app_base_url.replace("https://", "https://www."),
        app_base_url.replace("http://", "http://www."),
    ];
    if let Some(frontend_url) = frontend_url
        && !frontend_url.is_empty()
    {
        origins.push(frontend_url.to_owned());
        origins.push(frontend_url.replace("https://", "https://www."));
        origins.push(frontend_url.replace("http://", "http://www."));
    }
    origins
        .into_iter()
        .filter_map(|o| o.parse::<HeaderValue>().ok())
        .collect()
}

pub const DEV_JWT_SECRET: &str = "dev_jwt_secret_key_change_in_prod";

pub fn router() -> Router {
    router_with_pool(None)
}

#[allow(clippy::expect_used)]
pub fn router_with_pool(pool: Option<PgPool>) -> Router {
    let config = AppConfig {
        app_env: crate::config::AppEnv::Dev,
        http_bind_addr: "127.0.0.1:3001".parse().expect("valid bind address"),
        database_url: String::from("postgres://postgres:postgres@localhost:5432/zutility"),
        order_token_hmac_secret: secrecy::SecretString::from(String::from(
            "dev_order_token_secret",
        )),
        ip_hash_secret: secrecy::SecretString::from(String::from("dev_ip_secret")),
        vtpass_base_url: String::from("https://sandbox.vtpass.com/api"),
        vtpass_api_key: secrecy::SecretString::from(String::from("key")),
        vtpass_secret_key: secrecy::SecretString::from(String::from("secret")),
        remita_merchant_id: Some(String::from("demo_merchant")),
        remita_api_key: Some(secrecy::SecretString::from(String::from("remita_key"))),
        remita_service_type_id: Some(String::from("demo_service_type")),
        remita_base_url: Some(String::from("https://remitademo.net/remita/exapp/api/v1")),
        remita_webhook_secret: Some(secrecy::SecretString::from(String::from("remita_webhook"))),
        remita_collections_base_url: None,
        remita_collections_secret_key: None,
        remita_collections_allow_demo: false,
        inlomax_api_key: None,
        inlomax_base_url: None,
        inlomax_webhook_secret: None,
        dtone_api_key: None,
        dtone_api_secret: None,
        dtone_base_url: None,
        dtone_callback_url: None,
        dtone_callback_user: None,
        dtone_callback_pass: None,
        dtone_callback_ips: None,
        inference_key_pepper: Some(secrecy::SecretString::from(String::from(
            "dev_inference_key_pepper",
        ))),
        openrouter_api_key: None,
        openrouter_base_url: None,
        openrouter_timeout_seconds: 60,
        catalogue_max_age_minutes: 1440,
        catalogue_refresh_seconds: 3600,
        dispatch_socket: format!("/tmp/zutility-dispatch-{}.sock", std::process::id()),
        dispatch_seal_key_file: None,
        dispatch_attest_key_file: None,
        dispatch_seal_kid: None,
        dispatch_seal_grace_keys: None,
        dispatch_seal_public_key_file: None,
        dispatch_attest_public_key_file: None,
        dispatch_key_ttl_days: 90,
        secrets_kek_file: None,
        secrets_hmac_key_file: None,
        secrets_backfill: false,
        secrets_retention_days: 30,
        zcash_rpc_mode: crate::config::ZcashRpcMode::Unix,
        zcash_rpc_socket_path: String::from("/var/run/zcashd/zcashd.sock"),
        zcash_rpc_url: String::from("http://127.0.0.1:18232"),
        zcash_rpc_user: secrecy::SecretString::from(String::from("rpc_user")),
        zcash_rpc_password: secrecy::SecretString::from(String::from("rpc_password")),
        zcash_network: crate::config::ZcashNetwork::Testnet,
        zcash_backend: crate::config::ZcashBackend::Rpc,
        mock_zcash_auto_confirm: false,
        zingo_indexer_uri: String::from("https://testnet.zec.rocks"),
        zingo_wallet_dir: String::from("/tmp/zingo-wallet"),
        zingo_wallet_birthday: 0,
        zingo_init_timeout_seconds: 90,
        zingo_sync_retries: 3,
        zingo_sync_retry_delay_ms: 2000,
        zcash_indexer_uri: String::new(),
        zcash_wallet_dir: String::new(),
        zcash_seed_file: String::new(),
        zcash_wallet_birthday: 0,
        zcash_init_timeout_seconds: 90,
        zcash_sync_retries: 3,
        zcash_sync_retry_delay_ms: 2000,
        required_confs_transparent: 2,
        required_confs_shielded: 3,
        order_expiry_minutes: 30,
        rate_lock_minutes: 15,
        sweep_threshold_zec: rust_decimal::Decimal::new(5, 1),
        signing_service_url: String::from("http://10.0.0.2:8080"),
        signing_service_hmac_secret: secrecy::SecretString::from(String::from("hmac_secret")),
        rate_source_timeout_ms: 3000,
        jwt_secret: secrecy::SecretString::from(String::from(DEV_JWT_SECRET)),
        access_token_ttl_minutes: 15,
        refresh_token_ttl_hours: 24,
        brevo_api_key: None,
        brevo_sender_email: None,
        brevo_sender_name: None,
        ops_alert_email: None,
        app_base_url: String::from("http://localhost:3000"),
        frontend_url: None,
        cookie_domain: None,
        admin_secret: Some(secrecy::SecretString::from(String::from(
            "dev_admin_secret",
        ))),
    };

    let rate_cache = crate::integrations::rates::new_shared_rate_cache(
        crate::integrations::rates::CurrentRate {
            zec_ngn: rust_decimal::Decimal::new(1_500_000_000, 4),
            zec_usd: rust_decimal::Decimal::new(1_000_000, 4),
            usd_ngn: rust_decimal::Decimal::new(15_000_000, 4),
            usd_kes: rust_decimal::Decimal::new(1_290_000, 4),
            usd_ghs: rust_decimal::Decimal::new(120_000, 4),
            usd_zar: rust_decimal::Decimal::new(180_000, 4),
            usd_egp: rust_decimal::Decimal::new(300_000, 4),
            updated_at: chrono::Utc::now(),
        },
    );

    let pool = match pool {
        Some(pool) => pool,
        None => PgPool::connect_lazy(&config.database_url).expect("valid pool for test router"),
    };

    let state = build_state(&config, Some(rate_cache), pool);
    build_router_from_state(state, false)
}
