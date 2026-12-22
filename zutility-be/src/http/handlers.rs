use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use axum::{
    Json,
    extract::{ConnectInfo, Extension, Path, Query, State, ws::WebSocketUpgrade},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use chrono::{Duration, Utc};
use rand::{RngExt, distr::Alphanumeric};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::{
    config::{AppConfig, ZcashNetwork},
    db::{self, CreateOrderInput, OrderRow},
    dispatch::{client::DispatchClient, sealed},
    domain::money::{CurrencyCode, Money},
    domain::order::{OrderStatus, OrderStatusTransition},
    domain::pricing,
    domain::privacy,
    domain::secrets::{SecretField, Secrets},
    domain::service_ref,
    http::auth,
    http::mw::AuthenticatedUser,
    integrations::provider_dispatcher::WebhookVerifier,
    integrations::rates::{
        CurrentRate, FX_QUOTES, SharedRateCache, default_current_rate, new_shared_rate_cache,
    },
    integrations::utility_provider::{
        ProviderError, ProviderErrorKind, ProviderTxnStatus, UtilityProvider, ValidateRefRequest,
    },
    integrations::zcash::ZcashClient,
    observability::{AlertState, ObservabilityState, ProbeStatus, ReadinessReport},
    ws::{self, WsHub, WsOrderEvent},
};

use super::{
    error::ApiError,
    types::{
        CancelOrderResponse, CreateIntentRequest, CreateIntentResponse, CreateOrderRequest,
        CreateOrderResponse, CurrencyQuery, DispatchKeyItem, DispatchKeysResponse, DisplayMoney,
        FxQuoteResponse, MoneyDto, OrderStatusResponse, RateResponse, RevealOrderResponse,
        SealedValidateRequest, SealedValidateResponse, UtilityValidateResponse,
        UtilityVariationItem, ValidateUtilityRequest,
    },
};

pub(crate) const DEFAULT_COUNTRY_ISO2: &str = "NG";

fn load_secrets(config: &AppConfig) -> Option<Arc<crate::domain::secrets::Secrets>> {
    let (Some(kek_path), Some(hmac_path)) = (
        config.secrets_kek_file.as_deref(),
        config.secrets_hmac_key_file.as_deref(),
    ) else {
        tracing::warn!(
            "SECRETS_KEK_FILE and SECRETS_HMAC_KEY_FILE are not set — school fee orders will be refused and delivery tokens stay plaintext"
        );
        return None;
    };

    match crate::domain::secrets::Secrets::from_files(kek_path, hmac_path) {
        Ok(secrets) => {
            tracing::info!("at-rest secrets keys loaded");
            Some(Arc::new(secrets))
        }
        Err(error) => {
            tracing::error!(error = %error, "at-rest secrets keys could not be loaded");
            None
        }
    }
}

#[derive(Clone)]
pub struct HttpState {
    pub order_token_hmac_secret: secrecy::SecretString,
    pub order_expiry_minutes: i64,
    pub rate_lock_minutes: i64,
    pub pool: PgPool,
    pub secrets: Option<Arc<crate::domain::secrets::Secrets>>,
    pub ws_hub: WsHub,
    pub rate_cache: SharedRateCache,
    pub service_ref_velocity: Arc<RwLock<HashMap<String, Vec<chrono::DateTime<Utc>>>>>,
    pub validate_velocity: Arc<RwLock<HashMap<String, Vec<chrono::DateTime<Utc>>>>>,
    pub observability: ObservabilityState,
    pub zcash_client: Option<Arc<dyn ZcashClient>>,
    pub zcash_network: ZcashNetwork,
    pub zcash_expected_chain: String,
    pub required_confs_transparent: u16,
    pub required_confs_shielded: u16,
    pub catalogue_max_age_minutes: u32,
    pub dispatch_client: Option<DispatchClient>,
    pub webhook_verifier: Option<WebhookVerifier>,
    pub jwt_secret: secrecy::SecretString,
    pub access_token_ttl_minutes: i64,
    pub refresh_token_ttl_hours: i64,
    pub email_client: Option<crate::integrations::email::EmailClient>,
    pub app_base_url: String,
    pub frontend_url: Option<String>,
    pub cookie_domain: Option<String>,
    pub admin_secret: Option<secrecy::SecretString>,
    pub inference_key_pepper: Option<secrecy::SecretString>,
}

impl HttpState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        order_token_hmac_secret: secrecy::SecretString,
        order_expiry_minutes: i64,
        rate_lock_minutes: i64,
        pool: PgPool,
        jwt_secret: secrecy::SecretString,
        access_token_ttl_minutes: i64,
        refresh_token_ttl_hours: i64,
        app_base_url: String,
    ) -> Self {
        Self {
            order_token_hmac_secret,
            order_expiry_minutes,
            rate_lock_minutes,
            pool,
            secrets: None,
            ws_hub: WsHub::new(),
            rate_cache: new_shared_rate_cache(default_current_rate()),
            service_ref_velocity: Arc::new(RwLock::new(HashMap::new())),
            validate_velocity: Arc::new(RwLock::new(HashMap::new())),
            observability: ObservabilityState::new(),
            zcash_client: None,
            zcash_network: ZcashNetwork::Testnet,
            zcash_expected_chain: String::from("test"),
            required_confs_transparent: 2,
            required_confs_shielded: 2,
            catalogue_max_age_minutes: 1440,
            dispatch_client: None,
            webhook_verifier: None,
            jwt_secret,
            access_token_ttl_minutes,
            refresh_token_ttl_hours,
            email_client: None,
            app_base_url,
            frontend_url: None,
            cookie_domain: None,
            admin_secret: None,
            inference_key_pepper: None,
        }
    }

    pub fn with_rate_cache(mut self, rate_cache: SharedRateCache) -> Self {
        self.rate_cache = rate_cache;
        self
    }

    pub fn with_ops_context(mut self, config: &AppConfig) -> Self {
        self.zcash_network = config.zcash_network.clone();
        self.zcash_expected_chain = config.zcash_network.expected_chain().to_owned();
        self.required_confs_transparent = config.required_confs_transparent;
        self.required_confs_shielded = config.required_confs_shielded;
        self.catalogue_max_age_minutes = config.catalogue_max_age_minutes;

        self.secrets = load_secrets(config);

        self.dispatch_client = Some(DispatchClient::new(config.dispatch_socket.clone()));

        match WebhookVerifier::from_config(config) {
            Ok(verifier) => {
                if verifier.dtone().is_some() {
                    tracing::info!("dtone webhook verifier initialized successfully");
                } else {
                    tracing::warn!(
                        "dtone client not configured — multi-country utilities will be unavailable"
                    );
                }
                self.webhook_verifier = Some(verifier);
            }
            Err(error) => {
                tracing::warn!(error = %error, "provider webhook verifier is not configured");
            }
        }

        if let (Some(api_key), Some(sender_email), Some(sender_name)) = (
            &config.brevo_api_key,
            &config.brevo_sender_email,
            &config.brevo_sender_name,
        ) {
            self.email_client = Some(crate::integrations::email::EmailClient::new(
                api_key,
                sender_email,
                sender_name,
            ));
            tracing::info!("brevo email client configured");
        } else {
            tracing::warn!(
                "brevo email client not configured — verification emails will be logged instead"
            );
        }

        if config.admin_secret.is_some() {
            tracing::info!("admin secret configured — admin endpoints enabled");
        } else {
            tracing::warn!("admin secret not configured — admin endpoints disabled");
        }
        self.admin_secret = config.admin_secret.clone();
        self.frontend_url = config.frontend_url.clone();
        self.cookie_domain = config.cookie_domain.clone();
        self.inference_key_pepper = config.inference_key_pepper.clone();

        self
    }

    pub fn with_zcash_client(mut self, client: Arc<dyn ZcashClient>) -> Self {
        self.zcash_client = Some(client);
        self
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/orders/create",
    request_body = CreateOrderRequest,
    responses(
        (status = 200, description = "Order created", body = CreateOrderResponse),
        (status = 400, description = "Validation error", body = super::error::ErrorEnvelope),
        (status = 409, description = "An open order already exists for this RRR", body = super::error::ErrorEnvelope),
        (status = 429, description = "Rate limit exceeded", body = super::error::ErrorEnvelope),
        (status = 503, description = "Remita unavailable", body = super::error::ErrorEnvelope),
        (status = 500, description = "Internal error", body = super::error::ErrorEnvelope)
    )
)]
pub async fn create_order(
    State(state): State<HttpState>,
    Extension(auth_user): Extension<crate::http::mw::AuthenticatedUser>,
    Json(mut payload): Json<CreateOrderRequest>,
) -> Result<Json<CreateOrderResponse>, ApiError> {
    let idempotency_key = normalize_idempotency_key(payload.idempotency_key.as_deref())?;
    let idempotency_hash = match idempotency_key.as_deref() {
        Some(_) => Some(create_order_fingerprint(&state, &payload).await?),
        None => None,
    };
    if let Some(key) = idempotency_key.as_deref()
        && let Some(existing) =
            db::find_order_by_idempotency_key(&state.pool, auth_user.user_id, key)
                .await
                .map_err(internal_err)?
    {
        verify_idempotency_request_hash(
            &existing,
            idempotency_hash.as_deref().unwrap_or_default(),
        )?;
        return Ok(Json(order_create_response(&existing.order)));
    }

    if payload.intent_id.is_some() {
        return create_sealed_order(
            state,
            auth_user,
            payload,
            idempotency_key.as_deref(),
            idempotency_hash.as_deref(),
        )
        .await;
    }
    validate_create_order_payload(&payload)?;

    if db::find_user_by_id(&state.pool, auth_user.user_id)
        .await
        .map_err(internal_err)?
        .is_none()
    {
        return Err(ApiError::unauthorized("account is no longer active"));
    }

    let resolved = resolve_product(&state, &payload).await?;
    payload.utility_type = resolved.product.utility_type.clone();
    payload.utility_slug = resolved.product.slug.clone();

    payload.service_ref =
        if payload.service_ref.trim().is_empty() && !resolved.product.requires_service_ref {
            String::new()
        } else {
            service_ref::normalize(
                &resolved.product.country_iso2,
                &resolved.product.utility_type,
                &payload.service_ref,
            )
            .map_err(|error| ApiError::bad_request(error.to_string()))?
        };

    let velocity_at = if payload.service_ref.is_empty() {
        None
    } else {
        Some(enforce_service_ref_velocity(&state, &payload).await?)
    };

    let order_id = Uuid::new_v4();
    let mut service_ref_secret: Option<Vec<u8>> = None;
    let mut service_ref_hmac: Option<Vec<u8>> = None;
    let mut inputs_secret: Option<Vec<u8>> = None;

    if payload.utility_type == "school_fees" && state.secrets.is_none() {
        return Err(ApiError::service_unavailable(
            "school fees are temporarily unavailable",
        ));
    }

    if let Some(secrets) = state.secrets.as_deref() {
        let trimmed = payload.service_ref.trim();

        if !trimmed.is_empty() {
            let hmac = secrets.blind_index(trimmed);
            if payload.utility_type == "school_fees"
                && db::active_school_fee_order_exists(&state.pool, &hmac, trimmed)
                    .await
                    .map_err(internal_err)?
            {
                return Err(ApiError::conflict(
                    "an open order already exists for this RRR",
                ));
            }

            service_ref_secret = Some(
                secrets
                    .seal(order_id, SecretField::ServiceRef, trimmed.as_bytes())
                    .map_err(internal_err)?,
            );
            service_ref_hmac = Some(hmac.to_vec());
        }

        if !payload.inputs.is_empty() {
            inputs_secret = Some(
                secrets
                    .seal(
                        order_id,
                        SecretField::Inputs,
                        &serde_json::to_vec(&payload.inputs).map_err(internal_err)?,
                    )
                    .map_err(internal_err)?,
            );
        }
    }

    let terms = resolved.product.terms_for(resolved.variation.as_ref());
    let settlement = if payload.utility_type == "school_fees" {
        resolve_school_fee_settlement(&state, &payload).await?
    } else {
        let settlement = request_settlement(&payload)?;
        pricing::validate_settlement(
            &terms,
            settlement,
            resolved
                .variation
                .as_ref()
                .map(|variation| variation.amount),
        )
        .map_err(pricing_error)?;
        settlement
    };

    let priced = pricing::price(&terms, settlement).map_err(pricing_error)?;

    if resolved.product.provider != "inference" {
        crate::http::float_guard::ensure_provider_float(
            &state,
            &resolved.product.provider,
            priced.cost_amount,
        )
        .await?;
    }

    let access_token_hash =
        auth::hash_order_token(&state.order_token_hmac_secret, &generate_token(48))
            .map_err(internal_err)?;

    let rate = state.rate_cache.read().await.clone();
    let required_confirmations = if payload.zec_address_type == "shielded" {
        state.required_confs_shielded
    } else {
        state.required_confs_transparent
    };
    if rate.zec_ngn <= Decimal::ZERO {
        return Err(ApiError::internal(
            "rate data unavailable — please try again in a moment",
        ));
    }

    if Utc::now() - rate.updated_at > Duration::minutes(state.rate_lock_minutes) {
        return Err(ApiError::service_unavailable(
            "the exchange rate is stale, please try again in a moment",
        ));
    }
    let zec_amount = Decimal::new(priced.amount_ngn, 0) / rate.zec_ngn;
    let expires_at = Utc::now() + Duration::minutes(state.order_expiry_minutes);

    let rate_snapshot_id = get_or_create_rate_snapshot(&state.pool, &rate)
        .await
        .map_err(internal_err)?;

    let input = CreateOrderInput {
        access_token_hash,
        utility_type: payload.utility_type.clone(),
        utility_slug: payload.utility_slug.clone(),
        service_ref: payload.service_ref.trim().to_owned(),
        service_ref_secret,
        service_ref_hmac,
        amount_ngn: priced.amount_ngn,
        country_iso2: resolved.product.country_iso2.clone(),
        product_id: Some(resolved.product.id),
        settlement,
        cost_amount: priced.cost_amount,
        inputs: payload.inputs.clone(),
        inputs_secret,
        fulfilment_kind: Some(resolved.product.fulfilment_kind.clone()),
        address_type: payload.zec_address_type.clone(),
        zec_amount,
        zec_rate_id: rate_snapshot_id,
        required_confs: i32::from(required_confirmations),
        expires_at,
        ip_hash: None,
        metadata: serde_json::json!({
            "utility_slug": payload.utility_slug,
            "variation_code": payload.variation_code,
            "meter_type": payload.meter_type,
            "country_iso2": resolved.product.country_iso2,
            "product_id": resolved.product.id,
        }),
        variation_code: payload.variation_code.clone(),
    };

    let network = state.zcash_network.as_str();
    let mut tx = db::begin_tx(&state.pool).await.map_err(internal_err)?;
    let (order_id, deposit_address) =
        db::insert_order_with_claimed_address(&mut tx, order_id, &input, network)
            .await
            .map_err(|error| {
                if is_school_fee_rrr_conflict(&error) {
                    ApiError::conflict("an open order already exists for this RRR")
                } else {
                    internal_err(error)
                }
            })?;
    db::set_order_user_id_tx(&mut tx, order_id, auth_user.user_id)
        .await
        .map_err(internal_err)?;
    if let Some(key) = idempotency_key.as_deref() {
        let hash = idempotency_hash.as_deref().unwrap_or_default();
        if let Err(error) = db::set_order_idempotency_key_tx(&mut tx, order_id, key, hash).await {
            if is_idempotency_conflict(&error) {
                drop(tx);
                if let Some(velocity_at) = velocity_at {
                    release_service_ref_velocity(&state, &payload, velocity_at).await;
                }
                if let Some(existing) =
                    db::find_order_by_idempotency_key(&state.pool, auth_user.user_id, key)
                        .await
                        .map_err(internal_err)?
                {
                    verify_idempotency_request_hash(&existing, hash)?;
                    return Ok(Json(order_create_response(&existing.order)));
                }
            }
            return Err(internal_err(error));
        }
    }
    tx.commit().await.map_err(internal_err)?;
    state.observability.metrics().increment_order_creations();

    Ok(Json(CreateOrderResponse {
        order_id,
        deposit_address: deposit_address.clone(),
        zec_amount: zec_amount.round_dp(8).to_string(),
        expires_at,
        qr_data: format!("zcash:{deposit_address}?amount={}", zec_amount.round_dp(8)),
        required_confirmations,
        address_type: payload.zec_address_type.clone(),
        utility_slug: payload.utility_slug.clone(),
        masked_service_ref: None,
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/dispatch/keys",
    responses(
        (status = 200, description = "Published sealed dispatch keys", body = DispatchKeysResponse),
        (status = 500, description = "Internal error", body = super::error::ErrorEnvelope)
    )
)]
pub async fn dispatch_keys(State(state): State<HttpState>) -> Result<Response, ApiError> {
    let now = Utc::now();
    let keys = db::list_published_dispatch_keys(&state.pool, now)
        .await
        .map_err(internal_err)?;

    let body = DispatchKeysResponse {
        keys: keys
            .into_iter()
            .map(|key| DispatchKeyItem {
                kid: key.kid,
                seal_public_key: BASE64.encode(&key.seal_public_key),
                attest_public_key: BASE64.encode(&key.attest_public_key),
                not_before: key.not_before,
                not_after: key.not_after,
            })
            .collect(),
    };

    let mut response = Json(body).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600"),
    );
    Ok(response)
}

#[utoipa::path(
    post,
    path = "/api/v1/orders/intent",
    request_body = CreateIntentRequest,
    responses(
        (status = 200, description = "Sealed order intent", body = CreateIntentResponse),
        (status = 400, description = "Validation error", body = super::error::ErrorEnvelope),
        (status = 429, description = "Rate limit exceeded", body = super::error::ErrorEnvelope),
        (status = 503, description = "Sealed dispatch unavailable", body = super::error::ErrorEnvelope)
    )
)]
pub async fn create_order_intent(
    State(state): State<HttpState>,
    Extension(auth_user): Extension<crate::http::mw::AuthenticatedUser>,
    Json(payload): Json<CreateIntentRequest>,
) -> Result<Json<CreateIntentResponse>, ApiError> {
    enforce_intent_velocity(&state, auth_user.user_id).await?;

    if payload.amount_minor <= 0 {
        return Err(ApiError::bad_request("amount_minor must be greater than 0"));
    }
    if let Some(meter_type) = payload.meter_type.as_deref()
        && !matches!(meter_type, "prepaid" | "postpaid")
    {
        return Err(ApiError::bad_request(
            "meter_type must be prepaid or postpaid",
        ));
    }

    let currency = CurrencyCode::from_iso(&payload.currency)
        .ok_or_else(|| ApiError::bad_request("unsupported currency"))?;
    let settlement = money_from_minor(currency, payload.amount_minor)?;

    let product = db::find_product_by_id(&state.pool, payload.product_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::bad_request("product_unavailable"))?;

    if !product.enabled || !product.country_enabled {
        return Err(ApiError::bad_request("product_unavailable"));
    }
    if !product.sealed_dispatch {
        return Err(ApiError::bad_request(
            "product does not use sealed dispatch",
        ));
    }
    if !sealed_provider_eligible(&product.provider, product.failover_provider.as_deref()) {
        return Err(ApiError::bad_request(
            "this product cannot use sealed dispatch",
        ));
    }
    if product.destination_currency != currency.iso() {
        return Err(ApiError::bad_request(
            "the settlement currency does not match the product",
        ));
    }

    let variation = match payload.variation_code.as_deref() {
        Some(code) => Some(
            db::find_product_variation(&state.pool, product.id, code)
                .await
                .map_err(internal_err)?
                .filter(|variation| variation.enabled)
                .ok_or_else(|| ApiError::bad_request("that variation is not available"))?,
        ),
        None => {
            if product.amount_kind == "variation" {
                return Err(ApiError::bad_request("a variation code is required"));
            }
            None
        }
    };

    validate_settlement_for(&product, settlement, variation.as_ref())?;
    let priced = pricing::price(&product.terms_for(variation.as_ref()), settlement)
        .map_err(pricing_error)?;

    if state.dispatch_client.is_none() || !sealed_gateway_available(&state).await {
        return Err(ApiError::service_unavailable(
            "sealed dispatch is not available right now",
        ));
    }

    let now = Utc::now();
    let keys = db::list_published_dispatch_keys(&state.pool, now)
        .await
        .map_err(internal_err)?;
    let Some(key) = keys.into_iter().next() else {
        return Err(ApiError::service_unavailable(
            "sealed dispatch keys are not published",
        ));
    };

    let rate = current_rate_for_order(&state, now).await?;
    let zec_amount = Decimal::new(priced.amount_ngn, 0) / rate.zec_ngn;
    let rate_snapshot_id = get_or_create_rate_snapshot(&state.pool, &rate)
        .await
        .map_err(internal_err)?;
    let expires_at = now + Duration::minutes(5);
    let nonce: [u8; 16] = rand::random();

    let intent = db::insert_order_intent(
        &state.pool,
        &db::NewOrderIntent {
            user_id: auth_user.user_id,
            nonce: nonce.to_vec(),
            kid: key.kid.clone(),
            product_id: product.id,
            utility_type: product.utility_type.clone(),
            utility_slug: product.slug.clone(),
            country_iso2: product.country_iso2.clone(),
            variation_code: payload.variation_code.clone(),
            meter_type: payload.meter_type.clone(),
            amount_minor: payload.amount_minor,
            currency: currency.iso().to_owned(),
            amount_ngn: priced.amount_ngn,
            cost_amount: priced.cost_amount,
            zec_amount,
            zec_rate_id: rate_snapshot_id,
            expires_at,
        },
    )
    .await
    .map_err(internal_err)?;

    Ok(Json(CreateIntentResponse {
        intent_id: intent.id,
        nonce: hex::encode(&intent.nonce),
        kid: intent.kid,
        expires_at: intent.expires_at,
        intent_created_at: intent.created_at.timestamp(),
        amount_minor: intent.amount_minor,
        zec_amount: intent.zec_amount.round_dp(8).to_string(),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/dispatch/validate",
    request_body = SealedValidateRequest,
    responses(
        (status = 200, description = "Sealed reference validation", body = SealedValidateResponse),
        (status = 400, description = "Validation error", body = super::error::ErrorEnvelope),
        (status = 410, description = "Intent expired", body = super::error::ErrorEnvelope),
        (status = 503, description = "Gateway unavailable", body = super::error::ErrorEnvelope)
    )
)]
pub async fn validate_sealed_dispatch(
    State(state): State<HttpState>,
    Extension(auth_user): Extension<crate::http::mw::AuthenticatedUser>,
    Json(payload): Json<SealedValidateRequest>,
) -> Result<Json<SealedValidateResponse>, ApiError> {
    enforce_validate_velocity(&state, auth_user.user_id).await?;

    let intent = db::find_order_intent(&state.pool, payload.intent_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::bad_request("intent_not_found"))?;

    if intent.user_id != auth_user.user_id {
        return Err(ApiError::conflict("intent is not available"));
    }
    if intent.consumed_at.is_some() {
        return Err(ApiError::conflict("intent has already been used"));
    }
    let now = Utc::now();
    if intent.expires_at <= now {
        return Err(ApiError::gone("intent has expired"));
    }
    if payload.kid != intent.kid {
        return Err(ApiError::bad_request("unknown dispatch key"));
    }

    let key = db::find_dispatch_key(&state.pool, &payload.kid)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::bad_request("unknown dispatch key"))?;
    if !key.is_published_at(now) {
        return Err(ApiError::bad_request("unknown dispatch key"));
    }

    let client = state
        .dispatch_client
        .as_ref()
        .ok_or_else(|| ApiError::service_unavailable("sealed dispatch is not available"))?;

    let aad = intent_aad(&intent);
    let relay = sealed::SealedValidateRelay {
        intent_id: intent.id.to_string(),
        utility_type: intent.utility_type.clone(),
        utility_slug: intent.utility_slug.clone(),
        country_iso2: intent.country_iso2.clone(),
        meter_type: intent.meter_type.clone(),
        aad: BASE64.encode(&aad),
        kid: payload.kid,
        enc: payload.enc,
        ciphertext: payload.ciphertext,
        expires_at: intent.expires_at.timestamp(),
    };

    let result = client.sealed_validate(&relay).await.map_err(sealed_error)?;
    let expires_at =
        chrono::DateTime::from_timestamp(result.expires_at, 0).unwrap_or(intent.expires_at);

    Ok(Json(SealedValidateResponse {
        valid: result.valid,
        masked_ref: result.masked_ref,
        masked_name: result.masked_name,
        biller_name: result.biller_name,
        amount_minor: result.amount_minor,
        expires_at,
        attestation: result.attestation,
    }))
}

async fn create_sealed_order(
    state: HttpState,
    auth_user: crate::http::mw::AuthenticatedUser,
    payload: CreateOrderRequest,
    idempotency_key: Option<&str>,
    idempotency_hash: Option<&str>,
) -> Result<Json<CreateOrderResponse>, ApiError> {
    if !payload.service_ref.trim().is_empty() || !payload.inputs.is_empty() {
        return Err(ApiError::bad_request(
            "sealed orders do not accept service_ref or inputs",
        ));
    }
    if payload.zec_address_type != "shielded" {
        return Err(ApiError::bad_request(
            "transparent addresses are not available yet, choose shielded",
        ));
    }

    let intent_id = payload
        .intent_id
        .ok_or_else(|| ApiError::bad_request("intent_id is required"))?;
    let kid = payload
        .kid
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("kid is required"))?;
    let enc_b64 = payload
        .enc
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("enc is required"))?;
    let ciphertext_b64 = payload
        .ciphertext
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("ciphertext is required"))?;
    let valid = payload
        .valid
        .ok_or_else(|| ApiError::bad_request("valid is required"))?;
    let masked_ref = payload
        .masked_ref
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiError::bad_request("masked_ref is required"))?;
    let masked_name = payload.masked_name.as_deref().unwrap_or_default();
    let attestation_b64 = payload
        .attestation
        .as_deref()
        .ok_or_else(|| ApiError::bad_request("attestation is required"))?;

    let intent = db::find_order_intent(&state.pool, intent_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::bad_request("intent_not_found"))?;

    if intent.user_id != auth_user.user_id {
        return Err(ApiError::conflict("intent is not available"));
    }
    if intent.consumed_at.is_some() {
        return Err(ApiError::conflict("intent has already been used"));
    }
    let now = Utc::now();
    if intent.expires_at <= now {
        return Err(ApiError::gone("intent has expired"));
    }
    if kid != intent.kid {
        return Err(ApiError::bad_request("unknown dispatch key"));
    }

    let product = db::find_product_by_id(&state.pool, intent.product_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::bad_request("product_unavailable"))?;
    if !product.enabled || !product.sealed_dispatch {
        return Err(ApiError::bad_request("product_unavailable"));
    }
    if !sealed_provider_eligible(&product.provider, product.failover_provider.as_deref()) {
        return Err(ApiError::bad_request(
            "this product cannot use sealed dispatch",
        ));
    }

    crate::http::float_guard::ensure_provider_float(&state, &product.provider, intent.cost_amount)
        .await?;

    let key = db::find_dispatch_key(&state.pool, kid)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::bad_request("unknown dispatch key"))?;
    if !key.allows_dispatch_at(now) {
        return Err(ApiError::bad_request("unknown dispatch key"));
    }

    let enc = sealed::decode_base64(enc_b64)
        .map_err(|_| ApiError::bad_request("sealed payload is malformed"))?;
    if enc.len() != sealed::ENC_BYTES {
        return Err(ApiError::bad_request("sealed payload is malformed"));
    }
    let ciphertext = sealed::decode_base64(ciphertext_b64)
        .map_err(|_| ApiError::bad_request("sealed payload is malformed"))?;
    let signature = sealed::decode_base64(attestation_b64)
        .map_err(|_| ApiError::bad_request("attestation is invalid"))?;

    if !valid {
        return Err(ApiError::bad_request("the account did not validate"));
    }

    let preimage = sealed::AttestationFields {
        intent_id: &intent.id.to_string(),
        kid,
        ciphertext: &ciphertext,
        valid,
        masked_ref,
        masked_name,
        expires_at: intent.expires_at.timestamp(),
    }
    .encode();
    if !sealed::verify_attestation(&key.attest_public_key, &preimage, &signature) {
        return Err(ApiError::bad_request("attestation is invalid"));
    }

    let settlement = money_from_minor(
        CurrencyCode::from_iso(&intent.currency)
            .ok_or_else(|| ApiError::bad_request("unsupported settlement currency"))?,
        intent.amount_minor,
    )?;

    let mut blob = enc;
    blob.extend_from_slice(&ciphertext);
    let sealed_aad = intent_aad(&intent);

    let access_token_hash =
        auth::hash_order_token(&state.order_token_hmac_secret, &generate_token(48))
            .map_err(internal_err)?;
    let required_confirmations = if payload.zec_address_type == "shielded" {
        state.required_confs_shielded
    } else {
        state.required_confs_transparent
    };

    let order_id = Uuid::new_v4();
    let masked_customer_name_secret = if masked_name.is_empty() {
        None
    } else {
        let secrets = state
            .secrets
            .as_deref()
            .ok_or_else(|| ApiError::service_unavailable("orders are unavailable right now"))?;
        Some(
            secrets
                .seal(
                    order_id,
                    SecretField::MaskedCustomerName,
                    masked_name.as_bytes(),
                )
                .map_err(internal_err)?,
        )
    };

    let input = db::SealedOrderInput {
        access_token_hash,
        intent_id: intent.id,
        utility_type: intent.utility_type.clone(),
        utility_slug: intent.utility_slug.clone(),
        amount_ngn: intent.amount_ngn,
        country_iso2: intent.country_iso2.clone(),
        product_id: Some(intent.product_id),
        settlement,
        cost_amount: intent.cost_amount,
        fulfilment_kind: Some(product.fulfilment_kind.clone()),
        address_type: payload.zec_address_type.clone(),
        zec_amount: intent.zec_amount,
        zec_rate_id: intent.zec_rate_id,
        required_confs: i32::from(required_confirmations),
        expires_at: now + Duration::minutes(state.order_expiry_minutes),
        metadata: serde_json::json!({
            "utility_slug": intent.utility_slug,
            "variation_code": intent.variation_code,
            "meter_type": intent.meter_type,
            "country_iso2": intent.country_iso2,
            "product_id": intent.product_id,
            "sealed_dispatch": true,
        }),
        variation_code: intent.variation_code.clone(),
        masked_service_ref: masked_ref.to_owned(),
        masked_customer_name: (!masked_name.is_empty()).then(|| masked_name.to_owned()),
        masked_customer_name_secret,
        sealed_blob: blob,
        sealed_kid: kid.to_owned(),
        sealed_aad,
    };

    let network = state.zcash_network.as_str();
    let mut tx = db::begin_tx(&state.pool).await.map_err(internal_err)?;
    let Some(consumed) = db::consume_order_intent_tx(&mut tx, intent.id, auth_user.user_id)
        .await
        .map_err(internal_err)?
    else {
        return Err(ApiError::conflict("intent has already been used"));
    };
    let (order_id, deposit_address) =
        db::insert_sealed_order_with_claimed_address(&mut tx, order_id, &input, network)
            .await
            .map_err(internal_err)?;
    db::set_order_user_id_tx(&mut tx, order_id, auth_user.user_id)
        .await
        .map_err(internal_err)?;
    if let Some(key) = idempotency_key {
        let hash = idempotency_hash.unwrap_or_default();
        if let Err(error) = db::set_order_idempotency_key_tx(&mut tx, order_id, key, hash).await {
            if is_idempotency_conflict(&error) {
                drop(tx);
                if let Some(existing) =
                    db::find_order_by_idempotency_key(&state.pool, auth_user.user_id, key)
                        .await
                        .map_err(internal_err)?
                {
                    verify_idempotency_request_hash(&existing, hash)?;
                    return Ok(Json(order_create_response(&existing.order)));
                }
            }
            return Err(internal_err(error));
        }
    }
    tx.commit().await.map_err(internal_err)?;

    state.observability.metrics().increment_order_creations();

    Ok(Json(CreateOrderResponse {
        order_id,
        deposit_address: deposit_address.clone(),
        zec_amount: consumed.zec_amount.round_dp(8).to_string(),
        expires_at: input.expires_at,
        qr_data: format!(
            "zcash:{deposit_address}?amount={}",
            consumed.zec_amount.round_dp(8)
        ),
        required_confirmations,
        address_type: payload.zec_address_type,
        utility_slug: input.utility_slug,
        masked_service_ref: Some(masked_ref.to_owned()),
    }))
}

