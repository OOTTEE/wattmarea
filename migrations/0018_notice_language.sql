-- Each person gets the notifications in their language. Until now, everyone got them in Spanish.
ALTER TABLE notification_channels
    ADD COLUMN language text NOT NULL DEFAULT 'es' CHECK (language IN ('es', 'en'));
