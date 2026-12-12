use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result};
use async_trait::async_trait;
use axum::http::HeaderMap;
use chrono::Utc;
use reqwest::{Client, StatusCode};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;

use crate::{
    config::AppConfig,
    integrations::utility_provider::{
        ProviderError, ProviderErrorKind, ProviderKind, ProviderTxnStatus, ProviderWebhookEvent,
        RequeryResponse, UtilityProvider, UtilityPurchaseRequest, UtilityPurchaseResponse,
        UtilityVariation, ValidateRefRequest, ValidateRefResponse,
    },
};

#[derive(Debug, Clone, Copy)]
pub struct InlomaxCircuitBreakerPolicy {
    pub failure_threshold: u32,
    pub cooldown: Duration,
}

#[derive(Debug, Clone)]
pub struct InlomaxCircuitBreaker {
    policy: InlomaxCircuitBreakerPolicy,
    state: Arc<Mutex<InlomaxCircuitBreakerState>>,
}

#[derive(Debug, Clone)]
struct InlomaxCircuitBreakerState {
    consecutive_failures: u32,
    open_until: Option<chrono::DateTime<chrono::Utc>>,
    half_open_in_flight: bool,
}

impl Default for InlomaxCircuitBreakerPolicy {
    fn default() -> Self {
        Self {
            failure_threshold: 5,
            cooldown: Duration::from_secs(30),
        }
    }
}

impl InlomaxCircuitBreaker {
    pub fn new(policy: InlomaxCircuitBreakerPolicy) -> Self {
        Self {
            policy,
            state: Arc::new(Mutex::new(InlomaxCircuitBreakerState {
                consecutive_failures: 0,
                open_until: None,
                half_open_in_flight: false,
            })),
        }
    }

    pub async fn can_execute(&self) -> bool {
        let mut state = self.state.lock().await;
        match state.open_until {
            Some(until) if Utc::now() >= until => {
                if state.half_open_in_flight {
                    false
                } else {
                    state.half_open_in_flight = true;
                    true
                }
            }
            Some(_) => false,
            None => true,
        }
    }

    pub async fn on_success(&self) {
        let mut state = self.state.lock().await;
        state.consecutive_failures = 0;
        state.open_until = None;
        state.half_open_in_flight = false;
    }

    pub async fn on_failure(&self) {
        let mut state = self.state.lock().await;
        let reopen_after = |duration: &std::time::Duration| {
            chrono::Duration::from_std(*duration).unwrap_or_else(|_| chrono::Duration::seconds(30))
        };
        let was_probe = state.half_open_in_flight;
        state.half_open_in_flight = false;

        if was_probe {
            state.consecutive_failures = 0;
            state.open_until = Some(Utc::now() + reopen_after(&self.policy.cooldown));
            return;
        }

        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        if state.consecutive_failures >= self.policy.failure_threshold {
            state.consecutive_failures = 0;
            state.open_until = Some(Utc::now() + reopen_after(&self.policy.cooldown));
        }
    }
}

#[derive(Debug, Clone)]
pub struct InlomaxClient {
    base_url: String,
    api_key: SecretString,
    webhook_secret: SecretString,
    breaker: InlomaxCircuitBreaker,
    client: Client,
}

impl InlomaxClient {
    pub fn new(
        base_url: String,
        api_key: SecretString,
        webhook_secret: SecretString,
        timeout: Duration,
    ) -> Result<Self> {
        let client = Client::builder()
            .timeout(timeout)
            .build()
            .context("failed to build inlomax client")?;

        Ok(Self {
            base_url,
            api_key,
            webhook_secret,
            breaker: InlomaxCircuitBreaker::new(InlomaxCircuitBreakerPolicy::default()),
            client,
        })
    }

    pub fn from_config(config: &AppConfig) -> Result<Self> {
        let base_url = config
            .inlomax_base_url
            .clone()
            .unwrap_or_else(|| String::from("https://inlomax.com/api"));
        let api_key = config
            .inlomax_api_key
            .clone()
            .context("INLOMAX_API_KEY is required")?;
        let webhook_secret = config
            .inlomax_webhook_secret
            .clone()
            .context("INLOMAX_WEBHOOK_SECRET is required when INLOMAX_API_KEY is set")?;

        Self::new(base_url, api_key, webhook_secret, Duration::from_secs(30))
    }

