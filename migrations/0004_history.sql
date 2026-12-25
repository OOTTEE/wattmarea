-- Un medidor desconectado se retira, no se borra: sus lecturas son parte del histórico.
ALTER TABLE devices
    ADD COLUMN retired_at timestamptz,
    DROP CONSTRAINT devices_user_id_key;
CREATE UNIQUE INDEX devices_active_key ON devices (user_id) WHERE retired_at IS NULL;
CREATE INDEX ON devices (user_id);

-- Total de cada día cerrado. El coste queda fijado y no depende de la tabla de precios.
CREATE TABLE energy_daily (
    user_id   uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    day       date NOT NULL,
    kwh       double precision NOT NULL,
    cost      numeric(14, 6) NOT NULL,
    cost_base numeric(14, 6) NOT NULL,
    hours     bigint NOT NULL,
    estimated boolean NOT NULL,
    PRIMARY KEY (user_id, day)
);
