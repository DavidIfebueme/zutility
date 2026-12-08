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
        let orders = self.convert_orders(pool, secrets).await?;
        let gifts = self.convert_gifts(pool, secrets).await?;
        Ok(orders + gifts)
    }

    async fn convert_orders(&self, pool: &PgPool, secrets: &Secrets) -> Result<u64> {
        let rows = sqlx::query(
            "SELECT id, service_ref, delivery_token, masked_customer_name, customer_name, inputs
             FROM orders
             WHERE secrets_shredded_at IS NULL
               AND (
                   (service_ref IS NOT NULL AND service_ref_secret IS NULL)
                   OR (delivery_token IS NOT NULL AND delivery_token_secret IS NULL)
                   OR (masked_customer_name IS NOT NULL AND masked_customer_name_secret IS NULL)
                   OR (customer_name IS NOT NULL AND customer_name_secret IS NULL)
                   OR (inputs <> '{}'::jsonb AND inputs_secret IS NULL)
                   OR (
                       utility_type = 'school_fees'
                       AND (vtpass_request_id IS NOT NULL OR provider_transaction_id IS NOT NULL)
                   )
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
            match convert_order(pool, secrets, order_id, row).await {
                Ok(true) => converted += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(
                        order_id = %order_id,
                        error = %error,
                        "secrets backfill row failed"
                    );
                }
            }
        }

        Ok(converted)
    }

    async fn convert_gifts(&self, pool: &PgPool, secrets: &Secrets) -> Result<u64> {
        let rows = sqlx::query(
            "SELECT id, order_id, fallback_service_ref, claimed_service_ref, claimed_customer_name
             FROM gift_invites
             WHERE (fallback_service_ref IS NOT NULL AND fallback_service_ref_secret IS NULL)
                OR (claimed_service_ref IS NOT NULL AND claimed_service_ref_secret IS NULL)
                OR (claimed_customer_name IS NOT NULL AND claimed_customer_name_secret IS NULL)
             ORDER BY created_at ASC
             LIMIT $1",
        )
        .bind(self.batch_limit)
        .fetch_all(pool)
        .await?;

        let mut converted = 0_u64;
        for row in &rows {
            let gift_id: Uuid = row.try_get("id")?;
            match convert_gift(pool, secrets, gift_id, row).await {
                Ok(true) => converted += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(
                        gift_id = %gift_id,
                        error = %error,
                        "gift secrets backfill row failed"
                    );
                }
            }
        }

        Ok(converted)
    }
}

async fn convert_order(
    pool: &PgPool,
    secrets: &Secrets,
    order_id: Uuid,
    row: &sqlx::postgres::PgRow,
) -> Result<bool> {
    let service_ref: Option<String> = row.try_get("service_ref")?;
    let delivery_token: Option<String> = row.try_get("delivery_token")?;
    let masked_customer_name: Option<String> = row.try_get("masked_customer_name")?;
    let customer_name: Option<String> = row.try_get("customer_name")?;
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

    if let Some(name) = customer_name.as_deref() {
        let secret = secrets.seal(order_id, SecretField::CustomerName, name.as_bytes())?;

        let affected = sqlx::query(
            "UPDATE orders
             SET customer_name_secret = $2, customer_name = NULL
             WHERE id = $1
               AND customer_name IS NOT NULL
               AND customer_name_secret IS NULL",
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

async fn convert_gift(
    pool: &PgPool,
    secrets: &Secrets,
    gift_id: Uuid,
    row: &sqlx::postgres::PgRow,
) -> Result<bool> {
    let order_id: Option<Uuid> = row.try_get("order_id")?;
    let fallback_service_ref: Option<String> = row.try_get("fallback_service_ref")?;
    let claimed_service_ref: Option<String> = row.try_get("claimed_service_ref")?;
    let claimed_customer_name: Option<String> = row.try_get("claimed_customer_name")?;

    let mut changed = false;
    let mut tx = pool.begin().await?;

    if let Some(fallback) = fallback_service_ref.as_deref() {
        let secret = secrets.seal(
            gift_id,
            SecretField::GiftFallbackServiceRef,
            fallback.as_bytes(),
        )?;

        let affected = sqlx::query(
            "UPDATE gift_invites
             SET fallback_service_ref_secret = $2, fallback_service_ref = NULL
             WHERE id = $1
               AND fallback_service_ref IS NOT NULL
               AND fallback_service_ref_secret IS NULL",
        )
        .bind(gift_id)
        .bind(secret)
        .execute(tx.as_mut())
        .await?
        .rows_affected();
        changed |= affected > 0;
    }

    if let Some(claimed) = claimed_service_ref.as_deref() {
        let secret = secrets.seal(
            gift_id,
            SecretField::GiftClaimedServiceRef,
            claimed.as_bytes(),
        )?;

        let affected = sqlx::query(
            "UPDATE gift_invites
             SET claimed_service_ref_secret = $2, claimed_service_ref = NULL
             WHERE id = $1
               AND claimed_service_ref IS NOT NULL
               AND claimed_service_ref_secret IS NULL",
        )
        .bind(gift_id)
        .bind(secret)
        .execute(tx.as_mut())
        .await?
        .rows_affected();
        changed |= affected > 0;

        if let Some(order_id) = order_id {
            let redacted = sqlx::query(
                "UPDATE audit_log
                 SET detail = jsonb_set(detail, '{claimed_service_ref}', to_jsonb($2::text))
                 WHERE order_id = $1
                   AND detail->>'claimed_service_ref' = $3",
            )
            .bind(order_id)
            .bind("[redacted]")
            .bind(claimed)
            .execute(tx.as_mut())
            .await?
            .rows_affected();
            changed |= redacted > 0;
        }
    }

    if let Some(name) = claimed_customer_name.as_deref() {
        let secret = secrets.seal(
            gift_id,
            SecretField::GiftClaimedCustomerName,
            name.as_bytes(),
        )?;

        let affected = sqlx::query(
            "UPDATE gift_invites
             SET claimed_customer_name_secret = $2, claimed_customer_name = NULL
             WHERE id = $1
               AND claimed_customer_name IS NOT NULL
               AND claimed_customer_name_secret IS NULL",
        )
        .bind(gift_id)
        .bind(secret)
        .execute(tx.as_mut())
        .await?
        .rows_affected();
        changed |= affected > 0;
    }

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
                 customer_name = NULL,
                 customer_name_secret = NULL,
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
                   OR customer_name IS NOT NULL
                   OR customer_name_secret IS NOT NULL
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
