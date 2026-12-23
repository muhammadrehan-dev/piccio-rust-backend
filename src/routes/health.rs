use axum::{extract::State, Json};
use serde_json::{json, Value};

use crate::{error::AppResult, state::AppState};

pub async fn health_check(State(state): State<AppState>) -> AppResult<Json<Value>> {
    sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.db)
        .await?;

    let mut conn = state
        .redis
        .get()
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("Redis pool error: {e}")))?;
    let pong: String = redis::cmd("PING")
        .query_async(&mut conn)
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("Redis ping error: {e}")))?;

    Ok(Json(json!({
        "status": "ok",
        "service": "piccio",
        "postgres": "ok",
        "redis": pong
    })))
}
