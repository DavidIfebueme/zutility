use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::domain::inference::CREDIT_EXPIRY_DAYS;

#[derive(Debug, Clone)]
pub struct InferenceModelRow {
    pub slug: String,
    pub upstream_model: String,
    pub display_name: String,
    pub input_micro_usd_per_mtok: i64,
    pub cached_input_micro_usd_per_mtok: Option<i64>,
    pub output_micro_usd_per_mtok: i64,
    pub context_window: i32,
    pub max_output_tokens: i32,
    pub enabled: bool,
    pub synced_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct InferenceApiKeySummary {
    pub id: Uuid,
    pub label: String,
    pub prefix: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct InferenceApiKeyCredential {
    pub id: Uuid,
    pub user_id: Uuid,
    pub key_hash: Vec<u8>,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct InferenceAccountSummary {
    pub remaining_micros: i64,
    pub reserved_micros: i64,
    pub active_grants: i64,
    pub next_expiry: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct InferenceUsageRow {
    pub id: Uuid,
    pub model_slug: String,
    pub status: String,
    pub reserved_micros: i64,
    pub charged_micros: Option<i64>,
    pub provider_cost_micros: Option<i64>,
    pub prompt_tokens: Option<i32>,
    pub completion_tokens: Option<i32>,
    pub provider_outcome: Option<String>,
    pub created_at: DateTime<Utc>,
    pub settled_at: Option<DateTime<Utc>>,
}

pub struct InferenceSettlement {
    pub status: &'static str,
    pub charged_micros: i64,
    pub provider_cost_micros: Option<i64>,
    pub prompt_tokens: Option<i32>,
    pub cached_tokens: Option<i32>,
    pub completion_tokens: Option<i32>,
    pub provider_outcome: Option<&'static str>,
    pub upstream_id: Option<String>,
    pub http_status: Option<i32>,
    pub latency_ms: i32,
}

pub async fn complete_inference_credit_order(pool: &PgPool, order_id: Uuid) -> Result<Option<i64>> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT o.status, o.user_id, v.credit_micros
         FROM orders o
         JOIN provider_products p ON p.id = o.product_id
         JOIN provider_product_variations v
           ON v.product_id = o.product_id
          AND v.variation_code = o.variation_code
         WHERE o.id = $1
           AND p.provider = 'inference'
           AND p.fulfilment_kind = 'api_credit'
           AND v.enabled
           AND v.credit_micros IS NOT NULL
         FOR UPDATE OF o",
    )
    .bind(order_id)
    .fetch_optional(tx.as_mut())
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: String = row.try_get("status")?;
    if status != "payment_confirmed" {
        return Ok(None);
    }
    let user_id: Option<Uuid> = row.try_get("user_id")?;
    let Some(user_id) = user_id else {
        anyhow::bail!("api credit order has no user");
    };
    let credit_micros: i64 = row.try_get("credit_micros")?;
    let expires_at = Utc::now() + Duration::days(CREDIT_EXPIRY_DAYS);

    let grant_id: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO inference_credit_grants
            (order_id, user_id, granted_micros, remaining_micros, expires_at)
         VALUES ($1, $2, $3, $3, $4)
         ON CONFLICT (order_id) DO NOTHING
         RETURNING id",
    )
    .bind(order_id)
    .bind(user_id)
    .bind(credit_micros)
    .bind(expires_at)
    .fetch_optional(tx.as_mut())
    .await?;
    let Some(grant_id) = grant_id else {
        return Ok(None);
    };

    let updated = sqlx::query(
        "UPDATE orders
         SET status = 'completed', completed_at = now()
         WHERE id = $1 AND status = 'payment_confirmed'",
    )
    .bind(order_id)
    .execute(tx.as_mut())
    .await?
    .rows_affected();
    if updated != 1 {
        anyhow::bail!("api credit order could not be completed");
    }

    sqlx::query(
        "INSERT INTO inference_credit_ledger
            (grant_id, user_id, kind, delta_micros, detail)
         VALUES ($1, $2, 'grant', $3, $4)",
    )
    .bind(grant_id)
    .bind(user_id)
    .bind(credit_micros)
    .bind(json!({ "order_id": order_id, "expires_at": expires_at }))
    .execute(tx.as_mut())
    .await?;

    sqlx::query(
        "INSERT INTO audit_log (order_id, event, old_status, new_status, detail)
         VALUES ($1, 'order_completed', 'payment_confirmed', 'completed', $2)",
    )
    .bind(order_id)
    .bind(json!({
        "credit_micros": credit_micros,
        "grant_id": grant_id,
        "fulfilment": "api_credit",
    }))
    .execute(tx.as_mut())
    .await?;

    tx.commit().await?;
    Ok(Some(credit_micros))
}

pub async fn create_inference_api_key(
    pool: &PgPool,
    user_id: Uuid,
    label: &str,
    prefix: &str,
    key_hash: &[u8],
) -> Result<Option<InferenceApiKeySummary>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("inference-key:{user_id}"))
        .execute(tx.as_mut())
        .await?;
    let active =
        sqlx::query("SELECT 1 FROM inference_api_keys WHERE user_id = $1 AND status = 'active'")
            .bind(user_id)
            .fetch_optional(tx.as_mut())
            .await?;
    if active.is_some() {
        return Ok(None);
    }

    let row = sqlx::query(
        "INSERT INTO inference_api_keys (user_id, label, prefix, key_hash)
         VALUES ($1, $2, $3, $4)
         RETURNING id, label, prefix, status, created_at, last_used_at, revoked_at",
    )
    .bind(user_id)
    .bind(label)
    .bind(prefix)
    .bind(key_hash)
    .fetch_one(tx.as_mut())
    .await?;
    tx.commit().await?;
    Ok(Some(map_api_key_summary(&row)?))
}

