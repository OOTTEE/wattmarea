-- A gateway reads the meters at home and sends their readings: the server never asks it. It has a token
-- instead of an address and a key, and only its hash is stored. Without it, it is revoked.
ALTER TABLE sources DROP CONSTRAINT sources_kind_check;
ALTER TABLE sources
    ADD CONSTRAINT sources_kind_check CHECK (kind IN ('shelly_cloud', 'shelly_local', 'gateway')),
    ADD COLUMN name text,
    ADD COLUMN token_hash bytea UNIQUE,
    ADD COLUMN last_seen_at timestamptz,
    ADD CONSTRAINT sources_gateway_check CHECK (
        CASE kind WHEN 'gateway' THEN name IS NOT NULL AND server IS NULL
                  ELSE name IS NULL AND token_hash IS NULL END);

-- What a gateway sends that isn't one of its meters: the last reading, to choose what to add.
CREATE TABLE gateway_seen (
    source_id   uuid NOT NULL REFERENCES sources ON DELETE CASCADE,
    external_id text NOT NULL,
    channel     smallint NOT NULL,
    taken_at    timestamptz NOT NULL,
    power_w     double precision NOT NULL,
    total_wh    double precision NOT NULL,
    PRIMARY KEY (source_id, external_id, channel)
);
