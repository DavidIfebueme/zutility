ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS service_ref_secret BYTEA,
    ADD COLUMN IF NOT EXISTS service_ref_hmac BYTEA,
    ADD COLUMN IF NOT EXISTS delivery_token_secret BYTEA,
    ADD COLUMN IF NOT EXISTS masked_customer_name_secret BYTEA,
    ADD COLUMN IF NOT EXISTS inputs_secret BYTEA,
    ADD COLUMN IF NOT EXISTS secrets_shredded_at TIMESTAMPTZ;

DROP INDEX IF EXISTS ux_orders_active_school_fee_rrr;

CREATE UNIQUE INDEX IF NOT EXISTS ux_orders_active_school_fee_hmac
    ON orders (service_ref_hmac)
    WHERE utility_type = 'school_fees'
      AND status NOT IN ('completed', 'failed', 'expired', 'cancelled');

ALTER TABLE orders DROP CONSTRAINT IF EXISTS orders_reference_present;

ALTER TABLE orders
    ADD CONSTRAINT orders_reference_present CHECK (
        service_ref IS NOT NULL
        OR sealed_blob IS NOT NULL
        OR service_ref_secret IS NOT NULL
        OR secrets_shredded_at IS NOT NULL
    );
