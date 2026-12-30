ALTER TABLE group_members
    ADD COLUMN IF NOT EXISTS poker_chips BIGINT NOT NULL DEFAULT 20000;

CREATE TABLE IF NOT EXISTS poker_transfers (
    id UUID PRIMARY KEY,
    group_id UUID NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    from_user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    to_user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    amount BIGINT NOT NULL CHECK (amount > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_poker_transfers_group ON poker_transfers (group_id, created_at DESC);
