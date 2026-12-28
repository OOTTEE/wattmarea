-- Potencia media de la nevera, estimada con las lecturas rápidas de cada madrugada.
-- Sin valor: esa noche se miró y no se reconoció. Así no se vuelve a mirar.
CREATE TABLE fridge_days (
    user_id uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    day     date NOT NULL,
    watts   double precision,
    PRIMARY KEY (user_id, day)
);
