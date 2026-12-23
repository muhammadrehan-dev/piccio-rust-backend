CREATE TABLE IF NOT EXISTS calls (
    id UUID PRIMARY KEY,
    caller_user_id UUID NOT NULL REFERENCES users(id),
    callee_user_id UUID REFERENCES users(id),
    group_id UUID REFERENCES groups(id) ON DELETE SET NULL,
    call_type TEXT NOT NULL,
    mode TEXT NOT NULL,
    status TEXT NOT NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    ended_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_calls_caller ON calls (caller_user_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_calls_callee ON calls (callee_user_id, started_at DESC);

CREATE TABLE IF NOT EXISTS media_objects (
    id UUID PRIMARY KEY,
    uploader_user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    content_type TEXT NOT NULL,
    size_bytes BIGINT NOT NULL,
    storage_path TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
