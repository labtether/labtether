-- Idempotent PostgreSQL 19 schema for alert rules, silences, incidents, and incident notes.

CREATE TABLE IF NOT EXISTS alert_rules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL CHECK (btrim(name) <> ''),
    metric TEXT NOT NULL CHECK (btrim(metric) <> ''),
    comparator TEXT NOT NULL CHECK (comparator IN ('gt', 'gte', 'lt', 'lte', 'eq')),
    threshold DOUBLE PRECISION NOT NULL CHECK (
        threshold NOT IN (
            'NaN'::double precision,
            'Infinity'::double precision,
            '-Infinity'::double precision
        )
    ),
    for_secs BIGINT NOT NULL DEFAULT 0 CHECK (for_secs >= 0),
    severity TEXT NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
    scope_asset_id TEXT CHECK (scope_asset_id IS NULL OR btrim(scope_asset_id) <> ''),
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS alert_rules_metric_enabled_idx
    ON alert_rules (metric)
    WHERE enabled = TRUE;

CREATE INDEX IF NOT EXISTS alert_rules_scope_asset_idx
    ON alert_rules (scope_asset_id)
    WHERE scope_asset_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS alert_silences (
    id TEXT PRIMARY KEY,
    asset_id TEXT CHECK (asset_id IS NULL OR btrim(asset_id) <> ''),
    rule_id TEXT REFERENCES alert_rules(id) ON DELETE CASCADE,
    reason TEXT NOT NULL DEFAULT '',
    starts_unix BIGINT NOT NULL,
    ends_unix BIGINT NOT NULL,
    created_by TEXT NOT NULL CHECK (btrim(created_by) <> ''),
    cancelled BOOLEAN NOT NULL DEFAULT FALSE,
    CHECK (ends_unix > starts_unix)
);

CREATE INDEX IF NOT EXISTS alert_silences_active_window_idx
    ON alert_silences (starts_unix, ends_unix)
    WHERE cancelled = FALSE;

CREATE INDEX IF NOT EXISTS alert_silences_rule_asset_idx
    ON alert_silences (rule_id, asset_id)
    WHERE cancelled = FALSE;

-- No FK on rule_id so historical incidents remain intact after a rule is deleted.
CREATE TABLE IF NOT EXISTS incidents (
    id TEXT PRIMARY KEY,
    rule_id TEXT NOT NULL CHECK (btrim(rule_id) <> ''),
    asset_id TEXT NOT NULL CHECK (btrim(asset_id) <> ''),
    severity TEXT NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
    state TEXT NOT NULL CHECK (state IN ('open', 'acknowledged', 'resolved')),
    title TEXT NOT NULL CHECK (btrim(title) <> ''),
    summary TEXT NOT NULL DEFAULT '',
    opened_unix BIGINT NOT NULL,
    acknowledged_unix BIGINT,
    resolved_unix BIGINT,
    silenced BOOLEAN NOT NULL DEFAULT FALSE,
    CHECK (state <> 'acknowledged' OR acknowledged_unix IS NOT NULL),
    CHECK (state <> 'resolved' OR resolved_unix IS NOT NULL),
    CHECK (state <> 'open' OR resolved_unix IS NULL)
);

CREATE UNIQUE INDEX IF NOT EXISTS incidents_rule_asset_active_uidx
    ON incidents (rule_id, asset_id)
    WHERE state IN ('open', 'acknowledged');

CREATE INDEX IF NOT EXISTS incidents_state_opened_idx
    ON incidents (state, opened_unix DESC, id ASC);

CREATE INDEX IF NOT EXISTS incidents_asset_opened_idx
    ON incidents (asset_id, opened_unix DESC);

CREATE TABLE IF NOT EXISTS incident_notes (
    id BIGSERIAL PRIMARY KEY,
    incident_id TEXT NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
    author TEXT NOT NULL CHECK (btrim(author) <> ''),
    body TEXT NOT NULL CHECK (btrim(body) <> ''),
    created_unix BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS incident_notes_incident_created_idx
    ON incident_notes (incident_id, created_unix ASC, id ASC);