pub async fn list_inference_api_keys(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<Vec<InferenceApiKeySummary>> {
    let rows = sqlx::query(
        "SELECT id, label, prefix, status, created_at, last_used_at, revoked_at
         FROM inference_api_keys
         WHERE user_id = $1
         ORDER BY created_at DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(map_api_key_summary).collect()
}

pub async fn find_inference_api_key_by_prefix(
    pool: &PgPool,
    prefix: &str,
) -> Result<Option<InferenceApiKeyCredential>> {
    let row = sqlx::query(
        "SELECT id, user_id, key_hash, status
         FROM inference_api_keys
         WHERE prefix = $1",
    )
    .bind(prefix)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(InferenceApiKeyCredential {
            id: row.try_get("id")?,
            user_id: row.try_get("user_id")?,
            key_hash: row.try_get("key_hash")?,
            status: row.try_get("status")?,
        })
    })
    .transpose()
}

pub async fn revoke_inference_api_key(pool: &PgPool, user_id: Uuid, key_id: Uuid) -> Result<bool> {
    let rows = sqlx::query(
        "UPDATE inference_api_keys
         SET status = 'revoked', revoked_at = now()
         WHERE id = $1 AND user_id = $2 AND status = 'active'",
    )
    .bind(key_id)
    .bind(user_id)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(rows > 0)
}

pub async fn touch_inference_api_key(pool: &PgPool, key_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE inference_api_keys
         SET last_used_at = now()
         WHERE id = $1 AND status = 'active'",
    )
    .bind(key_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn inference_account_summary(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<InferenceAccountSummary> {
    let row = sqlx::query(
        "SELECT coalesce(sum(remaining_micros), 0)::bigint AS remaining_micros,
                coalesce(sum(reserved_micros), 0)::bigint AS reserved_micros,
                count(*) AS active_grants,
                min(expires_at) AS next_expiry
         FROM inference_credit_grants
         WHERE user_id = $1 AND status = 'active' AND expires_at > now()",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(InferenceAccountSummary {
        remaining_micros: row.try_get("remaining_micros")?,
        reserved_micros: row.try_get("reserved_micros")?,
        active_grants: row.try_get("active_grants")?,
        next_expiry: row.try_get("next_expiry")?,
    })
}

pub async fn list_inference_usage(
    pool: &PgPool,
    user_id: Uuid,
    limit: i64,
) -> Result<Vec<InferenceUsageRow>> {
    let limit = limit.clamp(1, 100);
    let rows = sqlx::query(
        "SELECT id, model_slug, status, reserved_micros, charged_micros,
                provider_cost_micros, prompt_tokens, completion_tokens,
                provider_outcome, created_at, settled_at
         FROM inference_requests
         WHERE user_id = $1
         ORDER BY created_at DESC
         LIMIT $2",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(InferenceUsageRow {
                id: row.try_get("id")?,
                model_slug: row.try_get("model_slug")?,
                status: row.try_get("status")?,
                reserved_micros: row.try_get("reserved_micros")?,
                charged_micros: row.try_get("charged_micros")?,
                provider_cost_micros: row.try_get("provider_cost_micros")?,
                prompt_tokens: row.try_get("prompt_tokens")?,
                completion_tokens: row.try_get("completion_tokens")?,
                provider_outcome: row.try_get("provider_outcome")?,
                created_at: row.try_get("created_at")?,
                settled_at: row.try_get("settled_at")?,
            })
        })
        .collect()
}

