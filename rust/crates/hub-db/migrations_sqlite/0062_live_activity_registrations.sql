-- Incident Live Activity push registrations for iOS ActivityKit updates.
-- Expired rows are pruned on startup and during periodic maintenance.

CREATE TABLE IF NOT EXISTS live_activity_registrations (
    incident_id TEXT NOT NULL,
    activity_id TEXT NOT NULL,
    registration_id TEXT NOT NULL,
    device_id TEXT NOT NULL,
    push_transport TEXT NOT NULL DEFAULT 'relay',
    relay_registration_id TEXT,
    owner_user_id TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    PRIMARY KEY (incident_id, activity_id),
    CHECK (trim(incident_id) <> ''),
    CHECK (trim(activity_id) <> ''),
    CHECK (trim(registration_id) <> ''),
    CHECK (trim(device_id) <> ''),
    CHECK (trim(owner_user_id) <> '')
);

CREATE INDEX IF NOT EXISTS idx_live_activity_registrations_expires_at
    ON live_activity_registrations (expires_at);

CREATE INDEX IF NOT EXISTS idx_live_activity_registrations_owner
    ON live_activity_registrations (owner_user_id);
