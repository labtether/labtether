-- Who owns a schedule or webhook, and which API key created it, so disabling an
-- account or revoking a key stops them.

ALTER TABLE schedules ADD COLUMN IF NOT EXISTS owner_user_id TEXT;
ALTER TABLE schedules ADD COLUMN IF NOT EXISTS created_by_key_id TEXT;

ALTER TABLE webhooks ADD COLUMN IF NOT EXISTS owner_user_id TEXT;
ALTER TABLE webhooks ADD COLUMN IF NOT EXISTS created_by_key_id TEXT;

CREATE INDEX IF NOT EXISTS idx_schedules_owner_user_id
    ON schedules(owner_user_id)
    WHERE owner_user_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_schedules_created_by_key_id
    ON schedules(created_by_key_id)
    WHERE created_by_key_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_webhooks_owner_user_id
    ON webhooks(owner_user_id)
    WHERE owner_user_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_webhooks_created_by_key_id
    ON webhooks(created_by_key_id)
    WHERE created_by_key_id IS NOT NULL;
