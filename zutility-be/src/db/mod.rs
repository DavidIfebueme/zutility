use crate::domain::money::{CurrencyCode, Money};
use crate::domain::order::{OrderStatus, OrderStatusTransition};
use crate::domain::remedy::{RemedyKind, RemedyReason, RemedySpec, RemedyStatus};
use crate::domain::secrets::{SecretField, Secrets};
use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::BTreeMap;
use uuid::Uuid;

pub mod inference;

fn safe_query(sql: &str) -> sqlx::query::Query<'static, Postgres, sqlx::postgres::PgArguments> {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbProvider {
    Postgres,
}

#[derive(Debug, Clone)]
pub struct OrderStatusTransitionRecord {
    pub order_id: Uuid,
    pub transition: OrderStatusTransition,
    pub event: String,
    pub detail: Value,
}

#[derive(Debug, Clone)]
pub struct WebhookTransition {
    pub from_status: String,
    pub to_status: String,
    pub event: String,
    pub delivery_token: Option<String>,
    pub provider_reference: Option<String>,
    pub detail: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookTransitionOutcome {
    Applied,
    Recorded,
    Deferred,
    Replayed,
}

#[derive(Debug, Clone)]
pub struct CreateOrderInput {
    pub access_token_hash: String,
    pub utility_type: String,
    pub utility_slug: String,
    pub service_ref: String,
    pub service_ref_secret: Option<Vec<u8>>,
    pub service_ref_hmac: Option<Vec<u8>>,
    pub amount_ngn: i64,
    pub country_iso2: String,
    pub product_id: Option<Uuid>,
    pub settlement: Money,
    pub cost_amount: Decimal,
    pub inputs: BTreeMap<String, String>,
    pub inputs_secret: Option<Vec<u8>>,
    pub fulfilment_kind: Option<String>,
    pub address_type: String,
    pub zec_amount: Decimal,
    pub zec_rate_id: Uuid,
    pub required_confs: i32,
    pub expires_at: DateTime<Utc>,
    pub ip_hash: Option<String>,
    pub metadata: Value,
    pub variation_code: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OrderRow {
    pub id: Uuid,
    pub status: String,
    pub access_token_hash: String,
    pub utility_type: String,
    pub utility_slug: String,
    pub service_ref: Option<String>,
    pub service_ref_secret: Option<Vec<u8>>,
    pub service_ref_hmac: Option<Vec<u8>>,
    pub masked_service_ref: Option<String>,
    pub masked_customer_name: Option<String>,
    pub masked_customer_name_secret: Option<Vec<u8>>,
    pub sealed_blob: Option<Vec<u8>>,
    pub sealed_kid: Option<String>,
    pub sealed_aad: Option<Vec<u8>>,
    pub intent_id: Option<Uuid>,
    pub held_since: Option<DateTime<Utc>>,
    pub amount_ngn: i64,
    pub country_iso2: String,
    pub product_id: Option<Uuid>,
    pub provider_external_id: Option<String>,
    pub provider_transaction_id: Option<String>,
    pub provider_status: Option<String>,
    pub failure_code: Option<String>,
    pub failure_message: Option<String>,
    pub failure_detail: Option<String>,
    pub settlement: Option<Money>,
    pub cost: Option<Money>,
    pub inputs: BTreeMap<String, String>,
    pub fulfilment_kind: Option<String>,
    pub flag_reason: Option<String>,
    pub deposit_address: String,
    pub address_type: String,
    pub zec_amount: Decimal,
    pub zec_rate_id: Uuid,
    pub txid: Option<String>,
    pub confirmations: i32,
    pub required_confs: i32,
    pub total_received: Option<Decimal>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub vtpass_request_id: Option<String>,
    pub delivery_token: Option<String>,
    pub delivery_token_secret: Option<Vec<u8>>,
    pub ip_hash: Option<String>,
    pub metadata: Value,
    pub variation_code: Option<String>,
    pub provider: Option<String>,
    pub customer_name: Option<String>,
    pub customer_name_secret: Option<Vec<u8>>,
    pub user_id: Option<Uuid>,
    pub inputs_secret: Option<Vec<u8>>,
    pub secrets_shredded_at: Option<DateTime<Utc>>,
}

const ORDER_COLUMNS: &str =
    "id, status, access_token_hash, utility_type, utility_slug, service_ref,
            amount_ngn, country_iso2, product_id, provider_external_id, provider_transaction_id,
            provider_status, failure_code, failure_message, failure_detail, settlement_currency,
            settlement_amount, cost_currency, cost_amount, inputs, fulfilment_kind, flag_reason,
            deposit_address, address_type, zec_amount, zec_rate_id,
            txid, confirmations, required_confs, total_received, created_at,
            expires_at, confirmed_at, completed_at, vtpass_request_id,
            delivery_token, ip_hash, metadata, variation_code, provider, customer_name, user_id,
            masked_service_ref, masked_customer_name, sealed_blob, sealed_kid, sealed_aad,
            intent_id, held_since, service_ref_secret, service_ref_hmac,
            delivery_token_secret, masked_customer_name_secret, customer_name_secret, inputs_secret,
            secrets_shredded_at";

impl OrderRow {
    pub fn status(&self) -> Result<OrderStatus> {
        match self.status.as_str() {
            "awaiting_payment" => Ok(OrderStatus::AwaitingPayment),
            "payment_detected" => Ok(OrderStatus::PaymentDetected),
            "payment_confirmed" => Ok(OrderStatus::PaymentConfirmed),
            "awaiting_claim" => Ok(OrderStatus::AwaitingClaim),
            "utility_dispatching" => Ok(OrderStatus::UtilityDispatching),
            "completed" => Ok(OrderStatus::Completed),
            "expired" => Ok(OrderStatus::Expired),
            "failed" => Ok(OrderStatus::Failed),
            "flagged_for_review" => Ok(OrderStatus::FlaggedForReview),
            "cancelled" => Ok(OrderStatus::Cancelled),
            "reversed" => Ok(OrderStatus::Reversed),
            other => Err(anyhow!("unknown order status: {other}")),
        }
    }

    pub fn settlement(&self) -> Result<Money> {
        match self.settlement {
            Some(money) => Ok(money),
            None => Money::from_ngn_whole(self.amount_ngn).map_err(Into::into),
        }
    }

    pub fn cost(&self) -> Result<Money> {
        match self.cost {
            Some(money) => Ok(money),
            None => Money::from_ngn_whole(self.amount_ngn).map_err(Into::into),
        }
    }

    pub fn open_service_ref(&self, secrets: Option<&Secrets>) -> Result<Option<String>> {
        open_string(
            secrets,
            self.id,
            SecretField::ServiceRef,
            &self.service_ref_secret,
            self.service_ref.as_deref(),
        )
    }

    pub fn open_delivery_token(&self, secrets: Option<&Secrets>) -> Result<Option<String>> {
        open_string(
            secrets,
            self.id,
            SecretField::DeliveryToken,
            &self.delivery_token_secret,
            self.delivery_token.as_deref(),
        )
    }

    pub fn open_masked_customer_name(&self, secrets: Option<&Secrets>) -> Result<Option<String>> {
        open_string(
            secrets,
            self.id,
            SecretField::MaskedCustomerName,
            &self.masked_customer_name_secret,
            self.masked_customer_name.as_deref(),
        )
    }

    pub fn open_customer_name(&self, secrets: Option<&Secrets>) -> Result<Option<String>> {
        open_string(
            secrets,
            self.id,
            SecretField::CustomerName,
            &self.customer_name_secret,
            self.customer_name.as_deref(),
        )
    }

    pub fn open_inputs(&self, secrets: Option<&Secrets>) -> Result<BTreeMap<String, String>> {
        let Some(blob) = &self.inputs_secret else {
            return Ok(self.inputs.clone());
        };

        let Some(secrets) = secrets else {
            return Err(anyhow!(
                "sealed inputs are present but the secrets keys are not configured"
            ));
        };

        let bytes = secrets.open(self.id, SecretField::Inputs, blob)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn open_string(
    secrets: Option<&Secrets>,
    order_id: Uuid,
    field: SecretField,
    envelope: &Option<Vec<u8>>,
    plaintext: Option<&str>,
) -> Result<Option<String>> {
    let Some(blob) = envelope else {
        return Ok(plaintext.map(str::to_owned));
    };

    let Some(secrets) = secrets else {
        return Err(anyhow!(
            "a sealed value is present but the secrets keys are not configured"
        ));
    };

    let bytes = secrets.open(order_id, field, blob)?;
    Ok(Some(String::from_utf8(bytes)?))
}

fn sealed_delivery_token(
    secrets: Option<&Secrets>,
    order_id: Uuid,
    token: Option<&str>,
) -> Result<(Option<String>, Option<Vec<u8>>)> {
    let Some(token) = token else {
        return Ok((None, None));
    };

    match secrets {
        Some(secrets) => Ok((
            None,
            Some(secrets.seal(order_id, SecretField::DeliveryToken, token.as_bytes())?),
        )),
        None => Ok((Some(token.to_owned()), None)),
    }
}

fn sealed_optional_string(
    secrets: Option<&Secrets>,
    order_id: Uuid,
    field: SecretField,
    value: Option<&str>,
) -> Result<(Option<String>, Option<Vec<u8>>)> {
    match (secrets, value) {
        (Some(secrets), Some(value)) => {
            Ok((None, Some(secrets.seal(order_id, field, value.as_bytes())?)))
        }
        _ => Ok((value.map(str::to_owned), None)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressPoolDepth {
    pub address_type: String,
    pub unused_count: i64,
}

#[derive(Debug, Clone)]
pub struct PersistRateSnapshotInput {
    pub zec_ngn: Decimal,
    pub zec_usd: Decimal,
    pub usd_ngn: Decimal,
    pub usd_kes: Decimal,
    pub usd_ghs: Decimal,
    pub usd_zar: Decimal,
    pub usd_egp: Decimal,
    pub coingecko_zec_ngn: Option<Decimal>,
    pub binance_zec_usd: Option<Decimal>,
    pub kraken_zec_usd: Option<Decimal>,
    pub coinbase_zec_usd: Option<Decimal>,
    pub sources_used: Vec<String>,
    pub fetched_at: chrono::DateTime<chrono::Utc>,
}

pub async fn begin_tx(pool: &PgPool) -> Result<Transaction<'_, Postgres>> {
    pool.begin().await.map_err(Into::into)
}

pub async fn claim_unused_deposit_address(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    address_type: &str,
    network: &str,
) -> Result<String> {
    let claimed = sqlx::query_scalar::<_, String>(
        "UPDATE deposit_addresses
         SET order_id = $1, used = true
         WHERE address = (
            SELECT address
            FROM deposit_addresses
            WHERE used = false AND address_type = $2 AND network = $3
            ORDER BY created_at ASC
            LIMIT 1
            FOR UPDATE SKIP LOCKED
         )
         RETURNING address",
    )
    .bind(order_id)
    .bind(address_type)
    .bind(network)
    .fetch_optional(tx.as_mut())
    .await?;

    claimed.ok_or_else(|| {
        anyhow!("no unused deposit address available for {address_type} on {network}")
    })
}

pub async fn count_unused_deposit_addresses(
    pool: &PgPool,
    address_type: &str,
    network: &str,
) -> Result<i64> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*)
         FROM deposit_addresses
         WHERE used = false AND address_type = $1 AND network = $2",
    )
    .bind(address_type)
    .bind(network)
    .fetch_one(pool)
    .await?;

    Ok(count)
}

pub async fn load_address_pool_depths(
    pool: &PgPool,
    network: &str,
) -> Result<Vec<AddressPoolDepth>> {
    let rows = sqlx::query_as::<_, (String, i64)>(
        "SELECT address_type, COUNT(*) FILTER (WHERE used = false) AS unused_count
         FROM deposit_addresses
         WHERE network = $1
         GROUP BY address_type",
    )
    .bind(network)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|(address_type, unused_count)| AddressPoolDepth {
            address_type,
            unused_count,
        })
        .collect())
}

pub async fn insert_deposit_addresses(
    pool: &PgPool,
    address_type: &str,
    network: &str,
    addresses: &[String],
) -> Result<u64> {
    if addresses.is_empty() {
        return Ok(0);
    }

    let mut inserted = 0_u64;
    for address in addresses {
        let affected = sqlx::query(
            "INSERT INTO deposit_addresses (address, address_type, network, used)
             VALUES ($1, $2, $3, false)
             ON CONFLICT (address) DO NOTHING",
        )
        .bind(address)
        .bind(address_type)
        .bind(network)
        .execute(pool)
        .await?
        .rows_affected();
        inserted += affected;
    }

    Ok(inserted)
}

pub async fn persist_rate_snapshot(
    pool: &PgPool,
    input: &PersistRateSnapshotInput,
) -> Result<Uuid> {
    let snapshot_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO rate_snapshots (
            id,
            zec_ngn,
            zec_usd,
            usd_ngn,
            usd_kes,
            usd_ghs,
            usd_zar,
            usd_egp,
            coingecko_zec_ngn,
            binance_zec_usd,
            kraken_zec_usd,
            coinbase_zec_usd,
            sources_used,
            fetched_at
        ) VALUES (
            $1,
            $2,
            $3,
            $4,
            $5,
            $6,
            $7,
            $8,
            $9,
            $10,
            $11,
            $12,
            $13,
            $14
        )",
    )
    .bind(snapshot_id)
    .bind(input.zec_ngn)
    .bind(input.zec_usd)
    .bind(input.usd_ngn)
    .bind(input.usd_kes)
    .bind(input.usd_ghs)
    .bind(input.usd_zar)
    .bind(input.usd_egp)
    .bind(input.coingecko_zec_ngn)
    .bind(input.binance_zec_usd)
    .bind(input.kraken_zec_usd)
    .bind(input.coinbase_zec_usd)
    .bind(&input.sources_used)
    .bind(input.fetched_at)
    .execute(pool)
    .await?;

