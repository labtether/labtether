-- The name a person gave a device in LabTether 2.0. The device's own reports do not change it.
ALTER TABLE assets ADD COLUMN kept_name TEXT
    CHECK (kept_name IS NULL OR trim(kept_name) <> '');
