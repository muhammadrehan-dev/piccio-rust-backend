use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::Utc;
use hmac::{Hmac, Mac};
use jsonwebtoken::{encode, EncodingKey, Header};
use serde::Serialize;
use sha1::Sha1;
use uuid::Uuid;

use crate::{config::Config, error::{AppError, AppResult}};

type HmacSha1 = Hmac<Sha1>;

#[derive(Debug, Serialize)]
pub struct IceServerDto {
    pub urls: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

pub fn generate_ice_servers(config: &Config, user_id: Uuid) -> AppResult<Vec<IceServerDto>> {
    let mut servers = Vec::new();

    if !config.stun_urls.is_empty() {
        servers.push(IceServerDto {
            urls: config.stun_urls.clone(),
            username: None,
            credential: None,
        });
    }

    if !config.turn_urls.is_empty() && !config.turn_shared_secret.is_empty() {
        let expiry = Utc::now().timestamp() as u64 + config.turn_ttl_seconds;
        let username = format!("{expiry}:{user_id}");

        let mut mac = HmacSha1::new_from_slice(config.turn_shared_secret.as_bytes())
            .map_err(|e| AppError::Internal(format!("HMAC init error: {e}")))?;
        mac.update(username.as_bytes());
        let credential = STANDARD.encode(mac.finalize().into_bytes());

        servers.push(IceServerDto {
            urls: config.turn_urls.clone(),
            username: Some(username),
            credential: Some(credential),
        });
    }

    Ok(servers)
}

#[derive(Debug, Serialize)]
struct LiveKitVideoGrant {
    room: String,
    #[serde(rename = "roomJoin")]
    room_join: bool,
    #[serde(rename = "canPublish")]
    can_publish: bool,
    #[serde(rename = "canSubscribe")]
    can_subscribe: bool,
    #[serde(rename = "canPublishData")]
    can_publish_data: bool,
}

#[derive(Debug, Serialize)]
struct LiveKitClaims {
    iss: String,
    sub: String,
    name: String,
    iat: usize,
    nbf: usize,
    exp: usize,
    video: LiveKitVideoGrant,
}

pub fn generate_livekit_token(
    config: &Config,
    user_id: Uuid,
    username: &str,
    room_name: &str,
) -> AppResult<String> {
    let now = Utc::now().timestamp() as usize;
    let exp = now + 3600 * 4;

    let claims = LiveKitClaims {
        iss: config.livekit_api_key.clone(),
        sub: user_id.to_string(),
        name: username.to_string(),
        iat: now,
        nbf: now,
        exp,
        video: LiveKitVideoGrant {
            room: room_name.to_string(),
            room_join: true,
            can_publish: true,
            can_subscribe: true,
            can_publish_data: true,
        },
    };

    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(config.livekit_api_secret.as_bytes()),
    )
    .map_err(|e| AppError::Internal(format!("LiveKit JWT encode failed: {e}")))
}
