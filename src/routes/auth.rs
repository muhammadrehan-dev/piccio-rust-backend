use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{Device, PublicUser, User},
    services::auth_service::{
        check_rate_limit, create_access_token, generate_recovery_codes, generate_refresh_token,
        generate_totp_secret, hash_password, hash_token, store_refresh_token, verify_password,
        verify_totp_code, AuthContext,
    },
    services::social_service,
    state::AppState,
};

fn extract_client_ip(headers: &HeaderMap) -> String {
    if let Some(ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
        return ip.trim().to_string();
    }
    if let Some(fwd) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(last) = fwd.split(',').next_back() {
            return last.trim().to_string();
        }
    }
    "local".to_string()
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub display_name: Option<String>,
    pub password: String,
    pub device_name: Option<String>,
    pub platform: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    pub totp_code: Option<String>,
    pub recovery_code: Option<String>,
    pub device_id: Option<Uuid>,
    pub device_name: Option<String>,
    pub platform: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub user: PublicUser,
    pub device_id: Uuid,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    pub q: String,
}

#[derive(Debug, Deserialize)]
pub struct PushTokenRequest {
    pub push_token: String,
}

pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> AppResult<Json<AuthResponse>> {
    let client_ip = extract_client_ip(&headers);
    check_rate_limit(&state.redis, "auth_register", &client_ip, 30, 60).await?;

    let username = req.username.trim().to_lowercase();
    if username.len() < 3
        || username.len() > 32
        || !username
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'))
    {
        return Err(AppError::Validation(
            "Username must be 3-32 chars (a-z, 0-9, _, ., -)".to_string(),
        ));
    }
    if req.password.len() < 8 {
        return Err(AppError::Validation(
            "Password must be at least 8 characters".to_string(),
        ));
    }

    let exists: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE username = $1")
        .bind(&username)
        .fetch_optional(&state.db)
        .await?;
    if exists.is_some() {
        return Err(AppError::Conflict("Username already taken".to_string()));
    }

    let user_id = Uuid::new_v4();
    let device_id = Uuid::new_v4();
    let display_name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&username)
        .to_string();
    let password_hash = hash_password(&req.password)?;

    let mut tx = state.db.begin().await?;
    let user = sqlx::query_as::<_, User>(
        r#"
        INSERT INTO users (id, username, display_name, password_hash)
        VALUES ($1, $2, $3, $4)
        RETURNING id, username, display_name, password_hash, avatar_url, created_at
        "#,
    )
    .bind(user_id)
    .bind(&username)
    .bind(&display_name)
    .bind(&password_hash)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO devices (id, user_id, device_name, platform)
        VALUES ($1, $2, $3, $4)
        "#,
    )
    .bind(device_id)
    .bind(user_id)
    .bind(req.device_name.as_deref().unwrap_or("Primary Device"))
    .bind(req.platform.as_deref().unwrap_or("flutter"))
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let access_token = create_access_token(user_id, device_id, &username, &state.config)?;
    let (refresh_raw, refresh_hash) = generate_refresh_token();
    store_refresh_token(
        &state.db,
        user_id,
        device_id,
        &refresh_hash,
        state.config.jwt_refresh_ttl_seconds,
    )
    .await?;

    Ok(Json(AuthResponse {
        user: user.into(),
        device_id,
        access_token,
        refresh_token: refresh_raw,
        expires_in: state.config.jwt_access_ttl_seconds,
    }))
}

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> AppResult<Json<AuthResponse>> {
    let client_ip = extract_client_ip(&headers);
    check_rate_limit(&state.redis, "auth_login", &client_ip, 30, 60).await?;

    let username = req.username.trim().to_lowercase();
    let user = match sqlx::query_as::<_, User>(
        "SELECT id, username, display_name, password_hash, avatar_url, created_at FROM users WHERE username = $1",
    )
    .bind(&username)
    .fetch_optional(&state.db)
    .await?
    {
        Some(u) => u,
        None => {
            tracing::warn!(username = %username, ip = %client_ip, "Failed login attempt (unknown user)");
            return Err(AppError::Unauthorized(
                "Invalid username or password".to_string(),
            ));
        }
    };

    if !verify_password(&req.password, &user.password_hash)? {
        tracing::warn!(username = %username, ip = %client_ip, "Failed login attempt (bad password)");
        return Err(AppError::Unauthorized(
            "Invalid username or password".to_string(),
        ));
    }

    // Verify 2FA TOTP or recovery code if enabled on this account
    let (totp_enabled, totp_secret, recovery_hashes): (bool, Option<String>, Vec<String>) =
        sqlx::query_as("SELECT totp_enabled, totp_secret, totp_recovery_hashes FROM users WHERE id = $1")
            .bind(user.id)
            .fetch_one(&state.db)
            .await?;

    if totp_enabled {
        let Some(ref secret) = totp_secret else {
            return Err(AppError::Internal("2FA enabled without secret".to_string()));
        };
        check_rate_limit(&state.redis, "totp_login", &user.id.to_string(), 5, 300).await?;

        let maybe_recovery = req.recovery_code.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let maybe_totp = req.totp_code.as_deref().map(str::trim).filter(|s| !s.is_empty());

        if let Some(rc) = maybe_recovery {
            let rc_hash = hash_token(&rc.to_ascii_uppercase());
            if !recovery_hashes.contains(&rc_hash) {
                tracing::warn!(username = %username, ip = %client_ip, "Failed login attempt (bad 2FA recovery code)");
                return Err(AppError::Unauthorized("Invalid 2FA recovery code".to_string()));
            }
            sqlx::query(
                "UPDATE users SET totp_recovery_hashes = array_remove(totp_recovery_hashes, $2) WHERE id = $1",
            )
            .bind(user.id)
            .bind(&rc_hash)
            .execute(&state.db)
            .await?;
        } else if let Some(code) = maybe_totp {
            let rc_hash = hash_token(&code.to_ascii_uppercase());
            if recovery_hashes.contains(&rc_hash) {
                sqlx::query(
                    "UPDATE users SET totp_recovery_hashes = array_remove(totp_recovery_hashes, $2) WHERE id = $1",
                )
                .bind(user.id)
                .bind(&rc_hash)
                .execute(&state.db)
                .await?;
            } else if !verify_totp_code(secret, code) {
                tracing::warn!(username = %username, ip = %client_ip, "Failed login attempt (bad 2FA code)");
                return Err(AppError::Unauthorized(
                    "Invalid 2FA authenticator code".to_string(),
                ));
            }
        } else {
            return Err(AppError::TotpRequired(
                "2FA authenticator code required".to_string(),
            ));
        }
    }

    let device_id = if let Some(did) = req.device_id {
        let owned: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM devices WHERE id = $1 AND user_id = $2")
                .bind(did)
                .bind(user.id)
                .fetch_optional(&state.db)
                .await?;
        if owned.is_some() {
            sqlx::query("UPDATE devices SET last_seen_at = now() WHERE id = $1")
                .bind(did)
                .execute(&state.db)
                .await?;
            did
        } else {
            create_device(
                &state,
                user.id,
                req.device_name.as_deref(),
                req.platform.as_deref(),
            )
            .await?
        }
    } else {
        create_device(
            &state,
            user.id,
            req.device_name.as_deref(),
            req.platform.as_deref(),
        )
        .await?
    };

    let access_token = create_access_token(user.id, device_id, &user.username, &state.config)?;
    let (refresh_raw, refresh_hash) = generate_refresh_token();
    store_refresh_token(
        &state.db,
        user.id,
        device_id,
        &refresh_hash,
        state.config.jwt_refresh_ttl_seconds,
    )
    .await?;

    // Single active device per platform class:
    // - Web login revokes only previous web sessions (keeps mobile + E2EE keys intact)
    // - Mobile login revokes only previous mobile sessions (keeps web companion intact)
    let is_web_login = req.platform.as_deref() == Some("web");
    let old_device_ids: Vec<(Uuid,)> = if is_web_login {
        sqlx::query_as(
            "DELETE FROM devices WHERE user_id = $1 AND id <> $2 AND platform = 'web' RETURNING id",
        )
        .bind(user.id)
        .bind(device_id)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as(
            "DELETE FROM devices WHERE user_id = $1 AND id <> $2 AND platform <> 'web' RETURNING id",
        )
        .bind(user.id)
        .bind(device_id)
        .fetch_all(&state.db)
        .await?
    };

    for (old_id,) in old_device_ids {
        state.ws_registry.revoke_device(user.id, old_id);
    }

    Ok(Json(AuthResponse {
        user: user.into(),
        device_id,
        access_token,
        refresh_token: refresh_raw,
        expires_in: state.config.jwt_access_ttl_seconds,
    }))
}