#[utoipa::path(
    post,
    path = "/ops/orders/{order_id}/reveal",
    params(("order_id" = Uuid, Path, description = "Order id")),
    responses(
        (status = 200, description = "Revealed order reference", body = RevealOrderResponse),
        (status = 404, description = "Order not found", body = super::error::ErrorEnvelope),
        (status = 503, description = "Gateway unavailable", body = super::error::ErrorEnvelope)
    )
)]
pub async fn reveal_order(
    Path(order_id): Path<Uuid>,
    State(state): State<HttpState>,
) -> Result<Json<RevealOrderResponse>, ApiError> {
    let order = db::get_order_by_id(&state.pool, order_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::not_found("order not found"))?;

    let (service_ref, inputs) = match (&order.sealed_blob, &order.sealed_aad, &order.sealed_kid) {
        (Some(blob), Some(aad), Some(kid)) => {
            let client = state
                .dispatch_client
                .as_ref()
                .ok_or_else(|| ApiError::service_unavailable("sealed dispatch is not available"))?;
            let key = db::find_dispatch_key(&state.pool, kid)
                .await
                .map_err(internal_err)?
                .ok_or_else(|| ApiError::service_unavailable("sealed key is not available"))?;
            if !key.allows_dispatch_at(Utc::now()) {
                return Err(ApiError::service_unavailable("sealed key is not available"));
            }
            let revealed = client
                .sealed_reveal(&sealed::SealedRevealRelay {
                    kid: kid.clone(),
                    aad: BASE64.encode(aad),
                    blob: BASE64.encode(blob),
                })
                .await
                .map_err(sealed_error)?;
            (revealed.service_ref, revealed.inputs)
        }
        _ => {
            let secrets = state.secrets.as_deref();
            let service_ref = order
                .open_service_ref(secrets)
                .map_err(internal_err)?
                .ok_or_else(|| ApiError::not_found("no reference stored"))?;
            let inputs = order.open_inputs(secrets).map_err(internal_err)?;
            (service_ref, inputs)
        }
    };

    db::record_order_audit(
        &state.pool,
        order_id,
        "sealed_reveal",
        serde_json::json!({ "actor": "admin" }),
    )
    .await
    .map_err(internal_err)?;

    Ok(Json(RevealOrderResponse {
        order_id,
        service_ref,
        inputs,
    }))
}

