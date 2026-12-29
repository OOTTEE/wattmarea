-- A Shelly can also be read on the home network. Each device is then a source of its own: "server" is its
-- address and "auth_key_enc" its user and password, encrypted also when it has none.
ALTER TABLE sources DROP CONSTRAINT sources_kind_check;
ALTER TABLE sources ADD CONSTRAINT sources_kind_check CHECK (kind IN ('shelly_cloud', 'shelly_local'));

ALTER TABLE sources DROP CONSTRAINT sources_user_id_kind_key;
CREATE UNIQUE INDEX sources_cloud ON sources (user_id) WHERE kind = 'shelly_cloud';
CREATE UNIQUE INDEX sources_local ON sources (user_id, server) WHERE kind = 'shelly_local';