async fn create_device(
    state: &AppState,
    user_id: Uuid,
    device_name: Option<&str>,
    platform: Option<&str>,
) -> AppResult<Uuid> {
    let device_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO devices (id, user_id, device_name, platform)
        VALUES ($1, $2, $3, $4)
        "#,
    )
    .bind(device_id)
    .bind(user_id)
    .bind(device_name.unwrap_or("Flutter Device"))
    .bind(platform.unwrap_or("flutter"))
    .execute(&state.db)
    .await?;
    Ok(device_id)
}

pub async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RefreshRequest>,
) -> AppResult<Json<AuthResponse>> {
    let client_ip = extract_client_ip(&headers);
    check_rate_limit(&state.redis, "auth_refresh", &client_ip, 60, 60).await?;

    let token_hash = hash_token(&req.refresh_token);

    #[derive(sqlx::FromRow)]
    struct RefreshRow {
        user_id: Uuid,
        device_id: Uuid,
        was_revoked: bool,
        is_expired: bool,
    }

    // Atomic single-query rotation + reuse detection
    let row = sqlx::query_as::<_, RefreshRow>(
        r#"
        WITH tok AS (
            SELECT id, user_id, device_id,
                   (revoked_at IS NOT NULL) AS was_revoked,
                   (expires_at <= now()) AS is_expired
            FROM refresh_tokens
            WHERE token_hash = $1
            FOR UPDATE
        ),
        mark AS (
            UPDATE refresh_tokens
            SET revoked_at = now()
            WHERE id IN (SELECT id FROM tok WHERE NOT was_revoked AND NOT is_expired)
        )
        SELECT user_id, device_id, was_revoked, is_expired FROM tok
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::Unauthorized("Invalid or expired refresh token".to_string()))?;

    if row.was_revoked {
        // Refresh token reuse detected -> revoke entire device session immediately
        tracing::warn!(user_id = %row.user_id, device_id = %row.device_id, "Refresh token reuse detected; revoking device session");
        let _ = sqlx::query("DELETE FROM devices WHERE id = $1")
            .bind(row.device_id)
            .execute(&state.db)
            .await;
        state.ws_registry.revoke_device(row.user_id, row.device_id);
        return Err(AppError::Unauthorized(
            "Refresh token reuse detected; session revoked".to_string(),
        ));
    }

    if row.is_expired {
        return Err(AppError::Unauthorized(
            "Invalid or expired refresh token".to_string(),
        ));
    }

    let user = sqlx::query_as::<_, User>(
        "SELECT id, username, display_name, password_hash, avatar_url, created_at FROM users WHERE id = $1",
    )
    .bind(row.user_id)
    .fetch_one(&state.db)
    .await?;

    let access_token =
        create_access_token(user.id, row.device_id, &user.username, &state.config)?;
    let (refresh_raw, new_hash) = generate_refresh_token();
    store_refresh_token(
        &state.db,
        user.id,
        row.device_id,
        &new_hash,
        state.config.jwt_refresh_ttl_seconds,
    )
    .await?;

    Ok(Json(AuthResponse {
        user: user.into(),
        device_id: row.device_id,
        access_token,
        refresh_token: refresh_raw,
        expires_in: state.config.jwt_access_ttl_seconds,
    }))
}