fn money_from_minor(currency: CurrencyCode, amount_minor: i64) -> Result<Money, ApiError> {
    let factor = Decimal::from(10u64.pow(currency.exponent()));
    Money::new(currency, Decimal::from(amount_minor) / factor)
        .map_err(|error| ApiError::bad_request(error.to_string()))
}

fn sealed_provider_eligible(provider: &str, failover: Option<&str>) -> bool {
    let excluded = |name: &str| matches!(name, "remita" | "remita_collections");
    !excluded(provider) && failover.map(|name| !excluded(name)).unwrap_or(true)
}

fn validate_settlement_for(
    product: &db::ProductRow,
    settlement: Money,
    variation: Option<&db::ProductVariationRow>,
) -> Result<(), ApiError> {
    pricing::validate_settlement(
        &product.terms_for(variation),
        settlement,
        variation.map(|variation| variation.amount),
    )
    .map_err(pricing_error)
}

async fn sealed_gateway_available(state: &HttpState) -> bool {
    match state.dispatch_client.as_ref() {
        Some(client) => client.sealing_status().await.unwrap_or(false),
        None => false,
    }
}

async fn current_rate_for_order(
    state: &HttpState,
    now: chrono::DateTime<Utc>,
) -> Result<CurrentRate, ApiError> {
    let rate = state.rate_cache.read().await.clone();
    if rate.zec_ngn <= Decimal::ZERO {
        return Err(ApiError::internal(
            "rate data unavailable — please try again in a moment",
        ));
    }
    if now - rate.updated_at > Duration::minutes(state.rate_lock_minutes) {
        return Err(ApiError::service_unavailable(
            "the exchange rate is stale, please try again in a moment",
        ));
    }
    Ok(rate)
}

