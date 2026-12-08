ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS customer_name_secret BYTEA;

ALTER TABLE gift_invites
    ADD COLUMN IF NOT EXISTS fallback_service_ref_secret BYTEA,
    ADD COLUMN IF NOT EXISTS claimed_service_ref_secret BYTEA,
    ADD COLUMN IF NOT EXISTS claimed_customer_name_secret BYTEA;
