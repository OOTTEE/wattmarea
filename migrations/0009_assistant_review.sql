-- Versión del detector con la que se han revisado los usos guardados (`VERSION`, en src/assistant/mod.rs).
ALTER TABLE users ADD COLUMN assistant_version integer NOT NULL DEFAULT 0;
