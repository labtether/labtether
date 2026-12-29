-- Two-factor sign-in and single sign-on (SQLite 3, idempotent).
--
-- The key of a person's authenticator app is in encrypted_secrets, scope 'two-factor',
-- under the id of the user. The client secret of the provider is there too, scope 'sso'.

CREATE TABLE IF NOT EXISTS user_two_factor (
    user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    enabled_unix BIGINT NOT NULL,
    -- The 30-second step of the last code that was used. Older codes are refused.
    last_step BIGINT NOT NULL DEFAULT 0,
    -- [{"hash": "...", "used_unix": null}, ...]
    recovery_codes TEXT NOT NULL DEFAULT '[]'
        CHECK (json_valid(recovery_codes) AND json_type(recovery_codes) = 'array')
);

-- A person at the provider is the pair of issuer and subject, never an email address.
CREATE TABLE IF NOT EXISTS sso_identities (
    issuer TEXT NOT NULL,
    subject TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_unix BIGINT NOT NULL,
    PRIMARY KEY (issuer, subject)
);

CREATE INDEX IF NOT EXISTS idx_sso_identities_user_id ON sso_identities (user_id);

CREATE TABLE IF NOT EXISTS sso_settings (
    id SMALLINT PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    display_name TEXT NOT NULL,
    issuer TEXT NOT NULL,
    client_id TEXT NOT NULL,
    scopes TEXT NOT NULL CHECK (json_valid(scopes) AND json_type(scopes) = 'array'),
    role_claim TEXT NOT NULL,
    admin_values TEXT NOT NULL CHECK (json_valid(admin_values) AND json_type(admin_values) = 'array'),
    operator_values TEXT NOT NULL CHECK (json_valid(operator_values) AND json_type(operator_values) = 'array'),
    default_role TEXT NOT NULL CHECK (default_role IN ('admin', 'operator', 'viewer')),
    create_accounts BOOLEAN NOT NULL DEFAULT TRUE,
    ca_cert_pem TEXT,
    updated_unix BIGINT NOT NULL
);