pub async fn find_enabled_inference_model(
    pool: &PgPool,
    slug: &str,
) -> Result<Option<InferenceModelRow>> {
    let row = sqlx::query(
        "SELECT slug, upstream_model, display_name, input_micro_usd_per_mtok,
                cached_input_micro_usd_per_mtok, output_micro_usd_per_mtok,
                context_window, max_output_tokens, enabled, synced_at
         FROM inference_models
         WHERE slug = $1 AND enabled",
    )
    .bind(slug)
    .fetch_optional(pool)
    .await?;
    row.map(map_model_row).transpose()
}

pub async fn list_enabled_inference_models(pool: &PgPool) -> Result<Vec<InferenceModelRow>> {
    let rows = sqlx::query(
        "SELECT slug, upstream_model, display_name, input_micro_usd_per_mtok,
                cached_input_micro_usd_per_mtok, output_micro_usd_per_mtok,
                context_window, max_output_tokens, enabled, synced_at
         FROM inference_models
         WHERE enabled
         ORDER BY display_name, slug",
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(map_model_row).collect()
}

pub async fn reserve_inference_request(
    pool: &PgPool,
    request_id: Uuid,
    user_id: Uuid,
    api_key_id: Uuid,
    model_slug: &str,
    reserved_micros: i64,
) -> Result<bool> {
    if reserved_micros <= 0 {
        anyhow::bail!("inference reservation must be positive");
    }
    let mut tx = pool.begin().await?;
    let grants = sqlx::query(
        "SELECT id, remaining_micros
         FROM inference_credit_grants
         WHERE user_id = $1
           AND status = 'active'
           AND expires_at > now()
           AND remaining_micros > 0
         ORDER BY expires_at, id
         FOR UPDATE",
    )
    .bind(user_id)
    .fetch_all(tx.as_mut())
    .await?;
    let available: i64 = grants
        .iter()
        .map(|row| row.try_get::<i64, _>("remaining_micros").unwrap_or(0))
        .sum();
    if available < reserved_micros {
        tx.rollback().await?;
        return Ok(false);
    }

    sqlx::query(
        "INSERT INTO inference_requests
            (id, user_id, api_key_id, model_slug, status, reserved_micros)
         VALUES ($1, $2, $3, $4, 'reserved', $5)",
    )
    .bind(request_id)
    .bind(user_id)
    .bind(api_key_id)
    .bind(model_slug)
    .bind(reserved_micros)
    .execute(tx.as_mut())
    .await?;

    let mut remaining_to_reserve = reserved_micros;
    for grant in grants {
        if remaining_to_reserve <= 0 {
            break;
        }
        let grant_id: Uuid = grant.try_get("id")?;
        let available_in_grant: i64 = grant.try_get("remaining_micros")?;
        let take = available_in_grant.min(remaining_to_reserve);
        if take <= 0 {
            continue;
        }
        sqlx::query(
            "UPDATE inference_credit_grants
             SET remaining_micros = remaining_micros - $2,
                 reserved_micros = reserved_micros + $2,
                 updated_at = now()
             WHERE id = $1",
        )
        .bind(grant_id)
        .bind(take)
        .execute(tx.as_mut())
        .await?;
        sqlx::query(
            "INSERT INTO inference_credit_ledger
                (grant_id, user_id, kind, delta_micros, request_id)
             VALUES ($1, $2, 'reserve', $3, $4)",
        )
        .bind(grant_id)
        .bind(user_id)
        .bind(-take)
        .bind(request_id)
        .execute(tx.as_mut())
        .await?;
        remaining_to_reserve -= take;
    }
    if remaining_to_reserve != 0 {
        anyhow::bail!("inference reservation allocation did not converge");
    }
    tx.commit().await?;
    Ok(true)
}

pub async fn settle_inference_request(
    pool: &PgPool,
    request_id: Uuid,
    settlement: &InferenceSettlement,
) -> Result<Option<i64>> {
    let mut tx = pool.begin().await?;
    let request = sqlx::query(
        "SELECT status, user_id, reserved_micros
         FROM inference_requests
         WHERE id = $1
         FOR UPDATE",
    )
    .bind(request_id)
    .fetch_optional(tx.as_mut())
    .await?;
    let Some(request) = request else {
        tx.rollback().await?;
        return Ok(None);
    };
    let status: String = request.try_get("status")?;
    if status != "reserved" {
        tx.rollback().await?;
        return Ok(None);
    }
    let user_id: Uuid = request.try_get("user_id")?;
    let reserved_micros: i64 = request.try_get("reserved_micros")?;

    let reserve_rows = sqlx::query(
        "SELECT grant_id, delta_micros
         FROM inference_credit_ledger
         WHERE request_id = $1 AND kind = 'reserve'
         ORDER BY grant_id",
    )
    .bind(request_id)
    .fetch_all(tx.as_mut())
    .await?;

    let mut total_reserved = 0i64;
    for row in &reserve_rows {
        let delta: i64 = row.try_get("delta_micros")?;
        total_reserved += -delta;
    }
    if total_reserved != reserved_micros {
        anyhow::bail!("inference reservation ledger does not match request");
    }

    let requested_charge = settlement.charged_micros.clamp(0, reserved_micros);
    let mut charge_left = requested_charge;
    for row in reserve_rows {
        let grant_id: Uuid = row.try_get("grant_id")?;
        let reserved_delta: i64 = row.try_get("delta_micros")?;
        let grant_reserved = -reserved_delta;
        let charge_here = charge_left.min(grant_reserved);
        charge_left -= charge_here;
        let release_here = grant_reserved - charge_here;

        sqlx::query("SELECT id FROM inference_credit_grants WHERE id = $1 FOR UPDATE")
            .bind(grant_id)
            .execute(tx.as_mut())
            .await?;
        sqlx::query(
            "UPDATE inference_credit_grants
             SET reserved_micros = reserved_micros - $2,
                 remaining_micros = remaining_micros + $3,
                 status = CASE
                     WHEN remaining_micros + $3 = 0 AND reserved_micros - $2 = 0 THEN 'exhausted'
                     ELSE status
                 END,
                 updated_at = now()
             WHERE id = $1",
        )
        .bind(grant_id)
        .bind(grant_reserved)
        .bind(release_here)
        .execute(tx.as_mut())
        .await?;
        if settlement.status == "settled" {
            sqlx::query(
                "INSERT INTO inference_credit_ledger
                    (grant_id, user_id, kind, delta_micros, request_id, detail)
                 VALUES ($1, $2, 'settle', $3, $4, $5)",
            )
            .bind(grant_id)
            .bind(user_id)
            .bind(release_here)
            .bind(request_id)
            .bind(json!({
                "charged_micros": charge_here,
                "reserved_micros": grant_reserved,
            }))
            .execute(tx.as_mut())
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO inference_credit_ledger
                    (grant_id, user_id, kind, delta_micros, request_id, detail)
                 VALUES ($1, $2, 'release', $3, $4, $5)",
            )
            .bind(grant_id)
            .bind(user_id)
            .bind(release_here)
            .bind(request_id)
            .bind(json!({ "reserved_micros": grant_reserved }))
            .execute(tx.as_mut())
            .await?;
        }
    }
    if settlement.status == "settled" && charge_left != 0 {
        anyhow::bail!("inference settlement did not allocate the full charge");
    }

    let charged_micros = if settlement.status == "settled" {
        requested_charge
    } else {
        0
    };
    sqlx::query(
        "UPDATE inference_requests
         SET status = $2,
             charged_micros = $3,
             provider_cost_micros = $4,
             prompt_tokens = $5,
             cached_tokens = $6,
             completion_tokens = $7,
             provider_outcome = $8,
             upstream_id = $9,
             http_status = $10,
             latency_ms = $11,
             settled_at = now()
         WHERE id = $1",
    )
    .bind(request_id)
    .bind(settlement.status)
    .bind(charged_micros)
    .bind(settlement.provider_cost_micros)
    .bind(settlement.prompt_tokens)
    .bind(settlement.cached_tokens)
    .bind(settlement.completion_tokens)
    .bind(settlement.provider_outcome)
    .bind(settlement.upstream_id.as_deref())
    .bind(settlement.http_status)
    .bind(settlement.latency_ms)
    .execute(tx.as_mut())
    .await?;

    tx.commit().await?;
    Ok(Some(charged_micros))
}

