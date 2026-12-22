-- Role for API keys, alert times, and the results of action runs and update plans.
-- New columns are nullable so older backups still restore.

ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS role TEXT
    CHECK (role IS NULL OR role IN ('admin', 'operator', 'viewer'));

-- Earlier versions never gave out a secret for these keys, so nobody can be using one.
UPDATE api_keys SET revoked = TRUE WHERE role IS NULL AND NOT revoked;

ALTER TABLE alert_incidents ADD COLUMN IF NOT EXISTS started_unix BIGINT;
ALTER TABLE alert_incidents ADD COLUMN IF NOT EXISTS acknowledged_unix BIGINT;
ALTER TABLE alert_incidents ADD COLUMN IF NOT EXISTS resolved_unix BIGINT;

ALTER TABLE saved_actions ADD COLUMN IF NOT EXISTS last_run_unix BIGINT;
ALTER TABLE saved_actions ADD COLUMN IF NOT EXISTS last_run_status TEXT;
ALTER TABLE saved_actions ADD COLUMN IF NOT EXISTS last_run_error TEXT;

-- NULL in windows made by older versions, where `block_power_actions` stood for both.
ALTER TABLE maintenance_windows ADD COLUMN IF NOT EXISTS block_updates BOOLEAN;

-- What a device is and what reports it. NULL until its next report.
ALTER TABLE assets ADD COLUMN IF NOT EXISTS device_type TEXT;
ALTER TABLE assets ADD COLUMN IF NOT EXISTS source TEXT;

-- What an update plan covers and how it went. `status` only knows the rollout states.
ALTER TABLE update_plans ADD COLUMN IF NOT EXISTS plan_state TEXT;
ALTER TABLE update_plans ADD COLUMN IF NOT EXISTS plan_targets JSONB;
ALTER TABLE update_plans ADD COLUMN IF NOT EXISTS plan_results JSONB;

-- The only device that may use the token; NULL means any new device.
ALTER TABLE enrollment_tokens ADD COLUMN IF NOT EXISTS asset_id TEXT;

-- The credential each device got in exchange for its enrollment token.
CREATE TABLE IF NOT EXISTS agent_credentials (
    id TEXT PRIMARY KEY,
    credential_hash TEXT NOT NULL UNIQUE,
    asset_id TEXT NOT NULL,
    token_id TEXT NOT NULL,
    created_unix BIGINT NOT NULL,
    first_used_unix BIGINT,
    revoked BOOLEAN NOT NULL DEFAULT FALSE,
    revoked_unix BIGINT
);

CREATE INDEX IF NOT EXISTS agent_credentials_asset_idx ON agent_credentials (asset_id);
CREATE INDEX IF NOT EXISTS agent_credentials_token_idx ON agent_credentials (token_id);
