use std::time::Instant;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::{
    db::inference::{
        InferenceAccountSummary, InferenceApiKeySummary, InferenceSettlement, InferenceUsageRow,
    },
    domain::inference::{
        DEFAULT_MAX_TOKENS, InferenceKeyHasher, MAX_MAX_TOKENS, MAX_MESSAGES, api_key_prefix,
        chat_charge_micros, generate_api_key, reservation_micros, usd_micros_to_usd_string,
    },
    http::{
        error::ApiError,
        handlers::HttpState,
        mw::AuthenticatedUser,
        types::{
            CreateInferenceKeyRequest, CreateInferenceKeyResponse, InferenceAccountResponse,
            InferenceApiMessage, InferenceAssistantMessage, InferenceChatApiRequest,
            InferenceChatCompletionResponse, InferenceChoice, InferenceKeySummary,
            InferenceKeysResponse, InferenceModelItem, InferenceModelsResponse, InferenceUsage,
            InferenceUsageItem, InferenceUsageQuery, InferenceUsageResponse, InferenceZutilityMeta,
            RevokeInferenceKeyResponse,
        },
    },
    integrations::{
        inference::{InferenceChatRequest, InferenceMessage},
        utility_provider::ProviderErrorKind,
    },
};

fn internal_err(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(error = %error, "internal error");
    ApiError::internal("something went wrong on our side. Try again.")
}

fn hasher_for(state: &HttpState) -> Result<InferenceKeyHasher, ApiError> {
    state
        .inference_key_pepper
        .clone()
        .map(InferenceKeyHasher::new)
        .ok_or_else(|| ApiError::service_unavailable("AI inference keys are not configured"))
}

fn key_summary(key: InferenceApiKeySummary) -> InferenceKeySummary {
    InferenceKeySummary {
        id: key.id,
        label: key.label,
        prefix: key.prefix,
        status: key.status,
        created_at: key.created_at,
        last_used_at: key.last_used_at,
        revoked_at: key.revoked_at,
    }
}

fn account_response(
    summary: InferenceAccountSummary,
    keys: Vec<InferenceApiKeySummary>,
) -> InferenceAccountResponse {
    InferenceAccountResponse {
        available_micros: summary.remaining_micros,
        reserved_micros: summary.reserved_micros,
        available_usd: usd_micros_to_usd_string(summary.remaining_micros),
        active_grants: summary.active_grants,
        next_expiry: summary.next_expiry,
        keys: keys.into_iter().map(key_summary).collect(),
    }
}