pub async fn me(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<PublicUser>> {
    let user = sqlx::query_as::<_, User>(
        "SELECT id, username, display_name, password_hash, avatar_url, created_at FROM users WHERE id = $1",
    )
    .bind(auth.user_id)
    .fetch_one(&state.db)
    .await?;

    Ok(Json(user.into()))
}

pub async fn search_users(
    State(state): State<AppState>,
    _auth: AuthContext,
    Query(query): Query<SearchQuery>,
) -> AppResult<Json<Vec<PublicUser>>> {
    let pattern = format!("%{}%", query.q.trim().to_lowercase());
    let users = sqlx::query_as::<_, User>(
        r#"
        SELECT id, username, display_name, password_hash, avatar_url, created_at
        FROM users
        WHERE username ILIKE $1 OR display_name ILIKE $1
        ORDER BY username ASC
        LIMIT 25
        "#,
    )
    .bind(pattern)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(users.into_iter().map(Into::into).collect()))
}

pub async fn update_push_token(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<PushTokenRequest>,
) -> AppResult<Json<serde_json::Value>> {
    sqlx::query("UPDATE devices SET push_token = $1 WHERE id = $2")
        .bind(&req.push_token)
        .bind(auth.device_id)
        .execute(&state.db)
        .await?;

    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
pub struct UpdateProfileRequest {
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DeviceSummary {
    pub id: Uuid,
    pub device_name: String,
    pub platform: String,
    pub last_seen_at: chrono::DateTime<chrono::Utc>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub is_current: bool,
}

pub async fn logout(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<serde_json::Value>> {
    sqlx::query(
        r#"
        UPDATE refresh_tokens
        SET revoked_at = now()
        WHERE user_id = $1 AND device_id = $2 AND revoked_at IS NULL
        "#,
    )
    .bind(auth.user_id)
    .bind(auth.device_id)
    .execute(&state.db)
    .await?;

    sqlx::query("UPDATE devices SET push_token = NULL WHERE id = $1")
        .bind(auth.device_id)
        .execute(&state.db)
        .await?;

    state.ws_registry.unregister_device(auth.user_id, auth.device_id);
    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn update_me(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<UpdateProfileRequest>,
) -> AppResult<Json<PublicUser>> {
    let display_name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(dn) = display_name {
        if dn.len() > 64 {
            return Err(AppError::Validation(
                "display_name must be at most 64 characters".to_string(),
            ));
        }
    }

    let user = sqlx::query_as::<_, User>(
        r#"
        UPDATE users
        SET display_name = COALESCE($2, display_name),
            avatar_url = COALESCE($3, avatar_url)
        WHERE id = $1
        RETURNING id, username, display_name, password_hash, avatar_url, created_at
        "#,
    )
    .bind(auth.user_id)
    .bind(display_name)
    .bind(req.avatar_url.as_deref())
    .fetch_one(&state.db)
    .await?;

    Ok(Json(user.into()))
}

pub async fn list_devices(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<Vec<DeviceSummary>>> {
    let devices = sqlx::query_as::<_, Device>(
        r#"
        SELECT id, user_id, device_name, platform, push_token, last_seen_at, created_at
        FROM devices
        WHERE user_id = $1
        ORDER BY last_seen_at DESC
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;

    let list = devices
        .into_iter()
        .map(|d| DeviceSummary {
            is_current: d.id == auth.device_id,
            id: d.id,
            device_name: d.device_name,
            platform: d.platform,
            last_seen_at: d.last_seen_at,
            created_at: d.created_at,
        })
        .collect();

    Ok(Json(list))
}

pub async fn delete_device(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    let deleted = sqlx::query("DELETE FROM devices WHERE id = $1 AND user_id = $2")
        .bind(device_id)
        .bind(auth.user_id)
        .execute(&state.db)
        .await?;

    if deleted.rows_affected() == 0 {
        return Err(AppError::NotFound("Device not found".to_string()));
    }

    state.ws_registry.unregister_device(auth.user_id, device_id);
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Debug, Serialize)]
pub struct UserPresenceResponse {
    pub user_id: Uuid,
    pub is_online: bool,
    pub last_seen_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub async fn get_user_presence(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(user_id): Path<Uuid>,
) -> AppResult<Json<UserPresenceResponse>> {
    if social_service::is_blocked_either_way(&state.db, auth.user_id, user_id).await? {
        return Ok(Json(UserPresenceResponse {
            user_id,
            is_online: false,
            last_seen_at: None,
        }));
    }
    let is_online = state.ws_registry.is_user_online(user_id);
    let last_seen_at = if is_online {
        None
    } else {
        let ts = sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            "SELECT last_seen_at FROM users WHERE id = $1",
        )
        .bind(user_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".to_string()))?;
        Some(ts)
    };

    Ok(Json(UserPresenceResponse {
        user_id,
        is_online,
        last_seen_at,
    }))
}

pub async fn revoke_queued_message(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(message_id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    let res = sqlx::query(
        "DELETE FROM offline_messages WHERE id = $1 AND sender_user_id = $2 AND delivered_at IS NULL",
    )
    .bind(message_id)
    .bind(auth.user_id)
    .execute(&state.db)
    .await?;

    Ok(Json(serde_json::json!({
        "ok": true,
        "purged_from_queue": res.rows_affected() > 0
    })))
}

#[derive(Debug, Deserialize)]
pub struct TotpCodeRequest {
    pub code: String,
}

#[derive(Debug, Deserialize)]
pub struct TotpDisableRequest {
    pub password: String,
    pub code: String,
}

pub async fn totp_status(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<serde_json::Value>> {
    let enabled: bool = sqlx::query_scalar("SELECT totp_enabled FROM users WHERE id = $1")
        .bind(auth.user_id)
        .fetch_one(&state.db)
        .await?;
    Ok(Json(serde_json::json!({ "totp_enabled": enabled })))
}

pub async fn totp_setup(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<serde_json::Value>> {
    let enabled: bool = sqlx::query_scalar("SELECT totp_enabled FROM users WHERE id = $1")
        .bind(auth.user_id)
        .fetch_one(&state.db)
        .await?;
    if enabled {
        return Err(AppError::Conflict(
            "2FA is already enabled; disable it first before setting up a new secret".to_string(),
        ));
    }

    let secret = generate_totp_secret();
    sqlx::query("UPDATE users SET totp_secret = $2 WHERE id = $1 AND totp_enabled = false")
        .bind(auth.user_id)
        .bind(&secret)
        .execute(&state.db)
        .await?;

    let otpauth_uri = format!(
        "otpauth://totp/Piccio:{}?secret={}&issuer=Piccio&digits=6&period=30",
        auth.username, secret
    );

    Ok(Json(serde_json::json!({
        "secret": secret,
        "otpauth_uri": otpauth_uri
    })))
}

pub async fn totp_verify(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<TotpCodeRequest>,
) -> AppResult<Json<serde_json::Value>> {
    check_rate_limit(&state.redis, "totp_verify", &auth.user_id.to_string(), 5, 300).await?;

    let secret: Option<String> =
        sqlx::query_scalar("SELECT totp_secret FROM users WHERE id = $1")
            .bind(auth.user_id)
            .fetch_one(&state.db)
            .await?;

    let secret = secret.ok_or_else(|| {
        AppError::Validation("Call /auth/2fa/setup before verifying".to_string())
    })?;

    if !verify_totp_code(&secret, &req.code) {
        return Err(AppError::Validation("Invalid 2FA code".to_string()));
    }

    let (plain_codes, hashed_codes) = generate_recovery_codes();
    sqlx::query(
        "UPDATE users SET totp_enabled = true, totp_recovery_hashes = $2 WHERE id = $1",
    )
    .bind(auth.user_id)
    .bind(&hashed_codes)
    .execute(&state.db)
    .await?;

    Ok(Json(serde_json::json!({
        "ok": true,
        "totp_enabled": true,
        "recovery_codes": plain_codes
    })))
}

pub async fn totp_disable(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<TotpDisableRequest>,
) -> AppResult<Json<serde_json::Value>> {
    check_rate_limit(&state.redis, "totp_disable", &auth.user_id.to_string(), 5, 300).await?;

    let (password_hash, totp_secret, totp_enabled): (String, Option<String>, bool) =
        sqlx::query_as("SELECT password_hash, totp_secret, totp_enabled FROM users WHERE id = $1")
            .bind(auth.user_id)
            .fetch_one(&state.db)
            .await?;

    if !verify_password(&req.password, &password_hash)? {
        return Err(AppError::Unauthorized("Invalid password".to_string()));
    }
    if totp_enabled {
        let Some(ref secret) = totp_secret else {
            return Err(AppError::Internal("2FA enabled without secret".to_string()));
        };
        if !verify_totp_code(secret, &req.code) {
            return Err(AppError::Validation("Invalid 2FA code".to_string()));
        }
    }

    sqlx::query(
        "UPDATE users SET totp_enabled = false, totp_secret = NULL, totp_recovery_hashes = '{}' WHERE id = $1",
    )
    .bind(auth.user_id)
    .execute(&state.db)
    .await?;

    Ok(Json(serde_json::json!({ "ok": true, "totp_enabled": false })))
}

#[derive(Debug, Deserialize)]
pub struct QrApproveRequest {
    pub qr_token: String,
    pub device_name: Option<String>,
}

pub async fn qr_create_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> AppResult<Json<serde_json::Value>> {
    let client_ip = extract_client_ip(&headers);
    check_rate_limit(&state.redis, "qr_create", &client_ip, 30, 60).await?;

    let (qr_token, _) = generate_refresh_token();
    let mut conn = state
        .redis
        .get()
        .await
        .map_err(|e| AppError::Internal(format!("Redis error: {e}")))?;

    let key = format!("qr:{qr_token}");
    let _: () = redis::cmd("SET")
        .arg(&key)
        .arg("pending")
        .arg("EX")
        .arg(120)
        .query_async(&mut conn)
        .await
        .map_err(|e| AppError::Internal(format!("Redis SET error: {e}")))?;

    Ok(Json(serde_json::json!({
        "qr_token": qr_token,
        "expires_in": 120
    })))
}

pub async fn qr_poll_status(
    State(state): State<AppState>,
    Path(qr_token): Path<String>,
) -> AppResult<Json<serde_json::Value>> {
    let mut conn = state
        .redis
        .get()
        .await
        .map_err(|e| AppError::Internal(format!("Redis error: {e}")))?;

    let key = format!("qr:{qr_token}");
    let val: Option<String> = redis::cmd("GET")
        .arg(&key)
        .query_async(&mut conn)
        .await
        .map_err(|e| AppError::Internal(format!("Redis GET error: {e}")))?;

    let Some(val) = val else {
        return Err(AppError::NotFound("QR session expired or not found".to_string()));
    };

    if val == "pending" {
        return Ok(Json(serde_json::json!({ "status": "pending" })));
    }

    // One-time pickup: delete from Redis immediately
    let _: () = redis::cmd("DEL")
        .arg(&key)
        .query_async(&mut conn)
        .await
        .unwrap_or(());

    let parsed: serde_json::Value = serde_json::from_str(&val)
        .map_err(|e| AppError::Internal(format!("QR payload parse error: {e}")))?;
    Ok(Json(parsed))
}

pub async fn qr_approve(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<QrApproveRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let mut conn = state
        .redis
        .get()
        .await
        .map_err(|e| AppError::Internal(format!("Redis error: {e}")))?;

    let key = format!("qr:{}", req.qr_token);
    let val: Option<String> = redis::cmd("GET")
        .arg(&key)
        .query_async(&mut conn)
        .await
        .map_err(|e| AppError::Internal(format!("Redis GET error: {e}")))?;

    if val.as_deref() != Some("pending") {
        return Err(AppError::NotFound(
            "QR session expired or already used".to_string(),
        ));
    }

    let user = sqlx::query_as::<_, User>(
        "SELECT id, username, display_name, password_hash, avatar_url, created_at FROM users WHERE id = $1",
    )
    .bind(auth.user_id)
    .fetch_one(&state.db)
    .await?;

    // Replace any previous web companion session (keep mobile session intact!)
    let old_web_ids: Vec<(Uuid,)> = sqlx::query_as(
        "DELETE FROM devices WHERE user_id = $1 AND platform = 'web' RETURNING id",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    for (old_id,) in old_web_ids {
        state.ws_registry.revoke_device(user.id, old_id);
    }

    let web_device_id = create_device(
        &state,
        user.id,
        Some(req.device_name.as_deref().unwrap_or("Piccio Web")),
        Some("web"),
    )
    .await?;

    let access_token = create_access_token(user.id, web_device_id, &user.username, &state.config)?;
    let (refresh_raw, refresh_hash) = generate_refresh_token();
    store_refresh_token(
        &state.db,
        user.id,
        web_device_id,
        &refresh_hash,
        state.config.jwt_refresh_ttl_seconds,
    )
    .await?;

    let payload = serde_json::json!({
        "status": "approved",
        "user": PublicUser::from(user),
        "device_id": web_device_id,
        "access_token": access_token,
        "refresh_token": refresh_raw,
        "expires_in": state.config.jwt_access_ttl_seconds
    });

    let _: () = redis::cmd("SET")
        .arg(&key)
        .arg(payload.to_string())
        .arg("EX")
        .arg(30)
        .query_async(&mut conn)
        .await
        .map_err(|e| AppError::Internal(format!("Redis SET error: {e}")))?;

    Ok(Json(serde_json::json!({ "ok": true, "web_device_id": web_device_id })))
}
