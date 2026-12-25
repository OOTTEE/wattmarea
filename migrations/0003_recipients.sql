-- Varios destinatarios por cuenta, cada uno con los avisos que elija.
ALTER TABLE notification_channels
    ADD COLUMN name text NOT NULL DEFAULT '',
    ADD COLUMN receives_prices boolean NOT NULL DEFAULT true,
    ADD COLUMN receives_spending boolean NOT NULL DEFAULT false,
    -- Vacío hasta que la persona confirma: antes no se le envía ningún aviso.
    ADD COLUMN verified_at timestamptz,
    ALTER COLUMN address DROP NOT NULL;

UPDATE notification_channels c
SET name = CASE c.kind WHEN 'email' THEN 'Mi mail' ELSE 'Mi Telegram' END,
    receives_prices = c.enabled,
    receives_spending = c.enabled AND u.daily_summary,
    verified_at = now()
FROM users u WHERE u.id = c.user_id;

ALTER TABLE notification_channels
    DROP COLUMN enabled,
    DROP CONSTRAINT notification_channels_user_id_kind_key,
    ADD CONSTRAINT notification_channels_address_key UNIQUE (user_id, kind, address),
    ADD CONSTRAINT notification_channels_verified_check CHECK (verified_at IS NULL OR address IS NOT NULL);
-- Un chat pertenece a una sola cuenta.
CREATE UNIQUE INDEX notification_channels_chat_key ON notification_channels (address) WHERE kind = 'telegram';

ALTER TABLE users DROP COLUMN daily_summary;
DROP TABLE telegram_link_codes;

CREATE TABLE recipient_invites (
    token_hash bytea PRIMARY KEY,
    channel_id uuid NOT NULL REFERENCES notification_channels ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);
CREATE INDEX ON recipient_invites (channel_id);
