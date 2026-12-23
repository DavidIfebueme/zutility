use std::{io, path::Path, sync::Arc};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
};

use crate::integrations::{
    provider_dispatcher::ProviderDispatcher,
    utility_provider::{ProviderError, ProviderErrorKind},
};

use super::protocol::{DispatchRequest, DispatchResponse};

const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 32;

pub async fn bind(socket_path: &Path) -> io::Result<UnixListener> {
    match tokio::fs::remove_file(socket_path).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    if let Some(parent) = socket_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let listener = UnixListener::bind(socket_path)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = std::fs::Permissions::from_mode(0o660);
        tokio::fs::set_permissions(socket_path, permissions).await?;
    }

    Ok(listener)
}

pub async fn serve(listener: UnixListener, dispatcher: ProviderDispatcher) {
    let permits = Arc::new(Semaphore::new(MAX_IN_FLIGHT));

    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let Ok(permit) = permits.clone().acquire_owned().await else {
                    return;
                };
                let dispatcher = dispatcher.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Err(error) = handle_connection(stream, dispatcher).await {
                        tracing::warn!(error = %error, "provider gateway connection failed");
                    }
                });
            }
            Err(error) => {
                tracing::warn!(error = %error, "provider gateway accept failed");
            }
        }
    }
}

async fn handle_connection(
    mut stream: UnixStream,
    dispatcher: ProviderDispatcher,
) -> io::Result<()> {
    let request = read_frame(&mut stream).await?;
    let request = serde_json::from_slice::<DispatchRequest>(&request)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let response = respond(request, &dispatcher).await;
    let body = serde_json::to_vec(&response)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let length = u32::try_from(body.len()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "dispatch response is too large")
    })?;

    stream.write_all(&length.to_be_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await
}

