CREATE TABLE IF NOT EXISTS docker_registries (
    id TEXT PRIMARY KEY CHECK (trim(id) <> ''),
    name TEXT NOT NULL CHECK (trim(name) <> ''),
    server TEXT NOT NULL UNIQUE CHECK (trim(server) <> ''),
    username TEXT NOT NULL CHECK (trim(username) <> ''),
    created_by TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL
);
