use std::path::PathBuf;

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{
        header::{CACHE_CONTROL, CONTENT_TYPE},
        HeaderMap, StatusCode,
    },
    response::IntoResponse,
    Json,
};
use serde::Serialize;
use tokio::fs;
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{PublicUser, User},
    services::auth_service::{check_rate_limit, AuthContext},
    state::AppState,
};

pub const MAX_AVATAR_BYTES: usize = 512 * 1024;
const MAX_ACTIVE_MEDIA_BYTES_PER_USER: i64 = 100 * 1024 * 1024; // 100 MB active quota per user

#[derive(Debug, Serialize)]
pub struct MediaUploadResponse {
    pub media_id: Uuid,
    pub size_bytes: usize,
}

pub async fn upload_encrypted_media(
    State(state): State<AppState>,
    auth: AuthContext,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Json<MediaUploadResponse>> {
    if body.is_empty() {
        return Err(AppError::Validation("Empty media payload".to_string()));
    }
    if body.len() > state.config.max_media_bytes {
        return Err(AppError::Validation(format!(
            "Media exceeds max size of {} bytes",
            state.config.max_media_bytes
        )));
    }

    check_rate_limit(&state.redis, "media_upload", &auth.user_id.to_string(), 20, 300).await?;

    let used_bytes: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(size_bytes), 0)::BIGINT FROM media_objects WHERE uploader_user_id = $1",
    )
    .bind(auth.user_id)
    .fetch_one(&state.db)
    .await?;

    if used_bytes + (body.len() as i64) > MAX_ACTIVE_MEDIA_BYTES_PER_USER {
        return Err(AppError::RateLimited(
            "Active encrypted media storage quota (100 MB) exceeded".to_string(),
        ));
    }

    let media_id = Uuid::new_v4();
    let dir = PathBuf::from(&state.config.media_storage_dir);
    fs::create_dir_all(&dir)
        .await
        .map_err(|e| AppError::Internal(format!("Failed to create media dir: {e}")))?;

    let file_path = dir.join(media_id.to_string());
    fs::write(&file_path, &body)
        .await
        .map_err(|e| AppError::Internal(format!("Failed to write media file: {e}")))?;

    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream");

    sqlx::query(
        r#"
        INSERT INTO media_objects (id, uploader_user_id, content_type, size_bytes, storage_path)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(media_id)
    .bind(auth.user_id)
    .bind(content_type)
    .bind(body.len() as i64)
    .bind(file_path.to_string_lossy().to_string())
    .execute(&state.db)
    .await?;

    Ok(Json(MediaUploadResponse {
        media_id,
        size_bytes: body.len(),
    }))
}

pub async fn download_encrypted_media(
    State(state): State<AppState>,
    _auth: AuthContext,
    Path(media_id): Path<Uuid>,
) -> AppResult<impl IntoResponse> {
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT content_type, storage_path FROM media_objects WHERE id = $1")
            .bind(media_id)
            .fetch_optional(&state.db)
            .await?;

    let (content_type, storage_path) =
        row.ok_or_else(|| AppError::NotFound("Media not found".to_string()))?;

    let bytes = fs::read(&storage_path)
        .await
        .map_err(|_| AppError::NotFound("Media file missing".to_string()))?;

    let _ = sqlx::query(
        "UPDATE media_objects SET downloaded_at = COALESCE(downloaded_at, now()) WHERE id = $1",
    )
    .bind(media_id)
    .execute(&state.db)
    .await;

    Ok((
        StatusCode::OK,
        [(CONTENT_TYPE, content_type)],
        bytes,
    ))
}

pub fn detect_avatar_format(content_type: &str, bytes: &[u8]) -> AppResult<(&'static str, &'static str)> {
    let ct = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match ct.as_str() {
        "image/jpeg" | "image/jpg" => {
            if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
                Ok(("jpg", "image/jpeg"))
            } else {
                Err(AppError::Validation("Invalid JPEG magic bytes".to_string()))
            }
        }
        "image/webp" => {
            if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                Ok(("webp", "image/webp"))
            } else {
                Err(AppError::Validation("Invalid WebP magic bytes".to_string()))
            }
        }
        _ => Err(AppError::Validation(
            "Content-Type must be image/jpeg or image/webp".to_string(),
        )),
    }
}

pub async fn upload_avatar(
    State(state): State<AppState>,
    auth: AuthContext,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Json<PublicUser>> {
    if body.is_empty() {
        return Err(AppError::Validation("Empty avatar payload".to_string()));
    }
    if body.len() > MAX_AVATAR_BYTES {
        return Err(AppError::Validation(format!(
            "Avatar exceeds max size of {MAX_AVATAR_BYTES} bytes (512 KB)"
        )));
    }

    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (ext, _) = detect_avatar_format(content_type, &body)?;

    let dir = PathBuf::from(&state.config.avatar_storage_dir);
    fs::create_dir_all(&dir)
        .await
        .map_err(|e| AppError::Internal(format!("Failed to create avatar dir: {e}")))?;

    let other_ext = if ext == "jpg" { "webp" } else { "jpg" };
    let _ = fs::remove_file(dir.join(format!("{}.{other_ext}", auth.user_id))).await;

    let filename = format!("{}.{ext}", auth.user_id);
    fs::write(dir.join(&filename), &body)
        .await
        .map_err(|e| AppError::Internal(format!("Failed to write avatar file: {e}")))?;

    let avatar_url = format!(
        "{}/avatars/{}?v={}",
        state.config.public_base_url,
        filename,
        chrono::Utc::now().timestamp()
    );

    let user = sqlx::query_as::<_, User>(
        r#"
        UPDATE users
        SET avatar_url = $2
        WHERE id = $1
        RETURNING id, username, display_name, password_hash, avatar_url, created_at
        "#,
    )
    .bind(auth.user_id)
    .bind(&avatar_url)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(user.into()))
}

pub async fn delete_avatar(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<PublicUser>> {
    let dir = PathBuf::from(&state.config.avatar_storage_dir);
    let _ = fs::remove_file(dir.join(format!("{}.jpg", auth.user_id))).await;
    let _ = fs::remove_file(dir.join(format!("{}.webp", auth.user_id))).await;

    let user = sqlx::query_as::<_, User>(
        r#"
        UPDATE users
        SET avatar_url = NULL
        WHERE id = $1
        RETURNING id, username, display_name, password_hash, avatar_url, created_at
        "#,
    )
    .bind(auth.user_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(user.into()))
}

pub async fn serve_avatar(
    State(state): State<AppState>,
    Path(filename): Path<String>,
) -> AppResult<impl IntoResponse> {
    let (stem, ext) = filename
        .rsplit_once('.')
        .ok_or_else(|| AppError::NotFound("Avatar not found".to_string()))?;

    if stem.is_empty()
        || !stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AppError::NotFound("Avatar not found".to_string()));
    }

    let content_type = match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return Err(AppError::NotFound("Avatar not found".to_string())),
    };

    let path = PathBuf::from(&state.config.avatar_storage_dir).join(&filename);
    let bytes = fs::read(&path)
        .await
        .map_err(|_| AppError::NotFound("Avatar not found".to_string()))?;

    Ok((
        StatusCode::OK,
        [
            (CONTENT_TYPE, content_type),
            (CACHE_CONTROL, "public, max-age=604800"),
        ],
        bytes,
    ))
}
