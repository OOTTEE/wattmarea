-- The server no longer reads devices on the home network: a gateway does. What was stored to reach them,
-- their address and password, is deleted. Their meters keep the history and say what to do until they change
-- to another source. The message is translated when it is shown, like the ones the jobs store.
UPDATE sources SET server = NULL, auth_key_enc = NULL, failures = 0, retry_at = NULL WHERE kind = 'shelly_local';

UPDATE devices d
SET last_poll_error = 'Wattmarea ya no lee por la red local. Pásalo a un gateway en Editar → Cambiar de dónde se lee'
FROM sources s
WHERE s.id = d.source_id AND s.kind = 'shelly_local' AND d.retired_at IS NULL;

DROP INDEX IF EXISTS sources_local;