    Ok(snapshot_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FxRateRow {
    pub quote: String,
    pub per_usd: Decimal,
    pub source: String,
    pub fetched_at: DateTime<Utc>,
}

pub async fn upsert_fx_rates(
    pool: &PgPool,
    quotes: &BTreeMap<CurrencyCode, Decimal>,
    source: &str,
    fetched_at: DateTime<Utc>,
) -> Result<usize> {
    let mut tx = pool.begin().await?;
    let mut written = 0usize;

    for (currency, per_usd) in quotes {
        if *per_usd <= Decimal::ZERO {
            continue;
        }

        let affected = sqlx::query(
            "INSERT INTO fx_rates (quote, per_usd, source, fetched_at)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (quote) DO UPDATE
             SET per_usd = EXCLUDED.per_usd,
                 source = EXCLUDED.source,
                 fetched_at = EXCLUDED.fetched_at",
        )
        .bind(currency.iso())
        .bind(*per_usd)
        .bind(source)
        .bind(fetched_at)
        .execute(tx.as_mut())
        .await?
        .rows_affected();

        written += usize::try_from(affected).unwrap_or(0);
    }

    tx.commit().await?;
    Ok(written)
}

pub async fn list_fx_rates(pool: &PgPool) -> Result<Vec<FxRateRow>> {
    let rows =
        sqlx::query("SELECT quote, per_usd, source, fetched_at FROM fx_rates ORDER BY quote")
            .fetch_all(pool)
            .await?;

    rows.into_iter().map(map_fx_rate_row).collect()
}

pub async fn find_fx_rate(pool: &PgPool, quote: &str) -> Result<Option<FxRateRow>> {
    let row =
        sqlx::query("SELECT quote, per_usd, source, fetched_at FROM fx_rates WHERE quote = $1")
            .bind(quote)
            .fetch_optional(pool)
            .await?;

    row.map(map_fx_rate_row).transpose()
}

fn map_fx_rate_row(row: sqlx::postgres::PgRow) -> Result<FxRateRow> {
    Ok(FxRateRow {
        quote: row.try_get("quote")?,
        per_usd: row.try_get("per_usd")?,
        source: row.try_get("source")?,
        fetched_at: row.try_get("fetched_at")?,
    })
}

pub async fn latest_usd_ngn(pool: &PgPool) -> Result<Option<(Decimal, DateTime<Utc>)>> {
    let row = sqlx::query(
        "SELECT usd_ngn, fetched_at FROM rate_snapshots ORDER BY fetched_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;

    match row {
        Some(row) => Ok(Some((row.try_get("usd_ngn")?, row.try_get("fetched_at")?))),
        None => Ok(None),
    }
}

pub async fn insert_order_with_claimed_address(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    input: &CreateOrderInput,
    network: &str,
) -> Result<(Uuid, String)> {
    let deposit_address =
        claim_unused_deposit_address(tx, order_id, &input.address_type, network).await?;

    let service_ref_column: Option<&str> = if input.service_ref_secret.is_some() {
        None
    } else {
        Some(input.service_ref.as_str())
    };
    let inputs_column: Value = if input.inputs_secret.is_some() {
        serde_json::json!({})
    } else {
        serde_json::to_value(&input.inputs)?
    };

    sqlx::query(
        "INSERT INTO orders (
            id,
            status,
            access_token_hash,
            utility_type,
            utility_slug,
            service_ref,
            service_ref_secret,
            service_ref_hmac,
            amount_ngn,
            country_iso2,
            product_id,
            settlement_currency,
            settlement_amount,
            cost_currency,
            cost_amount,
            inputs,
            inputs_secret,
            fulfilment_kind,
            deposit_address,
            address_type,
            zec_amount,
            zec_rate_id,
            required_confs,
            expires_at,
            ip_hash,
            metadata,
            variation_code
         ) VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
            $19, $20, $21, $22, $23, $24, $25, $26, $27
         )",
    )
    .bind(order_id)
    .bind(OrderStatus::AwaitingPayment.as_db())
    .bind(&input.access_token_hash)
    .bind(&input.utility_type)
    .bind(&input.utility_slug)
    .bind(service_ref_column)
    .bind(&input.service_ref_secret)
    .bind(&input.service_ref_hmac)
    .bind(input.amount_ngn)
    .bind(&input.country_iso2)
    .bind(input.product_id)
    .bind(input.settlement.currency().iso())
    .bind(input.settlement.amount())
    .bind(CurrencyCode::Ngn.iso())
    .bind(input.cost_amount)
    .bind(inputs_column)
    .bind(&input.inputs_secret)
    .bind(&input.fulfilment_kind)
    .bind(&deposit_address)
    .bind(&input.address_type)
    .bind(input.zec_amount)
    .bind(input.zec_rate_id)
    .bind(input.required_confs)
    .bind(input.expires_at)
    .bind(&input.ip_hash)
    .bind(&input.metadata)
    .bind(&input.variation_code)
    .execute(tx.as_mut())
    .await?;

    Ok((order_id, deposit_address))
}

#[derive(Debug, Clone)]
pub struct NewOrderIntent {
    pub user_id: Uuid,
    pub nonce: Vec<u8>,
    pub kid: String,
    pub product_id: Uuid,
    pub utility_type: String,
    pub utility_slug: String,
    pub country_iso2: String,
    pub variation_code: Option<String>,
    pub meter_type: Option<String>,
    pub amount_minor: i64,
    pub currency: String,
    pub amount_ngn: i64,
    pub cost_amount: Decimal,
    pub zec_amount: Decimal,
    pub zec_rate_id: Uuid,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct OrderIntentRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub nonce: Vec<u8>,
    pub kid: String,
    pub product_id: Uuid,
    pub utility_type: String,
    pub utility_slug: String,
    pub country_iso2: String,
    pub variation_code: Option<String>,
    pub meter_type: Option<String>,
    pub amount_minor: i64,
    pub currency: String,
    pub amount_ngn: i64,
    pub cost_amount: Decimal,
    pub zec_amount: Decimal,
    pub zec_rate_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub consumed_at: Option<DateTime<Utc>>,
}

const ORDER_INTENT_COLUMNS: &str = "id, user_id, nonce, kid, product_id, utility_type,
    utility_slug, country_iso2, variation_code, meter_type, amount_minor, currency,
    amount_ngn, cost_amount, zec_amount, zec_rate_id, created_at, expires_at, consumed_at";

#[derive(Debug, Clone)]
pub struct SealedOrderInput {
    pub access_token_hash: String,
    pub intent_id: Uuid,
    pub utility_type: String,
    pub utility_slug: String,
    pub amount_ngn: i64,
    pub country_iso2: String,
    pub product_id: Option<Uuid>,
    pub settlement: Money,
    pub cost_amount: Decimal,
    pub fulfilment_kind: Option<String>,
    pub address_type: String,
    pub zec_amount: Decimal,
    pub zec_rate_id: Uuid,
    pub required_confs: i32,
    pub expires_at: DateTime<Utc>,
    pub metadata: Value,
    pub variation_code: Option<String>,
    pub masked_service_ref: String,
    pub masked_customer_name: Option<String>,
    pub masked_customer_name_secret: Option<Vec<u8>>,
    pub sealed_blob: Vec<u8>,
    pub sealed_kid: String,
    pub sealed_aad: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct DispatchKeyRow {
    pub kid: String,
    pub seal_public_key: Vec<u8>,
    pub attest_public_key: Vec<u8>,
    pub not_before: DateTime<Utc>,
    pub not_after: DateTime<Utc>,
    pub retired_at: Option<DateTime<Utc>>,
}

impl DispatchKeyRow {
    pub fn is_published_at(&self, now: DateTime<Utc>) -> bool {
        self.not_before <= now
            && self.not_after > now
            && self.retired_at.map(|retired| retired > now).unwrap_or(true)
    }

