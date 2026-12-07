use sqlx::PgPool;

use crate::config::AppConfig;

use super::sealed::{SealedError, load_public_key_file};

pub async fn seed_from_config(config: &AppConfig, pool: &PgPool) -> Result<bool, SealedError> {
    let (Some(seal_file), Some(attest_file), Some(kid)) = (
        config.dispatch_seal_public_key_file.as_deref(),
        config.dispatch_attest_public_key_file.as_deref(),
        config.dispatch_seal_kid.as_deref(),
    ) else {
        return Ok(false);
    };

    let seal_public_key = load_public_key_file(seal_file)?;
    let attest_public_key = load_public_key_file(attest_file)?;

    let now = chrono::Utc::now();
    let not_before = now - chrono::Duration::minutes(1);
    let not_after = now + chrono::Duration::days(i64::from(config.dispatch_key_ttl_days));

    let inserted = crate::db::insert_dispatch_key_if_absent(
        pool,
        kid,
        &seal_public_key,
        &attest_public_key,
        not_before,
        not_after,
    )
    .await
    .map_err(|error| SealedError::KeyFile(error.to_string()))?;

    if !inserted {
        let existing = crate::db::find_dispatch_key(pool, kid)
            .await
            .map_err(|error| SealedError::KeyFile(error.to_string()))?
            .ok_or_else(|| {
                SealedError::KeyFile(format!("dispatch key {kid} disappeared during seeding"))
            })?;

        if existing.seal_public_key != seal_public_key
            || existing.attest_public_key != attest_public_key
        {
            return Err(SealedError::KeyFile(format!(
                "dispatch key {kid} is already published with different material; bump DISPATCH_SEAL_KID"
            )));
        }

        tracing::info!(kid, "sealed dispatch key already published");
        return Ok(true);
    }

    tracing::info!(kid, "published sealed dispatch key");
    Ok(true)
}
