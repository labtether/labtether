-- A small LabTether 2.0 database: the columns that the import reads, with made-up records.
CREATE TABLE schema_migrations (version INT PRIMARY KEY, name TEXT, applied_at TIMESTAMPTZ, checksum TEXT);
INSERT INTO schema_migrations VALUES (1, 'core_schema', now(), 'a'), (113, 'ssh_host_key_pins', now(), 'b');

CREATE TABLE system_settings (key TEXT PRIMARY KEY, value JSONB NOT NULL, updated_at TIMESTAMPTZ DEFAULT now());
INSERT INTO system_settings VALUES ('oidc', '{}');

CREATE TABLE users (id TEXT PRIMARY KEY, username TEXT, password_hash TEXT, role TEXT, auth_provider TEXT, totp_verified_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now(), updated_at TIMESTAMPTZ DEFAULT now());
INSERT INTO users VALUES
    ('usr-1', 'Owner', '$2a$12$R9h/cIPz0gi.URNNX3kh2OPST9/PgBkqquzi.Ss7KIUgO2t0jWMUW', 'owner', 'local', now(), now() - interval '9 days'),
    ('usr-2', 'sso-viewer', '', 'viewer', 'oidc', NULL, now());

CREATE TABLE api_keys (id TEXT PRIMARY KEY, name TEXT, prefix TEXT, secret_hash TEXT, role TEXT, scopes JSONB, allowed_assets JSONB, expires_at TIMESTAMPTZ, created_by TEXT, created_at TIMESTAMPTZ DEFAULT now(), last_used_at TIMESTAMPTZ);
INSERT INTO api_keys VALUES
    ('key-1', 'backup script', 'lt_abcd', 'KEY_HASH', 'viewer', '["assets:read"]', 'null', NULL, 'usr-1'),
    ('key-2', 'nas only', 'lt_efgh', 'other', 'viewer', '["assets:read"]', '["nas01"]', NULL, 'usr-1');

CREATE TABLE groups (id TEXT PRIMARY KEY, name TEXT, slug TEXT, parent_group_id TEXT, sort_order INT DEFAULT 0, created_at TIMESTAMPTZ DEFAULT now(), updated_at TIMESTAMPTZ DEFAULT now());
INSERT INTO groups VALUES ('g-home', 'Home', 'home', NULL), ('g-rack', 'Rack', 'rack', 'g-home');

CREATE TABLE group_maintenance_windows (id TEXT PRIMARY KEY, group_id TEXT, name TEXT, start_at TIMESTAMPTZ, end_at TIMESTAMPTZ, suppress_alerts BOOLEAN, block_actions BOOLEAN, block_updates BOOLEAN);
INSERT INTO group_maintenance_windows VALUES ('mw-1', 'g-rack', 'New disks', now(), now() + interval '1 day', TRUE, TRUE, FALSE);

CREATE TABLE assets (id TEXT PRIMARY KEY, type TEXT, name TEXT, source TEXT, platform TEXT, metadata JSONB, group_id TEXT, last_seen_at TIMESTAMPTZ DEFAULT now());
INSERT INTO assets VALUES
    ('nas01', 'node', 'nas01', 'agent', 'linux', '{"name_override": "Big NAS"}', 'g-rack'),
    ('web01', 'node', 'web01', 'agent', 'linux', NULL, 'g-rack'),
    ('proxmox-cluster-lab', 'connector-cluster', 'lab', 'proxmox', NULL, NULL, NULL),
    ('proxmox-vm-201--ltc-SCOPE', 'vm', 'db01', 'proxmox', NULL, NULL, 'g-rack');

CREATE TABLE credential_profiles (id TEXT PRIMARY KEY, name TEXT, kind TEXT, username TEXT, metadata JSONB, secret_ciphertext TEXT);
INSERT INTO credential_profiles VALUES ('cred-1', 'lab token', 'proxmox_api_token', 'root@pam!lt', NULL, ''), ('cred-2', 'ssh login', 'ssh_password', 'demo', NULL, 'v2:x');