    pub fn from_webhook_config(config: &AppConfig) -> Result<Self> {
        let webhook_secret = config
            .inlomax_webhook_secret
            .clone()
            .filter(|_| config.inlomax_api_key.is_some())
            .context("INLOMAX_WEBHOOK_SECRET is required when INLOMAX_API_KEY is set")?;

        Self::new(
            String::new(),
            SecretString::from(String::new()),
            webhook_secret,
            Duration::from_secs(1),
        )
    }

    async fn post_json(&self, path: &str, payload: Value) -> Result<Value, ProviderError> {
        if !self.breaker.can_execute().await {
            return Err(ProviderError::outage("inlomax circuit breaker is open"));
        }

        let url = format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        );

        let response = self
            .client
            .post(url)
            .header(
                "Authorization",
                format!("Token {}", self.api_key.expose_secret()),
            )
            .header("Content-Type", "application/json")
            .json(&payload)
            .send()
            .await
            .map_err(|error| {
                ProviderError::transient(format!("inlomax request failed: {error}"))
            })?;

        let status = response.status();
        let response_json = response.json::<Value>().await.map_err(|error| {
            ProviderError::new(
                ProviderErrorKind::InvalidResponse,
                format!("inlomax json decode failed: {error}"),
            )
        })?;

        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            self.breaker.on_failure().await;
            return Err(ProviderError::new(
                ProviderErrorKind::Unauthorized,
                "inlomax authentication failed",
            ));
        }

        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            self.breaker.on_failure().await;
            return Err(ProviderError::transient(format!(
                "inlomax temporary failure with status {status}"
            )));
        }

        if !status.is_success() {
            self.breaker.on_failure().await;
            return Err(ProviderError::permanent(format!(
                "inlomax request rejected with status {status}"
            )));
        }

        self.breaker.on_success().await;
        Ok(response_json)
    }

    async fn get_json(&self, path: &str) -> Result<Value, ProviderError> {
        if !self.breaker.can_execute().await {
            return Err(ProviderError::outage("inlomax circuit breaker is open"));
        }

        let url = format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        );

        let response = self
            .client
            .get(url)
            .header(
                "Authorization",
                format!("Token {}", self.api_key.expose_secret()),
            )
            .header("Content-Type", "application/json")
            .send()
            .await
            .map_err(|error| {
                ProviderError::transient(format!("inlomax request failed: {error}"))
            })?;

        let status = response.status();
        let response_json = response.json::<Value>().await.map_err(|error| {
            ProviderError::new(
                ProviderErrorKind::InvalidResponse,
                format!("inlomax json decode failed: {error}"),
            )
        })?;

        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            self.breaker.on_failure().await;
            return Err(ProviderError::new(
                ProviderErrorKind::Unauthorized,
                "inlomax authentication failed",
            ));
        }
        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            self.breaker.on_failure().await;
            return Err(ProviderError::transient(format!(
                "inlomax temporary failure with status {status}"
            )));
        }
        if !status.is_success() {
            self.breaker.on_failure().await;
            return Err(ProviderError::permanent(format!(
                "inlomax request rejected with status {status}"
            )));
        }

        self.breaker.on_success().await;
        Ok(response_json)
    }

    fn map_status(status_str: Option<&str>) -> ProviderTxnStatus {
        match status_str {
            Some("success") => ProviderTxnStatus::Delivered,
            Some("processing") => ProviderTxnStatus::Pending,
            Some("failed") | Some("error") => ProviderTxnStatus::Failed,
            _ => ProviderTxnStatus::Pending,
        }
    }
}

