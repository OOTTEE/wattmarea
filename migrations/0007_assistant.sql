-- Aparatos de la casa que el asistente puede reconocer. Vacío: todos los que conoce.
ALTER TABLE users
    ADD COLUMN assistant_appliances text[] NOT NULL DEFAULT '{}',
    -- A quién se pregunta por Telegram. Vacío: a nadie.
    ADD COLUMN assistant_channel uuid REFERENCES notification_channels ON DELETE SET NULL,
    -- /perfilar: el siguiente ciclo es de este aparato.
    ADD COLUMN profile_kind text,
    ADD COLUMN profile_at timestamptz;

-- Usos de aparatos encontrados en las lecturas rápidas. Se conservan aunque estas se borren.
CREATE TABLE activations (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- Pinza de un grupo de aparatos. Vacío: la casa sin lo que ya miden otras pinzas.
    device_id  uuid REFERENCES devices ON DELETE CASCADE,
    started_at timestamptz NOT NULL,
    ended_at   timestamptz NOT NULL,
    -- Sigue encendido, o hace tan poco que puede volver a calentar.
    running    boolean NOT NULL,
    -- Faltan lecturas dentro.
    cut        boolean NOT NULL,
    wh         double precision NOT NULL,
    -- [{from, to, watts}]
    heats      jsonb NOT NULL,
    -- Rasgos con los que se compara.
    features   double precision[] NOT NULL,
    -- [[aparato, probabilidad]], de mayor a menor. No cambia una vez hay respuesta: así se mide el acierto.
    guesses    jsonb NOT NULL,
    -- Lo que ha dicho una persona.
    label      text,
    UNIQUE NULLS NOT DISTINCT (user_id, device_id, started_at)
);

-- Una pregunta por uso.
CREATE TABLE assistant_questions (
    activation_id uuid PRIMARY KEY REFERENCES activations ON DELETE CASCADE,
    channel_id    uuid NOT NULL REFERENCES notification_channels ON DELETE CASCADE,
    asked_at      timestamptz NOT NULL,
    answered_at   timestamptz
);
CREATE INDEX ON assistant_questions (channel_id, asked_at);
