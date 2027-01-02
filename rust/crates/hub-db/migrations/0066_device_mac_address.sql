-- The MAC address an agent reported last. It is needed when the device is off, to wake it.
ALTER TABLE assets ADD COLUMN IF NOT EXISTS mac_address TEXT;
