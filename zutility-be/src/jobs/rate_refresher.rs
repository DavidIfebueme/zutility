use anyhow::Result;
use sqlx::PgPool;

use crate::{
    db::{self, PersistRateSnapshotInput},
    integrations::rates::{FX_SOURCE, RateAlertLevel, RateOracle, SharedRateCache},
};

#[derive(Debug, Clone)]
pub struct RateRefresher {
    oracle: RateOracle,
    cache: SharedRateCache,
}

impl RateRefresher {
    pub fn new(oracle: RateOracle, cache: SharedRateCache) -> Self {
        Self { oracle, cache }
    }

    pub async fn refresh_once(&self, pool: &PgPool) -> Result<()> {
        let previous = self.cache.read().await.clone();
        let refreshed = self.oracle.refresh(Some(&previous)).await?;

        let snapshot_input = PersistRateSnapshotInput {
            zec_ngn: refreshed.snapshot.zec_ngn,
            zec_usd: refreshed.snapshot.zec_usd,
            usd_ngn: refreshed.snapshot.usd_ngn,
            usd_kes: refreshed.snapshot.usd_kes,
            usd_ghs: refreshed.snapshot.usd_ghs,
            usd_zar: refreshed.snapshot.usd_zar,
            usd_egp: refreshed.snapshot.usd_egp,
            coingecko_zec_ngn: refreshed.snapshot.coingecko_zec_ngn,
            binance_zec_usd: refreshed.snapshot.binance_zec_usd,
            kraken_zec_usd: refreshed.snapshot.kraken_zec_usd,
            coinbase_zec_usd: refreshed.snapshot.coinbase_zec_usd,
            sources_used: refreshed.snapshot.sources_used.clone(),
            fetched_at: refreshed.snapshot.fetched_at,
        };
        let _ = db::persist_rate_snapshot(pool, &snapshot_input).await?;

        db::upsert_fx_rates(
            pool,
            &refreshed.snapshot.fx_quotes,
            FX_SOURCE,
            refreshed.snapshot.fetched_at,
        )
        .await?;

        db::inference::refresh_inference_rates(pool, refreshed.snapshot.usd_ngn).await?;

        {
            let mut cache = self.cache.write().await;
            *cache = refreshed.current;
        }

        match refreshed.alert {
            RateAlertLevel::Normal => tracing::info!("rate refresh completed"),
            RateAlertLevel::DriftWarn => tracing::warn!("rate drift exceeded warning threshold"),
            RateAlertLevel::DriftHeld => {
                tracing::error!("rate drift exceeded hold threshold; previous rate held")
            }
        }

        Ok(())
    }
}
