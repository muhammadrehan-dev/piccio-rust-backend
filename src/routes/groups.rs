use std::path::PathBuf;

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header::CONTENT_TYPE, HeaderMap},
    Json,
};
use serde::{Deserialize, Serialize};
use tokio::fs;
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{Group, GroupMemberDto},
    routes::media::{detect_avatar_format, MAX_AVATAR_BYTES},
    services::{auth_service::AuthContext, group_service, social_service},
    state::AppState,
};

#[derive(Debug, Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
    pub description: Option<String>,
    #[serde(default)]
    pub member_ids: Vec<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGroupRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub edit_info_policy: Option<String>,
    pub send_message_policy: Option<String>,
    pub add_member_policy: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AddMemberRequest {
    pub user_id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct UpdateMemberRoleRequest {
    pub role: String,
}

#[derive(Debug, Serialize)]
pub struct GroupDetailResponse {
    pub group: Group,
    pub members: Vec<GroupMemberDto>,
}

async fn fetch_group_row(db: &sqlx::PgPool, group_id: Uuid) -> AppResult<Group> {
    sqlx::query_as::<_, Group>(
        r#"
        SELECT id, name, description, avatar_url, edit_info_policy, send_message_policy, add_member_policy, created_by, created_at, updated_at
        FROM groups
        WHERE id = $1
        "#,
    )
    .bind(group_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| AppError::NotFound("Group not found".to_string()))
}

pub async fn create_group(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<CreateGroupRequest>,
) -> AppResult<Json<GroupDetailResponse>> {
    let name = req.name.trim();
    if name.is_empty() || name.len() > 100 {
        return Err(AppError::Validation(
            "Group name must be 1-100 characters".to_string(),
        ));
    }

    for &member_id in &req.member_ids {
        social_service::check_can_add_to_group(&state.db, auth.user_id, member_id).await?;
    }

    let group = group_service::create_group(
        &state.db,
        auth.user_id,
        name,
        req.description.as_deref(),
        &req.member_ids,
    )
    .await?;
    let members = group_service::get_group_members(&state.db, group.id).await?;

    Ok(Json(GroupDetailResponse { group, members }))
}

pub async fn list_groups(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<Vec<Group>>> {
    let groups = group_service::list_user_groups(&state.db, auth.user_id).await?;
    Ok(Json(groups))
}

pub async fn get_group(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(group_id): Path<Uuid>,
) -> AppResult<Json<GroupDetailResponse>> {
    group_service::require_membership(&state.db, group_id, auth.user_id).await?;
    let group = fetch_group_row(&state.db, group_id).await?;
    let members = group_service::get_group_members(&state.db, group_id).await?;
    Ok(Json(GroupDetailResponse { group, members }))
}

pub async fn update_group(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(group_id): Path<Uuid>,
    Json(req): Json<UpdateGroupRequest>,
) -> AppResult<Json<Group>> {
    let role = group_service::require_membership(&state.db, group_id, auth.user_id).await?;
    let existing = fetch_group_row(&state.db, group_id).await?;

    if existing.edit_info_policy == "admins" && role != "admin" {
        return Err(AppError::Forbidden(
            "Only group admins can edit group info".to_string(),
        ));
    }

    let name = req.name.as_deref().map(str::trim);
    if let Some(n) = name {
        if n.is_empty() || n.len() > 100 {
            return Err(AppError::Validation(
                "Group name must be 1-100 characters".to_string(),
            ));
        }
    }
    if let Some(ref p) = req.edit_info_policy {
        if !matches!(p.as_str(), "admins" | "all") {
            return Err(AppError::Validation(
                "edit_info_policy must be 'admins' or 'all'".to_string(),
            ));
        }
    }
    if let Some(ref p) = req.send_message_policy {
        if !matches!(p.as_str(), "all" | "admins") {
            return Err(AppError::Validation(
                "send_message_policy must be 'all' or 'admins'".to_string(),
            ));
        }
    }
    if let Some(ref p) = req.add_member_policy {
        if !matches!(p.as_str(), "admins" | "all") {
            return Err(AppError::Validation(
                "add_member_policy must be 'admins' or 'all'".to_string(),
            ));
        }
    }

    let updated = sqlx::query_as::<_, Group>(
        r#"
        UPDATE groups
        SET name = COALESCE($2, name),
            description = COALESCE($3, description),
            edit_info_policy = COALESCE($4, edit_info_policy),
            send_message_policy = COALESCE($5, send_message_policy),
            add_member_policy = COALESCE($6, add_member_policy),
            updated_at = now()
        WHERE id = $1
        RETURNING id, name, description, avatar_url, edit_info_policy, send_message_policy, add_member_policy, created_by, created_at, updated_at
        "#,
    )
    .bind(group_id)
    .bind(name)
    .bind(req.description.as_deref())
    .bind(req.edit_info_policy.as_deref())
    .bind(req.send_message_policy.as_deref())
    .bind(req.add_member_policy.as_deref())
    .fetch_one(&state.db)
    .await?;

    group_service::broadcast_group_updated(&state.db, &state.ws_registry, group_id).await;
    Ok(Json(updated))
}

pub async fn upload_group_avatar(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(group_id): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Json<Group>> {
    let role = group_service::require_membership(&state.db, group_id, auth.user_id).await?;
    let existing = fetch_group_row(&state.db, group_id).await?;
    if existing.edit_info_policy == "admins" && role != "admin" {
        return Err(AppError::Forbidden(
            "Only group admins can update group avatar".to_string(),
        ));
    }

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
    let _ = fs::remove_file(dir.join(format!("group_{group_id}.{other_ext}"))).await;

    let filename = format!("group_{group_id}.{ext}");
    fs::write(dir.join(&filename), &body)
        .await
        .map_err(|e| AppError::Internal(format!("Failed to write group avatar: {e}")))?;

    let avatar_url = format!(
        "{}/avatars/{}?v={}",
        state.config.public_base_url,
        filename,
        chrono::Utc::now().timestamp()
    );

    let updated = sqlx::query_as::<_, Group>(
        r#"
        UPDATE groups
        SET avatar_url = $2, updated_at = now()
        WHERE id = $1
        RETURNING id, name, description, avatar_url, edit_info_policy, send_message_policy, add_member_policy, created_by, created_at, updated_at
        "#,
    )
    .bind(group_id)
    .bind(&avatar_url)
    .fetch_one(&state.db)
    .await?;

    group_service::broadcast_group_updated(&state.db, &state.ws_registry, group_id).await;
    Ok(Json(updated))
}

pub async fn delete_group_avatar(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(group_id): Path<Uuid>,
) -> AppResult<Json<Group>> {
    let role = group_service::require_membership(&state.db, group_id, auth.user_id).await?;
    let existing = fetch_group_row(&state.db, group_id).await?;
    if existing.edit_info_policy == "admins" && role != "admin" {
        return Err(AppError::Forbidden(
            "Only group admins can delete group avatar".to_string(),
        ));
    }

    let dir = PathBuf::from(&state.config.avatar_storage_dir);
    let _ = fs::remove_file(dir.join(format!("group_{group_id}.jpg"))).await;
    let _ = fs::remove_file(dir.join(format!("group_{group_id}.webp"))).await;

    let updated = sqlx::query_as::<_, Group>(
        r#"
        UPDATE groups
        SET avatar_url = NULL, updated_at = now()
        WHERE id = $1
        RETURNING id, name, description, avatar_url, edit_info_policy, send_message_policy, add_member_policy, created_by, created_at, updated_at
        "#,
    )
    .bind(group_id)
    .fetch_one(&state.db)
    .await?;

    group_service::broadcast_group_updated(&state.db, &state.ws_registry, group_id).await;
    Ok(Json(updated))
}

pub async fn add_member(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(group_id): Path<Uuid>,
    Json(req): Json<AddMemberRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let role = group_service::require_membership(&state.db, group_id, auth.user_id).await?;
    let group = fetch_group_row(&state.db, group_id).await?;
    if group.add_member_policy == "admins" && role != "admin" {
        return Err(AppError::Forbidden(
            "Only group admins can add members".to_string(),
        ));
    }

    social_service::check_can_add_to_group(&state.db, auth.user_id, req.user_id).await?;
    group_service::add_member(&state.db, group_id, req.user_id).await?;
    group_service::broadcast_group_updated(&state.db, &state.ws_registry, group_id).await;
    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn update_member_role(
    State(state): State<AppState>,
    auth: AuthContext,
    Path((group_id, user_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdateMemberRoleRequest>,
) -> AppResult<Json<serde_json::Value>> {
    group_service::require_admin(&state.db, group_id, auth.user_id).await?;
    if !matches!(req.role.as_str(), "admin" | "member") {
        return Err(AppError::Validation(
            "role must be 'admin' or 'member'".to_string(),
        ));
    }

    let res = sqlx::query("UPDATE group_members SET role = $3 WHERE group_id = $1 AND user_id = $2")
        .bind(group_id)
        .bind(user_id)
        .bind(&req.role)
        .execute(&state.db)
        .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("Group member not found".to_string()));
    }

    group_service::broadcast_group_updated(&state.db, &state.ws_registry, group_id).await;
    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn remove_member(
    State(state): State<AppState>,
    auth: AuthContext,
    Path((group_id, user_id)): Path<(Uuid, Uuid)>,
) -> AppResult<Json<serde_json::Value>> {
    if auth.user_id != user_id {
        group_service::require_admin(&state.db, group_id, auth.user_id).await?;
    } else {
        group_service::require_membership(&state.db, group_id, auth.user_id).await?;
    }
    group_service::remove_member(&state.db, group_id, user_id).await?;
    state.ws_registry.send_to_user(
        user_id,
        crate::ws::protocol::ServerFrame::GroupUpdated { group_id },
    );
    group_service::broadcast_group_updated(&state.db, &state.ws_registry, group_id).await;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Debug, Serialize)]
pub struct GroupReceiptUserDto {
    pub user_id: Uuid,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Serialize)]
pub struct GroupMessageInfoResponse {
    pub message_id: Uuid,
    pub group_id: Uuid,
    pub read_by: Vec<GroupReceiptUserDto>,
    pub delivered_to: Vec<GroupReceiptUserDto>,
    pub pending: Vec<GroupReceiptUserDto>,
}

pub async fn get_group_message_info(
    State(state): State<AppState>,
    auth: AuthContext,
    Path((group_id, message_id)): Path<(Uuid, Uuid)>,
) -> AppResult<Json<GroupMessageInfoResponse>> {
    group_service::require_membership(&state.db, group_id, auth.user_id).await?;

    let batch_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT batch_id FROM group_message_receipts WHERE group_id = $1 AND (message_id = $2 OR batch_id = $2) LIMIT 1",
    )
    .bind(group_id)
    .bind(message_id)
    .fetch_optional(&state.db)
    .await?;

    let Some(batch_id) = batch_id else {
        return Ok(Json(GroupMessageInfoResponse {
            message_id,
            group_id,
            read_by: vec![],
            delivered_to: vec![],
            pending: vec![],
        }));
    };

    #[derive(sqlx::FromRow)]
    struct ReceiptAggRow {
        user_id: Uuid,
        username: String,
        display_name: String,
        avatar_url: Option<String>,
        delivered_at: Option<chrono::DateTime<chrono::Utc>>,
        read_at: Option<chrono::DateTime<chrono::Utc>>,
    }

    let rows = sqlx::query_as::<_, ReceiptAggRow>(
        r#"
        SELECT
            u.id AS user_id,
            u.username,
            u.display_name,
            u.avatar_url,
            MAX(r.delivered_at) AS delivered_at,
            MAX(r.read_at) AS read_at
        FROM group_message_receipts r
        JOIN users u ON u.id = r.recipient_user_id
        WHERE r.group_id = $1 AND r.batch_id = $2
        GROUP BY u.id, u.username, u.display_name, u.avatar_url
        ORDER BY MAX(r.read_at) DESC NULLS LAST, MAX(r.delivered_at) DESC NULLS LAST, u.display_name ASC
        "#,
    )
    .bind(group_id)
    .bind(batch_id)
    .fetch_all(&state.db)
    .await?;

    let mut read_by = Vec::new();
    let mut delivered_to = Vec::new();
    let mut pending = Vec::new();

    for r in rows {
        let dto = GroupReceiptUserDto {
            user_id: r.user_id,
            username: r.username,
            display_name: r.display_name,
            avatar_url: r.avatar_url,
            delivered_at: r.delivered_at,
            read_at: r.read_at,
        };
        if dto.read_at.is_some() {
            read_by.push(dto);
        } else if dto.delivered_at.is_some() {
            delivered_to.push(dto);
        } else {
            pending.push(dto);
        }
    }

    Ok(Json(GroupMessageInfoResponse {
        message_id,
        group_id,
        read_by,
        delivered_to,
        pending,
    }))
}

#[derive(Debug, Deserialize)]
pub struct PokerTransferRequest {
    pub to_user_id: Uuid,
    pub amount: i64,
}

pub async fn execute_poker_transfer(
    state: &AppState,
    group_id: Uuid,
    from_user_id: Uuid,
    to_user_id: Uuid,
    amount: i64,
) -> AppResult<(i64, i64)> {
    if amount <= 0 {
        return Err(AppError::Validation(
            "Transfer amount must be greater than 0".to_string(),
        ));
    }
    if from_user_id == to_user_id {
        return Err(AppError::Validation(
            "Cannot transfer chips to yourself".to_string(),
        ));
    }

    group_service::require_membership(&state.db, group_id, from_user_id).await?;
    group_service::require_membership(&state.db, group_id, to_user_id).await?;

    // Prevent transferring while an active poker hand is mid-flight in this group
    if let Ok(mut conn) = state.redis.get().await {
        let raw: Option<String> = redis::cmd("GET")
            .arg(format!("poker:group:{group_id}"))
            .query_async(&mut conn)
            .await
            .unwrap_or(None);
        if let Some(table) =
            raw.and_then(|s| serde_json::from_str::<crate::services::poker_service::PokerTable>(&s).ok())
        {
            if !matches!(table.phase.as_str(), "waiting" | "showdown") {
                return Err(AppError::Conflict(
                    "Finish the current poker hand before transferring chips".to_string(),
                ));
            }
        }
    }

    let mut tx = state.db.begin().await?;

    let deducted: Option<(i64,)> = sqlx::query_as(
        r#"
        UPDATE group_members
        SET poker_chips = poker_chips - $3
        WHERE group_id = $1 AND user_id = $2 AND poker_chips >= $3
        RETURNING poker_chips
        "#,
    )
    .bind(group_id)
    .bind(from_user_id)
    .bind(amount)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((from_balance,)) = deducted else {
        return Err(AppError::Validation("Insufficient poker chips".to_string()));
    };

    let (to_balance,): (i64,) = sqlx::query_as(
        r#"
        UPDATE group_members
        SET poker_chips = poker_chips + $3
        WHERE group_id = $1 AND user_id = $2
        RETURNING poker_chips
        "#,
    )
    .bind(group_id)
    .bind(to_user_id)
    .bind(amount)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO poker_transfers (id, group_id, from_user_id, to_user_id, amount)
        VALUES ($1, $2, $3, $4, $5)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(group_id)
    .bind(from_user_id)
    .bind(to_user_id)
    .bind(amount)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    // Sync seated stacks in Redis if a poker table exists in waiting/showdown phase
    if let Ok(mut conn) = state.redis.get().await {
        let key = format!("poker:group:{group_id}");
        let raw: Option<String> = redis::cmd("GET")
            .arg(&key)
            .query_async(&mut conn)
            .await
            .unwrap_or(None);
        if let Some(mut table) =
            raw.and_then(|s| serde_json::from_str::<crate::services::poker_service::PokerTable>(&s).ok())
        {
            if matches!(table.phase.as_str(), "waiting" | "showdown") {
                for p in &mut table.players {
                    if p.user_id == from_user_id {
                        p.chips = from_balance;
                    } else if p.user_id == to_user_id {
                        p.chips = to_balance;
                    }
                }
                if let Ok(json_str) = serde_json::to_string(&table) {
                    let _: Result<(), _> = redis::cmd("SET")
                        .arg(&key)
                        .arg(json_str)
                        .arg("EX")
                        .arg(14400)
                        .query_async(&mut conn)
                        .await;
                }
                let devs: Vec<(Uuid,)> = sqlx::query_as(
                    "SELECT d.id FROM group_members gm JOIN devices d ON d.user_id = gm.user_id WHERE gm.group_id = $1",
                )
                .bind(group_id)
                .fetch_all(&state.db)
                .await
                .unwrap_or_default();
                let frame = crate::ws::protocol::ServerFrame::PokerState {
                    group_id,
                    phase: table.phase.clone(),
                    pot: table.pot,
                    current_bet: table.current_bet,
                    turn_user_id: table.turn_user_id(),
                    community: table.community.clone(),
                    players: table.public_players(),
                    winners: table.winners.clone(),
                    winning_hand: table.winning_hand.clone(),
                    turn_deadline_ms: table.turn_deadline_ms,
                };
                for (dev_id,) in devs {
                    state.ws_registry.send_to_device(dev_id, frame.clone());
                }
            }
        }
    }

    // Broadcast group.updated & notify recipients so balances refresh immediately
    group_service::broadcast_group_updated(&state.db, &state.ws_registry, group_id).await;
    let devices: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT d.id FROM group_members gm JOIN devices d ON d.user_id = gm.user_id WHERE gm.group_id = $1",
    )
    .bind(group_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    for (dev_id,) in devices {
        state.ws_registry.send_to_device(
            dev_id,
            crate::ws::protocol::ServerFrame::PokerTransferred {
                group_id,
                from_user_id,
                to_user_id,
                amount,
            },
        );
    }

    Ok((from_balance, to_balance))
}

pub async fn transfer_poker_chips(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(group_id): Path<Uuid>,
    Json(req): Json<PokerTransferRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let (from_balance, to_balance) = execute_poker_transfer(
        &state,
        group_id,
        auth.user_id,
        req.to_user_id,
        req.amount,
    )
    .await?;

    Ok(Json(serde_json::json!({
        "ok": true,
        "from_balance": from_balance,
        "to_balance": to_balance
    })))
}
