use axum::{
    extract::{Query, State, WebSocketUpgrade},
    http::{
        header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL},
        HeaderMap,
    },
    response::IntoResponse,
};
use serde::Deserialize;

use crate::{
    error::{AppError, AppResult},
    services::auth_service::verify_access_token,
    state::AppState,
    ws::connection::handle_socket,
};

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub background: Option<bool>,
}

pub async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> AppResult<impl IntoResponse> {
    let mut selected_proto: Option<String> = None;
    let token = if let Some(auth_hdr) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        auth_hdr
            .strip_prefix("Bearer ")
            .ok_or_else(|| AppError::Unauthorized("Invalid Authorization scheme".to_string()))?
            .to_string()
    } else if let Some(proto_hdr) = headers
        .get(SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
    {
        let proto = proto_hdr
            .split(',')
            .map(str::trim)
            .find(|p| p.starts_with("bearer."))
            .ok_or_else(|| AppError::Unauthorized("Missing WebSocket auth token".to_string()))?;
        selected_proto = Some(proto.to_string());
        proto.strip_prefix("bearer.").unwrap().to_string()
    } else {
        return Err(AppError::Unauthorized(
            "Missing Authorization header (query ?token= is disabled)".to_string(),
        ));
    };

    let auth = verify_access_token(&token, &state.config)?;
    let device_exists: Option<(uuid::Uuid,)> =
        sqlx::query_as("SELECT id FROM devices WHERE id = $1 AND user_id = $2")
            .bind(auth.device_id)
            .bind(auth.user_id)
            .fetch_optional(&state.db)
            .await?;
    if device_exists.is_none() {
        return Err(AppError::Unauthorized(
            "Device session has been revoked".to_string(),
        ));
    }

    let is_background = query.background.unwrap_or(false);
    let ws = if let Some(proto) = selected_proto {
        ws.protocols([proto])
    } else {
        ws
    };
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, state, auth, is_background)))
}
