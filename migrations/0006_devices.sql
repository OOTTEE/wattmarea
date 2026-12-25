-- Aparatos que hay en la línea que mide cada pinza excluida del total.
ALTER TABLE devices ADD COLUMN appliances text[] NOT NULL DEFAULT '{}';