fn map_api_key_summary(row: &sqlx::postgres::PgRow) -> Result<InferenceApiKeySummary> {
    Ok(InferenceApiKeySummary {
        id: row.try_get("id")?,
        label: row.try_get("label")?,
        prefix: row.try_get("prefix")?,
        status: row.try_get("status")?,
        created_at: row.try_get("created_at")?,
        last_used_at: row.try_get("last_used_at")?,
        revoked_at: row.try_get("revoked_at")?,
    })
}

fn map_model_row(row: sqlx::postgres::PgRow) -> Result<InferenceModelRow> {
    Ok(InferenceModelRow {
        slug: row.try_get("slug")?,
        upstream_model: row.try_get("upstream_model")?,
        display_name: row.try_get("display_name")?,
        input_micro_usd_per_mtok: row.try_get("input_micro_usd_per_mtok")?,
        cached_input_micro_usd_per_mtok: row.try_get("cached_input_micro_usd_per_mtok")?,
        output_micro_usd_per_mtok: row.try_get("output_micro_usd_per_mtok")?,
        context_window: row.try_get("context_window")?,
        max_output_tokens: row.try_get("max_output_tokens")?,
        enabled: row.try_get("enabled")?,
        synced_at: row.try_get("synced_at")?,
    })
}

pub async fn expire_inference_grants(pool: &PgPool) -> Result<u64> {
    let mut tx = pool.begin().await?;
    let grants = sqlx::query(
        "SELECT id, user_id, remaining_micros, expires_at
         FROM inference_credit_grants
         WHERE status = 'active' AND expires_at <= now() AND reserved_micros = 0
         FOR UPDATE SKIP LOCKED",
    )
    .fetch_all(tx.as_mut())
    .await?;
    let mut expired = 0u64;
    for grant in grants {
        let grant_id: Uuid = grant.try_get("id")?;
        let user_id: Uuid = grant.try_get("user_id")?;
        let remaining_micros: i64 = grant.try_get("remaining_micros")?;
        let expires_at: DateTime<Utc> = grant.try_get("expires_at")?;
        sqlx::query(
            "UPDATE inference_credit_grants
             SET status = 'expired', remaining_micros = 0, updated_at = now()
             WHERE id = $1",
        )
        .bind(grant_id)
        .execute(tx.as_mut())
        .await?;
        if remaining_micros > 0 {
            sqlx::query(
                "INSERT INTO inference_credit_ledger
                    (grant_id, user_id, kind, delta_micros, detail)
                 VALUES ($1, $2, 'expire', $3, $4)",
            )
            .bind(grant_id)
            .bind(user_id)
            .bind(-remaining_micros)
            .bind(json!({ "expired_micros": remaining_micros, "expires_at": expires_at }))
            .execute(tx.as_mut())
            .await?;
        }
        expired += 1;
    }
    tx.commit().await?;
    Ok(expired)
}

pub async fn refresh_inference_rates(pool: &PgPool, usd_ngn: Decimal) -> Result<u64> {
    if usd_ngn <= Decimal::ZERO {
        return Ok(0);
    }
    let retail = (usd_ngn * Decimal::new(140, 2)).round_dp(10);
    let rows = sqlx::query(
        "UPDATE provider_products
         SET wholesale_rate = $1,
             wholesale_fee = 0,
             retail_rate = $2,
             retail_fee = 0,
             synced_at = now()
         WHERE provider = 'inference' AND provider_product_id = 'credits'",
    )
    .bind(usd_ngn.round_dp(10))
    .bind(retail)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(rows)
}