CREATE TABLE hub_collectors (id TEXT PRIMARY KEY, asset_id TEXT, collector_type TEXT, config JSONB, enabled BOOLEAN, created_at TIMESTAMPTZ DEFAULT now());
INSERT INTO hub_collectors VALUES ('col-1', 'proxmox-cluster-lab', 'proxmox', '{"base_url": "https://192.0.2.10:8006", "credential_id": "cred-1", "token_id": "root@pam!lt"}', TRUE),
    ('col-2', '', 'proxmox', '{"display_name": "same again", "base_url": "https://192.0.2.10:8006/api2/json", "credential_id": "cred-1"}', TRUE),
    ('col-3', '', 'proxmox', '{"display_name": "no token", "base_url": "https://192.0.2.11:8006", "credential_id": "cred-1", "token_id": "root@pam"}', TRUE),
    ('col-4', '', 'portainer', '{"display_name": "LAB", "base_url": "https://192.0.2.12:9443", "credential_id": "cred-1", "skip_verify": true}', TRUE);

CREATE TABLE asset_edges (id TEXT PRIMARY KEY, source_asset_id TEXT, target_asset_id TEXT, relationship_type TEXT, origin TEXT, created_at TIMESTAMPTZ DEFAULT now(), updated_at TIMESTAMPTZ DEFAULT now());
INSERT INTO asset_edges VALUES ('e-1', 'web01', 'nas01', 'depends_on', 'manual'), ('e-2', 'nas01', 'web01', 'depends_on', 'manual');

CREATE TABLE web_services_manual (id TEXT PRIMARY KEY, host_asset_id TEXT, name TEXT, category TEXT, url TEXT, created_at TIMESTAMPTZ DEFAULT now(), updated_at TIMESTAMPTZ DEFAULT now());
INSERT INTO web_services_manual VALUES ('svc-1', 'web01', 'Wiki', 'Productivity', 'https://192.0.2.20/wiki');

CREATE TABLE synthetic_checks (id TEXT PRIMARY KEY, name TEXT, check_type TEXT, target TEXT, config JSONB, interval_seconds INT, enabled BOOLEAN);
INSERT INTO synthetic_checks VALUES
    ('chk-1', 'Wiki answers', 'http', 'https://192.0.2.20/wiki', 'null', 120, FALSE),
    ('chk-2', 'Name lookup', 'dns', 'example.com', '{}', 60, TRUE);

CREATE TABLE alert_rules (id TEXT PRIMARY KEY, name TEXT, status TEXT, kind TEXT, severity TEXT, target_scope TEXT, window_seconds INT, condition JSONB, labels JSONB, created_at TIMESTAMPTZ DEFAULT now(), updated_at TIMESTAMPTZ DEFAULT now());
INSERT INTO alert_rules VALUES
    ('rule-1', 'Rack CPU', 'active', 'metric_threshold', 'high', 'group', 300, '{"metric": "cpu_used_percent", "operator": ">", "value": 90}', '{"team": "home"}'),
    ('rule-2', 'Log errors', 'active', 'log_pattern', 'low', 'global', 300, '{"pattern": "error"}', 'null');
CREATE TABLE alert_rule_targets (id TEXT PRIMARY KEY, rule_id TEXT, asset_id TEXT, group_id TEXT, created_at TIMESTAMPTZ DEFAULT now());
INSERT INTO alert_rule_targets VALUES ('t-1', 'rule-1', NULL, 'g-rack');
CREATE TABLE alert_silences (id TEXT PRIMARY KEY, matchers JSONB, reason TEXT, created_by TEXT, starts_at TIMESTAMPTZ, ends_at TIMESTAMPTZ);
INSERT INTO alert_silences VALUES
    ('sil-1', '{"team": "home", "asset_id": "nas01"}', 'Rebuild', 'usr-1', now(), now() + interval '1 day'),
    ('sil-2', '{"asset_id": "nas01"}', 'Old', 'usr-1', now() - interval '2 days', now() - interval '1 day');

