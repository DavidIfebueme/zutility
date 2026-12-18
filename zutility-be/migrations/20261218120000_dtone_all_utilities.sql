INSERT INTO currencies (code, exponent, symbol, locale, name) VALUES
    ('CAD', 2, '$', 'en-CA', 'Canadian dollar'),
    ('CLP', 0, '$', 'es-CL', 'Chilean peso'),
    ('EUR', 2, '€', 'en-IE', 'Euro'),
    ('IDR', 2, 'Rp', 'id-ID', 'Indonesian rupiah'),
    ('INR', 2, '₹', 'en-IN', 'Indian rupee'),
    ('MXN', 2, '$', 'es-MX', 'Mexican peso'),
    ('MYR', 2, 'RM', 'ms-MY', 'Malaysian ringgit'),
    ('PHP', 2, '₱', 'en-PH', 'Philippine peso')
ON CONFLICT (code) DO NOTHING;

INSERT INTO countries (iso2, iso3, name, currency, dial_code, timezone, enabled) VALUES
    ('CA', 'CAN', 'Canada', 'CAD', '+1', 'America/Toronto', true),
    ('CL', 'CHL', 'Chile', 'CLP', '+56', 'America/Santiago', true),
    ('EG', 'EGY', 'Egypt', 'USD', '+20', 'Africa/Cairo', true),
    ('FR', 'FRA', 'France', 'EUR', '+33', 'Europe/Paris', true),
    ('GE', 'GEO', 'Georgia', 'USD', '+995', 'Asia/Tbilisi', true),
    ('IN', 'IND', 'India', 'INR', '+91', 'Asia/Kolkata', true),
    ('ID', 'IDN', 'Indonesia', 'IDR', '+62', 'Asia/Jakarta', true),
    ('IT', 'ITA', 'Italy', 'EUR', '+39', 'Europe/Rome', true),
    ('JP', 'JPN', 'Japan', 'USD', '+81', 'Asia/Tokyo', true),
    ('MY', 'MYS', 'Malaysia', 'MYR', '+60', 'Asia/Kuala_Lumpur', true),
    ('MX', 'MEX', 'Mexico', 'MXN', '+52', 'America/Mexico_City', true),
    ('MM', 'MMR', 'Myanmar', 'USD', '+95', 'Asia/Yangon', true),
    ('NL', 'NLD', 'Netherlands', 'EUR', '+31', 'Europe/Amsterdam', true),
    ('PH', 'PHL', 'Philippines', 'PHP', '+63', 'Asia/Manila', true),
    ('LK', 'LKA', 'Sri Lanka', 'USD', '+94', 'Asia/Colombo', true),
    ('TH', 'THA', 'Thailand', 'USD', '+66', 'Asia/Bangkok', true),
    ('US', 'USA', 'United States', 'USD', '+1', 'America/New_York', true),
    ('VN', 'VNM', 'Vietnam', 'USD', '+84', 'Asia/Ho_Chi_Minh', true),
    ('GX', 'GXX', 'Global', 'EUR', '', 'UTC', true)
ON CONFLICT (iso2) DO NOTHING;

UPDATE countries
SET enabled = true
WHERE iso2 IN (
    'BJ',
    'BF',
    'CI',
    'GM',
    'ML',
    'MW',
    'SN',
    'TG',
    'ZA',
    'ZM',
    'ZW',
    'CA',
    'CL',
    'EG',
    'FR',
    'GE',
    'IN',
    'ID',
    'IT',
    'JP',
    'MY',
    'MX',
    'MM',
    'NL',
    'PH',
    'LK',
    'TH',
    'US',
    'VN',
    'GX'
);

ALTER TABLE orders DROP CONSTRAINT IF EXISTS orders_utility_type_check;
ALTER TABLE orders ADD CONSTRAINT orders_utility_type_check CHECK (
    utility_type IN (
        'airtime',
        'data',
        'dstv',
        'gotv',
        'startimes',
        'showmax',
        'electricity',
        'water',
        'gas',
        'school_fees',
        'waec',
        'jamb',
        'television',
        'internet',
        'landline',
        'voip'
    )
);

ALTER TABLE provider_products
    ADD COLUMN IF NOT EXISTS requires_service_ref BOOLEAN NOT NULL DEFAULT true;
