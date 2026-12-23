use std::sync::Arc;

use axum::http::HeaderMap;
use rust_decimal::Decimal;

use crate::config::AppConfig;
use crate::integrations::{
    dtone::DtoneClient,
    inference::{InferenceChatRequest, InferenceChatResponse},
    inlomax::InlomaxClient,
    openrouter::OpenRouterClient,
    remita::RemitaClient,
    remita_collections::RemitaCollectionsClient,
    utility_provider::{
        ProviderError, ProviderErrorKind, ProviderKind, ProviderWebhookEvent, RequeryResponse,
        UtilityProvider, UtilityPurchaseRequest, UtilityPurchaseResponse, UtilityVariation,
        ValidateRefRequest, ValidateRefResponse,
    },
    vtpass::VtpassClient,
};
use crate::observability::MetricsRegistry;

const INLOMAX_UTILITY_TYPES: &[&str] = &[
    "airtime",
    "data",
    "dstv",
    "gotv",
    "startimes",
    "electricity",
    "waec",
    "jamb",
];

#[derive(Clone)]
pub struct ProviderClients {
    inlomax: Option<Arc<InlomaxClient>>,
    vtpass: Arc<VtpassClient>,
    remita: Option<Arc<RemitaClient>>,
    remita_collections: Option<Arc<RemitaCollectionsClient>>,
    dtone: Option<Arc<DtoneClient>>,
}

impl ProviderClients {
    pub fn new(
        vtpass: VtpassClient,
        remita: Option<RemitaClient>,
        remita_collections: Option<RemitaCollectionsClient>,
        inlomax: Option<InlomaxClient>,
        dtone: Option<DtoneClient>,
    ) -> Self {
        Self {
            inlomax: inlomax.map(Arc::new),
            vtpass: Arc::new(vtpass),
            remita: remita.map(Arc::new),
            remita_collections: remita_collections.map(Arc::new),
            dtone: dtone.map(Arc::new),
        }
    }

    pub fn from_config(config: &AppConfig) -> Result<Self, ProviderError> {
        let vtpass = VtpassClient::from_config(config)
            .map_err(|error| ProviderError::outage(error.to_string()))?;
        let remita = RemitaClient::from_config(config).ok();
        let remita_collections = RemitaCollectionsClient::from_config(config).ok();
        let inlomax = InlomaxClient::from_config(config).ok();
        let dtone = DtoneClient::from_config(config).ok();

        Ok(Self::new(
            vtpass,
            remita,
            remita_collections,
            inlomax,
            dtone,
        ))
    }

    pub fn dtone(&self) -> Option<Arc<DtoneClient>> {
        self.dtone.clone()
    }

    pub fn is_configured(&self, provider: &str) -> bool {
        match provider {
            "inlomax" => self.inlomax.is_some(),
            "vtpass" => true,
            "remita" => self.remita.is_some(),
            "remita_collections" => self.remita_collections.is_some(),
            "dtone" => self.dtone.is_some(),
            _ => false,
        }
    }

    pub fn provider_for_name(
        &self,
        provider: &str,
    ) -> Result<Arc<dyn UtilityProvider>, ProviderError> {
        match provider {
            "inlomax" => match self.inlomax.clone() {
                Some(client) => Ok(client as Arc<dyn UtilityProvider>),
                None => Err(ProviderError::outage("inlomax is not configured")),
            },
            "vtpass" => Ok(self.vtpass.clone() as Arc<dyn UtilityProvider>),
            "remita" => match self.remita.clone() {
                Some(client) => Ok(client as Arc<dyn UtilityProvider>),
                None => Err(ProviderError::outage("remita is not configured")),
            },
            "remita_collections" => match self.remita_collections.clone() {
                Some(client) => Ok(client as Arc<dyn UtilityProvider>),
                None => Err(ProviderError::outage(
                    "remita collections is not configured",
                )),
            },
            "dtone" => match self.dtone.clone() {
                Some(client) => Ok(client as Arc<dyn UtilityProvider>),
                None => Err(ProviderError::outage("dt one is not configured")),
            },
            other => Err(ProviderError::permanent(format!(
                "unknown provider {other} for this product"
            ))),
        }
    }

