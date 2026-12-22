-- Proxmox VE, Portainer, TrueNAS and Proxmox Backup Server that an admin connected.
-- The token secret or API key is in encrypted_secrets, scope 'connection', under the id.

CREATE TABLE IF NOT EXISTS connections (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    address TEXT NOT NULL,
    token_id TEXT NOT NULL DEFAULT '',
    ca_cert_pem TEXT,
    fingerprint TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL,
    CHECK (btrim(id) <> ''),
    CHECK (btrim(kind) <> ''),
    CHECK (btrim(name) <> ''),
    CHECK (btrim(address) <> '')
);
