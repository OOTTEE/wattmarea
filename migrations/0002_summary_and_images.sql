ALTER TABLE users ADD COLUMN daily_summary boolean NOT NULL DEFAULT false;
ALTER TABLE notification_outbox ADD COLUMN image bytea;
