ALTER TABLE groups
    ADD COLUMN IF NOT EXISTS edit_info_policy TEXT NOT NULL DEFAULT 'admins',
    ADD COLUMN IF NOT EXISTS send_message_policy TEXT NOT NULL DEFAULT 'all',
    ADD COLUMN IF NOT EXISTS add_member_policy TEXT NOT NULL DEFAULT 'admins';
