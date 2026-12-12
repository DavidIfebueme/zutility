DROP INDEX IF EXISTS ux_order_remedies_order;

UPDATE order_remedies SET kind = 'delivery' WHERE kind = 'remedy';

ALTER TABLE order_remedies ALTER COLUMN kind SET DEFAULT 'delivery';

ALTER TABLE order_remedies
    ADD COLUMN IF NOT EXISTS detail JSONB NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE order_remedies
    ADD CONSTRAINT order_remedies_kind_check
    CHECK (kind IN ('delivery', 'payment_after_close', 'overpayment'));

CREATE UNIQUE INDEX IF NOT EXISTS ux_order_remedies_order_kind
    ON order_remedies (order_id, kind);

CREATE TABLE IF NOT EXISTS wallet_scan_checkpoints (
    name TEXT PRIMARY KEY,
    scanned_through TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS ops_alerts (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    dedupe_key TEXT NOT NULL UNIQUE,
    order_id UUID REFERENCES orders(id) ON DELETE CASCADE,
    remedy_kind TEXT NOT NULL,
    reason_code TEXT NOT NULL,
    subject TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'sending', 'sent', 'failed')),
    attempts INT NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    lease_until TIMESTAMPTZ,
    sent_at TIMESTAMPTZ,
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_ops_alerts_pending
    ON ops_alerts (next_attempt_at)
    WHERE status = 'pending';

CREATE INDEX IF NOT EXISTS idx_ops_alerts_lease
    ON ops_alerts (lease_until)
    WHERE status = 'sending';
