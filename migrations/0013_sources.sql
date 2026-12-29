-- Where each meter's readings come from. A meter keeps its source, and its readings, once removed.
CREATE TABLE sources (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id      uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    kind         text NOT NULL CHECK (kind IN ('shelly_cloud')),
    server       text,
    -- Tied to the account and to the field name "auth_key". Deleted with the last active meter.
    auth_key_enc bytea,
    -- Growing wait of the fast readings when the source fails or rate-limits.
    failures     integer NOT NULL DEFAULT 0,
    retry_at     timestamptz,
    CHECK ((server IS NULL) = (auth_key_enc IS NULL)),
    UNIQUE (user_id, kind),
    UNIQUE (id, user_id)
);

-- A server without a key, or the other way round, was already of no use.
INSERT INTO sources (user_id, kind, server, auth_key_enc, failures, retry_at)
SELECT u.id, 'shelly_cloud', CASE WHEN a.auth_key_enc IS NOT NULL THEN a.server END,
       CASE WHEN a.server IS NOT NULL THEN a.auth_key_enc END,
       coalesce(a.fine_failures, 0), a.fine_retry_at
FROM users u LEFT JOIN shelly_accounts a ON a.user_id = u.id
WHERE a.auth_key_enc IS NOT NULL OR EXISTS (SELECT 1 FROM devices d WHERE d.user_id = u.id);

ALTER TABLE devices RENAME COLUMN shelly_id TO external_id;
ALTER TABLE devices ADD COLUMN source_id uuid;
UPDATE devices d SET source_id = s.id FROM sources s WHERE s.user_id = d.user_id;
-- With the account in the key, a meter can't use another account's source. Checked at the end, so that
-- deleting an account can remove both in any order.
ALTER TABLE devices
    ALTER COLUMN source_id SET NOT NULL,
    ADD FOREIGN KEY (source_id, user_id) REFERENCES sources (id, user_id) DEFERRABLE INITIALLY DEFERRED;
CREATE INDEX ON devices (source_id);

-- Only sending the price stays here.
ALTER TABLE shelly_accounts
    DROP COLUMN server,
    DROP COLUMN auth_key_enc,
    DROP COLUMN fine_failures,
    DROP COLUMN fine_retry_at;
