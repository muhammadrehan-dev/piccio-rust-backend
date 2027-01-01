use std::{collections::HashMap, fs, sync::Arc};

use chrono::{DateTime, Duration, Utc};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::config::Config;

#[derive(Debug, Deserialize)]
struct ServiceAccount {
    client_email: String,
    private_key: String,
    token_uri: Option<String>,
}

#[derive(Debug, Serialize)]
struct GoogleJwtClaims {
    iss: String,
    scope: String,
    aud: String,
    iat: usize,
    exp: usize,
}

#[derive(Debug, Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    expires_in: i64,
}

#[derive(Clone)]
struct CachedToken {
    token: String,
    expires_at: DateTime<Utc>,
}

pub struct PushService {
    http: reqwest::Client,
    project_id: Option<String>,
    service_account: Option<Arc<ServiceAccount>>,
    cached_token: RwLock<Option<CachedToken>>,
}

impl PushService {
    pub fn from_config(config: &Config) -> Self {
        let service_account = config
            .fcm_service_account_path
            .as_deref()
            .and_then(|path| match fs::read_to_string(path) {
                Ok(raw) => match serde_json::from_str::<ServiceAccount>(&raw) {
                    Ok(sa) => Some(Arc::new(sa)),
                    Err(e) => {
                        tracing::error!(error = ?e, path = %path, "Failed to parse FCM service account JSON");
                        None
                    }
                },
                Err(e) => {
                    tracing::error!(error = ?e, path = %path, "Failed to read FCM service account file");
                    None
                }
            });

        if config.fcm_project_id.is_some() && service_account.is_some() {
            tracing::info!("FCM HTTP v1 push notifications enabled");
        } else {
            tracing::info!("FCM push notifications disabled (FCM_PROJECT_ID / FCM_SERVICE_ACCOUNT_PATH not set)");
        }

        Self {
            http: reqwest::Client::new(),
            project_id: config.fcm_project_id.clone(),
            service_account,
            cached_token: RwLock::new(None),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.project_id.is_some() && self.service_account.is_some()
    }

    pub async fn send_message_wakeup(
        &self,
        db: &PgPool,
        recipient_device_id: Uuid,
        sender_user_id: Uuid,
        group_id: Option<Uuid>,
    ) {
        if !self.is_enabled() {
            return;
        }

        let token_row: Option<(Option<String>,)> =
            sqlx::query_as("SELECT push_token FROM devices WHERE id = $1")
                .bind(recipient_device_id)
                .fetch_optional(db)
                .await
                .ok()
                .flatten();

        let Some((Some(push_token),)) = token_row else {
            return;
        };

        let mut data = HashMap::new();
        data.insert("type".to_string(), "new_message".to_string());
        data.insert("sender_user_id".to_string(), sender_user_id.to_string());
        if let Some(gid) = group_id {
            data.insert("group_id".to_string(), gid.to_string());
        }

        match self.send_fcm_data(&push_token, data, "HIGH").await {
            Ok(()) => tracing::debug!(device_id = %recipient_device_id, "FCM new_message wakeup sent (200 OK)"),
            Err(e) => tracing::warn!(error = %e, device_id = %recipient_device_id, "Failed to send message wakeup push"),
        }
    }

    pub async fn send_call_wakeup(
        &self,
        db: &PgPool,
        target_user_id: Uuid,
        caller_user_id: Uuid,
        call_id: Uuid,
        call_type: &str,
        group_id: Option<Uuid>,
    ) {
        if !self.is_enabled() {
            return;
        }

        let tokens: Vec<(Uuid, Option<String>)> =
            sqlx::query_as("SELECT id, push_token FROM devices WHERE user_id = $1")
                .bind(target_user_id)
                .fetch_all(db)
                .await
                .unwrap_or_default();

        for (device_id, maybe_token) in tokens {
            let Some(push_token) = maybe_token else {
                continue;
            };
            let mut data = HashMap::new();
            data.insert("type".to_string(), "incoming_call".to_string());
            data.insert("call_id".to_string(), call_id.to_string());
            data.insert("caller_user_id".to_string(), caller_user_id.to_string());
            data.insert("call_type".to_string(), call_type.to_string());
            if let Some(gid) = group_id {
                data.insert("group_id".to_string(), gid.to_string());
            }

            match self.send_fcm_data(&push_token, data, "HIGH").await {
                Ok(()) => tracing::debug!(device_id = %device_id, call_id = %call_id, "FCM incoming_call wakeup sent (200 OK)"),
                Err(e) => tracing::warn!(error = %e, device_id = %device_id, "Failed to send call wakeup push"),
            }
        }
    }

    pub async fn send_friend_wakeup(
        &self,
        db: &PgPool,
        target_user_id: Uuid,
        event_type: &str,
        request_id: Uuid,
        from_user_id: Uuid,
        from_username: &str,
        from_display_name: &str,
        from_avatar_url: Option<&str>,
    ) {
        if !self.is_enabled() {
            return;
        }

        let tokens: Vec<(Uuid, Option<String>)> =
            sqlx::query_as("SELECT id, push_token FROM devices WHERE user_id = $1")
                .bind(target_user_id)
                .fetch_all(db)
                .await
                .unwrap_or_default();

        for (device_id, maybe_token) in tokens {
            let Some(push_token) = maybe_token else {
                continue;
            };
            let mut data = HashMap::new();
            data.insert("type".to_string(), event_type.to_string());
            data.insert("request_id".to_string(), request_id.to_string());
            data.insert("from_user_id".to_string(), from_user_id.to_string());
            data.insert("from_username".to_string(), from_username.to_string());
            data.insert("from_display_name".to_string(), from_display_name.to_string());
            if let Some(url) = from_avatar_url {
                data.insert("from_avatar_url".to_string(), url.to_string());
            }

            match self.send_fcm_data(&push_token, data, "HIGH").await {
                Ok(()) => tracing::debug!(device_id = %device_id, event_type = %event_type, "FCM friend wakeup sent (200 OK)"),
                Err(e) => tracing::warn!(error = %e, device_id = %device_id, event_type = %event_type, "Failed to send friend wakeup push"),
            }
        }
    }

    pub async fn send_chess_invite_wakeup(
        &self,
        db: &PgPool,
        target_user_id: Uuid,
        group_id: Uuid,
        from_user_id: Uuid,
        from_username: &str,
    ) {
        if !self.is_enabled() {
            return;
        }

        let tokens: Vec<(Uuid, Option<String>)> =
            sqlx::query_as("SELECT id, push_token FROM devices WHERE user_id = $1")
                .bind(target_user_id)
                .fetch_all(db)
                .await
                .unwrap_or_default();

        for (device_id, maybe_token) in tokens {
            let Some(push_token) = maybe_token else {
                continue;
            };
            let mut data = HashMap::new();
            data.insert("type".to_string(), "chess_invite".to_string());
            data.insert("group_id".to_string(), group_id.to_string());
            data.insert("from_user_id".to_string(), from_user_id.to_string());
            data.insert("from_username".to_string(), from_username.to_string());

            match self.send_fcm_data(&push_token, data, "HIGH").await {
                Ok(()) => tracing::debug!(device_id = %device_id, "FCM chess_invite wakeup sent (200 OK)"),
                Err(e) => tracing::warn!(error = %e, device_id = %device_id, "Failed to send chess_invite push"),
            }
        }
    }

    pub async fn send_game_turn_wakeup(
        &self,
        db: &PgPool,
        target_user_id: Uuid,
        game: &str,
        group_id: Option<Uuid>,
        peer_user_id: Option<Uuid>,
    ) {
        if !self.is_enabled() {
            return;
        }

        let tokens: Vec<(Uuid, Option<String>)> =
            sqlx::query_as("SELECT id, push_token FROM devices WHERE user_id = $1")
                .bind(target_user_id)
                .fetch_all(db)
                .await
                .unwrap_or_default();

        for (device_id, maybe_token) in tokens {
            let Some(push_token) = maybe_token else {
                continue;
            };
            let mut data = HashMap::new();
            data.insert("type".to_string(), "game_turn".to_string());
            data.insert("game".to_string(), game.to_string());
            if let Some(gid) = group_id {
                data.insert("group_id".to_string(), gid.to_string());
            }
            if let Some(pid) = peer_user_id {
                data.insert("peer_user_id".to_string(), pid.to_string());
            }

            match self.send_fcm_data(&push_token, data, "HIGH").await {
                Ok(()) => tracing::debug!(device_id = %device_id, game = %game, "FCM game_turn wakeup sent (200 OK)"),
                Err(e) => tracing::warn!(error = %e, device_id = %device_id, game = %game, "Failed to send game_turn push"),
            }
        }
    }

    async fn get_access_token(&self) -> Result<String, String> {
        {
            let guard = self.cached_token.read().await;
            if let Some(cached) = guard.as_ref() {
                if cached.expires_at > Utc::now() + Duration::seconds(60) {
                    return Ok(cached.token.clone());
                }
            }
        }

        let sa = self
            .service_account
            .as_ref()
            .ok_or_else(|| "Missing service account".to_string())?;
        let token_uri = sa
            .token_uri
            .as_deref()
            .unwrap_or("https://oauth2.googleapis.com/token");

        let now = Utc::now();
        let claims = GoogleJwtClaims {
            iss: sa.client_email.clone(),
            scope: "https://www.googleapis.com/auth/firebase.messaging".to_string(),
            aud: token_uri.to_string(),
            iat: now.timestamp() as usize,
            exp: (now + Duration::minutes(55)).timestamp() as usize,
        };

        let key = EncodingKey::from_rsa_pem(sa.private_key.as_bytes())
            .map_err(|e| format!("Invalid RSA private key: {e}"))?;
        let assertion = encode(&Header::new(Algorithm::RS256), &claims, &key)
            .map_err(|e| format!("JWT sign error: {e}"))?;

        let resp = self
            .http
            .post(token_uri)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ])
            .send()
            .await
            .map_err(|e| format!("OAuth token request failed: {e}"))?;

        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("OAuth token error: {text}"));
        }

        let parsed: OAuthTokenResponse = resp
            .json()
            .await
            .map_err(|e| format!("OAuth token parse failed: {e}"))?;

        let mut guard = self.cached_token.write().await;
        *guard = Some(CachedToken {
            token: parsed.access_token.clone(),
            expires_at: Utc::now() + Duration::seconds(parsed.expires_in),
        });

        Ok(parsed.access_token)
    }

    async fn send_fcm_data(
        &self,
        device_token: &str,
        data: HashMap<String, String>,
        android_priority: &str,
    ) -> Result<(), String> {
        let project_id = self
            .project_id
            .as_deref()
            .ok_or_else(|| "Missing FCM_PROJECT_ID".to_string())?;
        let bearer = self.get_access_token().await?;

        let url = format!(
            "https://fcm.googleapis.com/v1/projects/{project_id}/messages:send"
        );

        let body = json!({
            "message": {
                "token": device_token,
                "data": data,
                "android": {
                    "priority": android_priority
                },
                "apns": {
                    "headers": {
                        "apns-push-type": "background",
                        "apns-priority": if android_priority.eq_ignore_ascii_case("high") { "10" } else { "5" }
                    },
                    "payload": {
                        "aps": {
                            "content-available": 1
                        }
                    }
                }
            }
        });

        let resp = self
            .http
            .post(&url)
            .bearer_auth(bearer)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("FCM send failed: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("FCM returned {status}: {text}"));
        }

        Ok(())
    }
}
