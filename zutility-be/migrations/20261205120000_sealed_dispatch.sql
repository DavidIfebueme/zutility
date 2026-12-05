CREATE TABLE IF NOT EXISTS dispatch_keys (
    kid TEXT PRIMARY KEY,
    seal_public_key BYTEA NOT NULL CHECK (octet_length(seal_public_key) = 32),
    attest_public_key BYTEA NOT NULL CHECK (octet_length(attest_public_key) = 32),
    not_before TIMESTAMPTZ NOT NULL,
    not_after TIMESTAMPTZ NOT NULL,
    retired_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT dispatch_keys_validity CHECK (not_after > not_before)
);

CREATE TABLE IF NOT EXISTS order_intents (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    nonce BYTEA NOT NULL CHECK (octet_length(nonce) = 16),
    kid TEXT NOT NULL,
    product_id UUID NOT NULL REFERENCES provider_products(id),
    utility_type TEXT NOT NULL,
    utility_slug TEXT NOT NULL,
    country_iso2 TEXT NOT NULL,
    variation_code TEXT,
    meter_type TEXT,
    amount_minor BIGINT NOT NULL CHECK (amount_minor > 0),
    currency TEXT NOT NULL,
    amount_ngn BIGINT NOT NULL CHECK (amount_ngn > 0),
    cost_amount NUMERIC(18, 4) NOT NULL,
    zec_amount NUMERIC(18, 8) NOT NULL CHECK (zec_amount > 0),
    zec_rate_id UUID NOT NULL REFERENCES rate_snapshots(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    consumed_at TIMESTAMPTZ,
    CONSTRAINT order_intents_expiry_after_create CHECK (expires_at > created_at)
);

CREATE INDEX IF NOT EXISTS idx_order_intents_user_created
    ON order_intents (user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_order_intents_expiry
    ON order_intents (expires_at)
    WHERE consumed_at IS NULL;

ALTER TABLE provider_products
    ADD COLUMN IF NOT EXISTS sealed_dispatch BOOLEAN NOT NULL DEFAULT false;

ALTER TABLE orders
    ALTER COLUMN service_ref DROP NOT NULL;

ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS intent_id UUID REFERENCES order_intents(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS masked_service_ref TEXT,
    ADD COLUMN IF NOT EXISTS masked_customer_name TEXT,
    ADD COLUMN IF NOT EXISTS sealed_blob BYTEA,
    ADD COLUMN IF NOT EXISTS sealed_kid TEXT,
    ADD COLUMN IF NOT EXISTS sealed_aad BYTEA,
    ADD COLUMN IF NOT EXISTS held_since TIMESTAMPTZ;

ALTER TABLE orders
    ADD CONSTRAINT orders_reference_present CHECK (
        service_ref IS NOT NULL OR sealed_blob IS NOT NULL
    );
