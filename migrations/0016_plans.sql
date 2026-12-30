-- What each account may use. The default plan is what every account had until now. There is no screen: an
-- account's plan is changed here.
CREATE TABLE plans (
    id           text PRIMARY KEY,
    -- Between readings of a meter. The job runs every 5 minutes, and usage read more than 15 minutes
    -- apart counts as estimated.
    poll_minutes smallint NOT NULL CHECK (poll_minutes IN (5, 10)),
    -- Between fast readings, for the assistant. With larger gaps it misses the short uses.
    fast_seconds smallint NOT NULL CHECK (fast_seconds BETWEEN 10 AND 30),
    -- Days that the fast readings are kept. Usage and costs are never deleted.
    fast_days    smallint NOT NULL CHECK (fast_days BETWEEN 2 AND 90),
    -- Shelly answers for 10 devices per request at most.
    max_meters   smallint NOT NULL CHECK (max_meters BETWEEN 1 AND 10)
);
INSERT INTO plans VALUES ('default', 5, 10, 14, 10);

ALTER TABLE users ADD COLUMN plan text NOT NULL DEFAULT 'default' REFERENCES plans;