fn intent_aad(intent: &db::OrderIntentRow) -> Vec<u8> {
    sealed::AadFields {
        intent_id: &intent.id.to_string(),
        nonce_hex: &hex::encode(&intent.nonce),
        user_id: &intent.user_id.to_string(),
        product_id: &intent.product_id.to_string(),
        utility_slug: &intent.utility_slug,
        country_iso2: &intent.country_iso2,
        variation_code: intent.variation_code.as_deref(),
        meter_type: intent.meter_type.as_deref(),
        amount_minor: intent.amount_minor,
        currency: &intent.currency,
        kid: &intent.kid,
        intent_created_at: intent.created_at.timestamp(),
    }
    .encode()
}

fn sealed_error(error: ProviderError) -> ApiError {
    match error.kind {
        ProviderErrorKind::Outage | ProviderErrorKind::Transient => {
            ApiError::service_unavailable(privacy::scrub_identifier(&error.message))
        }
        _ => ApiError::bad_request(privacy::scrub_identifier(&error.message)),
    }
}

pub(crate) struct ResolvedProduct {
    pub product: db::ProductRow,
    pub variation: Option<db::ProductVariationRow>,
}

pub(crate) async fn resolve_product(
    state: &HttpState,
    payload: &CreateOrderRequest,
) -> Result<ResolvedProduct, ApiError> {
    let product = match payload.product_id {
        Some(product_id) => db::find_product_by_id(&state.pool, product_id)
            .await
            .map_err(internal_err)?,
        None => {
            let country = payload
                .country_iso2
                .as_deref()
                .unwrap_or(DEFAULT_COUNTRY_ISO2);
            db::find_product_by_country_slug(&state.pool, country, payload.utility_slug.trim())
                .await
                .map_err(internal_err)?
        }
    };

    let Some(product) = product else {
        return Err(ApiError::bad_request("product_unavailable"));
    };

    if !product.enabled || !product.country_enabled {
        return Err(ApiError::bad_request("product_unavailable"));
    }

    if product.provider == crate::integrations::dtone::PROVIDER_NAME
        && product.country_iso2 != DEFAULT_COUNTRY_ISO2
    {
        let max_age = i64::from(state.catalogue_max_age_minutes);
        if Utc::now() - product.synced_at > Duration::minutes(max_age) {
            return Err(ApiError::service_unavailable(
                "the product price list is stale, try again shortly",
            ));
        }
    }

    let variation = match payload.variation_code.as_deref() {
        Some(code) => {
            let variation = db::find_product_variation(&state.pool, product.id, code)
                .await
                .map_err(internal_err)?;
            match variation {
                Some(variation) if variation.enabled => Some(variation),
                _ => {
                    return Err(ApiError::bad_request("that variation is not available"));
                }
            }
        }
        None => None,
    };

    Ok(ResolvedProduct { product, variation })
}

fn request_settlement(payload: &CreateOrderRequest) -> Result<Money, ApiError> {
    if let Some(settlement) = &payload.settlement {
        let currency = CurrencyCode::from_iso(&settlement.currency)
            .ok_or_else(|| ApiError::bad_request("unsupported settlement currency"))?;
        return Money::from_major(currency, &settlement.amount)
            .map_err(|error| ApiError::bad_request(error.to_string()));
    }

    let amount_ngn = payload
        .amount_ngn
        .ok_or_else(|| ApiError::bad_request("amount_ngn or settlement is required"))?;

    Money::from_ngn_whole(amount_ngn).map_err(|error| ApiError::bad_request(error.to_string()))
}

fn pricing_error(error: pricing::PricingError) -> ApiError {
    match error {
        pricing::PricingError::ProductUnavailable => ApiError::bad_request("product_unavailable"),
        pricing::PricingError::CatalogueStale => {
            ApiError::service_unavailable("the product price list is stale, try again shortly")
        }
        other => ApiError::bad_request(other.to_string()),
    }
}

async fn resolve_school_fee_settlement(
    state: &HttpState,
    payload: &CreateOrderRequest,
) -> Result<Money, ApiError> {
    let reference = payload.service_ref.trim();
    if !is_rrr(reference) {
        return Err(ApiError::bad_request(
            "school fees need a 12 digit Remita RRR",
        ));
    }

    let client = state
        .dispatch_client
        .as_ref()
        .ok_or_else(|| ApiError::internal("school fees are not configured"))?;

    let request = ValidateRefRequest {
        service_id: payload.utility_slug.clone(),
        billers_code: reference.to_owned(),
        meter_type: None,
    };

    let details = client
        .validate_reference("school_fees", &request)
        .await
        .map_err(remita_lookup_error)?;

    if !details.is_valid {
        return Err(ApiError::bad_request("that RRR is not payable"));
    }

    let looked_up = details
        .settlement
        .ok_or_else(|| ApiError::bad_request("could not read the amount on that RRR"))?;

    if looked_up.currency() != CurrencyCode::Ngn {
        return Err(ApiError::bad_request("that RRR is not in naira"));
    }

    if looked_up.amount() <= Decimal::ZERO {
        return Err(ApiError::bad_request("that RRR has no amount"));
    }

    if looked_up.amount() > Decimal::from(pricing::MAX_ORDER_AMOUNT_NGN) {
        return Err(ApiError::bad_request(format!(
            "school fees above {} naira are not supported",
            pricing::MAX_ORDER_AMOUNT_NGN
        )));
    }

    if let Some(client_amount) = payload.amount_ngn
        && Decimal::from(client_amount) != looked_up.amount()
    {
        tracing::info!(
            client_amount,
            looked_up_amount = %looked_up.amount(),
            "school fees amount taken from the RRR lookup"
        );
    }

    Ok(looked_up)
}