    pub fn provider_for(
        &self,
        utility_type: &str,
    ) -> Result<Arc<dyn UtilityProvider>, ProviderError> {
        match utility_type {
            "school_fees" => match self.remita_collections.clone() {
                Some(r) => Ok(r as Arc<dyn UtilityProvider>),
                None => Err(ProviderError::new(
                    ProviderErrorKind::Outage,
                    "Remita Collections is not configured. Set REMITA_COLLECTIONS_BASE_URL and REMITA_COLLECTIONS_SECRET_KEY to enable school fees payments.",
                )),
            },
            ut if INLOMAX_UTILITY_TYPES.contains(&ut) => match self.inlomax.clone() {
                Some(i) => Ok(i as Arc<dyn UtilityProvider>),
                None => Ok(self.vtpass.clone() as Arc<dyn UtilityProvider>),
            },
            _ => Ok(self.vtpass.clone() as Arc<dyn UtilityProvider>),
        }
    }

    pub fn provider_kind_for(&self, utility_type: &str) -> ProviderKind {
        match utility_type {
            "school_fees" if self.remita_collections.is_some() => ProviderKind::Remita,
            ut if INLOMAX_UTILITY_TYPES.contains(&ut) && self.inlomax.is_some() => {
                ProviderKind::Inlomax
            }
            _ => ProviderKind::Vtpass,
        }
    }

    pub fn configured_providers(&self) -> Vec<String> {
        ["inlomax", "vtpass", "remita", "remita_collections", "dtone"]
            .into_iter()
            .filter(|provider| self.is_configured(provider))
            .map(ToOwned::to_owned)
            .collect()
    }
}

#[derive(Clone)]
pub struct ProviderDispatcher {
    clients: ProviderClients,
    metrics: Option<Arc<MetricsRegistry>>,
    sealed: Option<Arc<crate::dispatch::gateway::SealedGateway>>,
    openrouter: Option<Arc<OpenRouterClient>>,
}

impl ProviderDispatcher {
    pub fn new(
        vtpass: VtpassClient,
        remita: Option<RemitaClient>,
        remita_collections: Option<RemitaCollectionsClient>,
        inlomax: Option<InlomaxClient>,
        dtone: Option<DtoneClient>,
    ) -> Self {
        Self {
            clients: ProviderClients::new(vtpass, remita, remita_collections, inlomax, dtone),
            metrics: None,
            sealed: None,
            openrouter: None,
        }
    }

    pub fn from_config(config: &AppConfig) -> Result<Self, ProviderError> {
        let sealed = match crate::dispatch::gateway::SealedGateway::from_config(config) {
            Ok(sealed) => sealed.map(Arc::new),
            Err(error) => {
                return Err(ProviderError::new(
                    ProviderErrorKind::Outage,
                    format!("sealed dispatch keys are configured but unusable: {error}"),
                ));
            }
        };
        let openrouter = OpenRouterClient::from_config(config)
            .map_err(|error| ProviderError::new(ProviderErrorKind::Outage, error.to_string()))?
            .map(Arc::new);

        Ok(Self {
            clients: ProviderClients::from_config(config)?,
            metrics: None,
            sealed,
            openrouter,
        })
    }

    pub fn with_openrouter(mut self, client: OpenRouterClient) -> Self {
        self.openrouter = Some(Arc::new(client));
        self
    }

    pub fn openrouter(&self) -> Option<Arc<OpenRouterClient>> {
        self.openrouter.clone()
    }

    pub async fn inference_chat(
        &self,
        request: &InferenceChatRequest,
    ) -> Result<InferenceChatResponse, ProviderError> {
        let Some(client) = self.openrouter.as_ref() else {
            return Err(ProviderError::outage(
                "inference upstream is not configured",
            ));
        };
        client.chat(request).await
    }

