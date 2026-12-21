-- Service catalog, staged update rollouts, power action audit log, and runtime settings.
-- Idempotent PostgreSQL 19 DDL aligned with 0001_initial_schema.sql.

CREATE TABLE IF NOT EXISTS service_catalog (
    service_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    category TEXT NOT NULL DEFAULT 'other',
    asset_id TEXT REFERENCES assets(asset_id) ON DELETE SET NULL,
    group_name TEXT NOT NULL DEFAULT '',
    endpoint_url TEXT NOT NULL DEFAULT '',
    port INTEGER CHECK (port IS NULL OR (port BETWEEN 1 AND 65535)),
    health_path TEXT NOT NULL DEFAULT '',
    health_status TEXT NOT NULL DEFAULT 'unknown'
        CHECK (health_status IN ('healthy', 'degraded', 'down', 'unknown')),
    last_checked_unix BIGINT,
    tags JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_service_catalog_asset_id
    ON service_catalog (asset_id)
    WHERE asset_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_service_catalog_group_name
    ON service_catalog (group_name);

CREATE INDEX IF NOT EXISTS idx_service_catalog_health_status
    ON service_catalog (health_status);

CREATE TABLE IF NOT EXISTS update_plans (
    plan_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    strategy TEXT NOT NULL
        CHECK (strategy IN ('canary', 'rolling', 'all_at_once')),
    batch_size INTEGER NOT NULL DEFAULT 1 CHECK (batch_size >= 1),
    failure_threshold INTEGER NOT NULL DEFAULT 1 CHECK (failure_threshold >= 1),
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'running', 'succeeded', 'halted', 'failed')),
    halt_reason TEXT NOT NULL DEFAULT '',
    scopes JSONB NOT NULL DEFAULT '["os_packages"]'::jsonb,
    dry_run BOOLEAN NOT NULL DEFAULT TRUE,
    created_by TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    completed_unix BIGINT
);

CREATE INDEX IF NOT EXISTS idx_update_plans_status_updated
    ON update_plans (status, updated_unix DESC);

CREATE TABLE IF NOT EXISTS update_targets (
    plan_id TEXT NOT NULL REFERENCES update_plans(plan_id) ON DELETE CASCADE,
    asset_id TEXT NOT NULL REFERENCES assets(asset_id) ON DELETE CASCADE,
    stage_index INTEGER NOT NULL DEFAULT 0 CHECK (stage_index >= 0),
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'running', 'succeeded', 'failed', 'skipped')),
    summary TEXT NOT NULL DEFAULT '',
    updated_unix BIGINT NOT NULL,
    PRIMARY KEY (plan_id, asset_id)
);

CREATE INDEX IF NOT EXISTS idx_update_targets_plan_stage_state
    ON update_targets (plan_id, stage_index, state);

-- asset_id is intentionally stored without a cascading FK so power audit rows
-- remain intact if an asset is deleted or Wake-on-LAN targets an offline record.
CREATE TABLE IF NOT EXISTS power_requests (
    request_id TEXT PRIMARY KEY,
    asset_id TEXT NOT NULL,
    action TEXT NOT NULL
        CHECK (action IN ('wake', 'reboot', 'shutdown')),
    status TEXT NOT NULL
        CHECK (status IN ('allowed', 'blocked', 'dispatched', 'succeeded', 'failed')),
    actor_id TEXT NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    mac_address TEXT,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_power_requests_asset_created
    ON power_requests (asset_id, created_unix DESC);

CREATE INDEX IF NOT EXISTS idx_power_requests_status
    ON power_requests (status);

CREATE TABLE IF NOT EXISTS runtime_settings (
    setting_key TEXT PRIMARY KEY,
    value_type TEXT NOT NULL
        CHECK (value_type IN ('integer', 'boolean', 'string', 'duration_seconds')),
    value_json JSONB NOT NULL,
    source TEXT NOT NULL DEFAULT 'ui'
        CHECK (source IN ('ui', 'env', 'default')),
    updated_by TEXT NOT NULL DEFAULT '',
    updated_unix BIGINT NOT NULL
);
