ALTER TABLE orders
    ADD COLUMN IF NOT EXISTS failure_detail TEXT;

CREATE TABLE IF NOT EXISTS order_remedies (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    kind TEXT NOT NULL DEFAULT 'remedy',
    reason_code TEXT NOT NULL,
    status TEXT NOT NULL,
    attempts INT NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ,
    lease_until TIMESTAMPTZ,
    accepted_deadline TIMESTAMPTZ,
    amount_zec NUMERIC(20, 8),
    refund_address_secret BYTEA,
    refund_txid TEXT,
    refund_source TEXT,
    refund_queued_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_order_remedies_order
    ON order_remedies (order_id);

CREATE INDEX IF NOT EXISTS idx_order_remedies_pending
    ON order_remedies (next_attempt_at)
    WHERE status = 'pending_retry';

CREATE INDEX IF NOT EXISTS idx_order_remedies_accepted
    ON order_remedies (next_attempt_at)
    WHERE status = 'accepted_pending';

CREATE INDEX IF NOT EXISTS idx_order_remedies_lease
    ON order_remedies (lease_until)
    WHERE status = 'dispatching';

CREATE TABLE IF NOT EXISTS dispatch_attempts (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    remedy_id UUID REFERENCES order_remedies(id) ON DELETE CASCADE,
    attempt_no INT NOT NULL,
    request_id TEXT NOT NULL,
    status TEXT NOT NULL,
    requested_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    call_deadline TIMESTAMPTZ NOT NULL,
    resolved_at TIMESTAMPTZ,
    provider_reference TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_dispatch_attempts_request
    ON dispatch_attempts (request_id);

CREATE INDEX IF NOT EXISTS idx_dispatch_attempts_order
    ON dispatch_attempts (order_id);
