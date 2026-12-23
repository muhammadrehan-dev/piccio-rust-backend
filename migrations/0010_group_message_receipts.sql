CREATE TABLE IF NOT EXISTS group_message_receipts (
    message_id UUID PRIMARY KEY,
    batch_id UUID NOT NULL,
    group_id UUID NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    sender_user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    recipient_user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    delivered_at TIMESTAMPTZ,
    read_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_group_receipts_batch ON group_message_receipts (group_id, batch_id);
CREATE INDEX IF NOT EXISTS idx_group_receipts_created ON group_message_receipts (created_at);