fn velocity_key(utility_type: &str, utility_slug: &str, service_ref: &str) -> String {
    let part = |value: &str, max: usize| {
        value
            .trim()
            .chars()
            .take(max)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    format!(
        "{}:{}:{}",
        part(utility_type, 32),
        part(utility_slug, 32),
        part(service_ref, 64)
    )
}

async fn enforce_service_ref_velocity(
    state: &HttpState,
    payload: &CreateOrderRequest,
) -> Result<chrono::DateTime<Utc>, ApiError> {
    let now = Utc::now();
    let (window_minutes, max_requests) = match payload.utility_type.as_str() {
        "airtime" | "data" => (10_i64, 8_usize),
        "dstv" | "gotv" | "startimes" | "showmax" | "electricity" => (30_i64, 4_usize),
        "school_fees" | "waec" | "jamb" => (60_i64, 2_usize),
        _ => (10_i64, 5_usize),
    };

    let key = velocity_key(
        &payload.utility_type,
        &payload.utility_slug,
        &payload.service_ref,
    );

    let mut tracker = state.service_ref_velocity.write().await;
    if tracker.len() > 10_000 {
        let cutoff = now - Duration::minutes(60);
        tracker.retain(|_, timestamps| timestamps.iter().any(|timestamp| *timestamp >= cutoff));
    }
    let entries = tracker.entry(key).or_default();
    let cutoff = now - Duration::minutes(window_minutes);
    entries.retain(|timestamp| *timestamp >= cutoff);

    if entries.len() >= max_requests {
        return Err(ApiError::too_many_requests(
            "service_ref velocity limit exceeded",
        ));
    }

    entries.push(now);
    Ok(now)
}

async fn release_service_ref_velocity(
    state: &HttpState,
    payload: &CreateOrderRequest,
    recorded_at: chrono::DateTime<Utc>,
) {
    let key = velocity_key(
        &payload.utility_type,
        &payload.utility_slug,
        &payload.service_ref,
    );
    let mut tracker = state.service_ref_velocity.write().await;
    if let Some(entries) = tracker.get_mut(&key)
        && let Some(index) = entries
            .iter()
            .rposition(|timestamp| *timestamp == recorded_at)
    {
        entries.remove(index);
    }
}

async fn enforce_velocity_bucket(
    state: &HttpState,
    key: String,
    limit: usize,
) -> Result<(), ApiError> {
    let now = Utc::now();
    let cutoff = now - Duration::minutes(60);

    let mut tracker = state.validate_velocity.write().await;
    if tracker.len() > 10_000 {
        tracker.retain(|_, timestamps| timestamps.iter().any(|timestamp| *timestamp >= cutoff));
    }
    let entries = tracker.entry(key).or_default();
    entries.retain(|timestamp| *timestamp >= cutoff);

    if entries.len() >= limit {
        return Err(ApiError::too_many_requests(
            "too many lookups, try again later",
        ));
    }

    entries.push(now);
    Ok(())
}

async fn enforce_validate_velocity(state: &HttpState, user_id: Uuid) -> Result<(), ApiError> {
    enforce_velocity_bucket(state, format!("validate:{user_id}"), 30).await
}

async fn enforce_intent_velocity(state: &HttpState, user_id: Uuid) -> Result<(), ApiError> {
    enforce_velocity_bucket(state, format!("intent:{user_id}"), 60).await
}

#[utoipa::path(
    get,
    path = "/api/v1/orders/{order_id}",
    params(("order_id" = Uuid, Path, description = "Order id")),
    responses(
        (status = 200, description = "Order status", body = OrderStatusResponse),
        (status = 403, description = "Not the order owner", body = super::error::ErrorEnvelope),
        (status = 404, description = "Order not found", body = super::error::ErrorEnvelope),
        (status = 500, description = "Internal error", body = super::error::ErrorEnvelope)
    )
)]
pub async fn get_order(
    Path(order_id): Path<Uuid>,
    Extension(auth_user): Extension<crate::http::mw::AuthenticatedUser>,
    Query(query): Query<CurrencyQuery>,
    State(state): State<HttpState>,
) -> Result<Json<OrderStatusResponse>, ApiError> {
    let order = db::get_order_by_id(&state.pool, order_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::not_found("order not found"))?;

    let is_owner = order_matches_user(&order, &auth_user);

    if !is_owner {
        return Err(ApiError::forbidden("access denied"));
    }

    let status = order.status().map_err(internal_err)?;
    let secrets = state.secrets.as_deref();

    let service_ref = open_or_none(order.id, "service_ref", order.open_service_ref(secrets))
        .filter(|value| !value.is_empty());
    let delivery_token = open_or_none(
        order.id,
        "delivery_token",
        order.open_delivery_token(secrets),
    );

    let display = display_money(
        &state,
        Some(&auth_user),
        query.currency.as_deref(),
        Money::from_ngn_whole(order.amount_ngn).ok(),
    )
    .await;

    Ok(Json(OrderStatusResponse {
        order_id: order.id,
        status,
        confirmations: u16::try_from(order.confirmations).unwrap_or(u16::MAX),
        required_confirmations: u16::try_from(order.required_confs).unwrap_or(u16::MAX),
        total_received: order
            .total_received
            .map(|value| value.round_dp(8).to_string()),
        utility_type: order.utility_type,
        utility_slug: order.utility_slug,
        service_ref,
        masked_service_ref: order.masked_service_ref.clone(),
        amount_ngn: order.amount_ngn,
        zec_amount: order.zec_amount.round_dp(8).to_string(),
        deposit_address: order.deposit_address.clone(),
        qr_data: format!(
            "zcash:{}?amount={}",
            order.deposit_address,
            order.zec_amount.round_dp(8)
        ),
        address_type: order.address_type.clone(),
        expires_at: order.expires_at,
        completed_at: order.completed_at,
        delivery_token,
        failure_code: order.failure_code,
        failure_message: order.failure_message,
        txid: order.txid.clone(),
        receipt_url: order
            .metadata
            .get("receipt_url")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
        settlement: order.settlement.map(MoneyDto::from_money),
        fulfilment_kind: order.fulfilment_kind.unwrap_or_default(),
        display,
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/orders/{order_id}/cancel",
    params(("order_id" = Uuid, Path, description = "Order id")),
    responses(
        (status = 200, description = "Order cancelled", body = CancelOrderResponse),
        (status = 403, description = "Not the order owner", body = super::error::ErrorEnvelope),
        (status = 404, description = "Order not found", body = super::error::ErrorEnvelope),
        (status = 409, description = "Invalid status for cancel", body = super::error::ErrorEnvelope),
        (status = 500, description = "Internal error", body = super::error::ErrorEnvelope)
    )
)]
pub async fn cancel_order(
    Path(order_id): Path<Uuid>,
    Extension(auth_user): Extension<crate::http::mw::AuthenticatedUser>,
    State(state): State<HttpState>,
) -> Result<Json<CancelOrderResponse>, ApiError> {
    let order = db::get_order_by_id(&state.pool, order_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::not_found("order not found"))?;

    let is_owner = order_matches_user(&order, &auth_user);

    if !is_owner {
        return Err(ApiError::forbidden("access denied"));
    }

    match db::cancel_unpaid_order(&state.pool, order_id)
        .await
        .map_err(internal_err)?
    {
        db::CancelOutcome::Cancelled => {}
        db::CancelOutcome::PaymentSeen => {
            return Err(ApiError::conflict(
                "a payment has been detected for this order; wait for it to confirm",
            ));
        }
        db::CancelOutcome::InvalidStatus => {
            return Err(ApiError::conflict(
                "order can only be cancelled in awaiting_payment",
            ));
        }
    }

    db::cancel_gift_by_order_id(&state.pool, order_id)
        .await
        .map_err(internal_err)?;

    let _ = state
        .ws_hub
        .broadcast_event(order_id, &WsOrderEvent::Cancelled)
        .await;

    Ok(Json(CancelOrderResponse { success: true }))
}

pub async fn stream_order(
    Path(order_id): Path<Uuid>,
    Extension(auth_user): Extension<crate::http::mw::AuthenticatedUser>,
    State(state): State<HttpState>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let order = db::get_order_by_id(&state.pool, order_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::not_found("order not found"))?;

    let is_owner = order_matches_user(&order, &auth_user);

    if !is_owner {
        return Err(ApiError::forbidden("access denied"));
    }

    let hub = state.ws_hub.clone();
    let secrets = state.secrets.as_deref();
    let initial_event = map_status_to_event(&order, secrets);

    Ok(ws.on_upgrade(move |socket| ws::serve_connection(hub, order_id, socket, initial_event)))
}

#[utoipa::path(
    get,
    path = "/api/v1/rates/current",
    responses(
        (status = 200, description = "Current rate", body = RateResponse),
        (status = 500, description = "Internal error", body = super::error::ErrorEnvelope)
    )
)]
pub async fn get_current_rate(
    Query(query): Query<CurrencyQuery>,
    State(state): State<HttpState>,
) -> Result<Json<RateResponse>, ApiError> {
    let CurrentRate {
        zec_ngn,
        zec_usd,
        usd_ngn,
        usd_kes,
        usd_ghs,
        usd_zar,
        usd_egp,
        updated_at,
    } = state.rate_cache.read().await.clone();
    let valid_until = updated_at + Duration::minutes(state.rate_lock_minutes);

    let fx = match db::list_fx_rates(&state.pool).await {
        Ok(rows) => rows
            .into_iter()
            .filter(|row| FX_QUOTES.iter().any(|code| code.iso() == row.quote))
            .map(|row| FxQuoteResponse {
                quote: row.quote,
                per_usd: row.per_usd.to_string(),
                fetched_at: row.fetched_at,
            })
            .collect(),
        Err(error) => {
            tracing::warn!(error = %error, "fx rate list read failed");
            Vec::new()
        }
    };

    let display = display_money(
        &state,
        None,
        query.currency.as_deref(),
        Money::new_rounded(CurrencyCode::Ngn, usd_ngn).ok(),
    )
    .await;

    Ok(Json(RateResponse {
        zec_ngn: zec_ngn.round_dp(4).to_string(),
        zec_usd: zec_usd.round_dp(4).to_string(),
        usd_ngn: usd_ngn.round_dp(4).to_string(),
        usd_kes: usd_kes.round_dp(4).to_string(),
        usd_ghs: usd_ghs.round_dp(4).to_string(),
        usd_zar: usd_zar.round_dp(4).to_string(),
        usd_egp: usd_egp.round_dp(4).to_string(),
        updated_at,
        valid_until,
        fx,
        display,
    }))
}

#[utoipa::path(
    get,
    path = "/ops/health/live",
    responses((status = 200, description = "Liveness probe"))
)]
pub async fn health_live() -> StatusCode {
    StatusCode::OK
}

pub async fn health_ready(State(state): State<HttpState>) -> Json<ReadinessReport> {
    Json(build_readiness_report(&state).await)
}

pub async fn metrics(State(state): State<HttpState>) -> Result<String, ApiError> {
    let mut payload = state.observability.metrics().render_prometheus().await;
    if let Some(client) = &state.dispatch_client
        && let Ok(provider_metrics) = client.provider_metrics().await
    {
        payload = payload
            .lines()
            .filter(|line| !line.starts_with("provider_"))
            .collect::<Vec<_>>()
            .join("\n");
        payload.push('\n');
        payload.push_str(&provider_metrics);
    }
    Ok(payload)
}

pub async fn alerts(State(state): State<HttpState>) -> Json<Vec<AlertState>> {
    let readiness = build_readiness_report(&state).await;
    let rate_last_updated = state.rate_cache.read().await.updated_at;
    let alerts = state
        .observability
        .evaluate_alerts(&readiness, rate_last_updated)
        .await;
    Json(alerts)
}

#[utoipa::path(
    post,
    path = "/api/v1/utilities/{slug}/validate",
    params(
        ("slug" = String, Path, description = "Utility provider slug")
    ),
    request_body = ValidateUtilityRequest,
    responses(
        (status = 200, description = "Validation result", body = UtilityValidateResponse),
        (status = 400, description = "Missing reference", body = super::error::ErrorEnvelope),
        (status = 429, description = "Too many lookups", body = super::error::ErrorEnvelope),
        (status = 500, description = "Internal error", body = super::error::ErrorEnvelope)
    )
)]
pub async fn validate_utility_reference(
    Path(slug): Path<String>,
    Extension(auth): Extension<AuthenticatedUser>,
    State(state): State<HttpState>,
    Json(payload): Json<ValidateUtilityRequest>,
) -> Result<Json<UtilityValidateResponse>, ApiError> {
    validate_reference_core(&state, auth.user_id, slug, payload).await
}

