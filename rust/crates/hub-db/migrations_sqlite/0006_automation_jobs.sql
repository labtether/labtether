-- Automation domain schema: saved actions, schedules, webhooks, webhook deliveries, and job queue.

CREATE TABLE IF NOT EXISTS saved_actions (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    steps TEXT NOT NULL DEFAULT '[]',
    created_by TEXT NOT NULL,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    CONSTRAINT chk_saved_actions_steps_array CHECK (json_valid(steps) AND json_type(steps) = 'array')
);

CREATE INDEX IF NOT EXISTS idx_saved_actions_created_by_created
    ON saved_actions(created_by, created_unix DESC);

CREATE TABLE IF NOT EXISTS schedules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    spec_kind TEXT NOT NULL,
    spec_value TEXT NOT NULL,
    action_id TEXT REFERENCES saved_actions(id) ON DELETE SET NULL,
    command TEXT NOT NULL DEFAULT '',
    targets TEXT NOT NULL DEFAULT '[]',
    group_id TEXT,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_by TEXT NOT NULL,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    last_run_unix BIGINT,
    next_run_unix BIGINT,
    last_run_status TEXT NOT NULL DEFAULT '',
    last_error TEXT NOT NULL DEFAULT '',
    last_run_job_id TEXT,
    CONSTRAINT chk_schedules_spec_kind CHECK (spec_kind IN ('interval', 'cron')),
    CONSTRAINT chk_schedules_targets_array CHECK (json_valid(targets) AND json_type(targets) = 'array')
);

CREATE INDEX IF NOT EXISTS idx_schedules_enabled_next_run
    ON schedules(next_run_unix ASC, id ASC)
    WHERE enabled = TRUE;

CREATE INDEX IF NOT EXISTS idx_schedules_created_by_created
    ON schedules(created_by, created_unix DESC);

CREATE TABLE IF NOT EXISTS webhooks (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    secret_ciphertext TEXT NOT NULL DEFAULT '',
    events TEXT NOT NULL DEFAULT '[]',
    allow_private BOOLEAN NOT NULL DEFAULT FALSE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    max_attempts INTEGER NOT NULL DEFAULT 5,
    created_by TEXT NOT NULL,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    last_triggered_unix BIGINT,
    CONSTRAINT chk_webhooks_events_array CHECK (json_valid(events) AND json_type(events) = 'array'),
    CONSTRAINT chk_webhooks_max_attempts CHECK (max_attempts > 0)
);

CREATE INDEX IF NOT EXISTS idx_webhooks_enabled
    ON webhooks(id)
    WHERE enabled = TRUE;

CREATE TABLE IF NOT EXISTS webhook_deliveries (
    id TEXT PRIMARY KEY,
    webhook_id TEXT NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
    event_type TEXT NOT NULL,
    payload TEXT NOT NULL,
    signature TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending',
    attempt_count INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 5,
    http_status INTEGER,
    last_error TEXT NOT NULL DEFAULT '',
    next_attempt_unix BIGINT NOT NULL,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    delivered_unix BIGINT,
    CONSTRAINT chk_webhook_deliveries_status
        CHECK (status IN ('pending', 'delivered', 'failed', 'cancelled')),
    CONSTRAINT chk_webhook_deliveries_attempts CHECK (attempt_count >= 0),
    CONSTRAINT chk_webhook_deliveries_max_attempts CHECK (max_attempts > 0)
);

CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_due
    ON webhook_deliveries(next_attempt_unix ASC, created_unix ASC)
    WHERE status = 'pending';

CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_webhook_created
    ON webhook_deliveries(webhook_id, created_unix DESC);

CREATE TABLE IF NOT EXISTS job_queue (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    priority SMALLINT NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'queued',
    payload TEXT NOT NULL DEFAULT '{}',
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 5,
    last_error TEXT NOT NULL DEFAULT '',
    available_unix BIGINT NOT NULL,
    locked_unix BIGINT,
    lock_token TEXT,
    completed_unix BIGINT,
    cancelled_unix BIGINT,
    created_unix BIGINT NOT NULL,
    updated_unix BIGINT NOT NULL,
    CONSTRAINT chk_job_queue_status
        CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')),
    CONSTRAINT chk_job_queue_attempts CHECK (attempts >= 0),
    CONSTRAINT chk_job_queue_max_attempts CHECK (max_attempts > 0)
);

CREATE INDEX IF NOT EXISTS idx_job_queue_ready
    ON job_queue(priority DESC, available_unix ASC, created_unix ASC)
    WHERE status = 'queued';

CREATE INDEX IF NOT EXISTS idx_job_queue_kind_status
    ON job_queue(kind, status);

CREATE INDEX IF NOT EXISTS idx_job_queue_failed
    ON job_queue(updated_unix DESC)
    WHERE status = 'failed';
