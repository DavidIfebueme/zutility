use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use rust_decimal::Decimal;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::RwLock,
    time::timeout,
};

use crate::integrations::{
    dtone::{DtoneBalanceRow, DtoneProduct, DtoneTransaction},
    utility_provider::{
        ProviderError, ProviderErrorKind, ProviderKind, RequeryResponse, UtilityPurchaseRequest,
        UtilityPurchaseResponse, UtilityVariation, ValidateRefRequest, ValidateRefResponse,
    },
};

use super::protocol::{DispatchRequest, DispatchResponse};

const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
const BALANCE_FRESH: Duration = Duration::from_secs(300);
const BALANCE_STALE: Duration = Duration::from_secs(900);

#[derive(Debug, Clone)]
pub struct DispatchClient {
    socket_path: PathBuf,
    timeout: Duration,
    balances: Arc<RwLock<HashMap<String, CachedBalance>>>,
}

#[derive(Debug, Clone, Copy)]
struct CachedBalance {
    amount: Option<Decimal>,
    fetched_at: Instant,
}

#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error("provider gateway is unavailable: {0}")]
    Unavailable(String),
    #[error("provider gateway returned an invalid response: {0}")]
    InvalidResponse(String),
    #[error(transparent)]
    Provider(#[from] ProviderError),
}

impl From<DispatchError> for ProviderError {
    fn from(error: DispatchError) -> Self {
        match error {
            DispatchError::Unavailable(message) => {
                ProviderError::transient(format!("provider gateway is unavailable: {message}"))
            }
            DispatchError::InvalidResponse(message) => ProviderError::new(
                ProviderErrorKind::InvalidResponse,
                format!("provider gateway returned an invalid response: {message}"),
            ),
            DispatchError::Provider(error) => error,
        }
    }
}

impl DispatchClient {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            timeout: DEFAULT_TIMEOUT,
            balances: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub async fn health(&self) -> Result<(), ProviderError> {
        self.request(DispatchRequest::Health, |response| match response {
            DispatchResponse::Health => Some(()),
            _ => None,
        })
        .await
    }

    pub async fn provider_balance(&self, provider: &str) -> Option<Decimal> {
        {
            let cache = self.balances.read().await;
            if let Some(entry) = cache.get(provider)
                && entry.fetched_at.elapsed() < BALANCE_FRESH
            {
                return entry.amount;
            }
        }

        let fetched = self
            .request(
                DispatchRequest::ProviderBalance {
                    provider: provider.to_owned(),
                },
                |response| match response {
                    DispatchResponse::ProviderBalance(amount) => Some(amount),
                    _ => None,
                },
            )
            .await;

        let mut cache = self.balances.write().await;
        match fetched {
            Ok(amount) => {
                cache.insert(
                    provider.to_owned(),
                    CachedBalance {
                        amount,
                        fetched_at: Instant::now(),
                    },
                );
                amount
            }
            Err(error) => {
                tracing::warn!(provider, error = %error, "provider balance lookup failed");
                cache
                    .get(provider)
                    .filter(|entry| entry.fetched_at.elapsed() < BALANCE_STALE)
                    .and_then(|entry| entry.amount)
            }
        }
    }

    pub async fn validate_reference(
        &self,
        utility_type: &str,
        request: &ValidateRefRequest,
    ) -> Result<ValidateRefResponse, ProviderError> {
        self.request(
            DispatchRequest::Validate {
                utility_type: utility_type.to_owned(),
                request: request.clone(),
            },
            |response| match response {
                DispatchResponse::Validate(response) => Some(response),
                _ => None,
            },
        )
        .await
    }

    pub async fn service_variations(
        &self,
        utility_type: &str,
        service_id: &str,
    ) -> Result<Vec<UtilityVariation>, ProviderError> {
        self.request(
            DispatchRequest::Variations {
                utility_type: utility_type.to_owned(),
                service_id: service_id.to_owned(),
            },
            |response| match response {
                DispatchResponse::Variations(variations) => Some(variations),
                _ => None,
            },
        )
        .await
    }

    pub async fn pay(
        &self,
        utility_type: &str,
        request: &UtilityPurchaseRequest,
    ) -> Result<UtilityPurchaseResponse, ProviderError> {
        self.request(
            DispatchRequest::Purchase {
                utility_type: utility_type.to_owned(),
                request: request.clone(),
            },
            |response| match response {
                DispatchResponse::Purchase(response) => Some(response),
                _ => None,
            },
        )
        .await
    }

