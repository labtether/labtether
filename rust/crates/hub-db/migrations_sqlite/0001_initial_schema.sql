CREATE TABLE IF NOT EXISTS assets (
    asset_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    status TEXT NOT NULL,
    platform TEXT NOT NULL,
    capabilities TEXT NOT NULL DEFAULT '[]',
    last_seen_unix BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS alert_incidents (
    asset_id TEXT PRIMARY KEY REFERENCES assets(asset_id) ON DELETE CASCADE,
    summary TEXT NOT NULL,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    acknowledged BOOLEAN NOT NULL DEFAULT FALSE,
    updated_unix BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS audit_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    event_type TEXT NOT NULL,
    subject TEXT NOT NULL,
    created_unix BIGINT NOT NULL
);
