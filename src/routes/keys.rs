use axum::{
    extract::{Path, State},
    Json,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{DeviceKeyBundleDto, OneTimePreKeyDto, SignedPreKeyDto},
    services::{
        auth_service::{check_rate_limit, AuthContext},
        key_service, social_service,
    },
    state::AppState,
};

const MAX_OPK_BATCH: usize = 200;

#[derive(Debug, Deserialize)]
pub struct UploadBundleRequest {
    pub registration_id: i32,
    pub identity_key: String,
    pub signed_prekey: SignedPreKeyDto,
    #[serde(default)]
    pub one_time_prekeys: Vec<OneTimePreKeyDto>,
}

#[derive(Debug, Deserialize)]
pub struct ReplenishOpksRequest {
    pub one_time_prekeys: Vec<OneTimePreKeyDto>,
}

#[derive(Debug, Serialize)]
pub struct FetchBundleResponse {
    pub user_id: Uuid,
    pub devices: Vec<DeviceKeyBundleDto>,
}

#[derive(Debug, Serialize)]
pub struct OpkCountResponse {
    pub device_id: Uuid,
    pub count: i64,
}

pub async fn upload_bundle(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<UploadBundleRequest>,
) -> AppResult<Json<serde_json::Value>> {
    if req.one_time_prekeys.len() > MAX_OPK_BATCH {
        return Err(AppError::Validation(format!(
            "At most {MAX_OPK_BATCH} one-time prekeys per upload"
        )));
    }
    key_service::upload_key_bundle(
        &state.db,
        auth.user_id,
        auth.device_id,
        req.registration_id,
        &req.identity_key,
        &req.signed_prekey,
        &req.one_time_prekeys,
    )
    .await?;

    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn fetch_bundle(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(user_id): Path<Uuid>,
) -> AppResult<Json<FetchBundleResponse>> {
    // Prevent PreKey draining: max 10 bundle fetches per minute per target, and 30/min total per caller
    let pair_key = format!("{}:{}", auth.user_id, user_id);
    check_rate_limit(&state.redis, "opk_pair", &pair_key, 10, 60).await?;
    check_rate_limit(&state.redis, "opk_caller", &auth.user_id.to_string(), 30, 60).await?;

    if social_service::is_blocked_either_way(&state.db, auth.user_id, user_id).await? {
        return Err(AppError::Forbidden(
            "Cannot fetch keys for blocked user".to_string(),
        ));
    }

    let devices = key_service::fetch_user_bundles(&state.db, user_id).await?;
    Ok(Json(FetchBundleResponse { user_id, devices }))
}

pub async fn opk_count(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<OpkCountResponse>> {
    let count = key_service::count_one_time_prekeys(&state.db, auth.device_id).await?;
    Ok(Json(OpkCountResponse {
        device_id: auth.device_id,
        count,
    }))
}

pub async fn replenish_opks(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<ReplenishOpksRequest>,
) -> AppResult<Json<OpkCountResponse>> {
    if req.one_time_prekeys.len() > MAX_OPK_BATCH {
        return Err(AppError::Validation(format!(
            "At most {MAX_OPK_BATCH} one-time prekeys per upload"
        )));
    }
    key_service::add_one_time_prekeys(&state.db, auth.device_id, &req.one_time_prekeys).await?;
    let count = key_service::count_one_time_prekeys(&state.db, auth.device_id).await?;
    Ok(Json(OpkCountResponse {
        device_id: auth.device_id,
        count,
    }))
}
