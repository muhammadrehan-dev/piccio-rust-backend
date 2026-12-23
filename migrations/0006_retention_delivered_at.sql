ALTER TABLE offline_messages
    ADD COLUMN IF NOT EXISTS delivered_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_offline_messages_delivered_at
    ON offline_messages (delivered_at)
    WHERE delivered_at IS NOT NULL;

ALTER TABLE media_objects
    ADD COLUMN IF NOT EXISTS downloaded_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_media_objects_downloaded_at
    ON media_objects (downloaded_at)
    WHERE downloaded_at IS NOT NULL;