CREATE TABLE saved_actions (id TEXT PRIMARY KEY, name TEXT, description TEXT, steps JSONB, created_by TEXT, created_at TIMESTAMPTZ DEFAULT now());
INSERT INTO saved_actions VALUES ('act-1', 'Restart wiki', NULL, '[{"name": "restart", "command": "systemctl restart wiki", "target": "web01"}]', 'usr-1');
CREATE TABLE scheduled_tasks (id TEXT PRIMARY KEY, name TEXT, cron_expr TEXT, command TEXT, targets JSONB, group_id TEXT, enabled BOOLEAN, created_by TEXT, created_at TIMESTAMPTZ DEFAULT now(), last_run_at TIMESTAMPTZ, last_run_status TEXT DEFAULT '', last_error TEXT DEFAULT '');
INSERT INTO scheduled_tasks VALUES
    ('sch-1', 'Nightly', '0 3 * * *', 'uptime', 'null', 'g-rack', TRUE, 'usr-1'),
    ('sch-2', 'Berlin', 'CRON_TZ=Europe/Berlin 0 3 * * *', 'uptime', '["web01"]', NULL, TRUE, 'usr-1');
CREATE TABLE webhooks (id TEXT PRIMARY KEY, name TEXT, url TEXT, secret TEXT, events JSONB, enabled BOOLEAN, created_by TEXT, created_at TIMESTAMPTZ DEFAULT now(), last_triggered_at TIMESTAMPTZ, secret_ciphertext TEXT DEFAULT '');
INSERT INTO webhooks VALUES ('hook-1', 'chat', 'https://192.0.2.30/hook', NULL, '["alert.fired", "asset.created"]', TRUE, 'usr-1');

CREATE TABLE runtime_settings (key TEXT PRIMARY KEY, value TEXT);
INSERT INTO runtime_settings VALUES ('console.poll_interval_seconds', '15'), ('terminal.theme', 'dark');
CREATE TABLE retention_settings (id TEXT PRIMARY KEY, logs_window TEXT, metrics_window TEXT);
INSERT INTO retention_settings VALUES ('global', '7d', '30d');

CREATE TABLE audit_events (id TEXT PRIMARY KEY, type TEXT, actor_id TEXT, target TEXT, decision TEXT, reason TEXT, details JSONB, timestamp TIMESTAMPTZ);
INSERT INTO audit_events SELECT 'a-' || n, 'asset.updated', 'usr-1', 'nas01', 'applied', '', NULL, now() - n * interval '1 minute' FROM generate_series(1, 4500) n;
CREATE TABLE metric_samples (id BIGSERIAL PRIMARY KEY, asset_id TEXT, metric TEXT, value DOUBLE PRECISION, collected_at TIMESTAMPTZ);
INSERT INTO metric_samples (asset_id, metric, value, collected_at) VALUES
    ('nas01', 'cpu_used_percent', 42, now() - interval '1 hour'),
    ('nas01', 'cpu_used_percent', 'NaN', now() - interval '2 hours'),
    ('nas01', 'cpu_used_percent', 10, now() - interval '3 days');
CREATE TABLE log_events (id TEXT PRIMARY KEY, asset_id TEXT, source TEXT, level TEXT, message TEXT, timestamp TIMESTAMPTZ);
INSERT INTO log_events VALUES ('l-1', 'nas01', 'journal', 'warning', 'Disk is warm', now());

-- What this version leaves in the old Hub has to be named.
CREATE TABLE notification_channels (id TEXT PRIMARY KEY, name TEXT, type TEXT);
INSERT INTO notification_channels VALUES ('nc-1', 'Family mail', 'email'), ('nc-2', 'Chat hook', 'webhook');
CREATE TABLE something_new (id INT);
INSERT INTO something_new VALUES (1), (2);
