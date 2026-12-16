UPDATE order_emails
SET status = 'failed',
    last_error = 'completed-only notification policy',
    lease_until = NULL,
    updated_at = now()
WHERE email_type <> 'completed'
  AND status IN ('pending', 'sending');
