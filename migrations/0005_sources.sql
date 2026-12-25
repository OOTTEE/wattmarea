-- Varios medidores por cuenta. 'main' suma al total de la casa; 'sub' mide un aparato
-- que ya está dentro de ese total, así que nunca se suma.
ALTER TABLE devices
    ADD COLUMN name text NOT NULL DEFAULT '',
    ADD COLUMN role text NOT NULL DEFAULT 'main' CHECK (role IN ('main', 'sub')),
    ADD COLUMN created_at timestamptz NOT NULL DEFAULT '-infinity',
    ADD COLUMN last_poll_at timestamptz,
    ADD COLUMN last_poll_error text;

UPDATE devices SET name = 'General';
UPDATE devices d SET last_poll_at = a.last_poll_at, last_poll_error = a.last_poll_error
FROM shelly_accounts a WHERE a.user_id = d.user_id AND d.retired_at IS NULL;

DROP INDEX devices_active_key;
CREATE UNIQUE INDEX devices_active_key ON devices (user_id, lower(shelly_id), channel) WHERE retired_at IS NULL;

ALTER TABLE shelly_accounts
    DROP COLUMN last_poll_at,
    DROP COLUMN last_poll_error,
    -- Espera creciente de las lecturas rápidas cuando Shelly falla o limita.
    ADD COLUMN fine_failures integer NOT NULL DEFAULT 0,
    ADD COLUMN fine_retry_at timestamptz;

ALTER TABLE users ADD COLUMN assistant_enabled boolean NOT NULL DEFAULT false;

-- Lecturas rápidas para reconocer aparatos. Se borran a los 14 días.
CREATE TABLE power_fine (
    device_id   uuid NOT NULL REFERENCES devices ON DELETE CASCADE,
    taken_at    timestamptz NOT NULL,
    power_w     real NOT NULL,
    apparent_va real,
    voltage     real,
    PRIMARY KEY (device_id, taken_at)
);
CREATE INDEX ON power_fine USING brin (taken_at);

-- Consumo por hora de cada medidor 'sub'.
CREATE TABLE device_hourly (
    device_id uuid NOT NULL REFERENCES devices ON DELETE CASCADE,
    hour      timestamptz NOT NULL,
    wh        double precision NOT NULL,
    PRIMARY KEY (device_id, hour)
);
