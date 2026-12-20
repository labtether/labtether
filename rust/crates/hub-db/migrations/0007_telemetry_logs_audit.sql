CREATE TABLE IF NOT EXISTS metric_points (
    id BIGSERIAL PRIMARY KEY,
    asset_id TEXT NOT NULL,
    metric TEXT NOT NULL,
    value DOUBLE PRECISION NOT NULL CHECK (
        value <> 'NaN'::double precision
        AND value <> 'Infinity'::double precision
        AND value <> '-Infinity'::double precision
    ),
    recorded_unix BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_metric_points_lookup
    ON metric_points (asset_id, metric, recorded_unix DESC);

CREATE INDEX IF NOT EXISTS idx_metric_points_recorded_unix
    ON metric_points (recorded_unix);

CREATE TABLE IF NOT EXISTS log_entries (
    id BIGSERIAL PRIMARY KEY,
    asset_id TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL,
    level TEXT NOT NULL CHECK (level IN ('trace', 'debug', 'info', 'warn', 'error')),
    message TEXT NOT NULL,
    recorded_unix BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_log_entries_recorded_unix
    ON log_entries (recorded_unix DESC);

CREATE INDEX IF NOT EXISTS idx_log_entries_asset_recorded
    ON log_entries (asset_id, recorded_unix DESC);

CREATE INDEX IF NOT EXISTS idx_log_entries_source_level
    ON log_entries (source, level, recorded_unix DESC);

CREATE TABLE IF NOT EXISTS synthetic_checks (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('http', 'tcp')),
    target TEXT NOT NULL,
    interval_secs INTEGER NOT NULL CHECK (interval_secs > 0),
    timeout_ms INTEGER NOT NULL CHECK (timeout_ms > 0),
    enabled BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE IF NOT EXISTS synthetic_results (
    id BIGSERIAL PRIMARY KEY,
    check_id TEXT NOT NULL REFERENCES synthetic_checks(id) ON DELETE CASCADE,
    ok BOOLEAN NOT NULL,
    latency_ms DOUBLE PRECISION CHECK (
        latency_ms IS NULL
        OR (
            latency_ms >= 0
            AND latency_ms <> 'NaN'::double precision
            AND latency_ms <> 'Infinity'::double precision
            AND latency_ms <> '-Infinity'::double precision
        )
    ),
    status_detail TEXT NOT NULL DEFAULT '',
    checked_unix BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_synthetic_results_check_time
    ON synthetic_results (check_id, checked_unix DESC);

CREATE INDEX IF NOT EXISTS idx_synthetic_results_checked_unix
    ON synthetic_results (checked_unix);

CREATE TABLE IF NOT EXISTS audit_chain (
    seq BIGSERIAL PRIMARY KEY,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    outcome TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL,
    prev_hash TEXT NOT NULL CHECK (prev_hash ~ '^[0-9a-f]{64}$'),
    entry_hash TEXT NOT NULL UNIQUE CHECK (entry_hash ~ '^[0-9a-f]{64}$')
);

CREATE INDEX IF NOT EXISTS idx_audit_chain_created_unix
    ON audit_chain (created_unix DESC);

CREATE INDEX IF NOT EXISTS idx_audit_chain_actor_action
    ON audit_chain (actor, action, seq DESC);
