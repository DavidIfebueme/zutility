UPDATE orders
SET failure_message = 'we could not complete this order'
WHERE failure_message IS NOT NULL
  AND failure_message <> 'we could not complete this order';
