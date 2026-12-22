-- Recordings of terminals and remote screens. What was on the screen is encrypted with the
-- key of the Hub, part by part. Backups leave these tables out.

CREATE TABLE IF NOT EXISTS session_recordings (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('terminal', 'remote_view')),
    asset_id TEXT NOT NULL,
    asset_name TEXT NOT NULL,
    actor TEXT NOT NULL,
    started_unix BIGINT NOT NULL,
    duration_ms BIGINT NOT NULL DEFAULT 0,
    bytes BIGINT NOT NULL DEFAULT 0,
    parts INTEGER NOT NULL DEFAULT 0,
    -- Empty while the session goes on, then why the recording ended.
    end_reason TEXT NOT NULL DEFAULT '',
    CHECK (btrim(id) <> '')
);

CREATE INDEX IF NOT EXISTS idx_session_recordings_started_unix
    ON session_recordings (started_unix DESC);

CREATE TABLE IF NOT EXISTS session_recording_parts (
    recording_id TEXT NOT NULL REFERENCES session_recordings (id) ON DELETE CASCADE,
    part INTEGER NOT NULL,
    sealed BYTEA NOT NULL,
    PRIMARY KEY (recording_id, part)
);

-- Encrypted bytes do not get smaller.
ALTER TABLE session_recording_parts ALTER COLUMN sealed SET STORAGE EXTERNAL;
