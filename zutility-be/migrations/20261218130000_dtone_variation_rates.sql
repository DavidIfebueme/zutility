ALTER TABLE provider_product_variations
    ADD COLUMN wholesale_rate NUMERIC(20, 10),
    ADD COLUMN wholesale_fee NUMERIC(18, 4),
    ADD COLUMN retail_rate NUMERIC(20, 10),
    ADD COLUMN retail_fee NUMERIC(18, 4),
    ADD CONSTRAINT provider_product_variations_retail_rate_positive
        CHECK (retail_rate IS NULL OR retail_rate > 0);

UPDATE countries
SET currency = 'EGP'
WHERE iso2 = 'EG';