async fn respond(request: DispatchRequest, dispatcher: &ProviderDispatcher) -> DispatchResponse {
    match request {
        DispatchRequest::Health => DispatchResponse::Health,
        DispatchRequest::Validate {
            utility_type,
            request,
        } => match dispatcher.validate_reference(&utility_type, &request).await {
            Ok(response) => DispatchResponse::Validate(response),
            Err(error) => DispatchResponse::Error(error.into()),
        },
        DispatchRequest::Purchase {
            utility_type,
            request,
        } => match dispatcher.pay(&utility_type, &request).await {
            Ok(response) => DispatchResponse::Purchase(response),
            Err(error) => DispatchResponse::Error(error.into()),
        },
        DispatchRequest::PurchaseForProduct {
            provider,
            failover,
            request,
        } => match dispatcher
            .pay_for_product(&provider, failover.as_deref(), &request)
            .await
        {
            Ok(response) => DispatchResponse::Purchase(response),
            Err(error) => DispatchResponse::Error(error.into()),
        },
        DispatchRequest::Requery {
            utility_type,
            request_id,
        } => match dispatcher.requery(&utility_type, &request_id).await {
            Ok(response) => DispatchResponse::Requery(response),
            Err(error) => DispatchResponse::Error(error.into()),
        },
        DispatchRequest::RequeryForProduct {
            provider,
            request_id,
        } => match dispatcher.requery_for_product(&provider, &request_id).await {
            Ok(response) => DispatchResponse::Requery(response),
            Err(error) => DispatchResponse::Error(error.into()),
        },
        DispatchRequest::QueryTransaction {
            utility_type,
            transaction_key,
        } => match dispatcher
            .query_transaction(&utility_type, &transaction_key)
            .await
        {
            Ok(response) => DispatchResponse::Requery(response),
            Err(error) => DispatchResponse::Error(error.into()),
        },
        DispatchRequest::Variations {
            utility_type,
            service_id,
        } => match dispatcher
            .service_variations(&utility_type, &service_id)
            .await
        {
            Ok(variations) => DispatchResponse::Variations(variations),
            Err(error) => DispatchResponse::Error(error.into()),
        },
        DispatchRequest::DtoneProducts {
            country_iso3,
            service_id,
        } => match dispatcher.dtone() {
            Some(client) => match client.products(&country_iso3, service_id).await {
                Ok(products) => DispatchResponse::DtoneProducts(products),
                Err(error) => DispatchResponse::Error(error.into()),
            },
            None => DispatchResponse::Error(missing_dtone().into()),
        },
        DispatchRequest::DtoneBalance => match dispatcher.dtone() {
            Some(client) => match client.balance().await {
                Ok(rows) => DispatchResponse::DtoneBalance(rows),
                Err(error) => DispatchResponse::Error(error.into()),
            },
            None => DispatchResponse::Error(missing_dtone().into()),
        },
        DispatchRequest::DtoneCreate { request } => match dispatcher.dtone() {
            Some(client) => match client.create_transaction(&request).await {
                Ok(response) => DispatchResponse::DtoneCreate(response),
                Err(error) => DispatchResponse::Error(error.into()),
            },
            None => DispatchResponse::Error(missing_dtone().into()),
        },
        DispatchRequest::DtoneRequery { external_id } => match dispatcher.dtone() {
            Some(client) => match client.requery_transaction(&external_id).await {
                Ok(transaction) => DispatchResponse::DtoneRequery(transaction),
                Err(error) => DispatchResponse::Error(error.into()),
            },
            None => DispatchResponse::Error(missing_dtone().into()),
        },
        DispatchRequest::ProviderKind { utility_type } => DispatchResponse::ProviderKind(
            dispatcher
                .provider_kind_for(&utility_type)
                .as_label()
                .to_owned(),
        ),
        DispatchRequest::ProviderBalance { provider } => {
            match dispatcher.balance(&provider).await {
                Ok(balance) => DispatchResponse::ProviderBalance(balance),
                Err(error) => DispatchResponse::Error(error.into()),
            }
        }
        DispatchRequest::ConfiguredProviders => {
            DispatchResponse::ConfiguredProviders(dispatcher.configured_providers())
        }
        DispatchRequest::ProviderMetrics => {
            DispatchResponse::ProviderMetrics(dispatcher.render_provider_metrics().await)
        }
        DispatchRequest::SealingStatus => DispatchResponse::SealingStatus(
            dispatcher
                .sealed()
                .map(|sealed| sealed.is_available())
                .unwrap_or(false),
        ),
        DispatchRequest::SealedValidate { request } => match dispatcher.sealed() {
            Some(sealed) => match sealed.validate(&request, dispatcher).await {
                Ok(result) => DispatchResponse::SealedValidate(result),
                Err(error) => DispatchResponse::Error(error.into()),
            },
            None => DispatchResponse::Error(missing_sealed().into()),
        },
        DispatchRequest::SealedPurchase { request } => match dispatcher.sealed() {
            Some(sealed) => match sealed.purchase(&request, dispatcher).await {
                Ok(result) => DispatchResponse::SealedPurchase(result),
                Err(error) => DispatchResponse::Error(error.into()),
            },
            None => DispatchResponse::Error(missing_sealed().into()),
        },
        DispatchRequest::SealedReveal { request } => match dispatcher.sealed() {
            Some(sealed) => match sealed.reveal(&request) {
                Ok(result) => DispatchResponse::SealedReveal(result),
                Err(error) => DispatchResponse::Error(error.into()),
            },
            None => DispatchResponse::Error(missing_sealed().into()),
        },
        DispatchRequest::InferenceChat { request } => {
            match dispatcher.inference_chat(&request).await {
                Ok(result) => DispatchResponse::InferenceChat(result),
                Err(error) => DispatchResponse::Error(error.into()),
            }
        }
    }
}

fn missing_sealed() -> ProviderError {
    ProviderError::new(
        ProviderErrorKind::Outage,
        "sealed dispatch is not configured",
    )
}

fn missing_dtone() -> ProviderError {
    ProviderError::new(ProviderErrorKind::Outage, "dt one is not configured")
}

async fn read_frame(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut length = [0u8; 4];
    stream.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "dispatch frame is too large",
        ));
    }

    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).await?;
    Ok(body)
}