fn usage_response(rows: Vec<InferenceUsageRow>) -> InferenceUsageResponse {
    InferenceUsageResponse {
        usage: rows
            .into_iter()
            .map(|row| InferenceUsageItem {
                id: row.id,
                model_slug: row.model_slug,
                status: row.status,
                reserved_micros: row.reserved_micros,
                charged_micros: row.charged_micros,
                provider_cost_micros: row.provider_cost_micros,
                prompt_tokens: row.prompt_tokens,
                completion_tokens: row.completion_tokens,
                provider_outcome: row.provider_outcome,
                created_at: row.created_at,
                settled_at: row.settled_at,
            })
            .collect(),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/inference/keys",
    request_body = CreateInferenceKeyRequest,
    responses(
        (status = 200, description = "Created API key", body = CreateInferenceKeyResponse),
        (status = 400, description = "Validation error", body = crate::http::error::ErrorEnvelope),
        (status = 403, description = "Email is not verified", body = crate::http::error::ErrorEnvelope),
        (status = 409, description = "An active key already exists", body = crate::http::error::ErrorEnvelope),
        (status = 503, description = "Inference keys are unavailable", body = crate::http::error::ErrorEnvelope)
    )
)]
pub async fn create_inference_key(
    State(state): State<HttpState>,
    axum::Extension(auth_user): axum::Extension<AuthenticatedUser>,
    Json(payload): Json<CreateInferenceKeyRequest>,
) -> Result<Response, ApiError> {
    let hasher = hasher_for(&state)?;
    let user = crate::db::find_user_by_id(&state.pool, auth_user.user_id)
        .await
        .map_err(internal_err)?
        .ok_or_else(|| ApiError::unauthorized("account is no longer active"))?;
    if !user.email_verified {
        return Err(ApiError::forbidden(
            "verify your email before creating an API key",
        ));
    }
    let label = payload.label.trim();
    if label.chars().count() > 64 {
        return Err(ApiError::bad_request("label is too long"));
    }
    let (prefix, key) = generate_api_key();
    let key_hash = hasher
        .hash(&key)
        .ok_or_else(|| ApiError::internal("could not create API key"))?;
    let Some(created) = crate::db::inference::create_inference_api_key(
        &state.pool,
        auth_user.user_id,
        label,
        &prefix,
        &key_hash,
    )
    .await
    .map_err(internal_err)?
    else {
        return Err(ApiError::conflict(
            "an active API key already exists; revoke it before creating another",
        ));
    };

    let body = CreateInferenceKeyResponse {
        id: created.id,
        label: created.label,
        prefix: created.prefix,
        key,
        status: created.status,
        created_at: created.created_at,
    };
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[utoipa::path(
    get,
    path = "/api/v1/inference/keys",
    responses((status = 200, description = "API keys", body = InferenceKeysResponse))
)]
pub async fn list_inference_keys(
    State(state): State<HttpState>,
    axum::Extension(auth_user): axum::Extension<AuthenticatedUser>,
) -> Result<Json<InferenceKeysResponse>, ApiError> {
    let keys = crate::db::inference::list_inference_api_keys(&state.pool, auth_user.user_id)
        .await
        .map_err(internal_err)?;
    Ok(Json(InferenceKeysResponse {
        keys: keys.into_iter().map(key_summary).collect(),
    }))
}

#[utoipa::path(
    delete,
    path = "/api/v1/inference/keys/{key_id}",
    params(("key_id" = Uuid, Path, description = "API key id")),
    responses(
        (status = 200, description = "Revoked", body = RevokeInferenceKeyResponse),
        (status = 404, description = "Key not found", body = crate::http::error::ErrorEnvelope)
    )
)]
pub async fn revoke_inference_key(
    State(state): State<HttpState>,
    axum::Extension(auth_user): axum::Extension<AuthenticatedUser>,
    Path(key_id): Path<Uuid>,
) -> Result<Json<RevokeInferenceKeyResponse>, ApiError> {
    let revoked =
        crate::db::inference::revoke_inference_api_key(&state.pool, auth_user.user_id, key_id)
            .await
            .map_err(internal_err)?;
    if !revoked {
        return Err(ApiError::not_found("API key not found"));
    }
    Ok(Json(RevokeInferenceKeyResponse { revoked: true }))
}

#[utoipa::path(
    get,
    path = "/api/v1/inference/account",
    responses((status = 200, description = "Inference account", body = InferenceAccountResponse))
)]
pub async fn get_inference_account(
    State(state): State<HttpState>,
    axum::Extension(auth_user): axum::Extension<AuthenticatedUser>,
) -> Result<Json<InferenceAccountResponse>, ApiError> {
    let summary = crate::db::inference::inference_account_summary(&state.pool, auth_user.user_id)
        .await
        .map_err(internal_err)?;
    let keys = crate::db::inference::list_inference_api_keys(&state.pool, auth_user.user_id)
        .await
        .map_err(internal_err)?;
    Ok(Json(account_response(summary, keys)))
}

