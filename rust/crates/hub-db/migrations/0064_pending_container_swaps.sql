CREATE TABLE IF NOT EXISTS pending_container_swaps (
    id TEXT PRIMARY KEY,
    connector_id TEXT NOT NULL,
    host_name TEXT NOT NULL,
    container_name TEXT NOT NULL,
    old_id TEXT NOT NULL,
    new_id TEXT,
    aside_name TEXT NOT NULL,
    was_running BOOLEAN NOT NULL DEFAULT FALSE,
    actor TEXT NOT NULL,
    started_unix BIGINT NOT NULL
);
