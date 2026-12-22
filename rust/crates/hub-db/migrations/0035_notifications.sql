-- Where the Hub sends alerts. The password, token or Slack address of a channel is in
-- encrypted_secrets, scope 'notification-channel', under the id of the channel. The relay
-- registration of a phone is there too, scope 'push-phone', under the id of the phone.

CREATE TABLE IF NOT EXISTS notification_channels (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    settings JSONB NOT NULL DEFAULT '{}'::jsonb,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    level TEXT NOT NULL DEFAULT 'all',
    device_ids JSONB NOT NULL DEFAULT '[]'::jsonb,
    group_ids JSONB NOT NULL DEFAULT '[]'::jsonb,
    -- What was said about which alert, and what still has to go out.
    progress JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_by TEXT NOT NULL DEFAULT '',
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    CHECK (btrim(id) <> ''),
    CHECK (btrim(name) <> '')
);

CREATE TABLE IF NOT EXISTS notification_deliveries (
    id TEXT PRIMARY KEY,
    channel_id TEXT NOT NULL REFERENCES notification_channels(id) ON DELETE CASCADE,
    message TEXT NOT NULL,
    status TEXT NOT NULL,
    error TEXT NOT NULL DEFAULT '',
    attempts BIGINT NOT NULL DEFAULT 0,
    is_test BOOLEAN NOT NULL DEFAULT FALSE,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    next_try_unix BIGINT,
    CHECK (status IN ('waiting', 'sent', 'failed'))
);

CREATE INDEX IF NOT EXISTS notification_deliveries_by_channel
    ON notification_deliveries (channel_id, created_unix DESC);

CREATE TABLE IF NOT EXISTS push_phones (
    device_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    environment TEXT NOT NULL DEFAULT 'production',
    time_zone TEXT NOT NULL DEFAULT '',
    preferences JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    CHECK (btrim(device_id) <> '')
);