#[utoipa::path(
    get,
    path = "/api/v1/inference/usage",
    params(("limit" = Option<i64>, Query, description = "Maximum rows")),
    responses((status = 200, description = "Inference usage", body = InferenceUsageResponse))
)]
pub async fn list_inference_usage(
    State(state): State<HttpState>,
    axum::Extension(auth_user): axum::Extension<AuthenticatedUser>,
    Query(query): Query<InferenceUsageQuery>,
) -> Result<Json<InferenceUsageResponse>, ApiError> {
    let rows = crate::db::inference::list_inference_usage(
        &state.pool,
        auth_user.user_id,
        query.limit.unwrap_or(50),
    )
    .await
    .map_err(internal_err)?;
    Ok(Json(usage_response(rows)))
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let header = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") || token.trim().is_empty() {
        return None;
    }
    Some(token.trim())
}

async fn authenticate_api_key(
    state: &HttpState,
    headers: &HeaderMap,
) -> Result<(Uuid, Uuid, InferenceKeyHasher), ApiError> {
    let hasher = hasher_for(state)?;
    let token = bearer_token(headers).ok_or_else(|| ApiError::unauthorized("invalid api key"))?;
    let prefix = api_key_prefix(token).ok_or_else(|| ApiError::unauthorized("invalid api key"))?;
    let Some(key) = crate::db::inference::find_inference_api_key_by_prefix(&state.pool, prefix)
        .await
        .map_err(internal_err)?
    else {
        return Err(ApiError::unauthorized("invalid api key"));
    };
    if key.status != "active" || !hasher.verify(token, &key.key_hash) {
        return Err(ApiError::unauthorized("invalid api key"));
    }
    if let Err(error) = crate::db::inference::touch_inference_api_key(&state.pool, key.id).await {
        tracing::warn!(key_id = %key.id, error = %error, "failed to update inference key usage timestamp");
    }
    Ok((key.user_id, key.id, hasher))
}

#[utoipa::path(
    get,
    path = "/api/v1/inference/v1/models",
    responses(
        (status = 200, description = "Available models", body = InferenceModelsResponse),
        (status = 401, description = "Invalid API key", body = crate::http::error::ErrorEnvelope)
    )
)]
pub async fn list_inference_api_models(
    State(state): State<HttpState>,
    headers: HeaderMap,
) -> Result<Json<InferenceModelsResponse>, ApiError> {
    let _ = authenticate_api_key(&state, &headers).await?;
    let models = crate::db::inference::list_enabled_inference_models(&state.pool)
        .await
        .map_err(internal_err)?;
    Ok(Json(InferenceModelsResponse {
        models: models
            .into_iter()
            .map(|model| InferenceModelItem {
                slug: model.slug,
                display_name: model.display_name,
                context_window: model.context_window,
                max_output_tokens: model.max_output_tokens,
                input_micro_usd_per_mtok: model.input_micro_usd_per_mtok,
                cached_input_micro_usd_per_mtok: model.cached_input_micro_usd_per_mtok,
                output_micro_usd_per_mtok: model.output_micro_usd_per_mtok,
            })
            .collect(),
    }))
}

fn validate_messages(
    messages: Vec<InferenceApiMessage>,
) -> Result<(Vec<InferenceMessage>, usize), ApiError> {
    if messages.is_empty() {
        return Err(ApiError::bad_request("messages are required"));
    }
    if messages.len() > MAX_MESSAGES {
        return Err(ApiError::bad_request("too many messages"));
    }
    let mut prompt_bytes = 0usize;
    let mut converted = Vec::with_capacity(messages.len());
    for message in messages {
        if message.content.is_empty() {
            return Err(ApiError::bad_request("message content must not be empty"));
        }
        prompt_bytes = prompt_bytes.saturating_add(message.content.len());
        converted.push(InferenceMessage {
            role: message.role,
            content: message.content,
        });
    }
    Ok((converted, prompt_bytes))
}

fn validate_temperature(temperature: Option<Decimal>) -> Result<Option<Decimal>, ApiError> {
    if let Some(value) = temperature
        && (value < Decimal::ZERO || value > Decimal::from(2))
    {
        return Err(ApiError::bad_request("temperature must be between 0 and 2"));
    }
    Ok(temperature)
}

