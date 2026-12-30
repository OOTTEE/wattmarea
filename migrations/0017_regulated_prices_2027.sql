-- Tolls: CNMC resolution of 23 December 2026. Charges: Orden TED/1395/2026. Peak 23.054645 + 4.194775 and
-- valley 0.431288 + 0.269775. The social discount levy for 2027 isn't published yet: the last one still
-- applies, and the new one will be another row. The retail margin and the meter don't change.
INSERT INTO regulated_prices
    (country, valid_from, peak_kw_year, valley_kw_year, margin_kw_year, social_day, meter_day, source)
VALUES ('ES', '2027-01-01', 27.249420, 0.701063, 3.113, 0.024688, 0.02663,
        'BOE-A-2026-27471, BOE-A-2026-27419 (Orden TED/1395/2026)')
ON CONFLICT (country, valid_from) DO UPDATE SET
    peak_kw_year = excluded.peak_kw_year, valley_kw_year = excluded.valley_kw_year,
    margin_kw_year = excluded.margin_kw_year, social_day = excluded.social_day,
    meter_day = excluded.meter_day, source = excluded.source;