fn slug_to_inlomax_service_id(slug: &str) -> Option<String> {
    match slug {
        "mtn" => Some(String::from("1")),
        "airtel" => Some(String::from("2")),
        "glo" => Some(String::from("3")),
        "9mobile" => Some(String::from("4")),
        "mtn-data" => Some(String::from("1")),
        "airtel-data" => Some(String::from("2")),
        "glo-data" => Some(String::from("3")),
        "9mobile-data" => Some(String::from("4")),
        "dstv" => Some(String::from("90")),
        "gotv" => Some(String::from("95")),
        "startimes" => Some(String::from("101")),
        "ikeja-electric" => Some(String::from("1")),
        "eko-electric" => Some(String::from("2")),
        "abuja-electric" => Some(String::from("8")),
        "ibadan-electric" => Some(String::from("6")),
        "kano-electric" => Some(String::from("3")),
        "phed-electric" => Some(String::from("4")),
        "jos-electric" => Some(String::from("5")),
        "kaduna-electric" => Some(String::from("7")),
        "enugu-electric" => Some(String::from("9")),
        "benin-electric" => Some(String::from("10")),
        "yola-electric" => Some(String::from("11")),
        "aba-electric" => Some(String::from("12")),
        "waec-registration" | "waec-result-checker" => Some(String::from("1")),
        "jamb" => Some(String::from("2")),
        _ => None,
    }
}

fn parse_ngn_amount(value: &Value) -> Option<i64> {
    let text = match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.replace(',', "").trim().to_owned(),
        _ => return None,
    };
    let amount = text.parse::<Decimal>().ok()?.normalize();

    if amount.is_sign_negative() || amount.scale() > 0 {
        tracing::warn!(amount = %text, "inlomax amount is not whole naira");
        return None;
    }

    amount.to_i64()
}

fn slug_to_inlomax_network(slug: &str) -> Option<&'static str> {
    match slug {
        "mtn-data" => Some("MTN"),
        "airtel-data" => Some("AIRTEL"),
        "glo-data" => Some("GLO"),
        "9mobile-data" => Some("9MOBILE"),
        "dstv" => Some("DSTV"),
        "gotv" => Some("GOTV"),
        "startimes" => Some("STARTIMES"),
        "waec-registration" | "waec-result-checker" => Some("WAEC"),
        "jamb" => Some("JAMB"),
        _ => None,
    }
}

fn utility_type_to_inlomax_endpoint(utility_type: &str) -> Option<&'static str> {
    match utility_type {
        "airtime" => Some("airtime"),
        "data" => Some("data"),
        "dstv" | "gotv" | "startimes" | "television" => Some("subcable"),
        "electricity" => Some("payelectric"),
        "waec" | "jamb" => Some("education"),
        _ => None,
    }
}

