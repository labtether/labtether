-- IPMI 2.0 Serial over LAN (BMC) and Agent local serial console definitions.
-- BMC passwords are stored in encrypted_secrets, scope 'console', under the console id.

CREATE TABLE IF NOT EXISTS consoles (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    asset_id TEXT,
    host TEXT NOT NULL DEFAULT '',
    port INTEGER NOT NULL DEFAULT 0,
    username TEXT NOT NULL DEFAULT '',
    cipher_suite INTEGER NOT NULL DEFAULT 0,
    device_path TEXT NOT NULL DEFAULT '',
    baud_rate INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL,
    CHECK (btrim(id) <> ''),
    CHECK (kind IN ('ipmi_sol', 'serial')),
    CHECK (btrim(name) <> '')
);
