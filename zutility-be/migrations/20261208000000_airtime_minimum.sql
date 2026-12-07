UPDATE provider_products
SET amount_min = 100
WHERE utility_type = 'airtime'
  AND (amount_min IS NULL OR amount_min < 100);