    pub fn with_metrics(mut self, metrics: Arc<MetricsRegistry>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    pub fn with_sealed(mut self, sealed: Arc<crate::dispatch::gateway::SealedGateway>) -> Self {
        self.sealed = Some(sealed);
        self
    }

    pub fn sealed(&self) -> Option<Arc<crate::dispatch::gateway::SealedGateway>> {
        self.sealed.clone()
    }

    pub fn clients(&self) -> &ProviderClients {
        &self.clients
    }

    pub fn dtone(&self) -> Option<Arc<DtoneClient>> {
        self.clients.dtone()
    }

    pub fn provider_name_is_known(provider: &str) -> bool {
        matches!(
            provider,
            "inlomax" | "vtpass" | "remita" | "remita_collections" | "dtone" | "inference"
        )
    }

    pub fn is_configured(&self, provider: &str) -> bool {
        match provider {
            "inference" => self.openrouter.is_some(),
            other => self.clients.is_configured(other),
        }
    }

    pub fn provider_for_name(
        &self,
        provider: &str,
    ) -> Result<Arc<dyn UtilityProvider>, ProviderError> {
        self.clients.provider_for_name(provider)
    }

    pub async fn balance(&self, provider: &str) -> Result<Option<Decimal>, ProviderError> {
        self.provider_for_name(provider)?.balance().await
    }

    pub fn provider_for(
        &self,
        utility_type: &str,
    ) -> Result<Arc<dyn UtilityProvider>, ProviderError> {
        self.clients.provider_for(utility_type)
    }

    pub fn provider_kind_for(&self, utility_type: &str) -> ProviderKind {
        self.clients.provider_kind_for(utility_type)
    }

    pub fn configured_providers(&self) -> Vec<String> {
        let mut providers = self.clients.configured_providers();
        if self.openrouter.is_some() {
            providers.push(String::from("inference"));
        }
        providers
    }

    pub async fn render_provider_metrics(&self) -> String {
        match &self.metrics {
            Some(metrics) => metrics.render_provider_metrics().await,
            None => String::new(),
        }
    }

    pub async fn pay_for_product(
        &self,
        provider: &str,
        failover: Option<&str>,
        request: &UtilityPurchaseRequest,
    ) -> Result<UtilityPurchaseResponse, ProviderError> {
        match self.provider_for_name(provider) {
            Ok(primary) => match primary.pay(request).await {
                Ok(mut response) => {
                    response.provider = Some(provider.to_owned());
                    Ok(response)
                }
                Err(error) => {
                    self.record_provider_error(primary.kind());

                    if matches!(error.kind, ProviderErrorKind::Outage)
                        && let Some(failover) = failover
                        && self.is_configured(failover)
                        && failover != provider
                    {
                        tracing::warn!(
                            provider,
                            failover,
                            error = %error,
                            "product provider outage, falling back to the recorded failover"
                        );
                        let secondary = self.provider_for_name(failover)?;
                        match secondary.pay(request).await {
                            Ok(mut response) => {
                                response.provider = Some(failover.to_owned());
                                Ok(response)
                            }
                            Err(error) => {
                                self.record_provider_error(secondary.kind());
                                Err(error)
                            }
                        }
                    } else {
                        Err(error)
                    }
                }
            },
            Err(error) => {
                if matches!(error.kind, ProviderErrorKind::Outage)
                    && let Some(failover) = failover
                    && self.is_configured(failover)
                    && failover != provider
                {
                    tracing::warn!(
                        provider,
                        failover,
                        error = %error,
                        "primary is not configured, falling back to the recorded failover"
                    );
                    let secondary = self.provider_for_name(failover)?;
                    match secondary.pay(request).await {
                        Ok(mut response) => {
                            response.provider = Some(failover.to_owned());
                            Ok(response)
                        }
                        Err(error) => {
                            self.record_provider_error(secondary.kind());
                            Err(error)
                        }
                    }
                } else {
                    Err(error)
                }
            }
        }
    }

    pub async fn requery_for_product(
        &self,
        provider: &str,
        request_id: &str,
    ) -> Result<RequeryResponse, ProviderError> {
        let provider = self.provider_for_name(provider)?;
        let result = provider.requery(request_id).await;
        if result.is_err() {
            self.record_provider_error(provider.kind());
        }
        result
    }

    fn record_provider_error(&self, kind: ProviderKind) {
        if let Some(metrics) = self.metrics.as_ref() {
            metrics.record_provider_error(kind.as_label());
        }
    }

    pub async fn service_variations(
        &self,
        utility_type: &str,
        service_id: &str,
    ) -> Result<Vec<UtilityVariation>, ProviderError> {
        self.provider_for(utility_type)?
            .service_variations(service_id)
            .await
    }

    pub async fn validate_reference(
        &self,
        utility_type: &str,
        request: &ValidateRefRequest,
    ) -> Result<ValidateRefResponse, ProviderError> {
        if !crate::domain::service_ref::requires_provider_validation(utility_type) {
            return Ok(ValidateRefResponse::not_required());
        }
        self.provider_for(utility_type)?
            .validate_reference(request)
            .await
    }

    pub async fn pay(
        &self,
        utility_type: &str,
        request: &UtilityPurchaseRequest,
    ) -> Result<UtilityPurchaseResponse, ProviderError> {
        let provider = self.provider_for(utility_type)?;

        match provider.pay(request).await {
            Ok(mut response) => {
                response.provider = Some(provider.kind().as_label().to_owned());
                Ok(response)
            }
            Err(error) => {
                self.record_provider_error(provider.kind());
                if matches!(error.kind, ProviderErrorKind::Outage) {
                    if INLOMAX_UTILITY_TYPES.contains(&utility_type)
                        && self.clients.inlomax.is_some()
                    {
                        tracing::warn!(error = %error, "inlomax outage, falling back to vtpass");
                        let mut response = self.clients.vtpass.pay(request).await?;
                        response.provider = Some(String::from("vtpass"));
                        return Ok(response);
                    }
                    if utility_type == "electricity"
                        && let Some(ref remita) = self.clients.remita
                    {
                        tracing::warn!(error = %error, "primary electricity outage, falling back to remita");
                        let mut response = remita.pay(request).await?;
                        response.provider = Some(String::from("remita"));
                        return Ok(response);
                    }
                }
                if matches!(error.kind, ProviderErrorKind::Transient) {
                    tracing::warn!(error = %error, "provider transient error, NOT falling back — will requery next cycle");
                }
                Err(error)
            }
        }
    }

    pub async fn requery(
        &self,
        utility_type: &str,
        request_id: &str,
    ) -> Result<RequeryResponse, ProviderError> {
        let provider = self.provider_for(utility_type)?;
        let result = provider.requery(request_id).await;
        if result.is_err() {
            self.record_provider_error(provider.kind());
        }
        result
    }

    pub async fn query_transaction(
        &self,
        utility_type: &str,
        transaction_key: &str,
    ) -> Result<RequeryResponse, ProviderError> {
        let provider = self.provider_for(utility_type)?;
        let result = provider.query_transaction(transaction_key).await;
        if result.is_err() {
            self.record_provider_error(provider.kind());
        }
        result
    }
}

#[derive(Clone)]
pub struct WebhookVerifier {
    vtpass: VtpassClient,
    inlomax: Option<InlomaxClient>,
    dtone: Option<DtoneClient>,
}

impl WebhookVerifier {
    pub fn new(
        vtpass: VtpassClient,
        inlomax: Option<InlomaxClient>,
        dtone: Option<DtoneClient>,
    ) -> Self {
        Self {
            vtpass,
            inlomax,
            dtone,
        }
    }

