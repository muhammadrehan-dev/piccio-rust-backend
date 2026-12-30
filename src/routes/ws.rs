use axum::{
    extract::{Query, State, WebSocketUpgrade},
    http::{header::AUTHORIZATION, HeaderMap},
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
    pub token: Option<String>,
    pub background: Option<bool>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<WsQuery>,
) -> AppResult<impl IntoResponse> {
    let token = if let Some(t) = query.token {
        t
    } else if let Some(auth_hdr) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        auth_hdr
            .strip_prefix("Bearer ")
            .ok_or_else(|| AppError::Unauthorized("Invalid Authorization scheme".to_string()))?
            .to_string()
    } else {
        return Err(AppError::Unauthorized(
            "Missing WebSocket auth token".to_string(),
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
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, state, auth, is_background)))
}
