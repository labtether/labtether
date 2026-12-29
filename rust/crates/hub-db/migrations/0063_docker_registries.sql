CREATE TABLE IF NOT EXISTS docker_registries (
    id TEXT PRIMARY KEY CHECK (btrim(id) <> ''),
    name TEXT NOT NULL CHECK (btrim(name) <> ''),
    server TEXT NOT NULL UNIQUE CHECK (btrim(server) <> ''),
    username TEXT NOT NULL CHECK (btrim(username) <> ''),
    created_by TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL
);
