-- Encrypted secrets vault, single-use enrollment tokens, and agent certificates.

CREATE TABLE IF NOT EXISTS encrypted_secrets (
    scope TEXT NOT NULL,
    name TEXT NOT NULL,
    version BIGINT NOT NULL DEFAULT 1 CHECK (version >= 1),
    ciphertext BYTEA NOT NULL,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    PRIMARY KEY (scope, name),
    CHECK (btrim(scope) <> ''),
    CHECK (btrim(name) <> ''),
    CHECK (octet_length(ciphertext) > 0)
);

CREATE TABLE IF NOT EXISTS enrollment_tokens (
    id TEXT PRIMARY KEY,
    token_hash TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL,
    expires_unix BIGINT NOT NULL,
    used_unix BIGINT,
    used_by_asset_id TEXT,
    revoked BOOLEAN NOT NULL DEFAULT FALSE,
    CHECK (btrim(id) <> ''),
    CHECK (btrim(token_hash) <> ''),
    CHECK (expires_unix >= created_unix),
    CHECK ((used_unix IS NULL) = (used_by_asset_id IS NULL))
);

CREATE INDEX IF NOT EXISTS idx_enrollment_tokens_active_expiry
    ON enrollment_tokens (expires_unix)
    WHERE used_unix IS NULL AND NOT revoked;

CREATE TABLE IF NOT EXISTS agent_certificates (
    asset_id TEXT PRIMARY KEY,
    fingerprint_sha256 TEXT NOT NULL UNIQUE,
    subject TEXT NOT NULL DEFAULT '',
    not_before_unix BIGINT NOT NULL,
    not_after_unix BIGINT NOT NULL,
    revoked BOOLEAN NOT NULL DEFAULT FALSE,
    revoked_unix BIGINT,
    CHECK (btrim(asset_id) <> ''),
    CHECK (btrim(fingerprint_sha256) <> ''),
    CHECK (not_after_unix >= not_before_unix),
    CHECK (revoked = (revoked_unix IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS idx_agent_certificates_not_after
    ON agent_certificates (not_after_unix)
    WHERE NOT revoked;
