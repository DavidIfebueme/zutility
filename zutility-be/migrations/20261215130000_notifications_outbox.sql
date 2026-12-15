DELETE FROM notifications n
USING notifications older
WHERE n.order_id IS NOT NULL
  AND n.order_id = older.order_id
  AND n.type = older.type
  AND (n.created_at, n.id) > (older.created_at, older.id);

CREATE UNIQUE INDEX IF NOT EXISTS ux_notifications_order_type
    ON notifications (order_id, type);

CREATE TABLE IF NOT EXISTS order_emails (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    email_type TEXT NOT NULL,
    to_email TEXT NOT NULL,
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
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (order_id, email_type)
);

CREATE INDEX IF NOT EXISTS idx_order_emails_pending
    ON order_emails (next_attempt_at)
    WHERE status = 'pending';

CREATE INDEX IF NOT EXISTS idx_order_emails_lease
    ON order_emails (lease_until)
    WHERE status = 'sending';
