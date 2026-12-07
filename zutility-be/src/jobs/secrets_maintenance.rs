use anyhow::Result;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::domain::secrets::{SecretField, Secrets};

pub struct SecretsBackfill {
    batch_limit: i64,
}

impl SecretsBackfill {
    pub fn new(batch_limit: i64) -> Self {
        Self { batch_limit }
    }

    pub async fn run_once(&self, pool: &PgPool, secrets: &Secrets) -> Result<u64> {
        let rows = sqlx::query(
            "SELECT id, service_ref, delivery_token, masked_customer_name, inputs
             FROM orders
             WHERE utility_type = 'school_fees'
               AND secrets_shredded_at IS NULL
               AND (
                   (service_ref IS NOT NULL AND service_ref_secret IS NULL)
                   OR (delivery_token IS NOT NULL AND delivery_token_secret IS NULL)
                   OR (masked_customer_name IS NOT NULL AND masked_customer_name_secret IS NULL)
                   OR (inputs <> '{}'::jsonb AND inputs_secret IS NULL)
                   OR vtpass_request_id IS NOT NULL
                   OR provider_transaction_id IS NOT NULL
               )
             ORDER BY created_at ASC
             LIMIT $1",
        )
        .bind(self.batch_limit)
        .fetch_all(pool)
        .await?;

        let mut converted = 0_u64;
        for row in &rows {
            let order_id: Uuid = row.try_get("id")?;
            match convert_row(pool, secrets, order_id, row).await {
                Ok(true) => converted += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(
                        order_id = %order_id,
                        error = %error,
                        "school fee secrets backfill row failed"
                    );
                }
            }
        }

        Ok(converted)
    }
}

async fn convert_row(
    pool: &PgPool,
    secrets: &Secrets,
    order_id: Uuid,
    row: &sqlx::postgres::PgRow,
) -> Result<bool> {
    let service_ref: Option<String> = row.try_get("service_ref")?;
    let delivery_token: Option<String> = row.try_get("delivery_token")?;
    let masked_customer_name: Option<String> = row.try_get("masked_customer_name")?;
    let inputs: serde_json::Value = row.try_get("inputs")?;

    let mut changed = false;
    let mut tx = pool.begin().await?;

    if let Some(service_ref) = service_ref.as_deref() {
        let secret = secrets.seal(order_id, SecretField::ServiceRef, service_ref.as_bytes())?;
        let hmac = secrets.blind_index(service_ref);

        let affected = sqlx::query(
            "UPDATE orders
             SET service_ref_secret = $2,
                 service_ref_hmac = COALESCE(service_ref_hmac, $3),
                 service_ref = NULL
             WHERE id = $1
               AND service_ref IS NOT NULL
               AND service_ref_secret IS NULL",
        )
        .bind(order_id)
        .bind(secret)
        .bind(hmac.to_vec())
        .execute(tx.as_mut())
        .await?
        .rows_affected();
        changed |= affected > 0;

        let redacted = sqlx::query(
            "UPDATE audit_log
             SET detail = jsonb_set(detail, '{reference}', to_jsonb($2::text))
             WHERE order_id = $1
               AND detail->>'reference' = $3",
        )
        .bind(order_id)
        .bind("[redacted]")
        .bind(service_ref)
        .execute(tx.as_mut())
        .await?
        .rows_affected();
        changed |= redacted > 0;
    }

    if let Some(token) = delivery_token.as_deref() {
        let secret = secrets.seal(order_id, SecretField::DeliveryToken, token.as_bytes())?;

        let affected = sqlx::query(
            "UPDATE orders
             SET delivery_token_secret = $2, delivery_token = NULL
             WHERE id = $1
               AND delivery_token IS NOT NULL
               AND delivery_token_secret IS NULL",
        )
        .bind(order_id)
        .bind(secret)
        .execute(tx.as_mut())
        .await?
        .rows_affected();
        changed |= affected > 0;
    }

    if let Some(name) = masked_customer_name.as_deref() {
        let secret = secrets.seal(order_id, SecretField::MaskedCustomerName, name.as_bytes())?;

        let affected = sqlx::query(
            "UPDATE orders
             SET masked_customer_name_secret = $2, masked_customer_name = NULL
             WHERE id = $1
               AND masked_customer_name IS NOT NULL
               AND masked_customer_name_secret IS NULL",
        )
        .bind(order_id)
        .bind(secret)
        .execute(tx.as_mut())
        .await?
        .rows_affected();
        changed |= affected > 0;
    }

    if inputs.as_object().is_some_and(|object| !object.is_empty()) {
        let secret = secrets.seal(order_id, SecretField::Inputs, inputs.to_string().as_bytes())?;

        let affected = sqlx::query(
            "UPDATE orders
             SET inputs_secret = $2, inputs = '{}'::jsonb
             WHERE id = $1
               AND inputs <> '{}'::jsonb
               AND inputs_secret IS NULL",
        )
        .bind(order_id)
        .bind(secret)
        .execute(tx.as_mut())
        .await?
        .rows_affected();
        changed |= affected > 0;
    }

    let affected = sqlx::query(
        "UPDATE orders
         SET vtpass_request_id = NULL,
             provider_transaction_id = NULL
         WHERE id = $1
           AND utility_type = 'school_fees'
           AND (vtpass_request_id IS NOT NULL OR provider_transaction_id IS NOT NULL)",
    )
    .bind(order_id)
    .execute(tx.as_mut())
    .await?
    .rows_affected();
    changed |= affected > 0;

    tx.commit().await?;
    Ok(changed)
}

pub struct SecretsRetention {
    retention_days: u32,
}

impl SecretsRetention {
    pub fn new(retention_days: u32) -> Self {
        Self { retention_days }
    }

    pub async fn run_once(&self, pool: &PgPool) -> Result<u64> {
        let shredded = sqlx::query(
            "UPDATE orders
             SET service_ref = NULL,
                 service_ref_secret = NULL,
                 service_ref_hmac = NULL,
                 delivery_token = NULL,
                 delivery_token_secret = NULL,
                 masked_customer_name = NULL,
                 masked_customer_name_secret = NULL,
                 inputs = '{}'::jsonb,
                 inputs_secret = NULL,
                 vtpass_request_id = NULL,
                 provider_transaction_id = NULL,
                 secrets_shredded_at = now()
             WHERE secrets_shredded_at IS NULL
               AND status IN ('completed', 'failed', 'expired', 'cancelled', 'reversed')
               AND COALESCE(completed_at, expires_at, created_at)
                   <= now() - make_interval(days => $1::int)
               AND (
                   service_ref IS NOT NULL
                   OR service_ref_secret IS NOT NULL
                   OR delivery_token IS NOT NULL
                   OR delivery_token_secret IS NOT NULL
                   OR masked_customer_name IS NOT NULL
                   OR masked_customer_name_secret IS NOT NULL
                   OR inputs <> '{}'::jsonb
                   OR inputs_secret IS NOT NULL
                   OR vtpass_request_id IS NOT NULL
                   OR provider_transaction_id IS NOT NULL
               )",
        )
        .bind(i32::try_from(self.retention_days).unwrap_or(30))
        .execute(pool)
        .await?
        .rows_affected();

        Ok(shredded)
    }
}