    pub fn from_config(config: &AppConfig) -> Result<Self, ProviderError> {
        let vtpass = VtpassClient::from_webhook_config(config)
            .map_err(|error| ProviderError::outage(error.to_string()))?;
        let inlomax = InlomaxClient::from_webhook_config(config).ok();
        let dtone = DtoneClient::from_webhook_config(config).ok();

        Ok(Self::new(vtpass, inlomax, dtone))
    }

    pub fn dtone(&self) -> Option<Arc<DtoneClient>> {
        self.dtone.clone().map(Arc::new)
    }

    pub fn verify_webhook(&self, utility_type: &str, headers: &HeaderMap, body: &[u8]) -> bool {
        match self.provider_for(utility_type) {
            Ok(provider) => provider.verify_webhook(headers, body),
            Err(_) => false,
        }
    }

    pub fn parse_webhook_event(
        &self,
        utility_type: &str,
        body: &[u8],
    ) -> Result<ProviderWebhookEvent, ProviderError> {
        self.provider_for(utility_type)?.parse_webhook_event(body)
    }

    fn provider_for(&self, utility_type: &str) -> Result<Arc<dyn UtilityProvider>, ProviderError> {
        match utility_type {
            "inlomax" => self
                .inlomax
                .clone()
                .map(|client| Arc::new(client) as Arc<dyn UtilityProvider>)
                .ok_or_else(|| ProviderError::outage("inlomax webhook verifier is not configured")),
            "vtpass" => Ok(Arc::new(self.vtpass.clone()) as Arc<dyn UtilityProvider>),
            "school_fees" => Err(ProviderError::outage(
                "remita collections does not accept signed webhooks",
            )),
            ut if INLOMAX_UTILITY_TYPES.contains(&ut) => match self.inlomax.clone() {
                Some(client) => Ok(Arc::new(client) as Arc<dyn UtilityProvider>),
                None => Ok(Arc::new(self.vtpass.clone()) as Arc<dyn UtilityProvider>),
            },
            _ => Ok(Arc::new(self.vtpass.clone()) as Arc<dyn UtilityProvider>),
        }
    }
}

pub fn warn_unconfigured_providers(rows: &[(String, Option<String>)], configured: &[String]) {
    for (provider, failover) in rows {
        if !ProviderDispatcher::provider_name_is_known(provider)
            || !configured.iter().any(|name| name == provider)
        {
            tracing::warn!(
                provider,
                "enabled product resolves to a provider adapter that is not configured"
            );
        }
        if let Some(failover) = failover
            && (!ProviderDispatcher::provider_name_is_known(failover)
                || !configured.iter().any(|name| name == failover))
        {
            tracing::warn!(
                provider,
                failover,
                "enabled product names a failover adapter that is not configured"
            );
        }
    }
}
