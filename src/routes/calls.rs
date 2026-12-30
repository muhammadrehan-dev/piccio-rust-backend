use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::AppResult,
    services::{
        auth_service::AuthContext,
        group_service,
        turn_service::{generate_ice_servers, generate_livekit_token, IceServerDto},
    },
    state::AppState,
};

#[derive(Debug, Serialize)]
pub struct IceServersResponse {
    pub ice_servers: Vec<IceServerDto>,
    pub ttl_seconds: u64,
}

#[derive(Debug, Deserialize)]
pub struct GroupCallTokenRequest {
    pub group_id: Option<Uuid>,
    pub peer_user_id: Option<Uuid>,
    pub call_type: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GroupCallTokenResponse {
    pub livekit_url: String,
    pub room_name: String,
    pub token: String,
}

pub async fn ice_servers(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<IceServersResponse>> {
    let ice_servers = generate_ice_servers(&state.config, auth.user_id)?;
    Ok(Json(IceServersResponse {
        ice_servers,
        ttl_seconds: state.config.turn_ttl_seconds,
    }))
}

pub async fn group_call_token(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<GroupCallTokenRequest>,
) -> AppResult<Json<GroupCallTokenResponse>> {
    let room_name = if let Some(gid) = req.group_id {
        group_service::require_membership(&state.db, gid, auth.user_id).await?;
        let call_id = Uuid::new_v4();
        let call_type = req.call_type.unwrap_or_else(|| "video".to_string());
        let _ = sqlx::query(
            r#"
            INSERT INTO calls (id, caller_user_id, group_id, call_type, mode, status)
            VALUES ($1, $2, $3, $4, 'sfu', 'active')
            "#,
        )
        .bind(call_id)
        .bind(auth.user_id)
        .bind(gid)
        .bind(&call_type)
        .execute(&state.db)
        .await;
        format!("piccio-group-{gid}")
    } else if let Some(peer_uid) = req.peer_user_id {
        crate::services::social_service::check_can_message(&state.db, auth.user_id, peer_uid).await?;
        let (a, b) = if auth.user_id < peer_uid {
            (auth.user_id, peer_uid)
        } else {
            (peer_uid, auth.user_id)
        };
        format!("piccio-dm-{a}-{b}")
    } else {
        return Err(crate::error::AppError::Validation(
            "Either group_id or peer_user_id is required".to_string(),
        ));
    };

    let token = generate_livekit_token(&state.config, auth.user_id, &auth.username, &room_name)?;

    Ok(Json(GroupCallTokenResponse {
        livekit_url: state.config.livekit_url.clone(),
        room_name,
        token,
    }))
}