#[async_trait]
impl UtilityProvider for InlomaxClient {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Inlomax
    }

    async fn service_variations(
        &self,
        service_id: &str,
    ) -> Result<Vec<UtilityVariation>, ProviderError> {
        let response = self.get_json("services").await?;
        let data = response.get("data").ok_or_else(|| {
            ProviderError::new(
                ProviderErrorKind::InvalidResponse,
                "inlomax services missing data field",
            )
        })?;

        let mut variations = Vec::new();

        if let Some(airtime) = data.get("airtime").and_then(Value::as_array) {
            for entry in airtime {
                if entry.get("serviceID").and_then(Value::as_str) == Some(service_id) {
                    variations.push(UtilityVariation {
                        variation_code: entry
                            .get("serviceID")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        name: entry
                            .get("network")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        amount: None,
                    });
                }
            }
        }

        if let Some(data_plans) = data.get("dataPlans").and_then(Value::as_array)
            && let Some(network) = slug_to_inlomax_network(service_id)
        {
            for entry in data_plans {
                if entry.get("network").and_then(Value::as_str) == Some(network) {
                    let plan_name = format!(
                        "{} - ₦{} ({})",
                        entry
                            .get("dataPlan")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                        entry
                            .get("amount")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                        entry
                            .get("dataType")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    );
                    let amount = parse_ngn_amount(entry.get("amount").unwrap_or(&Value::Null));
                    variations.push(UtilityVariation {
                        variation_code: entry
                            .get("serviceID")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        name: plan_name,
                        amount,
                    });
                }
            }
        }

        if let Some(cable_plans) = data.get("cablePlans").and_then(Value::as_array)
            && let Some(cable) = slug_to_inlomax_network(service_id)
        {
            for entry in cable_plans {
                if entry.get("cable").and_then(Value::as_str) == Some(cable) {
                    let amount = parse_ngn_amount(entry.get("amount").unwrap_or(&Value::Null));
                    variations.push(UtilityVariation {
                        variation_code: entry
                            .get("serviceID")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        name: entry
                            .get("cablePlan")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        amount,
                    });
                }
            }
        }

        if let Some(education) = data.get("education").and_then(Value::as_array)
            && let Some(edu_type) = slug_to_inlomax_network(service_id)
        {
            for entry in education {
                if entry.get("type").and_then(Value::as_str) == Some(edu_type) {
                    let amount = parse_ngn_amount(entry.get("amount").unwrap_or(&Value::Null));
                    variations.push(UtilityVariation {
                        variation_code: entry
                            .get("serviceID")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        name: entry
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        amount,
                    });
                }
            }
        }

        Ok(variations)
    }

    async fn validate_reference(
        &self,
        request: &ValidateRefRequest,
    ) -> Result<ValidateRefResponse, ProviderError> {
        let service_id = slug_to_inlomax_service_id(&request.service_id)
            .unwrap_or_else(|| request.service_id.clone());

        let response = if matches!(request.service_id.as_str(), "dstv" | "gotv" | "startimes") {
            self.post_json(
                "validatecable",
                json!({
                    "serviceID": service_id,
                    "iucNum": request.billers_code,
                }),
            )
            .await?
        } else if request.service_id.ends_with("-electric") {
            let meter_type = match request.meter_type.as_deref() {
                Some("postpaid") => 2,
                _ => 1,
            };
            self.post_json(
                "validatemeter",
                json!({
                    "serviceID": service_id,
                    "meterNum": request.billers_code,
                    "meterType": meter_type,
                }),
            )
            .await?
        } else {
            return Ok(ValidateRefResponse::not_required());
        };

        let status = response
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_valid = status == "success";
        let customer_name = response
            .get("data")
            .and_then(|d| d.get("customerName"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        Ok(ValidateRefResponse {
            is_valid,
            customer_name,
            settlement: None,
            biller_name: None,
            product_name: None,
            reference: None,
            raw: response,
        })
    }

    async fn pay(
        &self,
        request: &UtilityPurchaseRequest,
    ) -> Result<UtilityPurchaseResponse, ProviderError> {
        let context = &request.context;
        let endpoint =
            utility_type_to_inlomax_endpoint(&context.utility_type).ok_or_else(|| {
                ProviderError::permanent("inlomax does not support this utility type")
            })?;

        let amount = request.settlement.to_ngn_whole().map_err(|error| {
            ProviderError::permanent(format!("inlomax amount is not whole naira: {error}"))
        })?;

        let request_id = request.request_id.clone();

        let payload = match context.utility_type.as_str() {
            "airtime" => {
                let sid = slug_to_inlomax_service_id(&context.service_id)
                    .unwrap_or_else(|| context.service_id.clone());
                json!({
                    "serviceID": sid,
                    "amount": amount,
                    "mobileNumber": context.billers_code,
                    "request-id": request_id,
                })
            }
            "data" => {
                let sid = context.variation_code.clone().unwrap_or_else(|| {
                    slug_to_inlomax_service_id(&context.service_id)
                        .unwrap_or_else(|| context.service_id.clone())
                });
                json!({
                    "serviceID": sid,
                    "mobileNumber": context.billers_code,
                    "request-id": request_id,
                })
            }
            "dstv" | "gotv" | "startimes" | "television" => {
                let sid = context.variation_code.clone().unwrap_or_else(|| {
                    slug_to_inlomax_service_id(&context.service_id)
                        .unwrap_or_else(|| context.service_id.clone())
                });
                json!({
                    "serviceID": sid,
                    "iucNum": context.billers_code,
                    "request-id": request_id,
                })
            }
            "electricity" => {
                let sid = slug_to_inlomax_service_id(&context.service_id)
                    .unwrap_or_else(|| context.service_id.clone());
                let meter_type = match context.meter_type.as_deref() {
                    Some("postpaid") => 2,
                    _ => 1,
                };
                json!({
                    "serviceID": sid,
                    "meterNum": context.billers_code,
                    "meterType": meter_type,
                    "amount": amount,
                    "request-id": request_id,
                })
            }
            "waec" | "jamb" => {
                let sid = slug_to_inlomax_service_id(&context.service_id)
                    .unwrap_or_else(|| context.service_id.clone());
                json!({
                    "serviceID": sid,
                    "quantity": 1,
                    "request-id": request_id,
                })
            }
            _ => {
                return Err(ProviderError::permanent(
                    "unsupported utility type for inlomax",
                ));
            }
        };

        let response = self.post_json(endpoint, payload).await?;

        let top_status = response
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let data = response.get("data").cloned().unwrap_or(json!({}));
        let status_str = data
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or(top_status);
        let status = Self::map_status(Some(status_str));

        if top_status == "error"
            || status == crate::integrations::utility_provider::ProviderTxnStatus::Failed
        {
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("inlomax rejected the purchase");
            return Err(ProviderError::permanent(message));
        }

        let reference = data
            .get("reference")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        tracing::info!(
            order_id = %request.order_id,
            %status_str,
            %reference,
            "inlomax pay completed"
        );
        let token = data
            .get("token")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        Ok(UtilityPurchaseResponse {
            provider_reference: reference.clone(),
            provider_request_id: if reference.is_empty() {
                request_id
            } else {
                reference.clone()
            },
            status,
            token,
            raw: response,
            provider: None,
        })
    }

    async fn requery(&self, request_id: &str) -> Result<RequeryResponse, ProviderError> {
        let response = self
            .post_json("transaction", json!({"reference": request_id}))
            .await?;

        let top_status = response
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let message = response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let data = response.get("data").cloned().unwrap_or(json!({}));
        let status_str = data
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let status = if is_not_found_reference(top_status, message) {
            crate::integrations::utility_provider::ProviderTxnStatus::NotFound
        } else {
            Self::map_status(Some(status_str))
        };
        let token = data
            .get("token")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        Ok(RequeryResponse {
            provider_request_id: request_id.to_owned(),
            status,
            token,
            raw: response,
        })
    }

    async fn balance(&self) -> Result<Option<Decimal>, ProviderError> {
        let response = self.get_json("balance").await?;
        Ok(parse_balance_response(&response))
    }

    fn verify_webhook(&self, headers: &HeaderMap, body: &[u8]) -> bool {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;

        let Some(signature) = headers
            .get("x-inlomax-signature")
            .and_then(|value| value.to_str().ok())
        else {
            return false;
        };

        let Ok(mut mac) =
            Hmac::<Sha256>::new_from_slice(self.webhook_secret.expose_secret().as_bytes())
        else {
            return false;
        };
        mac.update(body);
        let expected = hex::encode(mac.finalize().into_bytes());
        expected
            .as_bytes()
            .ct_eq(signature.trim().as_bytes())
            .into()
    }

    fn parse_webhook_event(&self, payload: &[u8]) -> Result<ProviderWebhookEvent, ProviderError> {
        let value = serde_json::from_slice::<Value>(payload).map_err(|error| {
            ProviderError::new(
                ProviderErrorKind::InvalidResponse,
                format!("invalid inlomax webhook payload: {error}"),
            )
        })?;

        let reference = value
            .get("data")
            .and_then(|d| d.get("reference"))
            .and_then(Value::as_str)
            .or_else(|| value.get("reference").and_then(Value::as_str))
            .unwrap_or_default()
            .to_owned();

        let status_str = value
            .get("data")
            .and_then(|d| d.get("status"))
            .and_then(Value::as_str)
            .or_else(|| value.get("status").and_then(Value::as_str))
            .unwrap_or_default();

        let status = Self::map_status(Some(status_str));
        let token = value
            .get("data")
            .and_then(|d| d.get("token"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        Ok(ProviderWebhookEvent {
            provider_request_id: reference,
            status,
            token,
            raw: value,
        })
    }
}

fn is_not_found_reference(status: &str, message: &str) -> bool {
    status.eq_ignore_ascii_case("error")
        && message.to_ascii_lowercase().contains("invalid reference")
}

fn parse_balance_response(response: &Value) -> Option<Decimal> {
    let value = response
        .get("data")
        .and_then(|data| data.get("funds"))
        .or_else(|| response.get("balance"))?;
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whole_naira_amounts() {
        assert_eq!(parse_ngn_amount(&json!("1,500.00")), Some(1500));
        assert_eq!(parse_ngn_amount(&json!("1500")), Some(1500));
        assert_eq!(parse_ngn_amount(&json!(1500)), Some(1500));
        assert_eq!(parse_ngn_amount(&json!(" 750.0 ")), Some(750));
    }

    #[test]
    fn rejects_fractional_and_negative_amounts() {
        assert_eq!(parse_ngn_amount(&json!("1499.50")), None);
        assert_eq!(parse_ngn_amount(&json!("-100")), None);
        assert_eq!(parse_ngn_amount(&json!("not a number")), None);
        assert_eq!(parse_ngn_amount(&json!(null)), None);
    }

    #[test]
    fn slug_to_service_id_maps_correctly() {
        assert_eq!(slug_to_inlomax_service_id("mtn"), Some(String::from("1")));
        assert_eq!(
            slug_to_inlomax_service_id("airtel"),
            Some(String::from("2"))
        );
        assert_eq!(
            slug_to_inlomax_service_id("ikeja-electric"),
            Some(String::from("1"))
        );
        assert_eq!(slug_to_inlomax_service_id("unknown"), None);
    }

    #[test]
    fn slug_to_network_maps_correctly() {
        assert_eq!(slug_to_inlomax_network("mtn-data"), Some("MTN"));
        assert_eq!(slug_to_inlomax_network("airtel-data"), Some("AIRTEL"));
        assert_eq!(slug_to_inlomax_network("glo-data"), Some("GLO"));
        assert_eq!(slug_to_inlomax_network("9mobile-data"), Some("9MOBILE"));
        assert_eq!(slug_to_inlomax_network("dstv"), Some("DSTV"));
        assert_eq!(slug_to_inlomax_network("gotv"), Some("GOTV"));
        assert_eq!(slug_to_inlomax_network("startimes"), Some("STARTIMES"));
        assert_eq!(slug_to_inlomax_network("waec-registration"), Some("WAEC"));
        assert_eq!(slug_to_inlomax_network("jamb"), Some("JAMB"));
        assert_eq!(slug_to_inlomax_network("mtn"), None);
        assert_eq!(slug_to_inlomax_network("unknown"), None);
    }

    #[test]
    fn invalid_reference_is_reported_as_not_found() {
        assert!(is_not_found_reference("error", "Invalid reference"));
        assert!(is_not_found_reference("ERROR", "invalid reference"));
        assert!(!is_not_found_reference("error", "Insufficient funds"));
        assert!(!is_not_found_reference("success", "Invalid reference"));
    }

    #[test]
    fn balance_response_is_parsed_from_funds_or_balance() {
        assert_eq!(
            parse_balance_response(&json!({"data": {"funds": "5556.475"}})),
            Some(Decimal::new(5_556_475, 3))
        );
        assert_eq!(
            parse_balance_response(&json!({"balance": 1200.5})),
            Some(Decimal::new(12_005, 1))
        );
        assert_eq!(parse_balance_response(&json!({"data": {}})), None);
    }

    #[test]
    fn status_mapping_works() {
        assert_eq!(
            InlomaxClient::map_status(Some("success")),
            ProviderTxnStatus::Delivered
        );
        assert_eq!(
            InlomaxClient::map_status(Some("processing")),
            ProviderTxnStatus::Pending
        );
        assert_eq!(
            InlomaxClient::map_status(Some("failed")),
            ProviderTxnStatus::Failed
        );
        assert_eq!(
            InlomaxClient::map_status(Some("error")),
            ProviderTxnStatus::Failed
        );
        assert_eq!(InlomaxClient::map_status(None), ProviderTxnStatus::Pending);
    }
}