async fn validate_reference_core(
    state: &HttpState,
    user_id: Uuid,
    slug: String,
    payload: ValidateUtilityRequest,
) -> Result<Json<UtilityValidateResponse>, ApiError> {
    enforce_validate_velocity(state, user_id).await?;

    if payload.reference.trim().is_empty() {
        return Err(ApiError::bad_request("reference is required"));
    }

    let utility_type = slug_to_utility_type(&slug);
    let country = db::find_product_by_country_slug(&state.pool, DEFAULT_COUNTRY_ISO2, &slug)
        .await
        .ok()
        .flatten()
        .map(|product| product.country_iso2)
        .unwrap_or_else(|| String::from(DEFAULT_COUNTRY_ISO2));
    let reference = service_ref::normalize(&country, &utility_type, &payload.reference)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;

    if utility_type == "school_fees" && !is_rrr(&reference) {
        return Err(ApiError::bad_request(
            "school fees need a 12 digit Remita RRR",
        ));
    }

    if let Some(client) = &state.dispatch_client {
        let request = crate::integrations::utility_provider::ValidateRefRequest {
            service_id: slug.clone(),
            billers_code: reference.clone(),
            meter_type: payload.meter_type.clone(),
        };
        match client.validate_reference(&utility_type, &request).await {
            Ok(response) => {
                let settlement = response.settlement;
                let amount_ngn =
                    settlement.and_then(|settlement| settlement.amount().ceil().to_i64());
                let display =
                    display_money(state, None, payload.currency.as_deref(), settlement).await;

                return Ok(Json(UtilityValidateResponse {
                    valid: response.is_valid,
                    customer_name: response
                        .customer_name
                        .as_deref()
                        .map(privacy::mask_name)
                        .filter(|masked| !masked.is_empty()),
                    amount_ngn,
                    biller_name: response.biller_name,
                    product_name: response.product_name,
                    reference: response.reference,
                    display,
                }));
            }
            Err(error) if utility_type == "school_fees" => {
                return Err(remita_lookup_error(error));
            }
            Err(_) => {
                return Err(ApiError::service_unavailable(
                    "the provider could not verify that account, try again",
                ));
            }
        }
    }

    let valid = !utility_type.is_empty();
    let display = display_money(state, None, payload.currency.as_deref(), None).await;

    Ok(Json(UtilityValidateResponse {
        valid,
        customer_name: None,
        amount_ngn: None,
        biller_name: None,
        product_name: None,
        reference: None,
        display,
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/utilities/{slug}/variations",
    params(
        ("slug" = String, Path, description = "Utility provider slug")
    ),
    responses(
        (status = 200, description = "Variations list", body = [UtilityVariationItem]),
        (status = 500, description = "Internal error", body = super::error::ErrorEnvelope)
    )
)]
pub async fn list_utility_variations(
    Path(slug): Path<String>,
    State(state): State<HttpState>,
) -> Result<Json<Vec<UtilityVariationItem>>, ApiError> {
    let utility_type = slug_to_utility_type(&slug);

    if let Some(client) = &state.dispatch_client
        && let Ok(variations) = client.service_variations(&utility_type, &slug).await
    {
        return Ok(Json(
            variations
                .into_iter()
                .map(|v| UtilityVariationItem {
                    variation_code: v.variation_code,
                    name: v.name,
                    amount: v.amount,
                })
                .collect(),
        ));
    }

    Ok(Json(Vec::new()))
}

fn validate_create_order_payload(payload: &CreateOrderRequest) -> Result<(), ApiError> {
    if payload.utility_type.trim().is_empty() {
        return Err(ApiError::bad_request("utility_type is required"));
    }
    if !matches!(
        payload.utility_type.as_str(),
        "airtime"
            | "data"
            | "dstv"
            | "gotv"
            | "startimes"
            | "showmax"
            | "electricity"
            | "water"
            | "gas"
            | "school_fees"
            | "waec"
            | "jamb"
            | "television"
            | "internet"
            | "landline"
            | "voip"
            | "ai_credit"
    ) {
        return Err(ApiError::bad_request("unsupported utility_type"));
    }
    if payload.utility_slug.trim().is_empty() {
        return Err(ApiError::bad_request("utility_slug is required"));
    }
    if payload.amount_ngn.is_some() && payload.settlement.is_some() {
        return Err(ApiError::bad_request(
            "send either amount_ngn or settlement, not both",
        ));
    }
    if let Some(amount_ngn) = payload.amount_ngn
        && amount_ngn <= 0
    {
        return Err(ApiError::bad_request("amount_ngn must be greater than 0"));
    }
    if payload.zec_address_type != "shielded" {
        return Err(ApiError::bad_request(
            "transparent addresses are not available yet, choose shielded",
        ));
    }
    if let Some(meter_type) = payload.meter_type.as_deref()
        && !matches!(meter_type, "prepaid" | "postpaid")
    {
        return Err(ApiError::bad_request(
            "meter_type must be prepaid or postpaid",
        ));
    }
    if let Some(country) = payload.country_iso2.as_deref()
        && (country.len() != 2 || !country.chars().all(|c| c.is_ascii_alphabetic()))
    {
        return Err(ApiError::bad_request(
            "country_iso2 must be a two letter code",
        ));
    }
    Ok(())
}

pub(crate) fn generate_token(length: usize) -> String {
    rand::rng()
        .sample_iter(&Alphanumeric)
        .take(length)
        .map(char::from)
        .collect()
}

async fn build_readiness_report(state: &HttpState) -> ReadinessReport {
    let db_probe = match probe_db_connectivity(&state.pool).await {
        Ok(()) => ProbeStatus {
            healthy: true,
            detail: String::from("database connectivity ok"),
        },
        Err(error) => ProbeStatus {
            healthy: false,
            detail: format!("database probe failed: {error}"),
        },
    };

    let zcash_probe = match &state.zcash_client {
        Some(client) => match client.get_blockchain_info().await {
            Ok(info) => {
                state
                    .observability
                    .metrics()
                    .set_zcash_sync_lag_blocks(info.headers.saturating_sub(info.blocks));
                ProbeStatus {
                    healthy: info.chain == state.zcash_expected_chain,
                    detail: format!(
                        "chain={} verification_progress={:.4}",
                        info.chain, info.verification_progress
                    ),
                }
            }
            Err(error) => ProbeStatus {
                healthy: false,
                detail: format!("zcash client probe failed: {error}"),
            },
        },
        None => ProbeStatus {
            healthy: false,
            detail: String::from("zcash client unavailable"),
        },
    };

    let rate_updated_at = state.rate_cache.read().await.updated_at;
    let rate_age_seconds = (Utc::now() - rate_updated_at).num_seconds();
    let rate_probe = ProbeStatus {
        healthy: rate_age_seconds <= 300,
        detail: format!("rate age seconds={rate_age_seconds}"),
    };

    let jobs_registry = state.observability.jobs();
    let stale_jobs = jobs_registry.stale_jobs(180);
    let jobs_probe = ProbeStatus {
        healthy: jobs_registry.has_any_heartbeat() && stale_jobs.is_empty(),
        detail: if stale_jobs.is_empty() {
            String::from("job heartbeats healthy")
        } else {
            format!("stale jobs: {}", stale_jobs.join(","))
        },
    };

    let ready = db_probe.healthy && zcash_probe.healthy && rate_probe.healthy && jobs_probe.healthy;

    ReadinessReport {
        db: db_probe,
        zcash: zcash_probe,
        rate_cache: rate_probe,
        jobs: jobs_probe,
        ready,
    }
}

async fn probe_db_connectivity(pool: &PgPool) -> anyhow::Result<()> {
    sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(pool)
        .await?;
    Ok(())
}

fn order_matches_user(order: &OrderRow, user: &crate::http::mw::AuthenticatedUser) -> bool {
    order.user_id == Some(user.user_id)
}

fn map_status_to_event(order: &OrderRow, secrets: Option<&Secrets>) -> Option<WsOrderEvent> {
    match order.status().ok()? {
        OrderStatus::AwaitingPayment => None,
        OrderStatus::PaymentDetected => Some(WsOrderEvent::PaymentDetected {
            confirmations: u16::try_from(order.confirmations).unwrap_or(u16::MAX),
            required: u16::try_from(order.required_confs).unwrap_or(u16::MAX),
        }),
        OrderStatus::PaymentConfirmed => Some(WsOrderEvent::PaymentConfirmed {
            confirmations: u16::try_from(order.confirmations).unwrap_or(u16::MAX),
        }),
        OrderStatus::AwaitingClaim => Some(WsOrderEvent::AwaitingClaim),
        OrderStatus::UtilityDispatching => Some(WsOrderEvent::Dispatching),
        OrderStatus::Completed => Some(WsOrderEvent::Completed {
            delivery_token: open_or_none(
                order.id,
                "delivery_token",
                order.open_delivery_token(secrets),
            ),
            reference: order.id.to_string(),
        }),
        OrderStatus::Expired => Some(WsOrderEvent::Expired),
        OrderStatus::Failed => Some(WsOrderEvent::Failed {
            reason: String::from("order_failed"),
        }),
        OrderStatus::FlaggedForReview => Some(WsOrderEvent::Flagged {
            reason: String::from("flagged_for_review"),
        }),
        OrderStatus::Cancelled => Some(WsOrderEvent::Cancelled),
        OrderStatus::Reversed => Some(WsOrderEvent::Reversed),
    }
}

fn internal_err(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(error = %error, "internal error");
    ApiError::internal("something went wrong on our side. Try again.")
}

fn open_or_none(
    order_id: Uuid,
    field: &str,
    value: anyhow::Result<Option<String>>,
) -> Option<String> {
    match value {
        Ok(value) => value,
        Err(error) => {
            tracing::error!(
                order_id = %order_id,
                field,
                error = %error,
                "a sealed order field could not be opened"
            );
            None
        }
    }
}

fn remita_lookup_error(error: ProviderError) -> ApiError {
    match error.kind {
        ProviderErrorKind::Permanent => {
            tracing::warn!(detail = %error.message, "remita rejected the rrr lookup");
            ApiError::bad_request("we could not pay that RRR. Check the RRR and try again")
        }
        ProviderErrorKind::Transient | ProviderErrorKind::Outage => {
            tracing::warn!(detail = %error.message, "remita lookup unavailable");
            ApiError::service_unavailable("Remita is unavailable. Try again shortly.")
        }
        ProviderErrorKind::Unauthorized | ProviderErrorKind::InvalidResponse => {
            tracing::error!(detail = %error.message, "remita lookup failed");
            ApiError::service_unavailable("School fees are temporarily unavailable.")
        }
    }
}

fn is_rrr(reference: &str) -> bool {
    reference.len() == 12 && reference.chars().all(|c| c.is_ascii_digit())
}

pub(crate) fn normalize_idempotency_key(key: Option<&str>) -> Result<Option<String>, ApiError> {
    match key.map(str::trim) {
        None | Some("") => Ok(None),
        Some(key)
            if key.len() <= 64
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            Ok(Some(key.to_owned()))
        }
        Some(_) => Err(ApiError::bad_request("invalid idempotency_key")),
    }
}

pub(crate) fn idempotency_request_hash(
    scope: &str,
    value: &serde_json::Value,
) -> Result<String, ApiError> {
    let serialized = serde_json::to_vec(value).map_err(internal_err)?;
    let mut hasher = Sha256::new();
    hasher.update(scope.as_bytes());
    hasher.update(b"\n");
    hasher.update(serialized);
    Ok(hex::encode(hasher.finalize()))
}

async fn create_order_fingerprint(
    state: &HttpState,
    payload: &CreateOrderRequest,
) -> Result<String, ApiError> {
    if let Some(intent_id) = payload.intent_id
        && let Some(intent) = db::find_order_intent(&state.pool, intent_id)
            .await
            .map_err(internal_err)?
    {
        return idempotency_request_hash(
            "order",
            &serde_json::json!({
                "sealed": true,
                "intent_product_id": intent.product_id,
                "intent_country_iso2": intent.country_iso2,
                "intent_variation_code": intent.variation_code,
                "intent_meter_type": intent.meter_type,
                "intent_amount_minor": intent.amount_minor,
                "intent_currency": intent.currency,
                "zec_address_type": payload.zec_address_type,
                "masked_ref": payload.masked_ref,
                "masked_name": payload.masked_name,
            }),
        );
    }

    idempotency_request_hash(
        "order",
        &serde_json::json!({
            "utility_type": payload.utility_type.trim(),
            "utility_slug": payload.utility_slug.trim(),
            "service_ref": payload.service_ref.trim(),
            "amount_ngn": payload.amount_ngn,
            "zec_address_type": payload.zec_address_type,
            "variation_code": payload.variation_code,
            "meter_type": payload.meter_type,
            "country_iso2": payload.country_iso2,
            "product_id": payload.product_id,
            "settlement": payload.settlement.as_ref().map(|settlement| serde_json::json!({
                "currency": settlement.currency,
                "amount": settlement.amount,
            })),
            "inputs": &payload.inputs,
            "masked_ref": payload.masked_ref,
            "masked_name": payload.masked_name,
        }),
    )
}

pub(crate) fn verify_idempotency_request_hash(
    existing: &db::IdempotentOrder,
    expected: &str,
) -> Result<(), ApiError> {
    if existing.request_hash.as_deref() != Some(expected) {
        return Err(ApiError::conflict(
            "idempotency_key was already used with a different request",
        ));
    }
    Ok(())
}

pub(crate) fn order_create_response(order: &OrderRow) -> CreateOrderResponse {
    CreateOrderResponse {
        order_id: order.id,
        deposit_address: order.deposit_address.clone(),
        zec_amount: order.zec_amount.round_dp(8).to_string(),
        expires_at: order.expires_at,
        qr_data: format!(
            "zcash:{}?amount={}",
            order.deposit_address,
            order.zec_amount.round_dp(8)
        ),
        required_confirmations: u16::try_from(order.required_confs).unwrap_or(u16::MAX),
        address_type: order.address_type.clone(),
        utility_slug: order.utility_slug.clone(),
        masked_service_ref: order.masked_service_ref.clone(),
    }
}

pub(crate) fn is_idempotency_conflict(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<sqlx::Error>()
        .and_then(|error| match error {
            sqlx::Error::Database(database) => database
                .constraint()
                .map(|name| name == "ux_orders_user_idempotency"),
            _ => None,
        })
        .unwrap_or(false)
}

fn is_school_fee_rrr_conflict(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<sqlx::Error>()
        .and_then(|error| match error {
            sqlx::Error::Database(database) => database
                .constraint()
                .map(|name| name == "ux_orders_active_school_fee_hmac"),
            _ => None,
        })
        .unwrap_or(false)
}

pub async fn webhook_inlomax(
    State(state): State<HttpState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    let Some(verifier) = &state.webhook_verifier else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE);
    };

    if !verifier.verify_webhook("inlomax", &headers, &body) {
        return Err(ApiError::forbidden("invalid webhook signature"));
    }

    let event = match verifier.parse_webhook_event("inlomax", &body) {
        Ok(event) => event,
        Err(error) if matches!(error.kind, ProviderErrorKind::Outage) => {
            return Ok(StatusCode::SERVICE_UNAVAILABLE);
        }
        Err(error) => return Err(internal_err(error)),
    };

    let order_id = if let Ok(id) = Uuid::parse_str(&event.provider_request_id) {
        Some(id)
    } else {
        match db::find_order_by_provider_reference(&state.pool, &event.provider_request_id).await {
            Ok(order) => order.map(|order| order.id),
            Err(error) => return Err(internal_err(error)),
        }
    };

    let Some(order_id) = order_id else {
        tracing::warn!(reference = %event.provider_request_id, "inlomax webhook reference does not match any order");
        return Ok(StatusCode::OK);
    };

    match event.status {
        ProviderTxnStatus::Delivered => {
            match db::complete_order(
                &state.pool,
                state.secrets.as_deref(),
                order_id,
                event.token.as_deref(),
                Some(event.provider_request_id.as_str()),
            )
            .await
            {
                Ok(true) => {
                    let _ = state
                        .ws_hub
                        .broadcast_event(
                            order_id,
                            &WsOrderEvent::Completed {
                                delivery_token: event.token,
                                reference: order_id.to_string(),
                            },
                        )
                        .await;
                    notify_webhook_terminal(&state, order_id, true).await;
                }
                Ok(false) => {
                    tracing::warn!(order_id = %order_id, "completion matched no dispatching order");
                }
                Err(error) => {
                    tracing::warn!(order_id = %order_id, error = %error, "completion failed");
                }
            }
        }
        ProviderTxnStatus::Failed => match db::fail_order(&state.pool, order_id).await {
            Ok(true) => {
                let _ = state
                    .ws_hub
                    .broadcast_event(
                        order_id,
                        &WsOrderEvent::Failed {
                            reason: String::from("provider_failed_webhook"),
                        },
                    )
                    .await;
                notify_webhook_terminal(&state, order_id, false).await;
            }
            Ok(false) => {
                tracing::warn!(order_id = %order_id, "failure matched no dispatching order");
            }
            Err(error) => {
                tracing::warn!(order_id = %order_id, error = %error, "failure failed");
            }
        },
        ProviderTxnStatus::Pending | ProviderTxnStatus::NotFound => {}
        ProviderTxnStatus::Reversed => {
            tracing::warn!(
                order_id = %order_id,
                "provider reported a reversal, only the dtone callback applies reversals"
            );
        }
    }

    Ok(StatusCode::OK)
}

