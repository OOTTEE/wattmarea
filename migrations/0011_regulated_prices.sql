-- Regulated prices before taxes, per country, from the day they apply. They used to be in src/bill.rs.
-- In the table, a new year doesn't need a new version. How to add one: docs/development.md.
CREATE TABLE regulated_prices (
    -- First part of the zone: "ES" for "ES-PCB".
    country        text NOT NULL,
    valid_from     date NOT NULL,
    -- Tolls and charges for contracted power, €/kW per year.
    peak_kw_year   numeric(12, 6) NOT NULL CHECK (peak_kw_year >= 0),
    valley_kw_year numeric(12, 6) NOT NULL CHECK (valley_kw_year >= 0),
    -- Fixed retail margin, €/kW per year on the peak power.
    margin_kw_year numeric(12, 6) NOT NULL CHECK (margin_kw_year >= 0),
    -- Funding of the social discount, €/day.
    social_day     numeric(12, 6) NOT NULL CHECK (social_day >= 0),
    -- Rental of the single-phase meter, €/day.
    meter_day      numeric(12, 6) NOT NULL CHECK (meter_day >= 0),
    -- Where the values were published.
    source         text NOT NULL,
    PRIMARY KEY (country, valid_from)
);

INSERT INTO regulated_prices VALUES
    ('ES', '2026-01-01', 27.704413, 0.725423, 3.113, 0.019121, 0.02663, 'BOE-A-2025-26348, Orden TED/1524/2025'),
    -- New social discount.
    ('ES', '2026-07-01', 27.704413, 0.725423, 3.113, 0.024688, 0.02663, 'Orden TED/634/2026');
