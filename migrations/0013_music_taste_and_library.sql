CREATE TABLE IF NOT EXISTS user_music_profiles (
    user_id UUID PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    onboarding_completed BOOLEAN NOT NULL DEFAULT FALSE,
    favorite_genres TEXT[] NOT NULL DEFAULT '{}',
    favorite_languages TEXT[] NOT NULL DEFAULT '{}',
    favorite_artists JSONB NOT NULL DEFAULT '[]'::jsonb,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS user_music_likes (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    artwork_url TEXT,
    duration_ms BIGINT NOT NULL DEFAULT 0,
    liked_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, track_id)
);

CREATE INDEX IF NOT EXISTS idx_user_music_likes_user_liked
    ON user_music_likes (user_id, liked_at DESC);

CREATE TABLE IF NOT EXISTS user_music_history (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    artwork_url TEXT,
    duration_ms BIGINT NOT NULL DEFAULT 0,
    listened_ms BIGINT NOT NULL DEFAULT 0,
    completed BOOLEAN NOT NULL DEFAULT FALSE,
    skipped BOOLEAN NOT NULL DEFAULT FALSE,
    source TEXT NOT NULL DEFAULT 'music_tab',
    played_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_user_music_history_user_played
    ON user_music_history (user_id, played_at DESC);

CREATE TABLE IF NOT EXISTS user_artist_affinity (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    artist_key TEXT NOT NULL,
    artist_name TEXT NOT NULL,
    artwork_url TEXT,
    score DOUBLE PRECISION NOT NULL DEFAULT 0,
    play_count INT NOT NULL DEFAULT 0,
    like_count INT NOT NULL DEFAULT 0,
    skip_count INT NOT NULL DEFAULT 0,
    last_interacted_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, artist_key)
);

CREATE TABLE IF NOT EXISTS user_music_offline_index (
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    artwork_url TEXT,
    duration_ms BIGINT NOT NULL DEFAULT 0,
    saved_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (user_id, track_id)
);
