-- Incidents: alerts that belong together, with notes and a review.
-- The table "incidents" of 0005 holds single alert rule results and is something else.

CREATE TABLE IF NOT EXISTS device_incidents (
    id TEXT PRIMARY KEY,
    status TEXT NOT NULL CHECK (status IN ('open', 'investigating', 'resolved')),
    opened_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    -- The whole incident. The columns above repeat what queries need.
    data JSONB NOT NULL,
    CHECK (btrim(id) <> '')
);

CREATE INDEX IF NOT EXISTS idx_device_incidents_opened_unix
    ON device_incidents (opened_unix DESC);