    pub async fn pay_for_product(
        &self,
        provider: &str,
        failover: Option<&str>,
        request: &UtilityPurchaseRequest,
    ) -> Result<UtilityPurchaseResponse, ProviderError> {
        self.request(
            DispatchRequest::PurchaseForProduct {
                provider: provider.to_owned(),
                failover: failover.map(ToOwned::to_owned),
                request: request.clone(),
            },
            |response| match response {
                DispatchResponse::Purchase(response) => Some(response),
                _ => None,
            },
        )
        .await
    }

    pub async fn requery(
        &self,
        utility_type: &str,
        request_id: &str,
    ) -> Result<RequeryResponse, ProviderError> {
        self.request(
            DispatchRequest::Requery {
                utility_type: utility_type.to_owned(),
                request_id: request_id.to_owned(),
            },
            |response| match response {
                DispatchResponse::Requery(response) => Some(response),
                _ => None,
            },
        )
        .await
    }

    pub async fn requery_for_product(
        &self,
        provider: &str,
        request_id: &str,
    ) -> Result<RequeryResponse, ProviderError> {
        self.request(
            DispatchRequest::RequeryForProduct {
                provider: provider.to_owned(),
                request_id: request_id.to_owned(),
            },
            |response| match response {
                DispatchResponse::Requery(response) => Some(response),
                _ => None,
            },
        )
        .await
    }

    pub async fn query_transaction(
        &self,
        utility_type: &str,
        transaction_key: &str,
    ) -> Result<RequeryResponse, ProviderError> {
        self.request(
            DispatchRequest::QueryTransaction {
                utility_type: utility_type.to_owned(),
                transaction_key: transaction_key.to_owned(),
            },
            |response| match response {
                DispatchResponse::Requery(response) => Some(response),
                _ => None,
            },
        )
        .await
    }

    pub async fn provider_kind_for(
        &self,
        utility_type: &str,
    ) -> Result<ProviderKind, ProviderError> {
        let label = self
            .request(
                DispatchRequest::ProviderKind {
                    utility_type: utility_type.to_owned(),
                },
                |response| match response {
                    DispatchResponse::ProviderKind(label) => Some(label),
                    _ => None,
                },
            )
            .await?;

        Ok(match label.as_str() {
            "inlomax" => ProviderKind::Inlomax,
            "remita" => ProviderKind::Remita,
            "dtone" => ProviderKind::Dtone,
            _ => ProviderKind::Vtpass,
        })
    }

    pub async fn configured_providers(&self) -> Result<Vec<String>, ProviderError> {
        self.request(
            DispatchRequest::ConfiguredProviders,
            |response| match response {
                DispatchResponse::ConfiguredProviders(providers) => Some(providers),
                _ => None,
            },
        )
        .await
    }

    pub async fn provider_metrics(&self) -> Result<String, ProviderError> {
        self.request(
            DispatchRequest::ProviderMetrics,
            |response| match response {
                DispatchResponse::ProviderMetrics(payload) => Some(payload),
                _ => None,
            },
        )
        .await
    }

    pub async fn sealing_status(&self) -> Result<bool, ProviderError> {
        self.request(DispatchRequest::SealingStatus, |response| match response {
            DispatchResponse::SealingStatus(available) => Some(available),
            _ => None,
        })
        .await
    }

    pub async fn sealed_validate(
        &self,
        request: &super::sealed::SealedValidateRelay,
    ) -> Result<super::sealed::SealedValidateResult, ProviderError> {
        self.request(
            DispatchRequest::SealedValidate {
                request: request.clone(),
            },
            |response| match response {
                DispatchResponse::SealedValidate(result) => Some(result),
                _ => None,
            },
        )
        .await
    }

    pub async fn sealed_purchase(
        &self,
        request: &super::sealed::SealedPurchaseRelay,
    ) -> Result<super::sealed::SealedPurchaseResult, ProviderError> {
        self.request(
            DispatchRequest::SealedPurchase {
                request: request.clone(),
            },
            |response| match response {
                DispatchResponse::SealedPurchase(result) => Some(result),
                _ => None,
            },
        )
        .await
    }

