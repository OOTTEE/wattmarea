CREATE TABLE users (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    email               text NOT NULL UNIQUE,
    password_hash       text NOT NULL,
    zone                text NOT NULL DEFAULT 'ES-PCB',
    electricity_tax_pct numeric(12, 8) NOT NULL DEFAULT 5.11269632,
    vat_pct             numeric(6, 3) NOT NULL DEFAULT 21,
    created_at          timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE sessions (
    token_hash bytea PRIMARY KEY,
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);

-- La cuenta se crea al verificar: hasta entonces solo existe este token.
CREATE TABLE email_tokens (
    token_hash    bytea PRIMARY KEY,
    kind          text NOT NULL CHECK (kind IN ('verify', 'reset')),
    email         text NOT NULL,
    password_hash text,
    expires_at    timestamptz NOT NULL
);

CREATE TABLE prices (
    zone          text NOT NULL,
    starts_at     timestamptz NOT NULL,
    duration_secs integer NOT NULL CHECK (duration_secs > 0),
    price_mwh     numeric(14, 5) NOT NULL,
    currency      text NOT NULL,
    source        text NOT NULL,
    PRIMARY KEY (zone, starts_at)
);

CREATE TABLE shelly_accounts (
    user_id                uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    tariff_url_enc         bytea,
    server                 text,
    auth_key_enc           bytea,
    -- Persistido: Shelly admite como máximo una actualización por minuto.
    last_tariff_attempt_at timestamptz,
    last_tariff_slot       timestamptz,
    last_tariff_price      numeric(12, 5),
    last_tariff_error      text,
    last_poll_at           timestamptz,
    last_poll_error        text
);

-- Un contador de red por usuario.
CREATE TABLE devices (
    id        uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id   uuid NOT NULL UNIQUE REFERENCES users ON DELETE CASCADE,
    shelly_id text NOT NULL,
    channel   smallint NOT NULL
);

CREATE TABLE energy_samples (
    device_id uuid NOT NULL REFERENCES devices ON DELETE CASCADE,
    taken_at  timestamptz NOT NULL,
    total_wh  double precision NOT NULL,
    power_w   double precision NOT NULL,
    PRIMARY KEY (device_id, taken_at)
);

-- El coste se calcula al consultar, así un precio que llega tarde no se pierde.
-- Zona e impuestos se guardan para que cambiarlos no altere el pasado.
CREATE TABLE energy_hourly (
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    hour       timestamptz NOT NULL,
    wh         double precision NOT NULL,
    zone       text NOT NULL,
    tax_factor numeric(12, 8) NOT NULL,
    estimated  boolean NOT NULL,
    PRIMARY KEY (user_id, hour)
);

CREATE TABLE notification_channels (
    id      uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    kind    text NOT NULL CHECK (kind IN ('email', 'telegram')),
    address text NOT NULL,
    enabled boolean NOT NULL DEFAULT true,
    UNIQUE (user_id, kind)
);

CREATE TABLE telegram_link_codes (
    code_hash  bytea PRIMARY KEY,
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);

CREATE TABLE notification_outbox (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    channel_id      uuid NOT NULL REFERENCES notification_channels ON DELETE CASCADE,
    kind            text NOT NULL,
    ref_date        date NOT NULL,
    subject         text NOT NULL,
    body            text NOT NULL,
    status          text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'sent', 'failed')),
    attempts        integer NOT NULL DEFAULT 0,
    next_attempt_at timestamptz NOT NULL DEFAULT '-infinity',
    last_error      text,
    UNIQUE (channel_id, kind, ref_date)
);
CREATE INDEX ON notification_outbox (next_attempt_at) WHERE status = 'pending';
