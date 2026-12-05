use std::{path::Path, sync::Arc};

use anyhow::{Context, Result};

use zutility_be::{
    config::AppConfig,
    dispatch::server,
    integrations::provider_dispatcher::ProviderDispatcher,
    observability::{self, MetricsRegistry},
};

#[tokio::main]
async fn main() -> Result<()> {
    observability::init_tracing();
    let config = AppConfig::from_env()?.validate()?;
    let socket_path = config.dispatch_socket.clone();

    let metrics = Arc::new(MetricsRegistry::new());
    let dispatcher = ProviderDispatcher::from_config(&config)?.with_metrics(metrics);

    let listener = server::bind(Path::new(&socket_path))
        .await
        .with_context(|| format!("failed to bind the dispatch socket at {socket_path}"))?;
    tracing::info!(socket = %socket_path, "provider gateway listening");

    server::serve(listener, dispatcher).await;

    Ok(())
}