    pub async fn sealed_reveal(
        &self,
        request: &super::sealed::SealedRevealRelay,
    ) -> Result<super::sealed::SealedRevealResult, ProviderError> {
        self.request(
            DispatchRequest::SealedReveal {
                request: request.clone(),
            },
            |response| match response {
                DispatchResponse::SealedReveal(result) => Some(result),
                _ => None,
            },
        )
        .await
    }

    pub async fn dtone_products(
        &self,
        country_iso3: &str,
        service_id: u32,
    ) -> Result<Vec<DtoneProduct>, ProviderError> {
        self.request(
            DispatchRequest::DtoneProducts {
                country_iso3: country_iso3.to_owned(),
                service_id,
            },
            |response| match response {
                DispatchResponse::DtoneProducts(products) => Some(products),
                _ => None,
            },
        )
        .await
    }

    pub async fn dtone_balance(&self) -> Result<Vec<DtoneBalanceRow>, ProviderError> {
        self.request(DispatchRequest::DtoneBalance, |response| match response {
            DispatchResponse::DtoneBalance(rows) => Some(rows),
            _ => None,
        })
        .await
    }

    pub async fn dtone_create(
        &self,
        request: &UtilityPurchaseRequest,
    ) -> Result<UtilityPurchaseResponse, ProviderError> {
        self.request(
            DispatchRequest::DtoneCreate {
                request: request.clone(),
            },
            |response| match response {
                DispatchResponse::DtoneCreate(response) => Some(response),
                _ => None,
            },
        )
        .await
    }

    pub async fn dtone_requery(
        &self,
        external_id: &str,
    ) -> Result<Option<DtoneTransaction>, ProviderError> {
        self.request(
            DispatchRequest::DtoneRequery {
                external_id: external_id.to_owned(),
            },
            |response| match response {
                DispatchResponse::DtoneRequery(transaction) => Some(transaction),
                _ => None,
            },
        )
        .await
    }

    pub async fn inference_chat(
        &self,
        request: &crate::integrations::inference::InferenceChatRequest,
    ) -> Result<crate::integrations::inference::InferenceChatResponse, ProviderError> {
        self.request(
            DispatchRequest::InferenceChat {
                request: request.clone(),
            },
            |response| match response {
                DispatchResponse::InferenceChat(result) => Some(result),
                _ => None,
            },
        )
        .await
    }

    async fn request<T>(
        &self,
        request: DispatchRequest,
        decode: impl FnOnce(DispatchResponse) -> Option<T>,
    ) -> Result<T, ProviderError> {
        let response = self.exchange(request).await.map_err(ProviderError::from)?;
        match response {
            DispatchResponse::Error(error) => Err(error.into()),
            other => decode(other).ok_or_else(|| {
                ProviderError::new(
                    ProviderErrorKind::InvalidResponse,
                    "provider gateway returned an unexpected response",
                )
            }),
        }
    }

    async fn exchange(&self, request: DispatchRequest) -> Result<DispatchResponse, DispatchError> {
        let body = serde_json::to_vec(&request)
            .map_err(|error| DispatchError::InvalidResponse(error.to_string()))?;
        let length = u32::try_from(body.len()).map_err(|_| {
            DispatchError::InvalidResponse(String::from("dispatch request is too large"))
        })?;

        let round_trip = async {
            let mut stream = UnixStream::connect(&self.socket_path)
                .await
                .map_err(|error| DispatchError::Unavailable(error.to_string()))?;
            stream
                .write_all(&length.to_be_bytes())
                .await
                .map_err(|error| DispatchError::Unavailable(error.to_string()))?;
            stream
                .write_all(&body)
                .await
                .map_err(|error| DispatchError::Unavailable(error.to_string()))?;
            stream
                .flush()
                .await
                .map_err(|error| DispatchError::Unavailable(error.to_string()))?;

            let response = read_frame(&mut stream)
                .await
                .map_err(|error| DispatchError::Unavailable(error.to_string()))?;
            serde_json::from_slice::<DispatchResponse>(&response)
                .map_err(|error| DispatchError::InvalidResponse(error.to_string()))
        };

        timeout(self.timeout, round_trip)
            .await
            .map_err(|_| DispatchError::Unavailable(String::from("dispatch request timed out")))?
    }
}

async fn read_frame(stream: &mut UnixStream) -> std::io::Result<Vec<u8>> {
    let mut length = [0u8; 4];
    stream.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "dispatch frame is too large",
        ));
    }

    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).await?;
    Ok(body)
}
