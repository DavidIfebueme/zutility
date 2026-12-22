use serde::{Deserialize, Serialize};

use crate::integrations::{
    dtone::{DtoneBalanceRow, DtoneProduct, DtoneTransaction},
    utility_provider::{
        ProviderError, ProviderErrorKind, RequeryResponse, UtilityPurchaseRequest,
        UtilityPurchaseResponse, UtilityVariation, ValidateRefRequest, ValidateRefResponse,
    },
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum DispatchRequest {
    Health,
    Validate {
        utility_type: String,
        request: ValidateRefRequest,
    },
    Purchase {
        utility_type: String,
        request: UtilityPurchaseRequest,
    },
    PurchaseForProduct {
        provider: String,
        failover: Option<String>,
        request: UtilityPurchaseRequest,
    },
    Requery {
        utility_type: String,
        request_id: String,
    },
    RequeryForProduct {
        provider: String,
        request_id: String,
    },
    QueryTransaction {
        utility_type: String,
        transaction_key: String,
    },
    Variations {
        utility_type: String,
        service_id: String,
    },
    DtoneProducts {
        country_iso3: String,
        service_id: u32,
    },
    DtoneBalance,
    DtoneCreate {
        request: UtilityPurchaseRequest,
    },
    DtoneRequery {
        external_id: String,
    },
    ProviderKind {
        utility_type: String,
    },
    ProviderBalance {
        provider: String,
    },
    ConfiguredProviders,
    ProviderMetrics,
    SealingStatus,
    SealedValidate {
        request: crate::dispatch::sealed::SealedValidateRelay,
    },
    SealedPurchase {
        request: crate::dispatch::sealed::SealedPurchaseRelay,
    },
    SealedReveal {
        request: crate::dispatch::sealed::SealedRevealRelay,
    },
    InferenceChat {
        request: crate::integrations::inference::InferenceChatRequest,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", content = "data", rename_all = "snake_case")]
pub enum DispatchResponse {
    Health,
    Validate(ValidateRefResponse),
    Purchase(UtilityPurchaseResponse),
    Requery(RequeryResponse),
    Variations(Vec<UtilityVariation>),
    DtoneProducts(Vec<DtoneProduct>),
    DtoneBalance(Vec<DtoneBalanceRow>),
    DtoneCreate(UtilityPurchaseResponse),
    DtoneRequery(Option<DtoneTransaction>),
    ProviderKind(String),
    ProviderBalance(Option<rust_decimal::Decimal>),
    ConfiguredProviders(Vec<String>),
    ProviderMetrics(String),
    SealingStatus(bool),
    SealedValidate(crate::dispatch::sealed::SealedValidateResult),
    SealedPurchase(crate::dispatch::sealed::SealedPurchaseResult),
    SealedReveal(crate::dispatch::sealed::SealedRevealResult),
    InferenceChat(crate::integrations::inference::InferenceChatResponse),
    Error(ProviderErrorPayload),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderErrorPayload {
    pub kind: ProviderErrorKind,
    pub message: String,
}

impl From<ProviderError> for ProviderErrorPayload {
    fn from(error: ProviderError) -> Self {
        Self {
            kind: error.kind,
            message: crate::domain::privacy::scrub_failure_text(&error.message),
        }
    }
}

impl From<ProviderErrorPayload> for ProviderError {
    fn from(payload: ProviderErrorPayload) -> Self {
        Self::new(payload.kind, payload.message)
    }
}
