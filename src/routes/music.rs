use axum::{
    extract::{Path, Query, State},
    Json,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    services::auth_service::AuthContext,
    state::AppState,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoriteArtistDto {
    pub name: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MusicProfileResponse {
    pub onboarding_completed: bool,
    pub favorite_genres: Vec<String>,
    pub favorite_languages: Vec<String>,
    pub favorite_artists: Vec<FavoriteArtistDto>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateMusicProfileRequest {
    #[serde(default)]
    pub favorite_genres: Vec<String>,
    #[serde(default)]
    pub favorite_languages: Vec<String>,
    #[serde(default)]
    pub favorite_artists: Vec<FavoriteArtistDto>,
    #[serde(default = "default_true")]
    pub onboarding_completed: bool,
}

fn default_true() -> bool {
    true
}

pub async fn get_profile(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<MusicProfileResponse>> {
    #[derive(FromRow)]
    struct Row {
        onboarding_completed: bool,
        favorite_genres: Vec<String>,
        favorite_languages: Vec<String>,
        favorite_artists: Value,
        updated_at: DateTime<Utc>,
    }

    let row = sqlx::query_as::<_, Row>(
        r#"
        SELECT onboarding_completed, favorite_genres, favorite_languages, favorite_artists, updated_at
        FROM user_music_profiles
        WHERE user_id = $1
        "#,
    )
    .bind(auth.user_id)
    .fetch_optional(&state.db)
    .await?;

    match row {
        Some(r) => {
            let artists: Vec<FavoriteArtistDto> =
                serde_json::from_value(r.favorite_artists).unwrap_or_default();
            Ok(Json(MusicProfileResponse {
                onboarding_completed: r.onboarding_completed,
                favorite_genres: r.favorite_genres,
                favorite_languages: r.favorite_languages,
                favorite_artists: artists,
                updated_at: r.updated_at,
            }))
        }
        None => Ok(Json(MusicProfileResponse {
            onboarding_completed: false,
            favorite_genres: vec![],
            favorite_languages: vec![],
            favorite_artists: vec![],
            updated_at: Utc::now(),
        })),
    }
}

pub async fn update_profile(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<UpdateMusicProfileRequest>,
) -> AppResult<Json<MusicProfileResponse>> {
    let artists_json = serde_json::to_value(&req.favorite_artists)
        .map_err(|e| AppError::Validation(format!("Invalid favorite_artists: {e}")))?;

    let updated_at: DateTime<Utc> = sqlx::query_scalar(
        r#"
        INSERT INTO user_music_profiles (
            user_id, onboarding_completed, favorite_genres, favorite_languages, favorite_artists, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, NOW())
        ON CONFLICT (user_id)
        DO UPDATE SET
            onboarding_completed = EXCLUDED.onboarding_completed,
            favorite_genres = EXCLUDED.favorite_genres,
            favorite_languages = EXCLUDED.favorite_languages,
            favorite_artists = EXCLUDED.favorite_artists,
            updated_at = NOW()
        RETURNING updated_at
        "#,
    )
    .bind(auth.user_id)
    .bind(req.onboarding_completed)
    .bind(&req.favorite_genres)
    .bind(&req.favorite_languages)
    .bind(&artists_json)
    .fetch_one(&state.db)
    .await?;

    // Seed each selected artist into user_artist_affinity with score >= 10.0
    for artist in &req.favorite_artists {
        let key = artist.name.trim().to_lowercase();
        if key.is_empty() {
            continue;
        }
        sqlx::query(
            r#"
            INSERT INTO user_artist_affinity (
                user_id, artist_key, artist_name, artwork_url, score, last_interacted_at
            )
            VALUES ($1, $2, $3, $4, 10.0, NOW())
            ON CONFLICT (user_id, artist_key)
            DO UPDATE SET
                artist_name = EXCLUDED.artist_name,
                artwork_url = COALESCE(EXCLUDED.artwork_url, user_artist_affinity.artwork_url),
                score = GREATEST(user_artist_affinity.score, 10.0),
                last_interacted_at = NOW()
            "#,
        )
        .bind(auth.user_id)
        .bind(&key)
        .bind(artist.name.trim())
        .bind(artist.artwork_url.as_deref())
        .execute(&state.db)
        .await?;
    }

    Ok(Json(MusicProfileResponse {
        onboarding_completed: req.onboarding_completed,
        favorite_genres: req.favorite_genres,
        favorite_languages: req.favorite_languages,
        favorite_artists: req.favorite_artists,
        updated_at,
    }))
}

#[derive(Debug, Deserialize)]
pub struct TrackPayload {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub duration_ms: i64,
}

#[derive(Debug, Deserialize)]
pub struct PlayEventRequest {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub listened_ms: i64,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub skipped: bool,
    pub source: Option<String>,
}

pub async fn record_play_event(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<PlayEventRequest>,
) -> AppResult<Json<Value>> {
    if req.track_id.trim().is_empty() || req.artist.trim().is_empty() {
        return Err(AppError::Validation(
            "track_id and artist are required".to_string(),
        ));
    }

    let source = req
        .source
        .as_deref()
        .filter(|s| matches!(*s, "music_tab" | "jam" | "search" | "radio" | "offline"))
        .unwrap_or("music_tab");

    let event_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO user_music_history (
            id, user_id, track_id, title, artist, artwork_url,
            duration_ms, listened_ms, completed, skipped, source
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        "#,
    )
    .bind(event_id)
    .bind(auth.user_id)
    .bind(req.track_id.trim())
    .bind(req.title.trim())
    .bind(req.artist.trim())
    .bind(req.artwork_url.as_deref())
    .bind(req.duration_ms)
    .bind(req.listened_ms)
    .bind(req.completed)
    .bind(req.skipped)
    .bind(source)
    .execute(&state.db)
    .await?;

    // Keep latest 1,000 history rows per user
    let _ = sqlx::query(
        r#"
        DELETE FROM user_music_history
        WHERE user_id = $1
          AND id NOT IN (
              SELECT id FROM user_music_history
              WHERE user_id = $1
              ORDER BY played_at DESC
              LIMIT 1000
          )
        "#,
    )
    .bind(auth.user_id)
    .execute(&state.db)
    .await;

    // Update artist affinity
    let artist_key = req.artist.trim().to_lowercase();
    let (delta, play_inc, skip_inc): (f64, i32, i32) = if req.completed {
        (2.0, 1, 0)
    } else if req.skipped {
        (-1.5, 0, 1)
    } else if req.listened_ms >= 20_000 {
        (0.5, 1, 0)
    } else {
        (0.0, 0, 0)
    };

    if delta != 0.0 || play_inc > 0 || skip_inc > 0 {
        sqlx::query(
            r#"
            INSERT INTO user_artist_affinity (
                user_id, artist_key, artist_name, artwork_url,
                score, play_count, skip_count, last_interacted_at
            )
            VALUES ($1, $2, $3, $4, GREATEST(-5.0, $5), $6, $7, NOW())
            ON CONFLICT (user_id, artist_key)
            DO UPDATE SET
                artist_name = EXCLUDED.artist_name,
                artwork_url = COALESCE(EXCLUDED.artwork_url, user_artist_affinity.artwork_url),
                score = GREATEST(-5.0, user_artist_affinity.score + $5),
                play_count = user_artist_affinity.play_count + $6,
                skip_count = user_artist_affinity.skip_count + $7,
                last_interacted_at = NOW()
            "#,
        )
        .bind(auth.user_id)
        .bind(&artist_key)
        .bind(req.artist.trim())
        .bind(req.artwork_url.as_deref())
        .bind(delta)
        .bind(play_inc)
        .bind(skip_inc)
        .execute(&state.db)
        .await?;
    }

    Ok(Json(json!({ "ok": true, "id": event_id })))
}

#[derive(Debug, Deserialize)]
pub struct PaginationQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize, FromRow)]
pub struct HistoryItemDto {
    pub id: Uuid,
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub duration_ms: i64,
    pub listened_ms: i64,
    pub completed: bool,
    pub skipped: bool,
    pub source: String,
    pub played_at: DateTime<Utc>,
}

pub async fn list_history(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(q): Query<PaginationQuery>,
) -> AppResult<Json<Value>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let offset = q.offset.unwrap_or(0).max(0);

    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_music_history WHERE user_id = $1")
        .bind(auth.user_id)
        .fetch_one(&state.db)
        .await?;

    let items = sqlx::query_as::<_, HistoryItemDto>(
        r#"
        SELECT id, track_id, title, artist, artwork_url, duration_ms, listened_ms,
               completed, skipped, source, played_at
        FROM user_music_history
        WHERE user_id = $1
        ORDER BY played_at DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(auth.user_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(json!({ "items": items, "total": total })))
}

pub async fn clear_history(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<Value>> {
    sqlx::query("DELETE FROM user_music_history WHERE user_id = $1")
        .bind(auth.user_id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete_history_item(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> AppResult<Json<Value>> {
    sqlx::query("DELETE FROM user_music_history WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(auth.user_id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Serialize, FromRow)]
pub struct LikedTrackDto {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub duration_ms: i64,
    pub liked_at: DateTime<Utc>,
}

pub async fn list_likes(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(q): Query<PaginationQuery>,
) -> AppResult<Json<Value>> {
    let limit = q.limit.unwrap_or(200).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);

    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_music_likes WHERE user_id = $1")
        .bind(auth.user_id)
        .fetch_one(&state.db)
        .await?;

    let items = sqlx::query_as::<_, LikedTrackDto>(
        r#"
        SELECT track_id, title, artist, artwork_url, duration_ms, liked_at
        FROM user_music_likes
        WHERE user_id = $1
        ORDER BY liked_at DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(auth.user_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(json!({ "items": items, "total": total })))
}

pub async fn like_track(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<TrackPayload>,
) -> AppResult<Json<Value>> {
    let existed: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM user_music_likes WHERE user_id = $1 AND track_id = $2",
    )
    .bind(auth.user_id)
    .bind(req.track_id.trim())
    .fetch_optional(&state.db)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO user_music_likes (user_id, track_id, title, artist, artwork_url, duration_ms, liked_at)
        VALUES ($1, $2, $3, $4, $5, $6, NOW())
        ON CONFLICT (user_id, track_id)
        DO UPDATE SET
            title = EXCLUDED.title,
            artist = EXCLUDED.artist,
            artwork_url = COALESCE(EXCLUDED.artwork_url, user_music_likes.artwork_url),
            duration_ms = EXCLUDED.duration_ms
        "#,
    )
    .bind(auth.user_id)
    .bind(req.track_id.trim())
    .bind(req.title.trim())
    .bind(req.artist.trim())
    .bind(req.artwork_url.as_deref())
    .bind(req.duration_ms)
    .execute(&state.db)
    .await?;

    if existed.is_none() {
        let artist_key = req.artist.trim().to_lowercase();
        sqlx::query(
            r#"
            INSERT INTO user_artist_affinity (
                user_id, artist_key, artist_name, artwork_url, score, like_count, last_interacted_at
            )
            VALUES ($1, $2, $3, $4, 5.0, 1, NOW())
            ON CONFLICT (user_id, artist_key)
            DO UPDATE SET
                artist_name = EXCLUDED.artist_name,
                artwork_url = COALESCE(EXCLUDED.artwork_url, user_artist_affinity.artwork_url),
                score = user_artist_affinity.score + 5.0,
                like_count = user_artist_affinity.like_count + 1,
                last_interacted_at = NOW()
            "#,
        )
        .bind(auth.user_id)
        .bind(&artist_key)
        .bind(req.artist.trim())
        .bind(req.artwork_url.as_deref())
        .execute(&state.db)
        .await?;
    }

    Ok(Json(json!({ "ok": true })))
}

pub async fn unlike_track(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(track_id): Path<String>,
) -> AppResult<Json<Value>> {
    let deleted_artist: Option<String> = sqlx::query_scalar(
        "DELETE FROM user_music_likes WHERE user_id = $1 AND track_id = $2 RETURNING artist",
    )
    .bind(auth.user_id)
    .bind(&track_id)
    .fetch_optional(&state.db)
    .await?;

    if let Some(artist) = deleted_artist {
        let artist_key = artist.trim().to_lowercase();
        let _ = sqlx::query(
            r#"
            UPDATE user_artist_affinity
            SET score = GREATEST(-5.0, score - 3.0),
                like_count = GREATEST(0, like_count - 1)
            WHERE user_id = $1 AND artist_key = $2
            "#,
        )
        .bind(auth.user_id)
        .bind(&artist_key)
        .execute(&state.db)
        .await;
    }

    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Serialize, FromRow)]
pub struct OfflineTrackDto {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub duration_ms: i64,
    pub saved_at: DateTime<Utc>,
}

pub async fn list_offline(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<Value>> {
    let items = sqlx::query_as::<_, OfflineTrackDto>(
        r#"
        SELECT track_id, title, artist, artwork_url, duration_ms, saved_at
        FROM user_music_offline_index
        WHERE user_id = $1
        ORDER BY saved_at DESC
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({ "items": items })))
}

pub async fn save_offline_meta(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<TrackPayload>,
) -> AppResult<Json<Value>> {
    sqlx::query(
        r#"
        INSERT INTO user_music_offline_index (user_id, track_id, title, artist, artwork_url, duration_ms, saved_at)
        VALUES ($1, $2, $3, $4, $5, $6, NOW())
        ON CONFLICT (user_id, track_id)
        DO UPDATE SET
            title = EXCLUDED.title,
            artist = EXCLUDED.artist,
            artwork_url = COALESCE(EXCLUDED.artwork_url, user_music_offline_index.artwork_url),
            duration_ms = EXCLUDED.duration_ms
        "#,
    )
    .bind(auth.user_id)
    .bind(req.track_id.trim())
    .bind(req.title.trim())
    .bind(req.artist.trim())
    .bind(req.artwork_url.as_deref())
    .bind(req.duration_ms)
    .execute(&state.db)
    .await?;

    Ok(Json(json!({ "ok": true })))
}

pub async fn delete_offline_meta(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(track_id): Path<String>,
) -> AppResult<Json<Value>> {
    sqlx::query("DELETE FROM user_music_offline_index WHERE user_id = $1 AND track_id = $2")
        .bind(auth.user_id)
        .bind(&track_id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Serialize, FromRow)]
pub struct TopArtistDto {
    pub name: String,
    pub artwork_url: Option<String>,
    pub score: f64,
}

#[derive(Debug, Serialize, FromRow)]
pub struct FeedTrackDto {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub duration_ms: i64,
}

pub async fn get_feed(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<Value>> {
    #[derive(FromRow)]
    struct ProfileRow {
        onboarding_completed: bool,
        favorite_genres: Vec<String>,
        favorite_languages: Vec<String>,
    }

    let profile = sqlx::query_as::<_, ProfileRow>(
        "SELECT onboarding_completed, favorite_genres, favorite_languages FROM user_music_profiles WHERE user_id = $1",
    )
    .bind(auth.user_id)
    .fetch_optional(&state.db)
    .await?;

    let (onboarding_completed, genres, languages) = match profile {
        Some(p) => (p.onboarding_completed, p.favorite_genres, p.favorite_languages),
        None => (false, vec![], vec![]),
    };

    // 1. Top artists with 30-day recency decay
    let top_artists = sqlx::query_as::<_, TopArtistDto>(
        r#"
        SELECT
            artist_name AS name,
            artwork_url,
            ROUND((score * EXP(-EXTRACT(EPOCH FROM (NOW() - last_interacted_at)) / (30.0 * 86400.0)))::numeric, 2)::float8 AS score
        FROM user_artist_affinity
        WHERE user_id = $1 AND score > 0
        ORDER BY score DESC
        LIMIT 10
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;

    // 2. Listen Again: distinct recently completed or liked tracks (top 12)
    let listen_again = sqlx::query_as::<_, FeedTrackDto>(
        r#"
        SELECT track_id, title, artist, artwork_url, duration_ms
        FROM (
            SELECT DISTINCT ON (track_id)
                track_id, title, artist, artwork_url, duration_ms, ts
            FROM (
                SELECT track_id, title, artist, artwork_url, duration_ms, played_at AS ts
                FROM user_music_history
                WHERE user_id = $1 AND completed = TRUE
                UNION ALL
                SELECT track_id, title, artist, artwork_url, duration_ms, liked_at AS ts
                FROM user_music_likes
                WHERE user_id = $1
            ) combined
            ORDER BY track_id, ts DESC
        ) deduped
        ORDER BY ts DESC
        LIMIT 12
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;

    // 3. Collaborative filtering: users sharing >= 2 liked tracks or top artists
    let collaborative_picks = sqlx::query_as::<_, FeedTrackDto>(
        r#"
        WITH my_likes AS (
            SELECT track_id FROM user_music_likes WHERE user_id = $1
        ),
        my_artists AS (
            SELECT artist_key FROM user_artist_affinity WHERE user_id = $1 AND score > 0
        ),
        similar_users AS (
            SELECT u_id
            FROM (
                SELECT l.user_id AS u_id, COUNT(*) AS overlap
                FROM user_music_likes l
                JOIN my_likes ml ON ml.track_id = l.track_id
                WHERE l.user_id <> $1
                GROUP BY l.user_id
                UNION ALL
                SELECT a.user_id AS u_id, COUNT(*) AS overlap
                FROM user_artist_affinity a
                JOIN my_artists ma ON ma.artist_key = a.artist_key
                WHERE a.user_id <> $1 AND a.score > 0
                GROUP BY a.user_id
            ) s
            GROUP BY u_id
            HAVING SUM(overlap) >= 2
            LIMIT 50
        ),
        candidate_tracks AS (
            SELECT l.track_id, l.title, l.artist, l.artwork_url, l.duration_ms, 2 AS weight
            FROM user_music_likes l
            JOIN similar_users su ON su.u_id = l.user_id
            UNION ALL
            SELECT h.track_id, h.title, h.artist, h.artwork_url, h.duration_ms, 1 AS weight
            FROM user_music_history h
            JOIN similar_users su ON su.u_id = h.user_id
            WHERE h.completed = TRUE
        )
        SELECT
            c.track_id,
            MAX(c.title) AS title,
            MAX(c.artist) AS artist,
            MAX(c.artwork_url) AS artwork_url,
            MAX(c.duration_ms) AS duration_ms
        FROM candidate_tracks c
        WHERE NOT EXISTS (
            SELECT 1 FROM user_music_history mh WHERE mh.user_id = $1 AND mh.track_id = c.track_id
        )
        GROUP BY c.track_id
        ORDER BY SUM(c.weight) DESC
        LIMIT 15
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;

    // 4. Seed queries & Daily Mixes built from top_artists + genres + languages
    let mut quick_picks_seeds = Vec::new();
    if let Some(a1) = top_artists.first() {
        quick_picks_seeds.push(json!({
            "query": format!("{} top songs", a1.name),
            "reason": format!("Because you like {}", a1.name),
            "weight": 0.45
        }));
    }
    let genre_lang_query = match (genres.first(), languages.first()) {
        (Some(g), Some(l)) => format!("{l} {g} hits"),
        (Some(g), None) => format!("{g} top hits"),
        (None, Some(l)) => format!("{l} trending songs"),
        (None, None) => "trending chill pop hits".to_string(),
    };
    quick_picks_seeds.push(json!({
        "query": genre_lang_query,
        "reason": "Based on your genres",
        "weight": 0.35
    }));
    if let Some(a2) = top_artists.get(1) {
        quick_picks_seeds.push(json!({
            "query": format!("{} acoustic", a2.name),
            "reason": "Trending in your taste",
            "weight": 0.20
        }));
    }

    let mix1_sub = if top_artists.len() >= 2 {
        format!("{}, {} & more", top_artists[0].name, top_artists[1].name)
    } else if let Some(a1) = top_artists.first() {
        format!("{} & similar artists", a1.name)
    } else {
        "Your top artists & favorites".to_string()
    };
    let mix1_seeds: Vec<String> = top_artists
        .iter()
        .take(3)
        .map(|a| format!("{} songs", a.name))
        .collect();

    let daily_mixes = vec![
        json!({
            "id": "daily_mix_1",
            "title": "Daily Mix 1",
            "subtitle": mix1_sub,
            "seed_queries": if mix1_seeds.is_empty() { vec!["top pop hits".to_string()] } else { mix1_seeds }
        }),
        json!({
            "id": "daily_mix_2",
            "title": "Daily Mix 2",
            "subtitle": if genres.is_empty() { "Lo-Fi, Chill & Late Night".to_string() } else { genres.iter().take(3).cloned().collect::<Vec<_>>().join(", ") },
            "seed_queries": [genre_lang_query, "lofi chill beats".to_string()]
        }),
        json!({
            "id": "discover_weekly",
            "title": "Discover Weekly",
            "subtitle": "Fresh tracks picked for your taste",
            "seed_queries": [
                top_artists.first().map(|a| format!("similar to {}", a.name)).unwrap_or_else(|| "new indie pop 2026".to_string()),
                languages.first().map(|l| format!("new {l} songs 2026")).unwrap_or_else(|| "new acoustic hits".to_string())
            ]
        }),
    ];

    let because_you_listened_to = listen_again.first().map(|t| {
        json!({
            "anchor_artist": t.artist,
            "anchor_track": t.title,
            "seed_query": format!("songs similar to {} {}", t.artist, t.title)
        })
    });

    let liked_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_music_likes WHERE user_id = $1")
        .bind(auth.user_id)
        .fetch_one(&state.db)
        .await?;
    let history_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_music_history WHERE user_id = $1")
            .bind(auth.user_id)
            .fetch_one(&state.db)
            .await?;
    let offline_saved_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_music_offline_index WHERE user_id = $1")
            .bind(auth.user_id)
            .fetch_one(&state.db)
            .await?;

    Ok(Json(json!({
        "onboarding_completed": onboarding_completed,
        "top_artists": top_artists,
        "listen_again": listen_again,
        "quick_picks_seeds": quick_picks_seeds,
        "daily_mixes": daily_mixes,
        "because_you_listened_to": because_you_listened_to,
        "collaborative_picks": collaborative_picks,
        "stats": {
            "liked_count": liked_count,
            "history_count": history_count,
            "offline_saved_count": offline_saved_count
        }
    })))
}
