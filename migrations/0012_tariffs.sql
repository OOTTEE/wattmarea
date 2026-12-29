-- What each account pays for energy, before taxes. Each change applies from its moment, the start of
-- a local day, and leaves the earlier ones alone. Without a row, the account is on the PVPC.
CREATE TABLE tariffs (
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    starts_at  timestamptz NOT NULL,
    kind       text NOT NULL CHECK (kind IN ('pvpc', 'fixed', 'periods')),
    -- €/kWh. Only the ones its kind uses.
    price_kwh  numeric(12, 6) CHECK (price_kwh >= 0),
    peak_kwh   numeric(12, 6) CHECK (peak_kwh >= 0),
    flat_kwh   numeric(12, 6) CHECK (flat_kwh >= 0),
    valley_kwh numeric(12, 6) CHECK (valley_kwh >= 0),
    PRIMARY KEY (user_id, starts_at),
    CHECK ((kind = 'fixed') = (price_kwh IS NOT NULL)),
    CHECK (num_nonnulls(peak_kwh, flat_kwh, valley_kwh) = CASE WHEN kind = 'periods' THEN 3 ELSE 0 END)
);

-- The only place where an hour's price is worked out: €/MWh before taxes, and the tolls inside it.
-- `price` is null if it isn't known. The tariff is a parameter so that others can be compared.
-- The period comes from the toll, as in `toll_period` (src/bill.rs).
CREATE FUNCTION tariff_hour_price(t tariffs, p_zone text, p_hour timestamptz)
RETURNS TABLE (kind text, price numeric, toll numeric) LANGUAGE sql STABLE AS $$
    SELECT coalesce((t).kind, 'pvpc'),
           CASE coalesce((t).kind, 'pvpc')
               WHEN 'pvpc' THEN m.price
               WHEN 'fixed' THEN (t).price_kwh * 1000
               WHEN 'periods' THEN 1000 * CASE WHEN m.toll >= 60 THEN (t).peak_kwh
                                               WHEN m.toll >= 12 THEN (t).flat_kwh
                                               WHEN m.toll IS NOT NULL THEN (t).valley_kwh END
           END,
           m.toll
    FROM (SELECT avg(p.price_mwh) AS price, avg(p.toll_mwh) AS toll FROM prices p
          WHERE p.zone = p_zone AND p.starts_at >= p_hour AND p.starts_at < p_hour + interval '1 hour') m
$$;

-- The same, with the tariff the account had at that hour. Always one row.
CREATE FUNCTION hour_price(p_user uuid, p_zone text, p_hour timestamptz)
RETURNS TABLE (kind text, price numeric, toll numeric) LANGUAGE sql STABLE AS $$
    SELECT h.kind, h.price, h.toll
    FROM (SELECT 1) one
    LEFT JOIN LATERAL (SELECT x AS tariff FROM tariffs x
                       WHERE x.user_id = p_user AND x.starts_at <= p_hour
                       ORDER BY x.starts_at DESC LIMIT 1) a ON true
    CROSS JOIN LATERAL tariff_hour_price(a.tariff, p_zone, p_hour) h
$$;
