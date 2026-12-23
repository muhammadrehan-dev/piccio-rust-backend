use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    async_trait,
    extract::FromRequestParts,
    http::{header::AUTHORIZATION, request::Parts},
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{Duration, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    config::Config,
    error::{AppError, AppResult},
    state::AppState,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessClaims {
    pub sub: Uuid,
    pub device_id: Uuid,
    pub username: String,
    pub exp: usize,
    pub iat: usize,
}

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user_id: Uuid,
    pub device_id: Uuid,
    pub username: String,
}

#[async_trait]
impl FromRequestParts<AppState> for AuthContext {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth_header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| AppError::Unauthorized("Missing Authorization header".to_string()))?;

        let token = auth_header
            .strip_prefix("Bearer ")
            .ok_or_else(|| AppError::Unauthorized("Invalid Authorization scheme".to_string()))?;

        let ctx = verify_access_token(token, &state.config)?;
        let device_exists: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM devices WHERE id = $1 AND user_id = $2")
                .bind(ctx.device_id)
                .bind(ctx.user_id)
                .fetch_optional(&state.db)
                .await?;
        if device_exists.is_none() {
            return Err(AppError::Unauthorized(
                "Device session has been revoked".to_string(),
            ));
        }
        Ok(ctx)
    }
}

pub fn hash_password(password: &str) -> AppResult<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AppError::Internal(format!("Password hashing failed: {e}")))
}

pub fn verify_password(password: &str, hash: &str) -> AppResult<bool> {
    let parsed = PasswordHash::new(hash)
        .map_err(|e| AppError::Internal(format!("Invalid stored password hash: {e}")))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

pub fn create_access_token(
    user_id: Uuid,
    device_id: Uuid,
    username: &str,
    config: &Config,
) -> AppResult<String> {
    let now = Utc::now();
    let exp = now + Duration::seconds(config.jwt_access_ttl_seconds);
    let claims = AccessClaims {
        sub: user_id,
        device_id,
        username: username.to_string(),
        iat: now.timestamp() as usize,
        exp: exp.timestamp() as usize,
    };

    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(config.jwt_secret.as_bytes()),
    )
    .map_err(|e| AppError::Internal(format!("JWT encode failed: {e}")))
}

pub fn verify_access_token(token: &str, config: &Config) -> AppResult<AuthContext> {
    let data = decode::<AccessClaims>(
        token,
        &DecodingKey::from_secret(config.jwt_secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| AppError::Unauthorized("Invalid or expired token".to_string()))?;

    Ok(AuthContext {
        user_id: data.claims.sub,
        device_id: data.claims.device_id,
        username: data.claims.username,
    })
}

pub fn generate_refresh_token() -> (String, String) {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let raw = URL_SAFE_NO_PAD.encode(bytes);
    let hash = hash_token(&raw);
    (raw, hash)
}

pub fn hash_token(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

pub async fn store_refresh_token(
    db: &PgPool,
    user_id: Uuid,
    device_id: Uuid,
    token_hash: &str,
    ttl_seconds: i64,
) -> AppResult<()> {
    let id = Uuid::new_v4();
    let expires_at = Utc::now() + Duration::seconds(ttl_seconds);
    sqlx::query(
        r#"
        INSERT INTO refresh_tokens (id, user_id, device_id, token_hash, expires_at)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(id)
    .bind(user_id)
    .bind(device_id)
    .bind(token_hash)
    .bind(expires_at)
    .execute(db)
    .await?;

    Ok(())
}

pub async fn check_rate_limit(
    redis: &deadpool_redis::Pool,
    key_prefix: &str,
    client_ip: &str,
    max_requests: i64,
    window_secs: i64,
) -> AppResult<()> {
    let mut conn = match redis.get().await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = ?e, "Redis unavailable for rate limit, skipping");
            return Ok(());
        }
    };

    let key = format!("rl:{key_prefix}:{client_ip}");
    let count: i64 = redis::cmd("INCR")
        .arg(&key)
        .query_async(&mut conn)
        .await
        .unwrap_or(1);

    if count == 1 {
        let _: Result<(), _> = redis::cmd("EXPIRE")
            .arg(&key)
            .arg(window_secs)
            .query_async(&mut conn)
            .await;
    }

    if count > max_requests {
        return Err(AppError::RateLimited(
            "Too many requests, please try again shortly".to_string(),
        ));
    }

    Ok(())
}
