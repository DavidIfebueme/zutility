ALTER TABLE provider_products
    DROP CONSTRAINT IF EXISTS provider_products_fulfilment_kind_check;
ALTER TABLE provider_products
    ADD CONSTRAINT provider_products_fulfilment_kind_check
    CHECK (fulfilment_kind IN ('pin', 'payment', 'api_credit'));

ALTER TABLE orders DROP CONSTRAINT IF EXISTS orders_utility_type_check;
ALTER TABLE orders ADD CONSTRAINT orders_utility_type_check CHECK (
    utility_type IN (
        'airtime',
        'data',
        'dstv',
        'gotv',
        'startimes',
        'showmax',
        'electricity',
        'water',
        'gas',
        'school_fees',
        'waec',
        'jamb',
        'television',
        'internet',
        'landline',
        'voip',
        'ai_credit'
    )
);

ALTER TABLE provider_product_variations
    ADD COLUMN credit_micros BIGINT,
    ADD CONSTRAINT provider_product_variations_credit_micros_positive
        CHECK (credit_micros IS NULL OR credit_micros > 0);

CREATE TABLE inference_models (
    slug TEXT PRIMARY KEY,
    upstream_model TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    input_micro_usd_per_mtok BIGINT NOT NULL CHECK (input_micro_usd_per_mtok > 0),
    cached_input_micro_usd_per_mtok BIGINT CHECK (cached_input_micro_usd_per_mtok > 0),
    output_micro_usd_per_mtok BIGINT NOT NULL CHECK (output_micro_usd_per_mtok > 0),
    context_window INT NOT NULL CHECK (context_window > 0),
    max_output_tokens INT NOT NULL CHECK (max_output_tokens > 0),
    enabled BOOLEAN NOT NULL DEFAULT false,
    synced_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE inference_api_keys (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    label TEXT NOT NULL DEFAULT '',
    prefix TEXT NOT NULL UNIQUE,
    key_hash BYTEA NOT NULL UNIQUE,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'revoked')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ
);

CREATE INDEX idx_inference_api_keys_user
    ON inference_api_keys (user_id, status);
CREATE UNIQUE INDEX ux_inference_api_keys_one_active
    ON inference_api_keys (user_id) WHERE status = 'active';

CREATE TABLE inference_credit_grants (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id UUID NOT NULL UNIQUE REFERENCES orders(id) ON DELETE RESTRICT,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    granted_micros BIGINT NOT NULL CHECK (granted_micros > 0),
    remaining_micros BIGINT NOT NULL CHECK (remaining_micros >= 0),
    reserved_micros BIGINT NOT NULL DEFAULT 0 CHECK (reserved_micros >= 0),
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'exhausted', 'expired', 'reversed')),
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (remaining_micros + reserved_micros <= granted_micros)
);

CREATE INDEX idx_inference_credit_grants_user_active
    ON inference_credit_grants (user_id, expires_at)
    WHERE status = 'active';

CREATE TABLE inference_requests (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    api_key_id UUID NOT NULL REFERENCES inference_api_keys(id) ON DELETE RESTRICT,
    model_slug TEXT NOT NULL REFERENCES inference_models(slug) ON DELETE RESTRICT,
    status TEXT NOT NULL CHECK (status IN ('reserved', 'settled', 'failed')),
    reserved_micros BIGINT NOT NULL CHECK (reserved_micros >= 0),
    charged_micros BIGINT CHECK (charged_micros >= 0),
    provider_cost_micros BIGINT CHECK (provider_cost_micros >= 0),
    prompt_tokens INT CHECK (prompt_tokens >= 0),
    cached_tokens INT CHECK (cached_tokens >= 0),
    completion_tokens INT CHECK (completion_tokens >= 0),
    provider_outcome TEXT,
    upstream_id TEXT,
    http_status INT,
    latency_ms INT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    settled_at TIMESTAMPTZ
);

CREATE INDEX idx_inference_requests_user_created
    ON inference_requests (user_id, created_at DESC);

CREATE TABLE inference_credit_ledger (
    id BIGSERIAL PRIMARY KEY,
    grant_id UUID NOT NULL REFERENCES inference_credit_grants(id) ON DELETE RESTRICT,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
    kind TEXT NOT NULL CHECK (kind IN ('grant', 'reserve', 'settle', 'release', 'expire', 'reverse')),
    delta_micros BIGINT NOT NULL,
    request_id UUID REFERENCES inference_requests(id) ON DELETE SET NULL,
    detail JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_inference_credit_ledger_user_created
    ON inference_credit_ledger (user_id, created_at DESC);
CREATE INDEX idx_inference_credit_ledger_request
    ON inference_credit_ledger (request_id, grant_id);

INSERT INTO provider_products (
    id, provider, failover_provider, provider_product_id, country_iso2, utility_type,
    utility_category, slug, name, descriptor, icon_key, service_ref_label,
    service_ref_placeholder, amount_kind, destination_currency, fulfilment_kind,
    wholesale_rate, wholesale_fee, retail_rate, retail_fee, required_fields,
    field_labels, operator_name, requires_service_ref, enabled, synced_at
) VALUES (
    'd4d25310-9734-56bc-9f33-d166ce20bc0e',
    'inference',
    NULL,
    'credits',
    'GX',
    'ai_credit',
    'ai',
    'ai-credits',
    'AI inference credits',
    'Prepaid API usage for open and frontier models',
    'ai',
    '',
    '',
    'variation',
    'USD',
    'api_credit',
    1400,
    0,
    1960,
    0,
    '{}',
    '{}',
    'Inference',
    false,
    false,
    now()
);

INSERT INTO provider_product_variations (
    id, product_id, provider_product_id, variation_code, name, amount, credit_micros, enabled
) VALUES
    ('04d87548-1e74-56b9-9883-90c21a2bf777', 'd4d25310-9734-56bc-9f33-d166ce20bc0e', 'usd-5', 'usd-5', '$5 usage credit', 5, 5000000, true),
    ('0e151d83-a9e4-5902-b7c3-be817f767e98', 'd4d25310-9734-56bc-9f33-d166ce20bc0e', 'usd-10', 'usd-10', '$10 usage credit', 10, 10000000, true),
    ('f1eb7d47-4bf6-525e-9b61-df1618b48eca', 'd4d25310-9734-56bc-9f33-d166ce20bc0e', 'usd-25', 'usd-25', '$25 usage credit', 25, 25000000, true);