    pub fn allows_dispatch_at(&self, now: DateTime<Utc>) -> bool {
        self.not_before <= now
            && self
                .retired_at
                .map(|retired| retired > now - chrono::Duration::days(30))
                .unwrap_or(true)
    }
}

pub async fn insert_order_intent(pool: &PgPool, intent: &NewOrderIntent) -> Result<OrderIntentRow> {
    let row = safe_query(&format!(
        "INSERT INTO order_intents (
            user_id, nonce, kid, product_id, utility_type, utility_slug, country_iso2,
            variation_code, meter_type, amount_minor, currency, amount_ngn, cost_amount,
            zec_amount, zec_rate_id, expires_at
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
         RETURNING {ORDER_INTENT_COLUMNS}"
    ))
    .bind(intent.user_id)
    .bind(&intent.nonce)
    .bind(&intent.kid)
    .bind(intent.product_id)
    .bind(&intent.utility_type)
    .bind(&intent.utility_slug)
    .bind(&intent.country_iso2)
    .bind(&intent.variation_code)
    .bind(&intent.meter_type)
    .bind(intent.amount_minor)
    .bind(&intent.currency)
    .bind(intent.amount_ngn)
    .bind(intent.cost_amount)
    .bind(intent.zec_amount)
    .bind(intent.zec_rate_id)
    .bind(intent.expires_at)
    .fetch_one(pool)
    .await?;

    map_order_intent_row(row)
}

pub async fn find_order_intent(pool: &PgPool, id: Uuid) -> Result<Option<OrderIntentRow>> {
    let row = safe_query(&format!(
        "SELECT {ORDER_INTENT_COLUMNS} FROM order_intents WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;

    row.map(map_order_intent_row).transpose()
}

pub async fn consume_order_intent_tx(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    user_id: Uuid,
) -> Result<Option<OrderIntentRow>> {
    let row = safe_query(&format!(
        "UPDATE order_intents
            SET consumed_at = now()
          WHERE id = $1
            AND user_id = $2
            AND consumed_at IS NULL
            AND expires_at > now()
         RETURNING {ORDER_INTENT_COLUMNS}"
    ))
    .bind(id)
    .bind(user_id)
    .fetch_optional(tx.as_mut())
    .await?;

    row.map(map_order_intent_row).transpose()
}

pub async fn insert_dispatch_key_if_absent(
    pool: &PgPool,
    kid: &str,
    seal_public_key: &[u8],
    attest_public_key: &[u8],
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
) -> Result<bool> {
    let result = sqlx::query(
        "INSERT INTO dispatch_keys (kid, seal_public_key, attest_public_key, not_before, not_after)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (kid) DO NOTHING",
    )
    .bind(kid)
    .bind(seal_public_key)
    .bind(attest_public_key)
    .bind(not_before)
    .bind(not_after)
    .execute(pool)
    .await?;

    Ok(result.rows_affected() > 0)
}

pub async fn find_dispatch_key(pool: &PgPool, kid: &str) -> Result<Option<DispatchKeyRow>> {
    let row = sqlx::query(
        "SELECT kid, seal_public_key, attest_public_key, not_before, not_after, retired_at
         FROM dispatch_keys WHERE kid = $1",
    )
    .bind(kid)
    .fetch_optional(pool)
    .await?;

    row.map(map_dispatch_key_row).transpose()
}

pub async fn list_published_dispatch_keys(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<DispatchKeyRow>> {
    let rows = sqlx::query(
        "SELECT kid, seal_public_key, attest_public_key, not_before, not_after, retired_at
         FROM dispatch_keys
         WHERE not_before <= $1
           AND not_after > $1
           AND (retired_at IS NULL OR retired_at > $1)
         ORDER BY not_before DESC",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(map_dispatch_key_row).collect()
}

pub async fn insert_sealed_order_with_claimed_address(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    input: &SealedOrderInput,
    network: &str,
) -> Result<(Uuid, String)> {
    let deposit_address =
        claim_unused_deposit_address(tx, order_id, &input.address_type, network).await?;

    let masked_name_column: Option<&str> = if input.masked_customer_name_secret.is_some() {
        None
    } else {
        input.masked_customer_name.as_deref()
    };

    sqlx::query(
        "INSERT INTO orders (
            id, status, access_token_hash, utility_type, utility_slug, service_ref,
            amount_ngn, country_iso2, product_id, settlement_currency, settlement_amount,
            cost_currency, cost_amount, inputs, fulfilment_kind, deposit_address, address_type,
            zec_amount, zec_rate_id, required_confs, expires_at, metadata, variation_code,
            intent_id, masked_service_ref, masked_customer_name, masked_customer_name_secret,
            sealed_blob, sealed_kid, sealed_aad
         ) VALUES (
            $1, $2, $3, $4, $5, NULL, $6, $7, $8, $9, $10, $11, $12, '{}', $13, $14, $15,
            $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28
         )",
    )
    .bind(order_id)
    .bind(OrderStatus::AwaitingPayment.as_db())
    .bind(&input.access_token_hash)
    .bind(&input.utility_type)
    .bind(&input.utility_slug)
    .bind(input.amount_ngn)
    .bind(&input.country_iso2)
    .bind(input.product_id)
    .bind(input.settlement.currency().iso())
    .bind(input.settlement.amount())
    .bind(CurrencyCode::Ngn.iso())
    .bind(input.cost_amount)
    .bind(&input.fulfilment_kind)
    .bind(&deposit_address)
    .bind(&input.address_type)
    .bind(input.zec_amount)
    .bind(input.zec_rate_id)
    .bind(input.required_confs)
    .bind(input.expires_at)
    .bind(&input.metadata)
    .bind(&input.variation_code)
    .bind(input.intent_id)
    .bind(&input.masked_service_ref)
    .bind(masked_name_column)
    .bind(&input.masked_customer_name_secret)
    .bind(&input.sealed_blob)
    .bind(&input.sealed_kid)
    .bind(&input.sealed_aad)
    .execute(tx.as_mut())
    .await?;

    Ok((order_id, deposit_address))
}

fn map_order_intent_row(row: sqlx::postgres::PgRow) -> Result<OrderIntentRow> {
    Ok(OrderIntentRow {
        id: row.try_get("id")?,
        user_id: row.try_get("user_id")?,
        nonce: row.try_get("nonce")?,
        kid: row.try_get("kid")?,
        product_id: row.try_get("product_id")?,
        utility_type: row.try_get("utility_type")?,
        utility_slug: row.try_get("utility_slug")?,
        country_iso2: row.try_get("country_iso2")?,
        variation_code: row.try_get("variation_code")?,
        meter_type: row.try_get("meter_type")?,
        amount_minor: row.try_get("amount_minor")?,
        currency: row.try_get("currency")?,
        amount_ngn: row.try_get("amount_ngn")?,
        cost_amount: row.try_get("cost_amount")?,
        zec_amount: row.try_get("zec_amount")?,
        zec_rate_id: row.try_get("zec_rate_id")?,
        created_at: row.try_get("created_at")?,
        expires_at: row.try_get("expires_at")?,
        consumed_at: row.try_get("consumed_at")?,
    })
}

fn map_dispatch_key_row(row: sqlx::postgres::PgRow) -> Result<DispatchKeyRow> {
    Ok(DispatchKeyRow {
        kid: row.try_get("kid")?,
        seal_public_key: row.try_get("seal_public_key")?,
        attest_public_key: row.try_get("attest_public_key")?,
        not_before: row.try_get("not_before")?,
        not_after: row.try_get("not_after")?,
        retired_at: row.try_get("retired_at")?,
    })
}

pub async fn record_order_audit(
    pool: &PgPool,
    order_id: Uuid,
    event: &str,
    detail: Value,
) -> Result<()> {
    sqlx::query("INSERT INTO audit_log (order_id, event, detail) VALUES ($1, $2, $3)")
        .bind(order_id)
        .bind(event)
        .bind(detail)
        .execute(pool)
        .await?;

    Ok(())
}

pub async fn apply_order_status_transition(
    tx: &mut Transaction<'_, Postgres>,
    transition: &OrderStatusTransitionRecord,
) -> Result<()> {
    let rows_affected = sqlx::query(
        "UPDATE orders
         SET status = $1
         WHERE id = $2
           AND status = $3",
    )
    .bind(transition.transition.to.as_db())
    .bind(transition.order_id)
    .bind(transition.transition.from.as_db())
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if rows_affected != 1 {
        return Err(anyhow!(
            "status transition failed for order {}",
            transition.order_id
        ));
    }

    sqlx::query(
        "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(transition.order_id)
    .bind(&transition.event)
    .bind(transition.transition.from.as_db())
    .bind(transition.transition.to.as_db())
    .bind(&transition.detail)
    .execute(tx.as_mut())
    .await?;

    create_remedy_tx(
        tx,
        transition.order_id,
        transition.transition.to.as_db(),
        None,
    )
    .await?;

    if transition.transition.to == OrderStatus::Completed {
        resolve_attempt_tx(tx, transition.order_id, "accepted", None).await?;
    }

    Ok(())
}

pub async fn get_order_by_id(pool: &PgPool, order_id: Uuid) -> Result<Option<OrderRow>> {
    let row = safe_query(&format!("SELECT {ORDER_COLUMNS} FROM orders WHERE id = $1"))
        .bind(order_id)
        .fetch_optional(pool)
        .await?;

    row.map(map_order_row).transpose()
}

pub async fn update_order_status_cas(
    pool: &PgPool,
    order_id: Uuid,
    from_status: &str,
    to_status: &str,
    event: &str,
    detail: Value,
) -> Result<bool> {
    update_order_status_cas_with_remedy(pool, order_id, from_status, to_status, event, detail, None)
        .await
}

pub async fn update_order_status_cas_with_remedy(
    pool: &PgPool,
    order_id: Uuid,
    from_status: &str,
    to_status: &str,
    event: &str,
    detail: Value,
    remedy: Option<&RemedySpec>,
) -> Result<bool> {
    let mut tx = begin_tx(pool).await?;

    let rows_affected = sqlx::query(
        "UPDATE orders
         SET status = $1,
             flag_reason = CASE WHEN $1 = 'flagged_for_review' THEN $4 ELSE flag_reason END
         WHERE id = $2 AND status = $3",
    )
    .bind(to_status)
    .bind(order_id)
    .bind(from_status)
    .bind(event)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if rows_affected == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    sqlx::query(
        "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(order_id)
    .bind(event)
    .bind(from_status)
    .bind(to_status)
    .bind(detail)
    .execute(tx.as_mut())
    .await?;

    create_remedy_tx(&mut tx, order_id, to_status, remedy).await?;

    if to_status == "failed" {
        resolve_attempt_tx(&mut tx, order_id, "unknown", None).await?;
    }

    tx.commit().await?;

    Ok(true)
}

async fn create_remedy_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    status: &str,
    spec: Option<&RemedySpec>,
) -> Result<()> {
    let (kind, reason, amount, detail) = match spec {
        Some(spec) => (spec.kind, spec.reason, spec.amount_zec, spec.detail.clone()),
        None => {
            let reason = match OrderStatus::from_db(status) {
                Some(OrderStatus::Failed) => RemedyReason::ProviderUnknown,
                Some(OrderStatus::FlaggedForReview) => RemedyReason::OrderFlagged,
                _ => return Ok(()),
            };
            (
                RemedyKind::Delivery,
                reason,
                None,
                Value::Object(Default::default()),
            )
        }
    };

    let inserted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO order_remedies (order_id, kind, reason_code, status, amount_zec, detail)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (order_id, kind) DO NOTHING
         RETURNING id",
    )
    .bind(order_id)
    .bind(kind.as_db())
    .bind(reason.as_db())
    .bind(RemedyStatus::ManualReview.as_db())
    .bind(amount)
    .bind(&detail)
    .fetch_optional(tx.as_mut())
    .await?;

    match inserted {
        Some(_) => {
            enqueue_ops_alert_tx(tx, order_id, kind, reason, amount, &detail).await?;
        }
        None if kind == RemedyKind::PaymentAfterClose => {
            sqlx::query(
                "UPDATE order_remedies
                 SET amount_zec = COALESCE(amount_zec, 0) + COALESCE($3, 0),
                     detail = $4,
                     status = 'manual_review',
                     updated_at = now()
                 WHERE order_id = $1 AND kind = $2",
            )
            .bind(order_id)
            .bind(kind.as_db())
            .bind(amount)
            .bind(&detail)
            .execute(tx.as_mut())
            .await?;
        }
        None => {}
    }

    Ok(())
}

async fn enqueue_ops_alert_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    kind: RemedyKind,
    reason: RemedyReason,
    amount: Option<Decimal>,
    detail: &Value,
) -> Result<()> {
    let row = sqlx::query(
        "SELECT utility_slug, status, zec_amount, total_received, failure_code,
                failure_message, created_at
         FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_optional(tx.as_mut())
    .await?;

    let Some(row) = row else {
        return Ok(());
    };

    let utility_slug: String = row.try_get("utility_slug")?;
    let status: String = row.try_get("status")?;
    let expected: Decimal = row.try_get("zec_amount")?;
    let received: Option<Decimal> = row.try_get("total_received")?;
    let received = received.unwrap_or(Decimal::ZERO);
    let failure_code: Option<String> = row.try_get("failure_code")?;
    let failure_message: Option<String> = row
        .try_get::<Option<String>, _>("failure_message")?
        .map(|message| crate::domain::privacy::scrub_failure_text(&message));
    let created_at: DateTime<Utc> = row.try_get("created_at")?;

    let order = order_id.to_string();
    let subject = format!(
        "[zutility] manual review: {utility_slug} {} ({})",
        &order[..8],
        reason.as_db()
    );
    let body = format!(
        "order: {order}\nutility: {utility_slug}\nstatus: {status}\nreason: {}\nkind: {}\nin_review: {}\nexpected: {expected} ZEC\nreceived: {received} ZEC\nfailure_code: {}\nfailure_message: {}\ncreated_at: {}\ndetail: {}",
        reason.as_db(),
        kind.as_db(),
        amount
            .map(|value| format!("{value} ZEC"))
            .unwrap_or_else(|| String::from("none")),
        failure_code.as_deref().unwrap_or("none"),
        failure_message.as_deref().unwrap_or("none"),
        created_at.to_rfc3339(),
        serde_json::to_string(detail).unwrap_or_default(),
    );

    sqlx::query(
        "INSERT INTO ops_alerts (dedupe_key, order_id, remedy_kind, reason_code, subject, body)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (dedupe_key) DO NOTHING",
    )
    .bind(format!("{order}:{}", kind.as_db()))
    .bind(order_id)
    .bind(kind.as_db())
    .bind(reason.as_db())
    .bind(subject)
    .bind(body)
    .execute(tx.as_mut())
    .await?;

    Ok(())
}

async fn resolve_attempt_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    status: &str,
    provider_reference: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE dispatch_attempts
         SET status = $2,
             resolved_at = now(),
             provider_reference = COALESCE($3, provider_reference)
         WHERE order_id = $1
           AND request_id = (SELECT vtpass_request_id FROM orders WHERE id = $1)
           AND status = 'in_flight'",
    )
    .bind(order_id)
    .bind(status)
    .bind(provider_reference)
    .execute(tx.as_mut())
    .await?;

    Ok(())
}

pub async fn record_payment(
    pool: &PgPool,
    order_id: Uuid,
    txid: &str,
    address: &str,
    amount: Decimal,
    note_index: i32,
    confirmations: i32,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO payments (order_id, txid, address, amount_zec, note_index, confirmations)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (txid, address, amount_zec, note_index) DO UPDATE
         SET confirmations = EXCLUDED.confirmations,
             order_id = EXCLUDED.order_id,
             status = 'seen',
             updated_at = now()
         WHERE payments.confirmations IS DISTINCT FROM EXCLUDED.confirmations
            OR payments.order_id IS DISTINCT FROM EXCLUDED.order_id
            OR payments.status IS DISTINCT FROM 'seen'",
    )
    .bind(order_id)
    .bind(txid)
    .bind(address)
    .bind(amount)
    .bind(note_index)
    .bind(confirmations)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn mark_missing_payments(pool: &PgPool, order_id: Uuid, txids: &[String]) -> Result<()> {
    sqlx::query(
        "UPDATE payments
         SET status = 'dropped', updated_at = now()
         WHERE order_id = $1 AND status = 'seen' AND txid <> ALL($2)",
    )
    .bind(order_id)
    .bind(txids)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn update_order_payment(
    pool: &PgPool,
    order_id: Uuid,
    confirmations: i32,
    total_received: Decimal,
    txid: Option<&str>,
) -> Result<()> {
    let mut query = String::from("UPDATE orders SET confirmations = $1, total_received = $2");
    if txid.is_some() {
        query.push_str(", txid = $4");
    }
    query.push_str(
        " WHERE id = $3 AND status NOT IN ('completed', 'failed', 'expired', 'cancelled', 'reversed')",
    );

    if txid.is_some() {
        safe_query(&query)
            .bind(confirmations)
            .bind(total_received)
            .bind(order_id)
            .bind(txid)
            .execute(pool)
            .await?;
    } else {
        safe_query(&query)
            .bind(confirmations)
            .bind(total_received)
            .bind(order_id)
            .execute(pool)
            .await?;
    }

    Ok(())
}

pub async fn find_order_by_deposit_address(
    pool: &PgPool,
    address: &str,
) -> Result<Option<OrderRow>> {
    let row = safe_query(&format!(
        "SELECT {ORDER_COLUMNS}
         FROM orders
         WHERE deposit_address = $1
         ORDER BY created_at DESC
         LIMIT 1"
    ))
    .bind(address)
    .fetch_optional(pool)
    .await?;

    row.map(map_order_row).transpose()
}

pub async fn closed_order_payment_total(pool: &PgPool, order_id: Uuid) -> Result<Decimal> {
    let total: Option<Decimal> = sqlx::query_scalar(
        "SELECT SUM(amount_zec) FROM payments
         WHERE order_id = $1 AND status = 'seen'",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await?;

    Ok(total.unwrap_or(Decimal::ZERO))
}

pub async fn record_closed_order_payment(
    pool: &PgPool,
    order_id: Uuid,
    expected_total: Decimal,
    received_total: Decimal,
    status: &str,
    txid: Option<&str>,
    detail: Value,
) -> Result<bool> {
    let delta = received_total - expected_total;
    if delta <= Decimal::ZERO {
        return Ok(false);
    }

    let mut tx = begin_tx(pool).await?;

    let rows_affected = sqlx::query(
        "UPDATE orders
         SET total_received = $3, txid = COALESCE(txid, $4)
         WHERE id = $1 AND COALESCE(total_received, 0) = $2
           AND status IN ('completed', 'failed', 'expired', 'cancelled', 'reversed')",
    )
    .bind(order_id)
    .bind(expected_total)
    .bind(received_total)
    .bind(txid)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if rows_affected == 0 {
        tx.commit().await?;
        return Ok(false);
    }

    let spec = RemedySpec {
        kind: RemedyKind::PaymentAfterClose,
        reason: RemedyReason::PaymentAfterClose,
        amount_zec: Some(delta),
        detail,
    };
    create_remedy_tx(&mut tx, order_id, status, Some(&spec)).await?;

    tx.commit().await?;

    Ok(true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    Cancelled,
    PaymentSeen,
    InvalidStatus,
}

pub async fn cancel_unpaid_order(pool: &PgPool, order_id: Uuid) -> Result<CancelOutcome> {
    let mut tx = begin_tx(pool).await?;

    let row = sqlx::query("SELECT status, total_received FROM orders WHERE id = $1 FOR UPDATE")
        .bind(order_id)
        .fetch_optional(tx.as_mut())
        .await?;

    let Some(row) = row else {
        tx.commit().await?;
        return Ok(CancelOutcome::InvalidStatus);
    };

    let status: String = row.try_get("status")?;
    let total_received: Option<Decimal> = row.try_get("total_received")?;

    if status != "awaiting_payment" {
        tx.commit().await?;
        return Ok(CancelOutcome::InvalidStatus);
    }

    let payment_seen: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM payments WHERE order_id = $1 AND status = 'seen'
         )",
    )
    .bind(order_id)
    .fetch_one(tx.as_mut())
    .await?;

    if total_received.unwrap_or(Decimal::ZERO) > Decimal::ZERO || payment_seen {
        tx.commit().await?;
        return Ok(CancelOutcome::PaymentSeen);
    }

    sqlx::query(
        "UPDATE orders SET status = 'cancelled' WHERE id = $1 AND status = 'awaiting_payment'",
    )
    .bind(order_id)
    .execute(tx.as_mut())
    .await?;

    sqlx::query(
        "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
         VALUES ($1, 'order_cancelled', 'awaiting_payment', 'cancelled', '{}'::jsonb)",
    )
    .bind(order_id)
    .execute(tx.as_mut())
    .await?;

    tx.commit().await?;

    Ok(CancelOutcome::Cancelled)
}

pub async fn get_scan_checkpoint(pool: &PgPool, name: &str) -> Result<Option<DateTime<Utc>>> {
    let checkpoint = sqlx::query_scalar::<_, DateTime<Utc>>(
        "SELECT scanned_through FROM wallet_scan_checkpoints WHERE name = $1",
    )
    .bind(name)
    .fetch_optional(pool)
    .await?;

    Ok(checkpoint)
}

pub async fn set_scan_checkpoint(pool: &PgPool, name: &str, through: DateTime<Utc>) -> Result<()> {
    sqlx::query(
        "INSERT INTO wallet_scan_checkpoints (name, scanned_through)
         VALUES ($1, $2)
         ON CONFLICT (name) DO UPDATE
         SET scanned_through = EXCLUDED.scanned_through,
             updated_at = now()",
    )
    .bind(name)
    .bind(through)
    .execute(pool)
    .await?;

    Ok(())
}

#[derive(Debug, Clone)]
pub struct OpsAlert {
    pub id: Uuid,
    pub subject: String,
    pub body: String,
    pub attempts: i32,
}

pub async fn claim_ops_alert(pool: &PgPool) -> Result<Option<OpsAlert>> {
    let row = sqlx::query(
        "WITH candidate AS (
            SELECT id FROM ops_alerts
            WHERE status = 'pending' AND next_attempt_at <= now()
            ORDER BY created_at
            FOR UPDATE SKIP LOCKED
            LIMIT 1
         )
         UPDATE ops_alerts alert
         SET status = 'sending',
             attempts = alert.attempts + 1,
             lease_until = now() + interval '2 minutes',
             updated_at = now()
         FROM candidate
         WHERE alert.id = candidate.id
         RETURNING alert.id, alert.subject, alert.body, alert.attempts",
    )
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    Ok(Some(OpsAlert {
        id: row.try_get("id")?,
        subject: row.try_get("subject")?,
        body: row.try_get("body")?,
        attempts: row.try_get("attempts")?,
    }))
}

pub async fn requeue_stale_ops_alerts(pool: &PgPool) -> Result<u64> {
    let rows = sqlx::query(
        "UPDATE ops_alerts
         SET status = 'pending', next_attempt_at = now(), lease_until = NULL, updated_at = now()
         WHERE status = 'sending' AND lease_until < now()",
    )
    .execute(pool)
    .await?
    .rows_affected();

    Ok(rows)
}

pub async fn mark_ops_alert_sent(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE ops_alerts
         SET status = 'sent', sent_at = now(), lease_until = NULL, updated_at = now()
         WHERE id = $1 AND status = 'sending'",
    )
    .bind(id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn mark_ops_alert_failed(pool: &PgPool, id: Uuid, error: &str) -> Result<()> {
    sqlx::query(
        "UPDATE ops_alerts
         SET status = CASE WHEN attempts >= 5 THEN 'failed' ELSE 'pending' END,
             next_attempt_at = now() + make_interval(secs => CASE attempts
                 WHEN 1 THEN 60
                 WHEN 2 THEN 300
                 WHEN 3 THEN 900
                 WHEN 4 THEN 3600
                 ELSE 21600
             END),
             last_error = $2,
             lease_until = NULL,
             updated_at = now()
         WHERE id = $1 AND status = 'sending'",
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn complete_order(
    pool: &PgPool,
    secrets: Option<&Secrets>,
    order_id: Uuid,
    delivery_token: Option<&str>,
    provider_reference: Option<&str>,
) -> Result<bool> {
    let mut tx = begin_tx(pool).await?;

    let current = sqlx::query(
        "SELECT status, vtpass_request_id FROM orders
         WHERE id = $1 AND status IN ('utility_dispatching', 'failed', 'flagged_for_review')
         FOR UPDATE",
    )
    .bind(order_id)
    .fetch_optional(tx.as_mut())
    .await?;

    let Some(current) = current else {
        tx.commit().await?;
        return Ok(false);
    };

    let from_status: String = current.try_get("status")?;
    let reference: Option<String> = current.try_get("vtpass_request_id")?;
    let (token_column, token_secret) = sealed_delivery_token(secrets, order_id, delivery_token)?;

    let rows_affected = sqlx::query(
        "UPDATE orders
         SET status = 'completed',
             completed_at = now(),
             delivery_token = COALESCE($2, delivery_token),
             delivery_token_secret = COALESCE($3, delivery_token_secret),
             provider_transaction_id = COALESCE($4, provider_transaction_id)
         WHERE id = $1 AND status = $5",
    )
    .bind(order_id)
    .bind(token_column)
    .bind(token_secret)
    .bind(provider_reference)
    .bind(&from_status)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if rows_affected > 0 {
        resolve_attempt_tx(&mut tx, order_id, "accepted", provider_reference).await?;

        sqlx::query(
            "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
             VALUES ($1, 'order_completed', $2, 'completed', $3)",
        )
        .bind(order_id)
        .bind(&from_status)
        .bind(serde_json::json!({
            "reference": reference.or_else(|| provider_reference.map(str::to_owned)),
            "has_delivery_token": delivery_token.is_some(),
        }))
        .execute(tx.as_mut())
        .await?;
    }

    tx.commit().await?;
    Ok(rows_affected > 0)
}

pub async fn fail_order(pool: &PgPool, order_id: Uuid) -> Result<bool> {
    fail_order_with_remedy(pool, order_id, None, "unknown").await
}

pub async fn fail_order_with_remedy(
    pool: &PgPool,
    order_id: Uuid,
    remedy: Option<&RemedySpec>,
    attempt_status: &str,
) -> Result<bool> {
    let mut tx = begin_tx(pool).await?;

    let current = sqlx::query(
        "SELECT status, vtpass_request_id FROM orders
         WHERE id = $1 AND status IN ('utility_dispatching', 'flagged_for_review')
         FOR UPDATE",
    )
    .bind(order_id)
    .fetch_optional(tx.as_mut())
    .await?;

    let Some(current) = current else {
        tx.commit().await?;
        return Ok(false);
    };

    let from_status: String = current.try_get("status")?;
    let reference: Option<String> = current.try_get("vtpass_request_id")?;

    let rows_affected = sqlx::query(
        "UPDATE orders SET status = 'failed'
         WHERE id = $1 AND status = $2",
    )
    .bind(order_id)
    .bind(&from_status)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if rows_affected > 0 {
        sqlx::query(
            "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
             VALUES ($1, 'order_failed', $2, 'failed', $3)",
        )
        .bind(order_id)
        .bind(&from_status)
        .bind(serde_json::json!({ "reference": reference }))
        .execute(tx.as_mut())
        .await?;

        resolve_attempt_tx(&mut tx, order_id, attempt_status, None).await?;
        create_remedy_tx(&mut tx, order_id, "failed", remedy).await?;
    }

    tx.commit().await?;
    Ok(rows_affected > 0)
}

pub async fn set_order_provider(pool: &PgPool, order_id: Uuid, provider: &str) -> Result<()> {
    sqlx::query("UPDATE orders SET provider = $2 WHERE id = $1")
        .bind(order_id)
        .bind(provider)
        .execute(pool)
        .await?;

    Ok(())
}

pub async fn store_provider_reference(
    pool: &PgPool,
    order_id: Uuid,
    reference: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE orders
         SET provider_transaction_id = COALESCE($2, provider_transaction_id)
         WHERE id = $1",
    )
    .bind(order_id)
    .bind(reference)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn store_provider_transaction_id(
    pool: &PgPool,
    order_id: Uuid,
    transaction_id: &str,
    provider_status: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE orders
         SET provider_transaction_id = $2,
             provider_status = COALESCE($3, provider_status)
         WHERE id = $1",
    )
    .bind(order_id)
    .bind(transaction_id)
    .bind(provider_status)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn mark_order_reversed_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    provider_status: &str,
    failure_code: Option<&str>,
) -> Result<bool> {
    let previous: Option<String> = sqlx::query_scalar::<_, String>(
        "SELECT status FROM orders
         WHERE id = $1 AND status IN ('utility_dispatching', 'completed', 'failed')
         FOR UPDATE",
    )
    .bind(order_id)
    .fetch_optional(tx.as_mut())
    .await?;

    let Some(previous) = previous else {
        return Ok(false);
    };

    let rows_affected = sqlx::query(
        "UPDATE orders
         SET status = 'reversed',
             flag_reason = 'dtone_reversed',
             provider_status = $2,
             failure_code = COALESCE($3, failure_code)
         WHERE id = $1 AND status = $4",
    )
    .bind(order_id)
    .bind(provider_status)
    .bind(failure_code)
    .bind(&previous)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if rows_affected > 0 {
        sqlx::query(
            "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
             VALUES ($1, 'provider_reversed', $2, 'reversed', $3)",
        )
        .bind(order_id)
        .bind(&previous)
        .bind(serde_json::json!({ "provider_status": provider_status }))
        .execute(tx.as_mut())
        .await?;
    }

    Ok(rows_affected > 0)
}

pub async fn mark_order_reversed(
    pool: &PgPool,
    order_id: Uuid,
    provider_status: &str,
    failure_code: Option<&str>,
) -> Result<bool> {
    let mut tx = begin_tx(pool).await?;
    let reversed = mark_order_reversed_tx(&mut tx, order_id, provider_status, failure_code).await?;
    tx.commit().await?;
    Ok(reversed)
}

pub async fn record_failure(
    pool: &PgPool,
    order_id: Uuid,
    failure_code: &str,
    failure_message: &str,
    failure_detail: Option<&str>,
) -> Result<()> {
    let detail = failure_detail.map(crate::domain::privacy::scrub_failure_text);

    sqlx::query(
        "UPDATE orders
         SET failure_code = $2, failure_message = $3, failure_detail = $4
         WHERE id = $1",
    )
    .bind(order_id)
    .bind(failure_code)
    .bind(failure_message)
    .bind(detail)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn set_order_dispatching(
    pool: &PgPool,
    order_id: Uuid,
    provider: &str,
    vtpass_request_id: Option<&str>,
    attempt_no: i32,
) -> Result<bool> {
    let mut tx = begin_tx(pool).await?;

    let rows_affected = sqlx::query(
        "UPDATE orders
         SET status = 'utility_dispatching',
             provider = $2,
             vtpass_request_id = COALESCE($3, vtpass_request_id),
             provider_external_id = COALESCE(provider_external_id, $1::text)
         WHERE id = $1 AND status = 'payment_confirmed'",
    )
    .bind(order_id)
    .bind(provider)
    .bind(vtpass_request_id)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if rows_affected > 0 {
        sqlx::query(
            "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
             VALUES ($1, 'dispatch_started', 'payment_confirmed', 'utility_dispatching', $2)",
        )
        .bind(order_id)
        .bind(serde_json::json!({
            "provider": provider,
            "reference": vtpass_request_id,
        }))
        .execute(tx.as_mut())
        .await?;

        if let Some(request_id) = vtpass_request_id {
            sqlx::query(
                "INSERT INTO dispatch_attempts (
                    order_id, attempt_no, request_id, status, call_deadline
                 ) VALUES ($1, $2, $3, 'in_flight', now() + interval '10 minutes')",
            )
            .bind(order_id)
            .bind(attempt_no)
            .bind(request_id)
            .execute(tx.as_mut())
            .await?;
        }
    }

    tx.commit().await?;
    Ok(rows_affected > 0)
}

pub async fn mark_provider_accepted(pool: &PgPool, order_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE orders
         SET metadata = metadata || '{\"provider_accepted\": true}'::jsonb
         WHERE id = $1",
    )
    .bind(order_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn store_order_receipt_url(
    pool: &PgPool,
    order_id: Uuid,
    receipt_url: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE orders
         SET metadata = metadata || jsonb_build_object('receipt_url', $2::text)
         WHERE id = $1",
    )
    .bind(order_id)
    .bind(receipt_url)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn active_school_fee_order_exists(
    pool: &PgPool,
    service_ref_hmac: &[u8],
    plaintext_fallback: &str,
) -> Result<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM orders
            WHERE utility_type = 'school_fees'
              AND (
                  service_ref_hmac = $1
                  OR (service_ref_hmac IS NULL AND service_ref = $2)
              )
              AND status IN (
                  'awaiting_payment',
                  'payment_detected',
                  'payment_confirmed',
                  'utility_dispatching',
                  'flagged_for_review'
              )
        )",
    )
    .bind(service_ref_hmac)
    .bind(plaintext_fallback)
    .fetch_one(pool)
    .await?;

    Ok(exists)
}

pub async fn dispatch_started_at(pool: &PgPool, order_id: Uuid) -> Result<Option<DateTime<Utc>>> {
    let started_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT created_at FROM audit_log
         WHERE order_id = $1 AND event = 'dispatch_started'
         ORDER BY created_at DESC
         LIMIT 1",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?;

    Ok(started_at)
}

pub async fn list_active_orders(pool: &PgPool) -> Result<Vec<OrderRow>> {
    let rows = safe_query(&format!(
        "SELECT {ORDER_COLUMNS}
         FROM orders
         WHERE status IN (
                'awaiting_payment',
                'payment_detected',
                'payment_confirmed',
                'awaiting_claim',
                'utility_dispatching',
                'flagged_for_review'
             )
         ORDER BY created_at ASC"
    ))
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(map_order_row).collect()
}

pub async fn find_order_by_provider_reference(
    pool: &PgPool,
    reference: &str,
) -> Result<Option<OrderRow>> {
    let rows = safe_query(&format!(
        "SELECT {ORDER_COLUMNS}
         FROM orders
         WHERE (
                 provider_external_id = $1
                 OR provider_transaction_id = $1
                 OR vtpass_request_id = $1
             )
           AND status IN ('utility_dispatching', 'completed', 'failed', 'reversed', 'flagged_for_review')
         ORDER BY created_at DESC
         LIMIT 1"
    ))
    .bind(reference)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(map_order_row).next().transpose()
}

pub async fn find_order_for_webhook(pool: &PgPool, reference: &str) -> Result<Option<OrderRow>> {
    let row = safe_query(&format!(
        "SELECT {ORDER_COLUMNS}
         FROM orders
         WHERE provider_external_id = $1
            OR provider_transaction_id = $1
            OR vtpass_request_id = $1
         ORDER BY created_at DESC
         LIMIT 1"
    ))
    .bind(reference)
    .fetch_optional(pool)
    .await?;

    row.map(map_order_row).transpose()
}

pub async fn record_webhook_and_transition(
    tx: &mut Transaction<'_, Postgres>,
    secrets: Option<&Secrets>,
    provider: &str,
    event_key: &str,
    order_id: Uuid,
    transition: Option<&WebhookTransition>,
) -> Result<WebhookTransitionOutcome> {
    let inserted = sqlx::query(
        "INSERT INTO webhook_events (provider, event_key) VALUES ($1, $2)
         ON CONFLICT (provider, event_key) DO NOTHING",
    )
    .bind(provider)
    .bind(event_key)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if inserted == 0 {
        return Ok(WebhookTransitionOutcome::Replayed);
    }

    let Some(transition) = transition else {
        return Ok(WebhookTransitionOutcome::Recorded);
    };

    let (token_column, token_secret) =
        sealed_delivery_token(secrets, order_id, transition.delivery_token.as_deref())?;

    let updated = sqlx::query(
        "UPDATE orders
         SET status = $3,
             delivery_token = COALESCE($4, delivery_token),
             delivery_token_secret = COALESCE($6, delivery_token_secret),
             provider_transaction_id = COALESCE($5, provider_transaction_id)
         WHERE id = $1 AND status = $2",
    )
    .bind(order_id)
    .bind(&transition.from_status)
    .bind(&transition.to_status)
    .bind(token_column)
    .bind(&transition.provider_reference)
    .bind(token_secret)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    if updated == 0 {
        sqlx::query("DELETE FROM webhook_events WHERE provider = $1 AND event_key = $2")
            .bind(provider)
            .bind(event_key)
            .execute(tx.as_mut())
            .await?;
        return Ok(WebhookTransitionOutcome::Deferred);
    }

    sqlx::query(
        "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(order_id)
    .bind(&transition.event)
    .bind(&transition.from_status)
    .bind(&transition.to_status)
    .bind(&transition.detail)
    .execute(tx.as_mut())
    .await?;

    create_remedy_tx(tx, order_id, &transition.to_status, None).await?;

    if matches!(transition.to_status.as_str(), "completed" | "reversed") {
        resolve_attempt_tx(
            tx,
            order_id,
            "accepted",
            transition.provider_reference.as_deref(),
        )
        .await?;
    }

    Ok(WebhookTransitionOutcome::Applied)
}

#[derive(Debug, Clone)]
pub struct GiftRow {
    pub id: Uuid,
    pub code_hash: String,
    pub sender_user_id: Uuid,
    pub order_id: Option<Uuid>,
    pub utility_type: String,
    pub utility_slug: String,
    pub amount_ngn: i64,
    pub claim_window_hours: i32,
    pub message: Option<String>,
    pub sender_name: Option<String>,
    pub hide_sender_name: bool,
    pub fallback_service_ref: Option<String>,
    pub fallback_service_ref_secret: Option<Vec<u8>>,
    pub status: String,
    pub claimed_service_ref: Option<String>,
    pub claimed_service_ref_secret: Option<Vec<u8>>,
    pub claimed_customer_name: Option<String>,
    pub claimed_customer_name_secret: Option<Vec<u8>>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub claim_expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewGift {
    pub code_hash: String,
    pub sender_user_id: Uuid,
    pub order_id: Uuid,
    pub utility_type: String,
    pub utility_slug: String,
    pub amount_ngn: i64,
    pub claim_window_hours: i32,
    pub message: Option<String>,
    pub sender_name: Option<String>,
    pub hide_sender_name: bool,
    pub fallback_service_ref: Option<String>,
    pub claim_expires_at: DateTime<Utc>,
}

impl GiftRow {
    pub fn status(&self) -> Option<crate::domain::gift::GiftStatus> {
        crate::domain::gift::GiftStatus::from_db(&self.status)
    }

    pub fn open_fallback_service_ref(&self, secrets: Option<&Secrets>) -> Result<Option<String>> {
        open_string(
            secrets,
            self.id,
            SecretField::GiftFallbackServiceRef,
            &self.fallback_service_ref_secret,
            self.fallback_service_ref.as_deref(),
        )
    }

    pub fn open_claimed_service_ref(&self, secrets: Option<&Secrets>) -> Result<Option<String>> {
        open_string(
            secrets,
            self.id,
            SecretField::GiftClaimedServiceRef,
            &self.claimed_service_ref_secret,
            self.claimed_service_ref.as_deref(),
        )
    }

    pub fn open_claimed_customer_name(&self, secrets: Option<&Secrets>) -> Result<Option<String>> {
        open_string(
            secrets,
            self.id,
            SecretField::GiftClaimedCustomerName,
            &self.claimed_customer_name_secret,
            self.claimed_customer_name.as_deref(),
        )
    }
}

fn map_gift_row(row: sqlx::postgres::PgRow) -> Result<GiftRow> {
    Ok(GiftRow {
        id: row.try_get("id")?,
        code_hash: row.try_get("code_hash")?,
        sender_user_id: row.try_get("sender_user_id")?,
        order_id: row.try_get("order_id")?,
        utility_type: row.try_get("utility_type")?,
        utility_slug: row.try_get("utility_slug")?,
        amount_ngn: row.try_get("amount_ngn")?,
        claim_window_hours: row.try_get("claim_window_hours")?,
        message: row.try_get("message")?,
        sender_name: row.try_get("sender_name")?,
        hide_sender_name: row.try_get("hide_sender_name")?,
        fallback_service_ref: row.try_get("fallback_service_ref")?,
        fallback_service_ref_secret: row.try_get("fallback_service_ref_secret")?,
        status: row.try_get("status")?,
        claimed_service_ref: row.try_get("claimed_service_ref")?,
        claimed_service_ref_secret: row.try_get("claimed_service_ref_secret")?,
        claimed_customer_name: row.try_get("claimed_customer_name")?,
        claimed_customer_name_secret: row.try_get("claimed_customer_name_secret")?,
        claimed_at: row.try_get("claimed_at")?,
        claim_expires_at: row.try_get("claim_expires_at")?,
        created_at: row.try_get("created_at")?,
    })
}

pub async fn lock_user_and_sum_open_gifts(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
) -> Result<i64> {
    let exists = sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(user_id)
        .fetch_optional(tx.as_mut())
        .await?;

    if exists.is_none() {
        return Err(anyhow!("user not found"));
    }

    let total: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount_ngn), 0)::bigint
         FROM gift_invites
         WHERE sender_user_id = $1 AND status = 'open'",
    )
    .bind(user_id)
    .fetch_one(tx.as_mut())
    .await?;

    Ok(total)
}

pub async fn insert_gift_tx(
    tx: &mut Transaction<'_, Postgres>,
    secrets: Option<&Secrets>,
    gift: &NewGift,
) -> Result<Uuid> {
    let gift_id = Uuid::new_v4();
    let (fallback_service_ref, fallback_service_ref_secret) =
        match (secrets, gift.fallback_service_ref.as_deref()) {
            (Some(secrets), Some(fallback)) => (
                None,
                Some(secrets.seal(
                    gift_id,
                    SecretField::GiftFallbackServiceRef,
                    fallback.as_bytes(),
                )?),
            ),
            _ => (gift.fallback_service_ref.clone(), None),
        };

    sqlx::query(
        "INSERT INTO gift_invites (
            id, code_hash, sender_user_id, order_id, utility_type, utility_slug,
            amount_ngn, claim_window_hours, message, sender_name, hide_sender_name,
            fallback_service_ref, fallback_service_ref_secret, claim_expires_at
         ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(gift_id)
    .bind(&gift.code_hash)
    .bind(gift.sender_user_id)
    .bind(gift.order_id)
    .bind(&gift.utility_type)
    .bind(&gift.utility_slug)
    .bind(gift.amount_ngn)
    .bind(gift.claim_window_hours)
    .bind(&gift.message)
    .bind(&gift.sender_name)
    .bind(gift.hide_sender_name)
    .bind(fallback_service_ref)
    .bind(fallback_service_ref_secret)
    .bind(gift.claim_expires_at)
    .execute(tx.as_mut())
    .await?;

    Ok(gift_id)
}

pub async fn find_gift_by_code_hash(pool: &PgPool, code_hash: &str) -> Result<Option<GiftRow>> {
    let row = sqlx::query(
        "SELECT id, code_hash, sender_user_id, order_id, utility_type, utility_slug,
                amount_ngn, claim_window_hours, message, sender_name, hide_sender_name,
                fallback_service_ref, fallback_service_ref_secret, status, claimed_service_ref,
                claimed_service_ref_secret, claimed_customer_name, claimed_customer_name_secret,
                claimed_at, claim_expires_at, created_at
         FROM gift_invites WHERE code_hash = $1",
    )
    .bind(code_hash)
    .fetch_optional(pool)
    .await?;

    row.map(map_gift_row).transpose()
}

pub async fn find_gift_by_id(pool: &PgPool, gift_id: Uuid) -> Result<Option<GiftRow>> {
    let row = sqlx::query(
        "SELECT id, code_hash, sender_user_id, order_id, utility_type, utility_slug,
                amount_ngn, claim_window_hours, message, sender_name, hide_sender_name,
                fallback_service_ref, fallback_service_ref_secret, status, claimed_service_ref,
                claimed_service_ref_secret, claimed_customer_name, claimed_customer_name_secret,
                claimed_at, claim_expires_at, created_at
         FROM gift_invites WHERE id = $1",
    )
    .bind(gift_id)
    .fetch_optional(pool)
    .await?;

    row.map(map_gift_row).transpose()
}

pub async fn find_gift_by_order_id(pool: &PgPool, order_id: Uuid) -> Result<Option<GiftRow>> {
    let row = sqlx::query(
        "SELECT id, code_hash, sender_user_id, order_id, utility_type, utility_slug,
                amount_ngn, claim_window_hours, message, sender_name, hide_sender_name,
                fallback_service_ref, fallback_service_ref_secret, status, claimed_service_ref,
                claimed_service_ref_secret, claimed_customer_name, claimed_customer_name_secret,
                claimed_at, claim_expires_at, created_at
         FROM gift_invites WHERE order_id = $1",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?;

    row.map(map_gift_row).transpose()
}

pub async fn list_gifts_by_sender(pool: &PgPool, user_id: Uuid) -> Result<Vec<GiftRow>> {
    let rows = sqlx::query(
        "SELECT id, code_hash, sender_user_id, order_id, utility_type, utility_slug,
                amount_ngn, claim_window_hours, message, sender_name, hide_sender_name,
                fallback_service_ref, fallback_service_ref_secret, status, claimed_service_ref,
                claimed_service_ref_secret, claimed_customer_name, claimed_customer_name_secret,
                claimed_at, claim_expires_at, created_at
         FROM gift_invites WHERE sender_user_id = $1 ORDER BY created_at DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(map_gift_row).collect()
}

pub async fn claim_gift_tx(
    tx: &mut Transaction<'_, Postgres>,
    secrets: Option<&Secrets>,
    gift_id: Uuid,
    service_ref: &str,
    customer_name: Option<&str>,
) -> Result<bool> {
    let (claimed_service_ref, claimed_service_ref_secret) = match secrets {
        Some(secrets) => (
            None,
            Some(secrets.seal(
                gift_id,
                SecretField::GiftClaimedServiceRef,
                service_ref.as_bytes(),
            )?),
        ),
        None => (Some(service_ref.to_owned()), None),
    };
    let (claimed_customer_name, claimed_customer_name_secret) = match (secrets, customer_name) {
        (Some(secrets), Some(name)) => (
            None,
            Some(secrets.seal(
                gift_id,
                SecretField::GiftClaimedCustomerName,
                name.as_bytes(),
            )?),
        ),
        _ => (customer_name.map(str::to_owned), None),
    };

    let rows_affected = sqlx::query(
        "UPDATE gift_invites
         SET status = 'claimed',
             claimed_service_ref = $2,
             claimed_service_ref_secret = $3,
             claimed_customer_name = $4,
             claimed_customer_name_secret = $5,
             claimed_at = now()
         WHERE id = $1 AND status = 'open'",
    )
    .bind(gift_id)
    .bind(claimed_service_ref)
    .bind(claimed_service_ref_secret)
    .bind(claimed_customer_name)
    .bind(claimed_customer_name_secret)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    Ok(rows_affected == 1)
}

pub async fn update_order_service_ref_tx(
    tx: &mut Transaction<'_, Postgres>,
    secrets: Option<&Secrets>,
    order_id: Uuid,
    service_ref: &str,
    customer_name: Option<&str>,
) -> Result<()> {
    let (service_ref, service_ref_secret, service_ref_hmac) = match secrets {
        Some(secrets) => (
            None,
            Some(secrets.seal(order_id, SecretField::ServiceRef, service_ref.as_bytes())?),
            Some(secrets.blind_index(service_ref).to_vec()),
        ),
        None => (Some(service_ref.to_owned()), None, None),
    };
    let (customer_name, customer_name_secret) =
        sealed_optional_string(secrets, order_id, SecretField::CustomerName, customer_name)?;

    sqlx::query(
        "UPDATE orders
         SET service_ref = $2,
             service_ref_secret = $3,
             service_ref_hmac = $4,
             customer_name = $5,
             customer_name_secret = $6
         WHERE id = $1",
    )
    .bind(order_id)
    .bind(service_ref)
    .bind(service_ref_secret)
    .bind(service_ref_hmac)
    .bind(customer_name)
    .bind(customer_name_secret)
    .execute(tx.as_mut())
    .await?;

    Ok(())
}

pub async fn update_order_service_ref(
    pool: &PgPool,
    secrets: Option<&Secrets>,
    order_id: Uuid,
    service_ref: &str,
    customer_name: Option<&str>,
) -> Result<()> {
    let (service_ref, service_ref_secret, service_ref_hmac) = match secrets {
        Some(secrets) => (
            None,
            Some(secrets.seal(order_id, SecretField::ServiceRef, service_ref.as_bytes())?),
            Some(secrets.blind_index(service_ref).to_vec()),
        ),
        None => (Some(service_ref.to_owned()), None, None),
    };
    let (customer_name, customer_name_secret) =
        sealed_optional_string(secrets, order_id, SecretField::CustomerName, customer_name)?;

    sqlx::query(
        "UPDATE orders
         SET service_ref = $2,
             service_ref_secret = $3,
             service_ref_hmac = $4,
             customer_name = $5,
             customer_name_secret = $6
         WHERE id = $1",
    )
    .bind(order_id)
    .bind(service_ref)
    .bind(service_ref_secret)
    .bind(service_ref_hmac)
    .bind(customer_name)
    .bind(customer_name_secret)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn lock_order_status_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
) -> Result<Option<String>> {
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM orders WHERE id = $1 FOR UPDATE")
            .bind(order_id)
            .fetch_optional(tx.as_mut())
            .await?;

    Ok(status)
}

pub async fn set_gift_code_hash(pool: &PgPool, gift_id: Uuid, code_hash: &str) -> Result<bool> {
    let rows_affected =
        sqlx::query("UPDATE gift_invites SET code_hash = $2 WHERE id = $1 AND status = 'open'")
            .bind(gift_id)
            .bind(code_hash)
            .execute(pool)
            .await?
            .rows_affected();

    Ok(rows_affected == 1)
}

pub async fn cancel_gift_tx(tx: &mut Transaction<'_, Postgres>, gift_id: Uuid) -> Result<bool> {
    let rows_affected = sqlx::query(
        "UPDATE gift_invites SET status = 'cancelled' WHERE id = $1 AND status = 'open'",
    )
    .bind(gift_id)
    .execute(tx.as_mut())
    .await?
    .rows_affected();

    Ok(rows_affected == 1)
}

pub async fn cancel_gift_by_order_id(pool: &PgPool, order_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE gift_invites SET status = 'cancelled' WHERE order_id = $1 AND status = 'open'",
    )
    .bind(order_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn list_order_statuses_by_user(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<Vec<(Uuid, String)>> {
    let rows = sqlx::query("SELECT id, status FROM orders WHERE user_id = $1")
        .bind(user_id)
        .fetch_all(pool)
        .await?;

    rows.into_iter()
        .map(|row| Ok((row.try_get("id")?, row.try_get("status")?)))
        .collect()
}

pub async fn set_gift_claim_expiry(
    pool: &PgPool,
    gift_id: Uuid,
    claim_expires_at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query("UPDATE gift_invites SET claim_expires_at = $2 WHERE id = $1 AND status = 'open'")
        .bind(gift_id)
        .bind(claim_expires_at)
        .execute(pool)
        .await?;

    Ok(())
}

pub async fn expire_gift_cas(pool: &PgPool, gift_id: Uuid) -> Result<bool> {
    let rows_affected =
        sqlx::query("UPDATE gift_invites SET status = 'expired' WHERE id = $1 AND status = 'open'")
            .bind(gift_id)
            .execute(pool)
            .await?
            .rows_affected();

    Ok(rows_affected == 1)
}

pub async fn list_expired_open_gifts(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<GiftRow>> {
    let rows = sqlx::query(
        "SELECT id, code_hash, sender_user_id, order_id, utility_type, utility_slug,
                amount_ngn, claim_window_hours, message, sender_name, hide_sender_name,
                fallback_service_ref, fallback_service_ref_secret, status, claimed_service_ref,
                claimed_service_ref_secret, claimed_customer_name, claimed_customer_name_secret,
                claimed_at, claim_expires_at, created_at
         FROM gift_invites
         WHERE status = 'open' AND claim_expires_at IS NOT NULL AND claim_expires_at <= $1",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(map_gift_row).collect()
}

#[derive(Debug, Clone)]
pub struct UserRow {
    pub id: Uuid,
    pub email: String,
    pub display_name: Option<String>,
    pub password_hash: String,
    pub email_verified: bool,
    pub preferred_currency: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub deleted_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone)]
pub struct RefreshTokenRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub family_id: Uuid,
    pub replaced_by: Option<Uuid>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub revoked_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub struct ClaimedRefreshToken {
    pub user_id: Uuid,
    pub family_id: Uuid,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone)]
pub struct EmailTokenRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub token_hash: String,
    pub token_type: String,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub used_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub async fn create_user(
    pool: &PgPool,
    email: &str,
    display_name: Option<&str>,
    password_hash: &str,
    preferred_currency: &str,
) -> Result<UserRow> {
    let row = sqlx::query(
        "INSERT INTO users (email, display_name, password_hash, preferred_currency)
         VALUES (LOWER($1), $2, $3, $4)
         RETURNING id, email, display_name, password_hash, email_verified, preferred_currency, created_at, updated_at, deleted_at",
    )
    .bind(email)
    .bind(display_name)
    .bind(password_hash)
    .bind(preferred_currency)
    .fetch_one(pool)
    .await?;

    map_user_row(row)
}

pub async fn find_user_by_email(pool: &PgPool, email: &str) -> Result<Option<UserRow>> {
    let row = sqlx::query(
        "SELECT id, email, display_name, password_hash, email_verified, preferred_currency, created_at, updated_at, deleted_at
         FROM users WHERE LOWER(email) = LOWER($1) AND deleted_at IS NULL",
    )
    .bind(email)
    .fetch_optional(pool)
    .await?;

    row.map(map_user_row).transpose()
}

pub async fn find_user_by_id(pool: &PgPool, id: Uuid) -> Result<Option<UserRow>> {
    let row = sqlx::query(
        "SELECT id, email, display_name, password_hash, email_verified, preferred_currency, created_at, updated_at, deleted_at
         FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;

    row.map(map_user_row).transpose()
}

pub async fn find_user_by_id_tx(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Option<UserRow>> {
    let row = sqlx::query(
        "SELECT id, email, display_name, password_hash, email_verified, preferred_currency, created_at, updated_at, deleted_at
         FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;

    row.map(map_user_row).transpose()
}

pub async fn update_user_password(pool: &PgPool, user_id: Uuid, password_hash: &str) -> Result<()> {
    sqlx::query(
        "UPDATE users SET password_hash = $2, updated_at = now() WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .bind(password_hash)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn update_user_profile(
    pool: &PgPool,
    user_id: Uuid,
    display_name: Option<&str>,
    preferred_currency: Option<&str>,
) -> Result<()> {
    let mut tx = pool.begin().await?;

    if let Some(name) = display_name {
        sqlx::query(
            "UPDATE users SET display_name = $2, updated_at = now() WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(user_id)
        .bind(name)
        .execute(&mut *tx)
        .await?;
    }

    if let Some(code) = preferred_currency {
        sqlx::query(
            "UPDATE users SET preferred_currency = $2, updated_at = now() WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(user_id)
        .bind(code)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn update_user_display_name(
    pool: &PgPool,
    user_id: Uuid,
    display_name: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE users SET display_name = COALESCE($2, display_name), updated_at = now() WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .bind(display_name)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn update_user_preferred_currency(
    pool: &PgPool,
    user_id: Uuid,
    code: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE users SET preferred_currency = $2, updated_at = now() WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .bind(code)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn find_user_preferred_currency(pool: &PgPool, user_id: Uuid) -> Result<Option<String>> {
    let currency = sqlx::query_scalar::<_, String>(
        "SELECT preferred_currency FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    Ok(currency)
}

pub async fn soft_delete_user(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE users SET deleted_at = now(), updated_at = now(), email = email || '.' || gen_random_uuid()::text WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn verify_user_email(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query("UPDATE users SET email_verified = true, updated_at = now() WHERE id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;

    Ok(())
}

pub async fn create_refresh_token(
    pool: &PgPool,
    id: Uuid,
    user_id: Uuid,
    family_id: Uuid,
    expires_at: chrono::DateTime<chrono::Utc>,
    user_agent: Option<&str>,
    ip_hash: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO refresh_tokens (id, user_id, family_id, expires_at, user_agent, ip_hash)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(user_id)
    .bind(family_id)
    .bind(expires_at)
    .bind(user_agent)
    .bind(ip_hash)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn insert_refresh_token_tx(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    user_id: Uuid,
    family_id: Uuid,
    expires_at: chrono::DateTime<chrono::Utc>,
    user_agent: Option<&str>,
    ip_hash: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO refresh_tokens (id, user_id, family_id, expires_at, user_agent, ip_hash)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(user_id)
    .bind(family_id)
    .bind(expires_at)
    .bind(user_agent)
    .bind(ip_hash)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

pub async fn refresh_token_owner_tx(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Option<Uuid>> {
    let owner = sqlx::query_scalar::<_, Uuid>("SELECT user_id FROM refresh_tokens WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(owner)
}

pub async fn lock_user_sessions_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
        .bind(user_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn claim_refresh_token_tx(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Option<ClaimedRefreshToken>> {
    let row = sqlx::query(
        "UPDATE refresh_tokens SET revoked_at = now()
         WHERE id = $1 AND revoked_at IS NULL
         RETURNING user_id, family_id, expires_at",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;

    row.map(|row| {
        Ok(ClaimedRefreshToken {
            user_id: row.try_get("user_id")?,
            family_id: row.try_get("family_id")?,
            expires_at: row.try_get("expires_at")?,
        })
    })
    .transpose()
}

pub async fn link_refresh_token_replacement_tx(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    replacement: Uuid,
) -> Result<()> {
    sqlx::query("UPDATE refresh_tokens SET replaced_by = $2 WHERE id = $1")
        .bind(id)
        .bind(replacement)
        .execute(&mut **tx)
        .await?;

    Ok(())
}

pub async fn find_live_successor(pool: &PgPool, id: Uuid) -> Result<Option<Uuid>> {
    let row = sqlx::query(
        "WITH RECURSIVE chain AS (
             SELECT id, replaced_by, revoked_at, expires_at, 1 AS depth
             FROM refresh_tokens WHERE id = $1
             UNION ALL
             SELECT t.id, t.replaced_by, t.revoked_at, t.expires_at, c.depth + 1
             FROM refresh_tokens t JOIN chain c ON t.id = c.replaced_by
             WHERE c.depth < 8
         )
         SELECT id FROM chain
         WHERE revoked_at IS NULL AND expires_at > now()
         ORDER BY depth DESC
         LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;

    row.map(|row| row.try_get::<Uuid, _>("id").map_err(Into::into))
        .transpose()
}

pub async fn find_refresh_token(pool: &PgPool, id: Uuid) -> Result<Option<RefreshTokenRow>> {
    let row = sqlx::query(
        "SELECT id, user_id, family_id, replaced_by, expires_at, created_at, revoked_at
         FROM refresh_tokens WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;

    row.map(|r| {
        Ok(RefreshTokenRow {
            id: r.try_get("id")?,
            user_id: r.try_get("user_id")?,
            family_id: r.try_get("family_id")?,
            replaced_by: r.try_get("replaced_by")?,
            expires_at: r.try_get("expires_at")?,
            created_at: r.try_get("created_at")?,
            revoked_at: r.try_get("revoked_at")?,
        })
    })
    .transpose()
}

pub async fn revoke_refresh_token(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE refresh_tokens SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL",
    )
    .bind(id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn revoke_refresh_token_family(pool: &PgPool, token_id: Uuid) -> Result<()> {
    let mut tx = begin_tx(pool).await?;
    let owner = sqlx::query_scalar::<_, Uuid>("SELECT user_id FROM refresh_tokens WHERE id = $1")
        .bind(token_id)
        .fetch_optional(&mut *tx)
        .await?;

    if let Some(user_id) = owner {
        lock_user_sessions_tx(&mut tx, user_id).await?;
        sqlx::query(
            "UPDATE refresh_tokens SET revoked_at = now()
             WHERE revoked_at IS NULL
               AND family_id = (SELECT family_id FROM refresh_tokens WHERE id = $1)",
        )
        .bind(token_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn revoke_all_user_refresh_tokens(pool: &PgPool, user_id: Uuid) -> Result<()> {
    let mut tx = begin_tx(pool).await?;
    lock_user_sessions_tx(&mut tx, user_id).await?;
    sqlx::query(
        "UPDATE refresh_tokens SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(())
}

pub async fn create_email_token(
    pool: &PgPool,
    user_id: Uuid,
    token_hash: &str,
    token_type: &str,
    expires_at: chrono::DateTime<chrono::Utc>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO email_verification_tokens (user_id, token_hash, token_type, expires_at)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(user_id)
    .bind(token_hash)
    .bind(token_type)
    .bind(expires_at)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn find_email_token_by_hash(
    pool: &PgPool,
    token_hash: &str,
    token_type: &str,
) -> Result<Option<EmailTokenRow>> {
    let row = sqlx::query(
        "SELECT id, user_id, token_hash, token_type, expires_at, used_at
         FROM email_verification_tokens
         WHERE token_hash = $1 AND token_type = $2 AND used_at IS NULL AND expires_at > now()",
    )
    .bind(token_hash)
    .bind(token_type)
    .fetch_optional(pool)
    .await?;

    row.map(|r| {
        Ok(EmailTokenRow {
            id: r.try_get("id")?,
            user_id: r.try_get("user_id")?,
            token_hash: r.try_get("token_hash")?,
            token_type: r.try_get("token_type")?,
            expires_at: r.try_get("expires_at")?,
            used_at: r.try_get("used_at")?,
        })
    })
    .transpose()
}

pub async fn mark_email_token_used(pool: &PgPool, id: Uuid) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE email_verification_tokens SET used_at = now() WHERE id = $1 AND used_at IS NULL",
    )
    .bind(id)
    .execute(pool)
    .await?;

    Ok(result.rows_affected() > 0)
}

pub async fn invalidate_email_tokens(pool: &PgPool, user_id: Uuid, token_type: &str) -> Result<()> {
    sqlx::query(
        "UPDATE email_verification_tokens SET used_at = now()
         WHERE user_id = $1 AND token_type = $2 AND used_at IS NULL",
    )
    .bind(user_id)
    .bind(token_type)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn login_lockout_until(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
    let locked_until = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
        "SELECT locked_until FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;

    Ok(locked_until)
}

pub async fn record_failed_login(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE users
         SET failed_login_attempts = failed_login_attempts + 1,
             locked_until = CASE
                 WHEN failed_login_attempts + 1 >= 5 THEN now() + interval '15 minutes'
                 ELSE locked_until
             END
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn clear_failed_logins(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE users SET failed_login_attempts = 0, locked_until = NULL
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn find_orders_by_user(
    pool: &PgPool,
    user_id: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<OrderRow>> {
    let rows = safe_query(&format!(
        "SELECT {ORDER_COLUMNS}
         FROM orders
         WHERE user_id = $1
         ORDER BY created_at DESC
         LIMIT $2 OFFSET $3"
    ))
    .bind(user_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(map_order_row).collect()
}

pub async fn set_order_user_id(pool: &PgPool, order_id: Uuid, user_id: Uuid) -> Result<()> {
    sqlx::query("UPDATE orders SET user_id = $2 WHERE id = $1 AND user_id IS NULL")
        .bind(order_id)
        .bind(user_id)
        .execute(pool)
        .await?;

    Ok(())
}

pub async fn set_order_user_id_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query("UPDATE orders SET user_id = $2 WHERE id = $1 AND user_id IS NULL")
        .bind(order_id)
        .bind(user_id)
        .execute(tx.as_mut())
        .await?;

    Ok(())
}

#[derive(Debug, Clone)]
pub struct IdempotentOrder {
    pub order: OrderRow,
    pub request_hash: Option<String>,
}

pub async fn find_order_by_idempotency_key(
    pool: &PgPool,
    user_id: Uuid,
    key: &str,
) -> Result<Option<IdempotentOrder>> {
    let row = safe_query(&format!(
        "SELECT {ORDER_COLUMNS}, idempotency_request_hash
         FROM orders
         WHERE user_id = $1 AND idempotency_key = $2
         LIMIT 1"
    ))
    .bind(user_id)
    .bind(key)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };
    let request_hash: Option<String> = row.try_get("idempotency_request_hash")?;
    let order = map_order_row(row)?;
    Ok(Some(IdempotentOrder {
        order,
        request_hash,
    }))
}

pub async fn set_order_idempotency_key_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    key: &str,
    request_hash: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE orders SET idempotency_key = $2, idempotency_request_hash = $3 WHERE id = $1",
    )
    .bind(order_id)
    .bind(key)
    .bind(request_hash)
    .execute(tx.as_mut())
    .await?;

    Ok(())
}

fn map_user_row(row: sqlx::postgres::PgRow) -> Result<UserRow> {
    Ok(UserRow {
        id: row.try_get("id")?,
        email: row.try_get("email")?,
        display_name: row.try_get("display_name")?,
        password_hash: row.try_get("password_hash")?,
        email_verified: row.try_get("email_verified")?,
        preferred_currency: row.try_get("preferred_currency")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        deleted_at: row.try_get("deleted_at")?,
    })
}

fn map_order_row(row: sqlx::postgres::PgRow) -> Result<OrderRow> {
    let settlement_currency: Option<String> = row.try_get("settlement_currency")?;
    let settlement_amount: Option<Decimal> = row.try_get("settlement_amount")?;
    let cost_currency: Option<String> = row.try_get("cost_currency")?;
    let cost_amount: Option<Decimal> = row.try_get("cost_amount")?;
    let inputs: Value = row.try_get("inputs")?;

    Ok(OrderRow {
        id: row.try_get("id")?,
        status: row.try_get("status")?,
        access_token_hash: row.try_get("access_token_hash")?,
        utility_type: row.try_get("utility_type")?,
        utility_slug: row.try_get("utility_slug")?,
        service_ref: row.try_get("service_ref")?,
        service_ref_secret: row.try_get("service_ref_secret")?,
        service_ref_hmac: row.try_get("service_ref_hmac")?,
        masked_service_ref: row.try_get("masked_service_ref")?,
        masked_customer_name: row.try_get("masked_customer_name")?,
        masked_customer_name_secret: row.try_get("masked_customer_name_secret")?,
        sealed_blob: row.try_get("sealed_blob")?,
        sealed_kid: row.try_get("sealed_kid")?,
        sealed_aad: row.try_get("sealed_aad")?,
        intent_id: row.try_get("intent_id")?,
        held_since: row.try_get("held_since")?,
        amount_ngn: row.try_get("amount_ngn")?,
        country_iso2: row.try_get("country_iso2")?,
        product_id: row.try_get("product_id")?,
        provider_external_id: row.try_get("provider_external_id")?,
        provider_transaction_id: row.try_get("provider_transaction_id")?,
        provider_status: row.try_get("provider_status")?,
        failure_code: row.try_get("failure_code")?,
        failure_message: row.try_get("failure_message")?,
        failure_detail: row.try_get("failure_detail")?,
        settlement: decode_money(settlement_currency.as_deref(), settlement_amount),
        cost: decode_money(cost_currency.as_deref(), cost_amount),
        inputs: decode_inputs(&inputs),
        fulfilment_kind: row.try_get("fulfilment_kind")?,
        flag_reason: row.try_get("flag_reason")?,
        deposit_address: row.try_get("deposit_address")?,
        address_type: row.try_get("address_type")?,
        zec_amount: row.try_get("zec_amount")?,
        zec_rate_id: row.try_get("zec_rate_id")?,
        txid: row.try_get("txid")?,
        confirmations: row.try_get("confirmations")?,
        required_confs: row.try_get("required_confs")?,
        total_received: row.try_get("total_received")?,
        created_at: row.try_get("created_at")?,
        expires_at: row.try_get("expires_at")?,
        confirmed_at: row.try_get("confirmed_at")?,
        completed_at: row.try_get("completed_at")?,
        vtpass_request_id: row.try_get("vtpass_request_id")?,
        delivery_token: row.try_get("delivery_token")?,
        delivery_token_secret: row.try_get("delivery_token_secret")?,
        ip_hash: row.try_get("ip_hash")?,
        metadata: row.try_get("metadata")?,
        variation_code: row.try_get("variation_code")?,
        provider: row.try_get("provider")?,
        customer_name: row.try_get("customer_name")?,
        customer_name_secret: row.try_get("customer_name_secret")?,
        user_id: row.try_get("user_id")?,
        inputs_secret: row.try_get("inputs_secret")?,
        secrets_shredded_at: row.try_get("secrets_shredded_at")?,
    })
}

fn decode_money(currency: Option<&str>, amount: Option<Decimal>) -> Option<Money> {
    let currency = CurrencyCode::from_iso(currency?)?;
    Money::new_rounded(currency, amount?).ok()
}

fn decode_inputs(value: &Value) -> BTreeMap<String, String> {
    let Some(object) = value.as_object() else {
        return BTreeMap::new();
    };

    object
        .iter()
        .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_owned())))
        .collect()
}

#[derive(Debug, Clone)]
pub struct WaitlistEntryRow {
    pub id: Uuid,
    pub email: String,
    pub display_name: Option<String>,
    pub email_verified: bool,
    pub referral_code: String,
    pub referred_by: Option<String>,
    pub ip_hash: Option<String>,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
    pub utm_content: Option<String>,
    pub utm_term: Option<String>,
    pub verified_at: Option<chrono::DateTime<chrono::Utc>>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[allow(clippy::too_many_arguments)]
pub async fn create_waitlist_entry(
    pool: &PgPool,
    email: &str,
    display_name: Option<&str>,
    referral_code: &str,
    referred_by: Option<&str>,
    ip_hash: Option<&str>,
    utm_source: Option<&str>,
    utm_medium: Option<&str>,
    utm_campaign: Option<&str>,
    utm_content: Option<&str>,
    utm_term: Option<&str>,
) -> Result<WaitlistEntryRow> {
    let row = sqlx::query(
        "INSERT INTO waitlist_entries (email, display_name, referral_code, referred_by, ip_hash, utm_source, utm_medium, utm_campaign, utm_content, utm_term)
         VALUES (LOWER($1), $2, $3, $4, $5, $6, $7, $8, $9, $10)
         RETURNING id, email, display_name, email_verified, referral_code, referred_by, ip_hash, utm_source, utm_medium, utm_campaign, utm_content, utm_term, verified_at, created_at",
    )
    .bind(email)
    .bind(display_name)
    .bind(referral_code)
    .bind(referred_by)
    .bind(ip_hash)
    .bind(utm_source)
    .bind(utm_medium)
    .bind(utm_campaign)
    .bind(utm_content)
    .bind(utm_term)
    .fetch_one(pool)
    .await?;

    Ok(WaitlistEntryRow {
        id: row.try_get("id")?,
        email: row.try_get("email")?,
        display_name: row.try_get("display_name")?,
        email_verified: row.try_get("email_verified")?,
        referral_code: row.try_get("referral_code")?,
        referred_by: row.try_get("referred_by")?,
        ip_hash: row.try_get("ip_hash")?,
        utm_source: row.try_get("utm_source")?,
        utm_medium: row.try_get("utm_medium")?,
        utm_campaign: row.try_get("utm_campaign")?,
        utm_content: row.try_get("utm_content")?,
        utm_term: row.try_get("utm_term")?,
        verified_at: row.try_get("verified_at")?,
        created_at: row.try_get("created_at")?,
    })
}

pub async fn find_waitlist_entry_by_email(
    pool: &PgPool,
    email: &str,
) -> Result<Option<WaitlistEntryRow>> {
    let row = sqlx::query(
        "SELECT id, email, display_name, email_verified, referral_code, referred_by, ip_hash, utm_source, utm_medium, utm_campaign, utm_content, utm_term, verified_at, created_at
         FROM waitlist_entries WHERE LOWER(email) = LOWER($1)",
    )
    .bind(email)
    .fetch_optional(pool)
    .await?;

    row.map(|r| {
        Ok(WaitlistEntryRow {
            id: r.try_get("id")?,
            email: r.try_get("email")?,
            display_name: r.try_get("display_name")?,
            email_verified: r.try_get("email_verified")?,
            referral_code: r.try_get("referral_code")?,
            referred_by: r.try_get("referred_by")?,
            ip_hash: r.try_get("ip_hash")?,
            utm_source: r.try_get("utm_source")?,
            utm_medium: r.try_get("utm_medium")?,
            utm_campaign: r.try_get("utm_campaign")?,
            utm_content: r.try_get("utm_content")?,
            utm_term: r.try_get("utm_term")?,
            verified_at: r.try_get("verified_at")?,
            created_at: r.try_get("created_at")?,
        })
    })
    .transpose()
}

pub async fn find_waitlist_entry_by_referral_code(
    pool: &PgPool,
    code: &str,
) -> Result<Option<WaitlistEntryRow>> {
    let row = sqlx::query(
        "SELECT id, email, display_name, email_verified, referral_code, referred_by, ip_hash, utm_source, utm_medium, utm_campaign, utm_content, utm_term, verified_at, created_at
         FROM waitlist_entries WHERE referral_code = $1",
    )
    .bind(code)
    .fetch_optional(pool)
    .await?;

    row.map(|r| {
        Ok(WaitlistEntryRow {
            id: r.try_get("id")?,
            email: r.try_get("email")?,
            display_name: r.try_get("display_name")?,
            email_verified: r.try_get("email_verified")?,
            referral_code: r.try_get("referral_code")?,
            referred_by: r.try_get("referred_by")?,
            ip_hash: r.try_get("ip_hash")?,
            utm_source: r.try_get("utm_source")?,
            utm_medium: r.try_get("utm_medium")?,
            utm_campaign: r.try_get("utm_campaign")?,
            utm_content: r.try_get("utm_content")?,
            utm_term: r.try_get("utm_term")?,
            verified_at: r.try_get("verified_at")?,
            created_at: r.try_get("created_at")?,
        })
    })
    .transpose()
}

pub async fn verify_waitlist_email(pool: &PgPool, entry_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE waitlist_entries SET email_verified = true, verified_at = now() WHERE id = $1",
    )
    .bind(entry_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_waitlist_position(pool: &PgPool, entry_id: Uuid) -> Result<i64> {
    let row = sqlx::query(
        "WITH me AS (
            SELECT id, created_at, referral_code
            FROM waitlist_entries
            WHERE id = $1
         ),
         ahead AS (
            SELECT COUNT(*) AS n
            FROM waitlist_entries v, me
            WHERE v.email_verified = true
              AND v.id <> me.id
              AND (v.created_at < me.created_at OR (v.created_at = me.created_at AND v.id < me.id))
         ),
         referrals AS (
            SELECT COUNT(*) AS n
            FROM waitlist_entries r, me
            WHERE r.referred_by = me.referral_code
              AND r.email_verified = true
              AND r.id <> me.id
         )
         SELECT GREATEST(1, (SELECT n FROM ahead) + 1 - (SELECT n FROM referrals)) AS pos",
    )
    .bind(entry_id)
    .fetch_one(pool)
    .await?;
    Ok(row.try_get("pos")?)
}

pub async fn latest_waitlist_token_age_seconds(
    pool: &PgPool,
    entry_id: Uuid,
) -> Result<Option<i64>> {
    let row = sqlx::query_scalar::<_, Option<i64>>(
        "SELECT EXTRACT(EPOCH FROM (now() - MAX(created_at)))::bigint
         FROM waitlist_verify_tokens
         WHERE entry_id = $1",
    )
    .bind(entry_id)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn count_waitlist_entries(pool: &PgPool) -> Result<(i64, i64)> {
    let row = sqlx::query(
        "SELECT COUNT(*) AS total, COUNT(*) FILTER (WHERE email_verified) AS verified FROM waitlist_entries",
    )
    .fetch_one(pool)
    .await?;
    Ok((row.try_get("total")?, row.try_get("verified")?))
}

pub async fn create_waitlist_verify_token(
    pool: &PgPool,
    entry_id: Uuid,
    token_hash: &str,
    expires_at: chrono::DateTime<chrono::Utc>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO waitlist_verify_tokens (entry_id, token_hash, expires_at) VALUES ($1, $2, $3)",
    )
    .bind(entry_id)
    .bind(token_hash)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub struct WaitlistVerifyTokenRow {
    pub id: Uuid,
    pub entry_id: Uuid,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub used_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub async fn find_waitlist_verify_token(
    pool: &PgPool,
    token_hash: &str,
) -> Result<Option<WaitlistVerifyTokenRow>> {
    let row = sqlx::query(
        "SELECT id, entry_id, expires_at, used_at FROM waitlist_verify_tokens WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now()",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;

    row.map(|r| {
        Ok(WaitlistVerifyTokenRow {
            id: r.try_get("id")?,
            entry_id: r.try_get("entry_id")?,
            expires_at: r.try_get("expires_at")?,
            used_at: r.try_get("used_at")?,
        })
    })
    .transpose()
}

pub async fn mark_waitlist_verify_token_used(pool: &PgPool, token_id: Uuid) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE waitlist_verify_tokens SET used_at = now() WHERE id = $1 AND used_at IS NULL",
    )
    .bind(token_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn invalidate_waitlist_verify_tokens(pool: &PgPool, entry_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE waitlist_verify_tokens SET used_at = now()
         WHERE entry_id = $1 AND used_at IS NULL",
    )
    .bind(entry_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn referral_code_exists(pool: &PgPool, code: &str) -> Result<bool> {
    let row = sqlx::query(
        "SELECT EXISTS(SELECT 1 FROM waitlist_entries WHERE referral_code = $1) AS exists",
    )
    .bind(code)
    .fetch_one(pool)
    .await?;
    Ok(row.try_get("exists")?)
}

#[derive(Debug, Clone)]
pub struct NotificationRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub order_id: Option<Uuid>,
    pub notification_type: String,
    pub title: String,
    pub body: String,
    pub detail: Value,
    pub read_at: Option<chrono::DateTime<chrono::Utc>>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

pub async fn create_notification(
    pool: &PgPool,
    user_id: Uuid,
    order_id: Option<Uuid>,
    notification_type: &str,
    title: &str,
    body: &str,
    detail: Value,
) -> Result<()> {
    let inserted = sqlx::query(
        "INSERT INTO notifications (user_id, order_id, type, title, body, detail)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (order_id, type) DO NOTHING",
    )
    .bind(user_id)
    .bind(order_id)
    .bind(notification_type)
    .bind(title)
    .bind(body)
    .bind(detail)
    .execute(pool)
    .await?
    .rows_affected();

    if inserted > 0
        && let Some(order_id) = order_id
        && let Some(email_type) = order_email_type(notification_type)
    {
        let subject = format!("zutility: {title}");
        let body = format!("{body}\n\nOrder: {order_id}\nSign in to zutility to view the order.");
        if let Err(error) = sqlx::query(
            "INSERT INTO order_emails (order_id, email_type, to_email, subject, body)
             SELECT o.id, $2, u.email, $3, $4
             FROM orders o
             JOIN users u ON u.id = o.user_id
             WHERE o.id = $1 AND o.user_id IS NOT NULL AND u.deleted_at IS NULL
             ON CONFLICT (order_id, email_type) DO NOTHING",
        )
        .bind(order_id)
        .bind(email_type)
        .bind(&subject)
        .bind(&body)
        .execute(pool)
        .await
        {
            tracing::warn!(order_id = %order_id, error = %error, "failed to enqueue order email");
        }
    }

    Ok(())
}

fn order_email_type(notification_type: &str) -> Option<&'static str> {
    match notification_type {
        "order_completed" => Some("completed"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct OrderEmail {
    pub id: Uuid,
    pub to_email: String,
    pub subject: String,
    pub body: String,
    pub attempts: i32,
}

pub async fn claim_order_email(pool: &PgPool) -> Result<Option<OrderEmail>> {
    let row = sqlx::query(
        "WITH candidate AS (
            SELECT id FROM order_emails
            WHERE status = 'pending' AND next_attempt_at <= now()
            ORDER BY created_at
            FOR UPDATE SKIP LOCKED
            LIMIT 1
         )
         UPDATE order_emails alert
         SET status = 'sending',
             attempts = alert.attempts + 1,
             lease_until = now() + interval '2 minutes',
             updated_at = now()
         FROM candidate
         WHERE alert.id = candidate.id
         RETURNING alert.id, alert.to_email, alert.subject, alert.body, alert.attempts",
    )
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    Ok(Some(OrderEmail {
        id: row.try_get("id")?,
        to_email: row.try_get("to_email")?,
        subject: row.try_get("subject")?,
        body: row.try_get("body")?,
        attempts: row.try_get("attempts")?,
    }))
}

pub async fn requeue_stale_order_emails(pool: &PgPool) -> Result<u64> {
    let rows = sqlx::query(
        "UPDATE order_emails
         SET status = 'pending', next_attempt_at = now(), lease_until = NULL, updated_at = now()
         WHERE status = 'sending' AND lease_until < now()",
    )
    .execute(pool)
    .await?
    .rows_affected();

    Ok(rows)
}

pub async fn mark_order_email_sent(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE order_emails
         SET status = 'sent', sent_at = now(), lease_until = NULL, updated_at = now()
         WHERE id = $1 AND status = 'sending'",
    )
    .bind(id)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn mark_order_email_failed(pool: &PgPool, id: Uuid, error: &str) -> Result<()> {
    sqlx::query(
        "UPDATE order_emails
         SET status = CASE WHEN attempts >= 5 THEN 'failed' ELSE 'pending' END,
             next_attempt_at = now() + make_interval(secs => CASE attempts
                 WHEN 1 THEN 60
                 WHEN 2 THEN 300
                 WHEN 3 THEN 900
                 WHEN 4 THEN 3600
                 ELSE 21600
             END),
             last_error = $2,
             lease_until = NULL,
             updated_at = now()
         WHERE id = $1 AND status = 'sending'",
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn count_failed_and_flagged_orders(pool: &PgPool) -> Result<(u64, u64)> {
    let row: (i64, i64) = sqlx::query_as(
        "SELECT
            COUNT(*) FILTER (WHERE status = 'failed'),
            COUNT(*) FILTER (WHERE status = 'flagged_for_review')
         FROM orders",
    )
    .fetch_one(pool)
    .await?;

    Ok((row.0.max(0) as u64, row.1.max(0) as u64))
}

pub async fn list_notifications(
    pool: &PgPool,
    user_id: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<NotificationRow>> {
    let rows = sqlx::query(
        "SELECT id, user_id, order_id, type, title, body, detail, read_at, created_at
         FROM notifications
         WHERE user_id = $1
         ORDER BY created_at DESC
         LIMIT $2 OFFSET $3",
    )
    .bind(user_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(map_notification_row).collect()
}

pub async fn count_unread_notifications(pool: &PgPool, user_id: Uuid) -> Result<i64> {
    let row = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM notifications WHERE user_id = $1 AND read_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn mark_notification_read(pool: &PgPool, id: Uuid, user_id: Uuid) -> Result<bool> {
    let affected = sqlx::query(
        "UPDATE notifications SET read_at = now() WHERE id = $1 AND user_id = $2 AND read_at IS NULL",
    )
    .bind(id)
    .bind(user_id)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(affected > 0)
}

pub async fn mark_all_notifications_read(pool: &PgPool, user_id: Uuid) -> Result<()> {
    sqlx::query("UPDATE notifications SET read_at = now() WHERE user_id = $1 AND read_at IS NULL")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

fn map_notification_row(row: sqlx::postgres::PgRow) -> Result<NotificationRow> {
    Ok(NotificationRow {
        id: row.try_get("id")?,
        user_id: row.try_get("user_id")?,
        order_id: row.try_get("order_id")?,
        notification_type: row.try_get("type")?,
        title: row.try_get("title")?,
        body: row.try_get("body")?,
        detail: row.try_get("detail")?,
        read_at: row.try_get("read_at")?,
        created_at: row.try_get("created_at")?,
    })
}

pub async fn list_catalogue(
    pool: &PgPool,
    country: Option<&str>,
) -> Result<Vec<crate::domain::catalogue::CatalogueCountry>> {
    let rows = sqlx::query(
        "SELECT c.iso2, c.name AS country_name, c.currency,
                p.id, p.utility_category, p.slug, p.name AS product_name, p.descriptor,
                p.icon_key, p.service_ref_label, p.service_ref_placeholder,
                p.service_ref_pattern, p.quick_amounts, p.amount_kind, p.amount_min,
                p.amount_max, p.amount_increment, p.destination_currency,
                p.fulfilment_kind, p.operator_id, p.operator_name, p.required_fields,
                p.field_labels, p.requires_service_ref, p.sealed_dispatch
         FROM countries c
         JOIN provider_products p ON p.country_iso2 = c.iso2 AND p.enabled
         WHERE c.enabled AND ($1::text IS NULL OR c.iso2::text = $1)
         ORDER BY c.iso2, p.utility_category, p.name",
    )
    .bind(country)
    .fetch_all(pool)
    .await?;

    let product_ids: Vec<Uuid> = rows
        .iter()
        .map(|row| row.try_get::<Uuid, _>("id"))
        .collect::<std::result::Result<_, _>>()?;

    let mut variations: std::collections::HashMap<
        Uuid,
        Vec<crate::domain::catalogue::CatalogueVariation>,
    > = std::collections::HashMap::new();
    if !product_ids.is_empty() {
        let variation_rows = sqlx::query(
            "SELECT product_id, variation_code, name, amount
             FROM provider_product_variations
             WHERE enabled AND product_id = ANY($1)
             ORDER BY amount, name",
        )
        .bind(&product_ids)
        .fetch_all(pool)
        .await?;
        for row in variation_rows {
            variations
                .entry(row.try_get("product_id")?)
                .or_default()
                .push(crate::domain::catalogue::CatalogueVariation {
                    variation_code: row.try_get("variation_code")?,
                    name: row.try_get("name")?,
                    amount: catalogue_amount(row.try_get("amount")?),
                });
        }
    }

    let mut country_order: Vec<String> = Vec::new();
    let mut country_meta: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    let mut country_products: std::collections::HashMap<
        String,
        Vec<crate::domain::catalogue::CatalogueProduct>,
    > = std::collections::HashMap::new();

    for row in rows {
        let iso2: String = row.try_get("iso2")?;
        if !country_meta.contains_key(&iso2) {
            country_order.push(iso2.clone());
            country_meta.insert(
                iso2.clone(),
                (row.try_get("country_name")?, row.try_get("currency")?),
            );
        }
        let product_id: Uuid = row.try_get("id")?;
        let product = crate::domain::catalogue::CatalogueProduct {
            id: product_id,
            category: row.try_get("utility_category")?,
            slug: row.try_get("slug")?,
            name: row.try_get("product_name")?,
            descriptor: row.try_get("descriptor")?,
            icon_key: row.try_get("icon_key")?,
            service_ref_label: row.try_get("service_ref_label")?,
            service_ref_placeholder: row.try_get("service_ref_placeholder")?,
            service_ref_pattern: row.try_get("service_ref_pattern")?,
            quick_amounts: row.try_get("quick_amounts")?,
            amount_kind: row.try_get("amount_kind")?,
            amount_min: row
                .try_get::<Option<Decimal>, _>("amount_min")?
                .map(catalogue_amount),
            amount_max: row
                .try_get::<Option<Decimal>, _>("amount_max")?
                .map(catalogue_amount),
            amount_increment: row
                .try_get::<Option<Decimal>, _>("amount_increment")?
                .map(catalogue_amount),
            currency: row.try_get("destination_currency")?,
            fulfilment_kind: row.try_get("fulfilment_kind")?,
            operator_id: row.try_get("operator_id")?,
            operator_name: row.try_get("operator_name")?,
            required_fields: row.try_get("required_fields")?,
            field_labels: row.try_get("field_labels")?,
            requires_service_ref: row.try_get("requires_service_ref")?,
            sealed_dispatch: row.try_get("sealed_dispatch")?,
            variations: variations.remove(&product_id).unwrap_or_default(),
        };
        country_products.entry(iso2).or_default().push(product);
    }

    Ok(country_order
        .into_iter()
        .filter_map(|iso2| {
            let (name, currency) = country_meta.remove(&iso2)?;
            let products = country_products.remove(&iso2)?;
            Some(crate::domain::catalogue::CatalogueCountry {
                iso2,
                name,
                currency,
                categories: crate::domain::catalogue::group_by_category(products),
            })
        })
        .collect())
}

fn catalogue_amount(value: Decimal) -> String {
    value.normalize().to_string()
}

const PRODUCT_COLUMNS: &str = "p.id, p.provider, p.failover_provider, p.provider_product_id,
            p.country_iso2, p.utility_type, p.utility_category, p.slug, p.name, p.amount_kind,
            p.amount_min, p.amount_max, p.amount_increment, p.destination_currency,
            p.fulfilment_kind, p.wholesale_rate, p.wholesale_fee, p.retail_rate, p.retail_fee,
            p.required_fields, p.enabled, p.synced_at, p.operator_id,
            p.requires_service_ref, p.sealed_dispatch,
            c.enabled AS country_enabled, c.iso3 AS country_iso3";

#[derive(Debug, Clone)]
pub struct ProductRow {
    pub id: Uuid,
    pub provider: String,
    pub failover_provider: Option<String>,
    pub provider_product_id: String,
    pub country_iso2: String,
    pub country_iso3: String,
    pub country_enabled: bool,
    pub utility_type: String,
    pub utility_category: String,
    pub slug: String,
    pub name: String,
    pub amount_kind: String,
    pub amount_min: Option<Decimal>,
    pub amount_max: Option<Decimal>,
    pub amount_increment: Option<Decimal>,
    pub destination_currency: String,
    pub fulfilment_kind: String,
    pub wholesale_rate: Decimal,
    pub wholesale_fee: Decimal,
    pub retail_rate: Option<Decimal>,
    pub retail_fee: Option<Decimal>,
    pub required_fields: Value,
    pub enabled: bool,
    pub synced_at: DateTime<Utc>,
    pub operator_id: Option<String>,
    pub requires_service_ref: bool,
    pub sealed_dispatch: bool,
}

impl ProductRow {
    pub fn terms(&self) -> crate::domain::pricing::ProductTerms {
        crate::domain::pricing::ProductTerms {
            amount_kind: self.amount_kind.clone(),
            amount_min: self.amount_min,
            amount_max: self.amount_max,
            amount_increment: self.amount_increment,
            destination_currency: self.destination_currency.clone(),
            wholesale_rate: self.wholesale_rate,
            wholesale_fee: self.wholesale_fee,
            retail_rate: self.retail_rate,
            retail_fee: self.retail_fee,
        }
    }

    pub fn terms_for(
        &self,
        variation: Option<&ProductVariationRow>,
    ) -> crate::domain::pricing::ProductTerms {
        let mut terms = self.terms();
        if let Some(variation) = variation
            && let Some(rate) = variation.wholesale_rate
        {
            terms.wholesale_rate = rate;
            terms.wholesale_fee = variation.wholesale_fee.unwrap_or(Decimal::ZERO);
            terms.retail_rate = variation.retail_rate;
            terms.retail_fee = variation.retail_fee;
        }
        terms
    }
}

#[derive(Debug, Clone)]
pub struct ProductVariationRow {
    pub id: Uuid,
    pub product_id: Uuid,
    pub provider_product_id: String,
    pub variation_code: String,
    pub name: String,
    pub amount: Decimal,
    pub credit_micros: Option<i64>,
    pub wholesale_rate: Option<Decimal>,
    pub wholesale_fee: Option<Decimal>,
    pub retail_rate: Option<Decimal>,
    pub retail_fee: Option<Decimal>,
    pub enabled: bool,
}

pub async fn find_product_by_id(pool: &PgPool, product_id: Uuid) -> Result<Option<ProductRow>> {
    let row = safe_query(&format!(
        "SELECT {PRODUCT_COLUMNS}
         FROM provider_products p
         JOIN countries c ON c.iso2 = p.country_iso2
         WHERE p.id = $1"
    ))
    .bind(product_id)
    .fetch_optional(pool)
    .await?;

    row.map(map_product_row).transpose()
}

pub async fn find_product_by_country_slug(
    pool: &PgPool,
    country_iso2: &str,
    slug: &str,
) -> Result<Option<ProductRow>> {
    let row = safe_query(&format!(
        "SELECT {PRODUCT_COLUMNS}
         FROM provider_products p
         JOIN countries c ON c.iso2 = p.country_iso2
         WHERE p.country_iso2 = $1 AND p.slug = $2"
    ))
    .bind(country_iso2)
    .bind(slug)
    .fetch_optional(pool)
    .await?;

    row.map(map_product_row).transpose()
}

pub async fn find_product_variation(
    pool: &PgPool,
    product_id: Uuid,
    variation_code: &str,
) -> Result<Option<ProductVariationRow>> {
    let row = sqlx::query(
        "SELECT id, product_id, provider_product_id, variation_code, name, amount,
                credit_micros, wholesale_rate, wholesale_fee, retail_rate, retail_fee, enabled
         FROM provider_product_variations
         WHERE product_id = $1 AND variation_code = $2",
    )
    .bind(product_id)
    .bind(variation_code)
    .fetch_optional(pool)
    .await?;

    row.map(|row| {
        Ok(ProductVariationRow {
            id: row.try_get("id")?,
            product_id: row.try_get("product_id")?,
            provider_product_id: row.try_get("provider_product_id")?,
            variation_code: row.try_get("variation_code")?,
            name: row.try_get("name")?,
            amount: row.try_get("amount")?,
            credit_micros: row.try_get("credit_micros")?,
            wholesale_rate: row.try_get("wholesale_rate")?,
            wholesale_fee: row.try_get("wholesale_fee")?,
            retail_rate: row.try_get("retail_rate")?,
            retail_fee: row.try_get("retail_fee")?,
            enabled: row.try_get("enabled")?,
        })
    })
    .transpose()
}

pub async fn list_enabled_products_by_provider(
    pool: &PgPool,
    provider: &str,
) -> Result<Vec<ProductRow>> {
    let rows = safe_query(&format!(
        "SELECT {PRODUCT_COLUMNS}
         FROM provider_products p
         JOIN countries c ON c.iso2 = p.country_iso2
         WHERE p.provider = $1 AND p.enabled AND c.enabled
         ORDER BY p.country_iso2, p.slug"
    ))
    .bind(provider)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(map_product_row).collect()
}

pub async fn list_configured_product_providers(
    pool: &PgPool,
) -> Result<Vec<(String, Option<String>)>> {
    let rows = sqlx::query(
        "SELECT DISTINCT provider, failover_provider
         FROM provider_products
         WHERE enabled",
    )
    .fetch_all(pool)
    .await?;

    rows.into_iter()
        .map(|row| Ok((row.try_get("provider")?, row.try_get("failover_provider")?)))
        .collect()
}

pub async fn list_dtone_sync_countries(pool: &PgPool) -> Result<Vec<(String, String)>> {
    let rows = sqlx::query("SELECT iso2, iso3 FROM countries WHERE iso2 <> 'NG' ORDER BY iso2")
        .fetch_all(pool)
        .await?;
    rows.into_iter()
        .map(|row| Ok((row.try_get("iso2")?, row.try_get("iso3")?)))
        .collect()
}

pub async fn upsert_dtone_catalogue_country(
    pool: &PgPool,
    country_iso2: &str,
    products: &[crate::integrations::dtone::catalogue::SyncedProduct],
) -> Result<usize> {
    if products.is_empty() {
        anyhow::bail!("refusing to sync an empty dtone catalogue for {country_iso2}");
    }
    let synced_at = Utc::now();
    let mut tx = pool.begin().await?;

    sqlx::query(
        "UPDATE provider_products
         SET slug = 'stale-' || id::text
         WHERE provider = 'dtone' AND country_iso2 = $1",
    )
    .bind(country_iso2)
    .execute(tx.as_mut())
    .await?;

    for product in products {
        if product.country_iso2 != country_iso2 {
            anyhow::bail!(
                "dtone catalogue product {} has country {} while syncing {}",
                product.id,
                product.country_iso2,
                country_iso2
            );
        }

        sqlx::query(
            "INSERT INTO provider_products (
                id, provider, failover_provider, provider_product_id, country_iso2,
                utility_type, utility_category, slug, name, descriptor, icon_key,
                service_ref_label, service_ref_placeholder, service_ref_pattern,
                quick_amounts, amount_kind, amount_min, amount_max, amount_increment,
                destination_currency, fulfilment_kind, wholesale_rate, wholesale_fee,
                retail_rate, retail_fee, required_fields, field_labels, operator_id,
                operator_name, requires_service_ref, enabled, synced_at
             ) VALUES (
                $1, 'dtone', NULL, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, true, $29
             )
             ON CONFLICT (id) DO UPDATE SET
                provider_product_id = EXCLUDED.provider_product_id,
                country_iso2 = EXCLUDED.country_iso2,
                utility_type = EXCLUDED.utility_type,
                utility_category = EXCLUDED.utility_category,
                slug = EXCLUDED.slug,
                name = EXCLUDED.name,
                descriptor = EXCLUDED.descriptor,
                icon_key = EXCLUDED.icon_key,
                service_ref_label = EXCLUDED.service_ref_label,
                service_ref_placeholder = EXCLUDED.service_ref_placeholder,
                service_ref_pattern = EXCLUDED.service_ref_pattern,
                quick_amounts = EXCLUDED.quick_amounts,
                amount_kind = EXCLUDED.amount_kind,
                amount_min = EXCLUDED.amount_min,
                amount_max = EXCLUDED.amount_max,
                amount_increment = EXCLUDED.amount_increment,
                destination_currency = EXCLUDED.destination_currency,
                fulfilment_kind = EXCLUDED.fulfilment_kind,
                wholesale_rate = EXCLUDED.wholesale_rate,
                wholesale_fee = EXCLUDED.wholesale_fee,
                retail_rate = EXCLUDED.retail_rate,
                retail_fee = EXCLUDED.retail_fee,
                required_fields = EXCLUDED.required_fields,
                field_labels = EXCLUDED.field_labels,
                operator_id = EXCLUDED.operator_id,
                operator_name = EXCLUDED.operator_name,
                requires_service_ref = EXCLUDED.requires_service_ref,
                synced_at = EXCLUDED.synced_at",
        )
        .bind(product.id)
        .bind(&product.provider_product_id)
        .bind(&product.country_iso2)
        .bind(&product.utility_type)
        .bind(&product.utility_category)
        .bind(&product.slug)
        .bind(&product.name)
        .bind(&product.descriptor)
        .bind(&product.icon_key)
        .bind(&product.service_ref_label)
        .bind(&product.service_ref_placeholder)
        .bind(&product.service_ref_pattern)
        .bind(&product.quick_amounts)
        .bind(&product.amount_kind)
        .bind(product.amount_min)
        .bind(product.amount_max)
        .bind(product.amount_increment)
        .bind(&product.destination_currency)
        .bind(&product.fulfilment_kind)
        .bind(product.wholesale_rate)
        .bind(product.wholesale_fee)
        .bind(product.retail_rate)
        .bind(product.retail_fee)
        .bind(&product.required_fields)
        .bind(&product.field_labels)
        .bind(&product.operator_id)
        .bind(&product.operator_name)
        .bind(product.requires_service_ref)
        .bind(synced_at)
        .execute(tx.as_mut())
        .await?;

        for variation in &product.variations {
            sqlx::query(
                "INSERT INTO provider_product_variations (
                    id, product_id, provider_product_id, variation_code, name, amount,
                    wholesale_rate, wholesale_fee, retail_rate, retail_fee, enabled
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, true)
                 ON CONFLICT (product_id, variation_code) DO UPDATE SET
                    provider_product_id = EXCLUDED.provider_product_id,
                    name = EXCLUDED.name,
                    amount = EXCLUDED.amount,
                    wholesale_rate = EXCLUDED.wholesale_rate,
                    wholesale_fee = EXCLUDED.wholesale_fee,
                    retail_rate = EXCLUDED.retail_rate,
                    retail_fee = EXCLUDED.retail_fee",
            )
            .bind(variation.id)
            .bind(product.id)
            .bind(&variation.provider_product_id)
            .bind(&variation.variation_code)
            .bind(&variation.name)
            .bind(variation.amount)
            .bind(variation.wholesale_rate)
            .bind(variation.wholesale_fee)
            .bind(variation.retail_rate)
            .bind(variation.retail_fee)
            .execute(tx.as_mut())
            .await?;
        }

        let variation_codes: Vec<String> = product
            .variations
            .iter()
            .map(|variation| variation.variation_code.clone())
            .collect();
        if variation_codes.is_empty() {
            sqlx::query(
                "UPDATE provider_product_variations
                 SET enabled = false
                 WHERE product_id = $1",
            )
            .bind(product.id)
            .execute(tx.as_mut())
            .await?;
        } else {
            sqlx::query(
                "UPDATE provider_product_variations
                 SET enabled = false
                 WHERE product_id = $1 AND NOT (variation_code = ANY($2))",
            )
            .bind(product.id)
            .bind(&variation_codes)
            .execute(tx.as_mut())
            .await?;
        }
    }

    let product_ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
    sqlx::query(
        "UPDATE provider_products
         SET enabled = false
         WHERE provider = 'dtone' AND country_iso2 = $1 AND NOT (id = ANY($2))",
    )
    .bind(country_iso2)
    .bind(&product_ids)
    .execute(tx.as_mut())
    .await?;

    tx.commit().await?;
    Ok(products.len())
}

pub async fn update_product_rates(
    pool: &PgPool,
    product_id: Uuid,
    wholesale_rate: Decimal,
    retail_rate: Option<Decimal>,
    fetched_at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "UPDATE provider_products
         SET wholesale_rate = $2,
             retail_rate = COALESCE($3, retail_rate),
             synced_at = $4
         WHERE id = $1",
    )
    .bind(product_id)
    .bind(wholesale_rate)
    .bind(retail_rate)
    .bind(fetched_at)
    .execute(pool)
    .await?;

    Ok(())
}

pub async fn stamp_product_synced_at(
    pool: &PgPool,
    product_id: Uuid,
    fetched_at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query("UPDATE provider_products SET synced_at = $2 WHERE id = $1")
        .bind(product_id)
        .bind(fetched_at)
        .execute(pool)
        .await?;

    Ok(())
}

fn map_product_row(row: sqlx::postgres::PgRow) -> Result<ProductRow> {
    Ok(ProductRow {
        id: row.try_get("id")?,
        provider: row.try_get("provider")?,
        failover_provider: row.try_get("failover_provider")?,
        provider_product_id: row.try_get("provider_product_id")?,
        country_iso2: row.try_get("country_iso2")?,
        country_iso3: row.try_get("country_iso3")?,
        country_enabled: row.try_get("country_enabled")?,
        utility_type: row.try_get("utility_type")?,
        utility_category: row.try_get("utility_category")?,
        slug: row.try_get("slug")?,
        name: row.try_get("name")?,
        amount_kind: row.try_get("amount_kind")?,
        amount_min: row.try_get("amount_min")?,
        amount_max: row.try_get("amount_max")?,
        amount_increment: row.try_get("amount_increment")?,
        destination_currency: row.try_get("destination_currency")?,
        fulfilment_kind: row.try_get("fulfilment_kind")?,
        wholesale_rate: row.try_get("wholesale_rate")?,
        wholesale_fee: row.try_get("wholesale_fee")?,
        retail_rate: row.try_get("retail_rate")?,
        retail_fee: row.try_get("retail_fee")?,
        required_fields: row.try_get("required_fields")?,
        enabled: row.try_get("enabled")?,
        synced_at: row.try_get("synced_at")?,
        operator_id: row.try_get("operator_id")?,
        requires_service_ref: row.try_get("requires_service_ref")?,
        sealed_dispatch: row.try_get("sealed_dispatch")?,
    })
}
