use anyhow::Result;
use sqlx::PgPool;

use crate::{
    db,
    dispatch::client::DispatchClient,
    integrations::dtone::{PROVIDER_NAME, catalogue::build_products},
};

pub const DTONE_CATALOGUE_SERVICE_ID: u32 = 3;

pub struct CatalogueRefresher {
    client: DispatchClient,
}

impl CatalogueRefresher {
    pub fn new(client: DispatchClient) -> Self {
        Self { client }
    }

    pub async fn refresh_once(&self, pool: &PgPool) -> Result<usize> {
        let countries = db::list_dtone_sync_countries(pool).await?;
        let mut synced = 0usize;

        for (country_iso2, country_iso3) in countries {
            let fetched = match self
                .client
                .dtone_products(&country_iso3, DTONE_CATALOGUE_SERVICE_ID)
                .await
            {
                Ok(products) => products,
                Err(error) => {
                    tracing::warn!(
                        provider = PROVIDER_NAME,
                        country_iso2,
                        error = %error,
                        "dtone catalogue fetch failed for a country"
                    );
                    continue;
                }
            };

            let products = match build_products(&country_iso2, &country_iso3, &fetched) {
                Ok(products) => products,
                Err(error) => {
                    tracing::warn!(
                        provider = PROVIDER_NAME,
                        country_iso2,
                        error = %error,
                        "dtone catalogue mapping failed for a country"
                    );
                    continue;
                }
            };
            if products.is_empty() {
                tracing::warn!(
                    provider = PROVIDER_NAME,
                    country_iso2,
                    fetched = fetched.len(),
                    "dtone catalogue returned no usable products, keeping stored rows"
                );
                continue;
            }

            match db::upsert_dtone_catalogue_country(pool, &country_iso2, &products).await {
                Ok(count) => {
                    synced += count;
                    tracing::info!(
                        provider = PROVIDER_NAME,
                        country_iso2,
                        products = count,
                        "dtone catalogue country synced"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        provider = PROVIDER_NAME,
                        country_iso2,
                        error = %error,
                        "dtone catalogue upsert failed for a country"
                    );
                }
            }
        }

        Ok(synced)
    }
}
