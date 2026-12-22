-- Docker hosts that an admin added. The client key is in encrypted_secrets,
-- scope 'docker-host', under the id of the host.

CREATE TABLE IF NOT EXISTS docker_hosts (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    address TEXT NOT NULL,
    ca_cert_pem TEXT,
    client_cert_pem TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL,
    CHECK (btrim(id) <> ''),
    CHECK (btrim(name) <> ''),
    CHECK (btrim(address) <> '')
);
