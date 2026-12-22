use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::{Client, StatusCode};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};

use crate::{
    config::AppConfig,
    integrations::{
        inference::{InferenceChatRequest, InferenceChatResponse, InferenceRole},
        utility_provider::{ProviderError, ProviderErrorKind},
    },
};

pub const PROVIDER_NAME: &str = "openrouter";
const DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";
const MICROS_PER_USD: i64 = 1_000_000;

#[derive(Clone)]
pub struct OpenRouterClient {
    api_key: SecretString,
    base_url: String,
    http: Client,
}

impl OpenRouterClient {
    pub fn new(api_key: SecretString, base_url: String, timeout: Duration) -> Result<Self> {
        let http = Client::builder()
            .timeout(timeout)
            .build()
            .context("failed to build openrouter client")?;
        Ok(Self {
            api_key,
            base_url: base_url.trim_end_matches('/').to_owned(),
            http,
        })
    }

    pub fn from_config(config: &AppConfig) -> Result<Option<Self>> {
        let Some(api_key) = config.openrouter_api_key.as_ref() else {
            return Ok(None);
        };
        let base_url = config
            .openrouter_base_url
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| String::from(DEFAULT_BASE_URL));
        let timeout = Duration::from_secs(config.openrouter_timeout_seconds.max(1));
        Self::new(api_key.clone(), base_url, timeout).map(Some)
    }

    pub async fn chat(
        &self,
        request: &InferenceChatRequest,
    ) -> Result<InferenceChatResponse, ProviderError> {
        let messages: Vec<Value> = request
            .messages
            .iter()
            .map(|message| {
                json!({
                    "role": match message.role {
                        InferenceRole::System => "system",
                        InferenceRole::User => "user",
                        InferenceRole::Assistant => "assistant",
                    },
                    "content": message.content,
                })
            })
            .collect();
        let mut payload = json!({
            "model": request.model,
            "messages": messages,
            "max_tokens": request.max_tokens,
            "usage": {"include": true},
        });
        if let Some(temperature) = request.temperature
            && let Some(object) = payload.as_object_mut()
        {
            object.insert(String::from("temperature"), json!(temperature));
        }
        if let Some(user_ref) = request.user_ref.as_deref()
            && let Some(object) = payload.as_object_mut()
        {
            object.insert(String::from("user"), json!(user_ref));
        }

        let response = self
            .http
            .post(format!("{}/chat/completions", self.base_url))
            .bearer_auth(self.api_key.expose_secret())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .json(&payload)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    ProviderError::transient("inference request timed out")
                } else {
                    ProviderError::outage("inference upstream is unavailable")
                }
            })?;

        let status = response.status();
        if !status.is_success() {
            return Err(upstream_error(status));
        }

        let payload = response.json::<Value>().await.map_err(|_| {
            ProviderError::new(
                ProviderErrorKind::InvalidResponse,
                "inference upstream returned an invalid response",
            )
        })?;
        parse_completion(&payload)
    }
}

fn upstream_error(status: StatusCode) -> ProviderError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ProviderError::new(
            ProviderErrorKind::Unauthorized,
            "inference upstream authentication failed",
        ),
        StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => {
            ProviderError::permanent("inference upstream rejected the request")
        }
        StatusCode::TOO_MANY_REQUESTS => ProviderError::outage("inference upstream is busy"),
        _ if status.is_server_error() => ProviderError::outage("inference upstream is unavailable"),
        _ => ProviderError::permanent("inference upstream rejected the request"),
    }
}

fn parse_completion(payload: &Value) -> Result<InferenceChatResponse, ProviderError> {
    let choice = payload
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| {
            ProviderError::new(
                ProviderErrorKind::InvalidResponse,
                "inference upstream returned no choices",
            )
        })?;
    let content = choice
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProviderError::new(
                ProviderErrorKind::InvalidResponse,
                "inference upstream returned no message",
            )
        })?
        .to_owned();
    let usage = payload.get("usage").cloned().unwrap_or(Value::Null);
    let prompt_tokens = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    let completion_tokens = usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    let cached_tokens = usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .or_else(|| usage.get("cached_tokens"))
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    let provider_cost_micros = usage
        .get("cost")
        .and_then(decimal_value)
        .and_then(|cost| (cost * Decimal::from(MICROS_PER_USD)).round().to_i64());

    Ok(InferenceChatResponse {
        upstream_id: payload
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        model: payload
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        content,
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        prompt_tokens,
        completion_tokens,
        cached_tokens,
        provider_cost_micros,
        provider: String::from(PROVIDER_NAME),
    })
}

fn decimal_value(value: &Value) -> Option<Decimal> {
    match value {
        Value::Number(number) => number.to_string().parse::<Decimal>().ok(),
        Value::String(text) => text.trim().parse::<Decimal>().ok(),
        _ => None,
    }
}
