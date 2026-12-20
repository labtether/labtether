CREATE TABLE IF NOT EXISTS asset_groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE CHECK (btrim(name) <> ''),
    description TEXT NOT NULL DEFAULT '',
    profile JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(profile) = 'object'),
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_asset_groups_name_lower
    ON asset_groups (lower(btrim(name)));

CREATE TABLE IF NOT EXISTS asset_group_members (
    group_id TEXT NOT NULL REFERENCES asset_groups(id) ON DELETE CASCADE,
    asset_id TEXT NOT NULL REFERENCES assets(asset_id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, asset_id)
);

CREATE INDEX IF NOT EXISTS idx_asset_group_members_asset_id
    ON asset_group_members (asset_id);

CREATE TABLE IF NOT EXISTS maintenance_windows (
    id TEXT PRIMARY KEY,
    group_id TEXT NOT NULL REFERENCES asset_groups(id) ON DELETE CASCADE,
    reason TEXT NOT NULL DEFAULT '',
    starts_unix BIGINT NOT NULL,
    ends_unix BIGINT NOT NULL,
    suppress_alerts BOOLEAN NOT NULL DEFAULT TRUE,
    block_power_actions BOOLEAN NOT NULL DEFAULT FALSE,
    created_by TEXT NOT NULL DEFAULT '',
    cancelled BOOLEAN NOT NULL DEFAULT FALSE,
    CHECK (ends_unix > starts_unix)
);

CREATE INDEX IF NOT EXISTS idx_maintenance_windows_group_active
    ON maintenance_windows (group_id, starts_unix, ends_unix)
    WHERE NOT cancelled;

CREATE TABLE IF NOT EXISTS failover_policies (
    id TEXT PRIMARY KEY,
    group_id TEXT NOT NULL REFERENCES asset_groups(id) ON DELETE CASCADE,
    primary_asset_id TEXT NOT NULL,
    standby_asset_ids JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(standby_asset_ids) = 'array'),
    health_quorum INTEGER NOT NULL DEFAULT 1 CHECK (health_quorum >= 1),
    auto_failover BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE INDEX IF NOT EXISTS idx_failover_policies_group_id
    ON failover_policies (group_id);

CREATE TABLE IF NOT EXISTS topology_edges (
    source_asset_id TEXT NOT NULL,
    target_asset_id TEXT NOT NULL,
    relation TEXT NOT NULL
        CHECK (relation IN ('depends_on', 'hosted_on', 'connects_to', 'replicates_to')),
    latency_ms DOUBLE PRECISION
        CHECK (
            latency_ms IS NULL
            OR (
                latency_ms >= 0
                AND latency_ms <> 'NaN'::double precision
                AND latency_ms <> 'Infinity'::double precision
            )
        ),
    updated_unix BIGINT NOT NULL,
    PRIMARY KEY (source_asset_id, target_asset_id, relation),
    CHECK (source_asset_id <> target_asset_id)
);

CREATE INDEX IF NOT EXISTS idx_topology_edges_target
    ON topology_edges (target_asset_id, relation);