pub async fn webhook_vtpass(
    State(state): State<HttpState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    let Some(verifier) = &state.webhook_verifier else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE);
    };

    if !verifier.verify_webhook("vtpass", &headers, &body) {
        return Err(ApiError::forbidden("invalid webhook signature"));
    }

    let event = match verifier.parse_webhook_event("vtpass", &body) {
        Ok(event) => event,
        Err(error) if matches!(error.kind, ProviderErrorKind::Outage) => {
            return Err(ApiError::internal("provider unavailable"));
        }
        Err(error) => return Err(internal_err(error)),
    };

    let order_id = if let Ok(id) = Uuid::parse_str(&event.provider_request_id) {
        Some(id)
    } else {
        match db::find_order_by_provider_reference(&state.pool, &event.provider_request_id).await {
            Ok(order) => order.map(|order| order.id),
            Err(error) => return Err(internal_err(error)),
        }
    };

    let Some(order_id) = order_id else {
        tracing::warn!(
            reference = %event.provider_request_id,
            "vtpass webhook reference does not match any order"
        );
        return Ok(StatusCode::NOT_FOUND);
    };

    match event.status {
        ProviderTxnStatus::Delivered => {
            match db::complete_order(
                &state.pool,
                state.secrets.as_deref(),
                order_id,
                event.token.as_deref(),
                Some(event.provider_request_id.as_str()),
            )
            .await
            {
                Ok(true) => {
                    let _ = state
                        .ws_hub
                        .broadcast_event(
                            order_id,
                            &WsOrderEvent::Completed {
                                delivery_token: event.token,
                                reference: order_id.to_string(),
                            },
                        )
                        .await;
                    notify_webhook_terminal(&state, order_id, true).await;
                }
                Ok(false) => {
                    tracing::warn!(order_id = %order_id, "completion matched no dispatching order");
                }
                Err(error) => {
                    tracing::warn!(order_id = %order_id, error = %error, "completion failed");
                }
            }
        }
        ProviderTxnStatus::Failed => match db::fail_order(&state.pool, order_id).await {
            Ok(true) => {
                let _ = state
                    .ws_hub
                    .broadcast_event(
                        order_id,
                        &WsOrderEvent::Failed {
                            reason: String::from("provider_failed_webhook"),
                        },
                    )
                    .await;
                notify_webhook_terminal(&state, order_id, false).await;
            }
            Ok(false) => {
                tracing::warn!(order_id = %order_id, "failure matched no dispatching order");
            }
            Err(error) => {
                tracing::warn!(order_id = %order_id, error = %error, "failure failed");
            }
        },
        ProviderTxnStatus::Pending | ProviderTxnStatus::NotFound => {}
        ProviderTxnStatus::Reversed => {
            tracing::warn!(
                order_id = %order_id,
                "provider reported a reversal, only the dtone callback applies reversals"
            );
        }
    }

    Ok(StatusCode::OK)
}

pub async fn webhook_dtone(
    State(state): State<HttpState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<StatusCode, ApiError> {
    let Some(verifier) = state.webhook_verifier.as_ref() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE);
    };
    let Some(dtone) = verifier.dtone() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE);
    };

    if !dtone.verify_webhook(&headers, &body) {
        return Err(ApiError::unauthorized("invalid dtone callback credentials"));
    }

    if !callback_address_allowed(dtone.as_ref(), peer, &headers) {
        tracing::warn!("dtone callback rejected from an address outside DTONE_CALLBACK_IPS");
        return Err(ApiError::unauthorized(
            "callback address is not allowlisted",
        ));
    }

    let hint = dtone
        .parse_callback(&body)
        .map_err(|_| ApiError::bad_request("invalid dtone callback body"))?;

    let Some(client) = state.dispatch_client.as_ref() else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE);
    };

    let transaction = match client.dtone_requery(&hint.external_id).await {
        Ok(Some(transaction)) => transaction,
        Ok(None) => {
            tracing::warn!(
                external_id = %hint.external_id,
                "dtone callback requery found no transaction"
            );
            return Ok(StatusCode::OK);
        }
        Err(error) => {
            state
                .observability
                .metrics()
                .record_provider_error(crate::integrations::dtone::PROVIDER_NAME);
            tracing::warn!(
                external_id = %hint.external_id,
                error = %error,
                "dtone callback requery failed, leaving the order untouched"
            );
            return Err(ApiError::service_unavailable("dtone requery failed"));
        }
    };

    let Some(class_id) = transaction.class_id else {
        tracing::warn!(
            external_id = %hint.external_id,
            "dtone callback transaction has no status class"
        );
        return Ok(StatusCode::OK);
    };

    if transaction.provider_transaction_id.is_empty() {
        tracing::warn!(
            external_id = %hint.external_id,
            "dtone callback transaction has no provider id"
        );
        return Ok(StatusCode::OK);
    }

    let order = match Uuid::parse_str(&hint.external_id) {
        Ok(order_id) => db::get_order_by_id(&state.pool, order_id)
            .await
            .map_err(internal_err)?,
        Err(_) => db::find_order_for_webhook(&state.pool, &hint.external_id)
            .await
            .map_err(internal_err)?,
    };

    let Some(order) = order else {
        tracing::warn!(external_id = %hint.external_id, "dtone callback matches no order");
        return Ok(StatusCode::OK);
    };

    let detail = serde_json::json!({
        "provider": crate::integrations::dtone::PROVIDER_NAME,
        "provider_transaction_id": transaction.provider_transaction_id,
        "provider_status_class": class_id,
    });

    let transition = match transaction.status {
        ProviderTxnStatus::Delivered => webhook_transition(
            &order,
            OrderStatus::Completed,
            "provider_completed",
            transaction.token.clone(),
            detail,
        ),
        ProviderTxnStatus::Failed => webhook_transition(
            &order,
            OrderStatus::Failed,
            "provider_failed_webhook",
            None,
            detail,
        ),
        ProviderTxnStatus::Reversed | ProviderTxnStatus::Pending | ProviderTxnStatus::NotFound => {
            None
        }
    };

    let event_key = format!("{}:{}", transaction.provider_transaction_id, class_id);
    let mut tx = db::begin_tx(&state.pool).await.map_err(internal_err)?;
    let outcome = db::record_webhook_and_transition(
        &mut tx,
        state.secrets.as_deref(),
        crate::integrations::dtone::PROVIDER_NAME,
        &event_key,
        order.id,
        transition.as_ref(),
    )
    .await
    .map_err(internal_err)?;

    let mut reversed = false;
    if transaction.status == ProviderTxnStatus::Reversed
        && outcome != db::WebhookTransitionOutcome::Replayed
    {
        reversed = db::mark_order_reversed_tx(&mut tx, order.id, &class_id.to_string(), None)
            .await
            .map_err(internal_err)?;
    }

    tx.commit().await.map_err(internal_err)?;

    tracing::info!(
        order_id = %order.id,
        external_id = %hint.external_id,
        class_id,
        status = ?transaction.status,
        outcome = ?outcome,
        "dtone callback processed"
    );

    if transaction.status == ProviderTxnStatus::Failed
        && outcome == db::WebhookTransitionOutcome::Applied
    {
        let message = transaction
            .raw
            .pointer("/status/message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("the provider declined the transaction");
        db::record_failure(
            &state.pool,
            order.id,
            &class_id.to_string(),
            crate::domain::order::USER_FAILURE_MESSAGE,
            Some(message),
        )
        .await
        .map_err(internal_err)?;
    }

    if reversed && let Some(user_id) = order.user_id {
        let _ = db::create_notification(
            &state.pool,
            user_id,
            Some(order.id),
            "order_reversed",
            "Order Reversed",
            &format!(
                "Your {} payment was reversed by the provider. Support will refund it to {}.",
                order.utility_slug, order.deposit_address
            ),
            serde_json::json!({
                "utility_slug": order.utility_slug,
                "refund_address": order.deposit_address,
                "provider_transaction_id": transaction.provider_transaction_id,
            }),
        )
        .await;
    }

    if outcome == db::WebhookTransitionOutcome::Applied || reversed {
        let event = match transaction.status {
            ProviderTxnStatus::Delivered => Some(WsOrderEvent::Completed {
                delivery_token: transaction.token.clone(),
                reference: order.id.to_string(),
            }),
            ProviderTxnStatus::Failed => Some(WsOrderEvent::Failed {
                reason: String::from("provider_failed_webhook"),
            }),
            ProviderTxnStatus::Reversed => Some(WsOrderEvent::Reversed),
            ProviderTxnStatus::Pending | ProviderTxnStatus::NotFound => None,
        };

        if let Some(event) = event {
            let _ = state.ws_hub.broadcast_event(order.id, &event).await;
        }

        if outcome == db::WebhookTransitionOutcome::Applied {
            match transaction.status {
                ProviderTxnStatus::Delivered => {
                    notify_webhook_terminal(&state, order.id, true).await
                }
                ProviderTxnStatus::Failed => notify_webhook_terminal(&state, order.id, false).await,
                _ => {}
            }
        }
    }

    Ok(StatusCode::OK)
}