fn upstream_failure(outcome: &'static str, error_kind: ProviderErrorKind) -> &'static str {
    match error_kind {
        ProviderErrorKind::Transient => "ambiguous_timeout",
        _ => outcome,
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/inference/v1/chat/completions",
    request_body = InferenceChatApiRequest,
    responses(
        (status = 200, description = "Chat completion", body = InferenceChatCompletionResponse),
        (status = 400, description = "Invalid request", body = crate::http::error::ErrorEnvelope),
        (status = 401, description = "Invalid API key", body = crate::http::error::ErrorEnvelope),
        (status = 402, description = "Insufficient credit", body = crate::http::error::ErrorEnvelope),
        (status = 502, description = "Upstream error", body = crate::http::error::ErrorEnvelope),
        (status = 504, description = "Upstream timeout", body = crate::http::error::ErrorEnvelope)
    )
)]
pub async fn create_inference_chat_completion(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Json(payload): Json<InferenceChatApiRequest>,
) -> Result<Response, ApiError> {
    if payload.stream.unwrap_or(false) {
        return Err(ApiError::bad_request("streaming is not supported"));
    }
    let (user_id, api_key_id, hasher) = authenticate_api_key(&state, &headers).await?;
    let model_slug = payload.model.trim();
    let Some(model) = crate::db::inference::find_enabled_inference_model(&state.pool, model_slug)
        .await
        .map_err(internal_err)?
    else {
        return Err(ApiError::bad_request("model is not available"));
    };
    let max_tokens = payload.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);
    if max_tokens == 0 || max_tokens > MAX_MAX_TOKENS {
        return Err(ApiError::bad_request("max_tokens is out of range"));
    }
    if max_tokens > model.max_output_tokens as u32 {
        return Err(ApiError::bad_request("max_tokens exceeds the model limit"));
    }
    let temperature = validate_temperature(payload.temperature)?;
    let (messages, prompt_bytes) = validate_messages(payload.messages)?;
    let reserved_micros = reservation_micros(
        prompt_bytes,
        max_tokens,
        model.input_micro_usd_per_mtok,
        model.output_micro_usd_per_mtok,
    );
    let request_id = Uuid::new_v4();
    let reserved = crate::db::inference::reserve_inference_request(
        &state.pool,
        request_id,
        user_id,
        api_key_id,
        &model.slug,
        reserved_micros,
    )
    .await
    .map_err(internal_err)?;
    if !reserved {
        return Err(ApiError::payment_required("insufficient credit"));
    }

    let Some(dispatcher) = state.dispatch_client.as_ref() else {
        settle_failed_request(
            &state,
            request_id,
            reserved_micros,
            "upstream_unavailable",
            0,
        )
        .await?;
        return Err(ApiError::service_unavailable(
            "inference is temporarily unavailable",
        ));
    };

    let user_ref = hasher
        .hash(&format!("inference-user:{user_id}"))
        .map(hex::encode);
    let chat_request = InferenceChatRequest {
        model: model.upstream_model.clone(),
        messages,
        max_tokens,
        temperature,
        user_ref,
    };
    let started = Instant::now();
    let upstream = dispatcher.inference_chat(&chat_request).await;
    let latency_ms = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);

    match upstream {
        Ok(completion) => {
            let charge = chat_charge_micros(
                u64::from(completion.prompt_tokens),
                u64::from(completion.cached_tokens.unwrap_or(0)),
                u64::from(completion.completion_tokens),
                model.input_micro_usd_per_mtok,
                model.cached_input_micro_usd_per_mtok,
                model.output_micro_usd_per_mtok,
            );
            let settlement = InferenceSettlement {
                status: "settled",
                charged_micros: charge,
                provider_cost_micros: completion.provider_cost_micros,
                prompt_tokens: Some(i32::try_from(completion.prompt_tokens).unwrap_or(i32::MAX)),
                cached_tokens: completion
                    .cached_tokens
                    .and_then(|value| i32::try_from(value).ok()),
                completion_tokens: Some(
                    i32::try_from(completion.completion_tokens).unwrap_or(i32::MAX),
                ),
                provider_outcome: Some("ok"),
                upstream_id: completion.upstream_id,
                http_status: Some(200),
                latency_ms,
            };
            let charged = crate::db::inference::settle_inference_request(
                &state.pool,
                request_id,
                &settlement,
            )
            .await
            .map_err(internal_err)?
            .ok_or_else(|| ApiError::internal("inference request could not be settled"))?;
            let remaining_micros =
                crate::db::inference::inference_account_summary(&state.pool, user_id)
                    .await
                    .map(|summary| summary.remaining_micros)
                    .unwrap_or(0);
            let response = InferenceChatCompletionResponse {
                id: format!("inf_req_{}", request_id.simple()),
                object: String::from("chat.completion"),
                created: Utc::now().timestamp(),
                model: model.slug.clone(),
                choices: vec![InferenceChoice {
                    index: 0,
                    message: InferenceAssistantMessage {
                        role: String::from("assistant"),
                        content: completion.content,
                    },
                    finish_reason: completion.finish_reason,
                }],
                usage: InferenceUsage {
                    prompt_tokens: completion.prompt_tokens,
                    completion_tokens: completion.completion_tokens,
                    total_tokens: completion
                        .prompt_tokens
                        .saturating_add(completion.completion_tokens),
                },
                zutility: InferenceZutilityMeta {
                    request_id,
                    model_slug: model.slug,
                    charged_micros: charged,
                    remaining_micros,
                },
            };
            let mut output = Json(response).into_response();
            output
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            let request_header = HeaderValue::from_str(&request_id.to_string()).ok();
            if let Some(value) = request_header {
                output.headers_mut().insert("x-request-id", value);
            }
            Ok(output)
        }
        Err(error) => {
            if error.kind == ProviderErrorKind::Transient {
                let settlement = InferenceSettlement {
                    status: "settled",
                    charged_micros: reserved_micros,
                    provider_cost_micros: None,
                    prompt_tokens: None,
                    cached_tokens: None,
                    completion_tokens: None,
                    provider_outcome: Some(upstream_failure("ambiguous_timeout", error.kind)),
                    upstream_id: None,
                    http_status: None,
                    latency_ms,
                };
                let _ = crate::db::inference::settle_inference_request(
                    &state.pool,
                    request_id,
                    &settlement,
                )
                .await;
                return Err(ApiError::gateway_timeout("inference request timed out"));
            }
            let outcome = match error.kind {
                ProviderErrorKind::Unauthorized => "upstream_auth_failed",
                ProviderErrorKind::Permanent => "upstream_rejected",
                ProviderErrorKind::Outage => "upstream_unavailable",
                ProviderErrorKind::InvalidResponse => "upstream_invalid_response",
                ProviderErrorKind::Transient => "ambiguous_timeout",
            };
            settle_failed_request(&state, request_id, reserved_micros, outcome, latency_ms).await?;
            Err(ApiError::bad_gateway("inference upstream failed"))
        }
    }
}

async fn settle_failed_request(
    state: &HttpState,
    request_id: Uuid,
    _reserved_micros: i64,
    outcome: &'static str,
    latency_ms: i32,
) -> Result<(), ApiError> {
    let settlement = InferenceSettlement {
        status: "failed",
        charged_micros: 0,
        provider_cost_micros: None,
        prompt_tokens: None,
        cached_tokens: None,
        completion_tokens: None,
        provider_outcome: Some(outcome),
        upstream_id: None,
        http_status: None,
        latency_ms,
    };
    let _ = crate::db::inference::settle_inference_request(&state.pool, request_id, &settlement)
        .await
        .map_err(internal_err)?;
    Ok(())
}
