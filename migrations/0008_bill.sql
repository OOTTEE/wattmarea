-- Peajes y cargos que ya van dentro de `price_mwh`. Sin valor si la fuente no los separa.
ALTER TABLE prices ADD COLUMN toll_mwh numeric(14, 5);

-- Datos del contrato para simular la factura. Cada cambio vale desde su día y no toca lo anterior.
-- Un precio sin valor usa el de referencia (`REFERENCES`, en src/bill.rs).
CREATE TABLE bill_terms (
    user_id         uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    valid_from      date NOT NULL,
    power_peak_kw   numeric(6, 3) NOT NULL,
    power_valley_kw numeric(6, 3) NOT NULL,
    peak_kw_year    numeric(12, 6),
    valley_kw_year  numeric(12, 6),
    margin_kw_year  numeric(12, 6),
    social_day      numeric(12, 6),
    meter_day       numeric(12, 6),
    PRIMARY KEY (user_id, valid_from)
);

-- Último día incluido en una factura real. Los demás cortes se calculan mes a mes.
CREATE TABLE bill_cuts (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    day     date NOT NULL,
    PRIMARY KEY (user_id, day)
);

-- Impuestos de cada momento por separado; `energy_hourly` solo guarda su producto.
CREATE TABLE tax_rates (
    user_id             uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    valid_from          date NOT NULL,
    electricity_tax_pct numeric(12, 8) NOT NULL,
    vat_pct             numeric(6, 3) NOT NULL,
    PRIMARY KEY (user_id, valid_from)
);