async fn notify_webhook_terminal(state: &HttpState, order_id: Uuid, completed: bool) {
    let Ok(Some(order)) = db::get_order_by_id(&state.pool, order_id).await else {
        return;
    };
    let Some(user_id) = order.user_id else {
        return;
    };
    let (notification_type, title, body) = if completed {
        (
            "order_completed",
            "Order Completed",
            format!("Your {} order was delivered.", order.utility_slug),
        )
    } else {
        (
            "order_failed",
            "Order Failed",
            format!("Your {} order failed at the provider.", order.utility_slug),
        )
    };
    if let Err(error) = db::create_notification(
        &state.pool,
        user_id,
        Some(order.id),
        notification_type,
        title,
        &body,
        serde_json::json!({ "utility_slug": order.utility_slug }),
    )
    .await
    {
        tracing::warn!(order_id = %order_id, error = %error, "failed to create webhook terminal notification");
    }
}

fn callback_address_allowed(
    dtone: &crate::integrations::dtone::DtoneClient,
    peer: SocketAddr,
    headers: &axum::http::HeaderMap,
) -> bool {
    if dtone.is_allowed_callback_ip(peer.ip()) {
        return true;
    }

    if !is_trusted_proxy(peer.ip()) {
        return false;
    }

    headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<IpAddr>().ok())
        .map(|address| dtone.is_allowed_callback_ip(address))
        .unwrap_or(false)
}

fn is_trusted_proxy(address: IpAddr) -> bool {
    address.is_loopback()
}

fn webhook_transition(
    order: &OrderRow,
    to: OrderStatus,
    event: &str,
    delivery_token: Option<String>,
    detail: serde_json::Value,
) -> Option<db::WebhookTransition> {
    let from = OrderStatus::from_db(&order.status)?;
    let transition = OrderStatusTransition::new(from, to).ok()?;
    let provider_reference = detail
        .get("provider_transaction_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);

    Some(db::WebhookTransition {
        from_status: transition.from.as_db().to_owned(),
        to_status: transition.to.as_db().to_owned(),
        event: event.to_owned(),
        delivery_token,
        provider_reference,
        detail,
    })
}

pub(crate) fn slug_to_utility_type(slug: &str) -> String {
    match slug {
        "mtn" | "airtel" | "glo" | "9mobile" => String::from("airtime"),
        "mtn-data" | "airtel-data" | "glo-data" | "9mobile-data" => String::from("data"),
        "dstv" => String::from("dstv"),
        "gotv" => String::from("gotv"),
        "startimes" => String::from("startimes"),
        "showmax" => String::from("showmax"),
        s if s.ends_with("-electric") => String::from("electricity"),
        "waec-registration" | "waec-result-checker" => String::from("waec"),
        "jamb" => String::from("jamb"),
        "school-fees" => String::from("school_fees"),
        "ai-credits" => String::from("ai_credit"),
        _ => String::new(),
    }
}

pub(crate) async fn get_or_create_rate_snapshot(
    pool: &PgPool,
    rate: &CurrentRate,
) -> Result<Uuid, anyhow::Error> {
    let input = db::PersistRateSnapshotInput {
        zec_ngn: rate.zec_ngn,
        zec_usd: rate.zec_usd,
        usd_ngn: rate.usd_ngn,
        usd_kes: rate.usd_kes,
        usd_ghs: rate.usd_ghs,
        usd_zar: rate.usd_zar,
        usd_egp: rate.usd_egp,
        coingecko_zec_ngn: None,
        binance_zec_usd: None,
        kraken_zec_usd: None,
        coinbase_zec_usd: None,
        sources_used: vec![String::from("cache")],
        fetched_at: rate.updated_at,
    };
    db::persist_rate_snapshot(pool, &input).await
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DisplayContext {
    currency: CurrencyCode,
    rate: Option<(Decimal, Decimal)>,
}

impl DisplayContext {
    pub async fn load(
        state: &HttpState,
        auth_user: Option<&crate::http::mw::AuthenticatedUser>,
        override_currency: Option<&str>,
    ) -> Self {
        let currency = DisplayMoney::target_currency(
            override_currency,
            auth_user
                .map(|user| user.preferred_currency)
                .unwrap_or(CurrencyCode::Ngn),
        );

        if currency == CurrencyCode::Ngn {
            return Self {
                currency,
                rate: None,
            };
        }

        let window = Duration::minutes(state.rate_lock_minutes);
        let now = Utc::now();

        let bridge = match db::latest_usd_ngn(&state.pool).await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(error = %error, "display bridge rate read failed");
                None
            }
        }
        .filter(|(usd_ngn, fetched_at)| *usd_ngn > Decimal::ZERO && *fetched_at + window > now);

        let Some((usd_ngn, _)) = bridge else {
            return Self {
                currency,
                rate: None,
            };
        };

        let per_usd = if currency == CurrencyCode::Usd {
            Some(Decimal::ONE)
        } else {
            match db::find_fx_rate(&state.pool, currency.iso()).await {
                Ok(value) => value
                    .filter(|row| row.per_usd > Decimal::ZERO && row.fetched_at + window > now)
                    .map(|row| row.per_usd),
                Err(error) => {
                    tracing::warn!(error = %error, "display fx rate read failed");
                    None
                }
            }
        };

        Self {
            currency,
            rate: per_usd.map(|per_usd| (usd_ngn, per_usd)),
        }
    }

    pub fn project(&self, amount_ngn: Option<Money>) -> DisplayMoney {
        DisplayMoney::new(self.currency, amount_ngn, self.rate)
    }
}

pub(crate) async fn display_money(
    state: &HttpState,
    auth_user: Option<&crate::http::mw::AuthenticatedUser>,
    override_currency: Option<&str>,
    amount_ngn: Option<Money>,
) -> DisplayMoney {
    DisplayContext::load(state, auth_user, override_currency)
        .await
        .project(amount_ngn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(amount_ngn: i64) -> CreateOrderRequest {
        CreateOrderRequest {
            utility_type: String::from("airtime"),
            utility_slug: String::from("mtn"),
            service_ref: String::from("08000000000"),
            amount_ngn: Some(amount_ngn),
            zec_address_type: String::from("shielded"),
            variation_code: None,
            meter_type: None,
            country_iso2: None,
            product_id: None,
            settlement: None,
            inputs: std::collections::BTreeMap::new(),
            intent_id: None,
            kid: None,
            enc: None,
            ciphertext: None,
            valid: None,
            masked_ref: None,
            masked_name: None,
            attestation: None,
            idempotency_key: None,
        }
    }

    #[test]
    fn rejects_an_amount_and_a_settlement_in_the_same_request() {
        let mut request = payload(5000);
        request.settlement = Some(super::super::types::SettlementRequest {
            currency: String::from("XOF"),
            amount: String::from("1000"),
        });
        assert!(matches!(
            validate_create_order_payload(&request),
            Err(ApiError::BadRequest(_))
        ));
    }

    #[test]
    fn rejects_non_positive_amounts() {
        assert!(matches!(
            validate_create_order_payload(&payload(0)),
            Err(ApiError::BadRequest(_))
        ));
        assert!(matches!(
            validate_create_order_payload(&payload(-1)),
            Err(ApiError::BadRequest(_))
        ));
    }

    fn order_with_status(status: OrderStatus) -> OrderRow {
        OrderRow {
            id: Uuid::new_v4(),
            status: status.as_db().to_owned(),
            access_token_hash: String::new(),
            utility_type: String::from("airtime"),
            utility_slug: String::from("mtn"),
            service_ref: Some(String::new()),
            service_ref_secret: None,
            service_ref_hmac: None,
            masked_service_ref: None,
            masked_customer_name: None,
            masked_customer_name_secret: None,
            sealed_blob: None,
            sealed_kid: None,
            sealed_aad: None,
            intent_id: None,
            held_since: None,
            amount_ngn: 0,
            country_iso2: String::from("NG"),
            product_id: None,
            provider_external_id: None,
            provider_transaction_id: None,
            provider_status: None,
            failure_code: None,
            failure_message: None,
            failure_detail: None,
            settlement: None,
            cost: None,
            inputs: std::collections::BTreeMap::new(),
            fulfilment_kind: None,
            flag_reason: None,
            deposit_address: String::new(),
            address_type: String::from("shielded"),
            zec_amount: Decimal::ZERO,
            zec_rate_id: Uuid::new_v4(),
            txid: None,
            confirmations: 0,
            required_confs: 2,
            total_received: None,
            created_at: Utc::now(),
            expires_at: Utc::now(),
            confirmed_at: None,
            completed_at: None,
            vtpass_request_id: None,
            delivery_token: None,
            delivery_token_secret: None,
            ip_hash: None,
            metadata: serde_json::json!({}),
            variation_code: None,
            provider: None,
            customer_name: None,
            customer_name_secret: None,
            user_id: None,
            inputs_secret: None,
            secrets_shredded_at: None,
        }
    }

    #[test]
    fn maps_a_reversed_order_to_a_reversed_event() {
        assert_eq!(
            map_status_to_event(&order_with_status(OrderStatus::Reversed), None),
            Some(WsOrderEvent::Reversed)
        );
    }

    #[test]
    fn velocity_key_is_bounded() {
        let long_type = "a".repeat(100);
        let long_slug = "b".repeat(100);
        let long_ref = "c".repeat(1000);
        let key = velocity_key(&long_type, &long_slug, &long_ref);
        let parts: Vec<&str> = key.split(':').collect();

        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].len(), 32);
        assert_eq!(parts[1].len(), 32);
        assert_eq!(parts[2].len(), 64);
    }

    #[test]
    fn maps_flagged_and_cancelled_statuses_to_initial_events() {
        assert_eq!(
            map_status_to_event(&order_with_status(OrderStatus::FlaggedForReview), None),
            Some(WsOrderEvent::Flagged {
                reason: String::from("flagged_for_review"),
            })
        );
        assert_eq!(
            map_status_to_event(&order_with_status(OrderStatus::Cancelled), None),
            Some(WsOrderEvent::Cancelled)
        );
        assert_eq!(
            map_status_to_event(&order_with_status(OrderStatus::AwaitingPayment), None),
            None
        );
    }
}
