use axum::{
    extract::{Path, State},
    Json,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{PublicUser, User},
    services::{auth_service::AuthContext, social_service},
    state::AppState,
    ws::protocol::ServerFrame,
};

#[derive(Debug, Serialize)]
pub struct PrivacySettingsResponse {
    pub group_add_policy: String,
    pub message_policy: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdatePrivacyRequest {
    pub group_add_policy: Option<String>,
    pub message_policy: Option<String>,
}

pub async fn get_privacy(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<PrivacySettingsResponse>> {
    let (group_add_policy, message_policy): (String, String) =
        sqlx::query_as("SELECT group_add_policy, message_policy FROM users WHERE id = $1")
            .bind(auth.user_id)
            .fetch_one(&state.db)
            .await?;

    Ok(Json(PrivacySettingsResponse {
        group_add_policy,
        message_policy,
    }))
}

pub async fn update_privacy(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<UpdatePrivacyRequest>,
) -> AppResult<Json<PrivacySettingsResponse>> {
    if let Some(ref g) = req.group_add_policy {
        if !matches!(g.as_str(), "everyone" | "friends" | "nobody") {
            return Err(AppError::Validation(
                "group_add_policy must be 'everyone', 'friends', or 'nobody'".to_string(),
            ));
        }
    }
    if let Some(ref m) = req.message_policy {
        if !matches!(m.as_str(), "everyone" | "friends") {
            return Err(AppError::Validation(
                "message_policy must be 'everyone' or 'friends'".to_string(),
            ));
        }
    }

    let (group_add_policy, message_policy): (String, String) = sqlx::query_as(
        r#"
        UPDATE users
        SET group_add_policy = COALESCE($2, group_add_policy),
            message_policy = COALESCE($3, message_policy)
        WHERE id = $1
        RETURNING group_add_policy, message_policy
        "#,
    )
    .bind(auth.user_id)
    .bind(req.group_add_policy.as_deref())
    .bind(req.message_policy.as_deref())
    .fetch_one(&state.db)
    .await?;

    Ok(Json(PrivacySettingsResponse {
        group_add_policy,
        message_policy,
    }))
}

#[derive(Debug, Serialize)]
pub struct BlockedUserDto {
    pub user: PublicUser,
    pub blocked_at: DateTime<Utc>,
}

pub async fn block_user(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(target_user_id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    if auth.user_id == target_user_id {
        return Err(AppError::Validation("Cannot block yourself".to_string()));
    }

    let mut tx = state.db.begin().await?;
    sqlx::query(
        r#"
        INSERT INTO user_blocks (blocker_id, blocked_id)
        VALUES ($1, $2)
        ON CONFLICT (blocker_id, blocked_id) DO NOTHING
        "#,
    )
    .bind(auth.user_id)
    .bind(target_user_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        DELETE FROM friendships
        WHERE (requester_id = $1 AND addressee_id = $2)
           OR (requester_id = $2 AND addressee_id = $1)
        "#,
    )
    .bind(auth.user_id)
    .bind(target_user_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn unblock_user(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(target_user_id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    sqlx::query("DELETE FROM user_blocks WHERE blocker_id = $1 AND blocked_id = $2")
        .bind(auth.user_id)
        .bind(target_user_id)
        .execute(&state.db)
        .await?;

    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn list_blocked(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<Vec<BlockedUserDto>>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        username: String,
        display_name: String,
        avatar_url: Option<String>,
        blocked_at: DateTime<Utc>,
    }

    let rows = sqlx::query_as::<_, Row>(
        r#"
        SELECT u.id, u.username, u.display_name, u.avatar_url, b.created_at AS blocked_at
        FROM user_blocks b
        JOIN users u ON u.id = b.blocked_id
        WHERE b.blocker_id = $1
        ORDER BY b.created_at DESC
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(
        rows.into_iter()
            .map(|r| BlockedUserDto {
                user: PublicUser {
                    id: r.id,
                    username: r.username,
                    display_name: r.display_name,
                    avatar_url: r.avatar_url,
                },
                blocked_at: r.blocked_at,
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize)]
pub struct FriendRequestPayload {
    pub user_id: Uuid,
}

#[derive(Debug, Serialize)]
pub struct FriendRequestDto {
    pub id: Uuid,
    pub user: PublicUser,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct FriendRequestsListResponse {
    pub incoming: Vec<FriendRequestDto>,
    pub outgoing: Vec<FriendRequestDto>,
}

#[derive(Debug, Serialize)]
pub struct FriendDto {
    pub user: PublicUser,
    pub is_online: bool,
    pub last_seen_at: Option<DateTime<Utc>>,
}

pub async fn send_friend_request(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<FriendRequestPayload>,
) -> AppResult<Json<serde_json::Value>> {
    if auth.user_id == req.user_id {
        return Err(AppError::Validation(
            "Cannot send friend request to yourself".to_string(),
        ));
    }

    if social_service::is_blocked_either_way(&state.db, auth.user_id, req.user_id).await? {
        return Err(AppError::Forbidden(
            "Cannot send friend request (user blocked)".to_string(),
        ));
    }

    let target_exists: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM users WHERE id = $1")
        .bind(req.user_id)
        .fetch_optional(&state.db)
        .await?;
    if target_exists.is_none() {
        return Err(AppError::NotFound("User not found".to_string()));
    }

    let me = sqlx::query_as::<_, User>(
        "SELECT id, username, display_name, password_hash, avatar_url, created_at FROM users WHERE id = $1",
    )
    .bind(auth.user_id)
    .fetch_one(&state.db)
    .await?;

    // Check if there's an incoming pending request from target -> auto-accept
    let reverse: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, status FROM friendships WHERE requester_id = $1 AND addressee_id = $2",
    )
    .bind(req.user_id)
    .bind(auth.user_id)
    .fetch_optional(&state.db)
    .await?;

    if let Some((rev_id, rev_status)) = reverse {
        if rev_status == "accepted" {
            return Ok(Json(serde_json::json!({ "id": rev_id, "status": "accepted" })));
        }
        if rev_status == "pending" {
            sqlx::query("UPDATE friendships SET status = 'accepted', updated_at = now() WHERE id = $1")
                .bind(rev_id)
                .execute(&state.db)
                .await?;
            let delivered = state.ws_registry.send_to_user(
                req.user_id,
                ServerFrame::FriendAccepted {
                    request_id: rev_id,
                    by_user_id: me.id,
                    by_username: me.username.clone(),
                    by_display_name: me.display_name.clone(),
                },
            );
            if delivered == 0 {
                let db_clone = state.db.clone();
                let push_clone = std::sync::Arc::clone(&state.push_service);
                let target_uid = req.user_id;
                tokio::spawn(async move {
                    push_clone
                        .send_friend_wakeup(
                            &db_clone,
                            target_uid,
                            "friend_accepted",
                            rev_id,
                            me.id,
                            &me.username,
                            &me.display_name,
                            me.avatar_url.as_deref(),
                        )
                        .await;
                });
            }
            return Ok(Json(serde_json::json!({ "id": rev_id, "status": "accepted" })));
        }
    }

    let request_id = Uuid::new_v4();
    let row: (Uuid, String) = sqlx::query_as(
        r#"
        INSERT INTO friendships (id, requester_id, addressee_id, status)
        VALUES ($1, $2, $3, 'pending')
        ON CONFLICT (requester_id, addressee_id)
        DO UPDATE SET status = CASE
            WHEN friendships.status = 'accepted' THEN 'accepted'
            ELSE 'pending'
        END,
        updated_at = now()
        RETURNING id, status
        "#,
    )
    .bind(request_id)
    .bind(auth.user_id)
    .bind(req.user_id)
    .fetch_one(&state.db)
    .await?;

    if row.1 == "pending" {
        let delivered = state.ws_registry.send_to_user(
            req.user_id,
            ServerFrame::FriendRequest {
                request_id: row.0,
                from_user_id: me.id,
                from_username: me.username.clone(),
                from_display_name: me.display_name.clone(),
            },
        );
        if delivered == 0 {
            let db_clone = state.db.clone();
            let push_clone = std::sync::Arc::clone(&state.push_service);
            let target_uid = req.user_id;
            let req_id = row.0;
            tokio::spawn(async move {
                push_clone
                    .send_friend_wakeup(
                        &db_clone,
                        target_uid,
                        "friend_request",
                        req_id,
                        me.id,
                        &me.username,
                        &me.display_name,
                        me.avatar_url.as_deref(),
                    )
                    .await;
            });
        }
    }

    Ok(Json(serde_json::json!({ "id": row.0, "status": row.1 })))
}

pub async fn accept_friend_request(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(request_id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    let row: Option<(Uuid,)> = sqlx::query_as(
        r#"
        UPDATE friendships
        SET status = 'accepted', updated_at = now()
        WHERE id = $1 AND addressee_id = $2 AND status = 'pending'
        RETURNING requester_id
        "#,
    )
    .bind(request_id)
    .bind(auth.user_id)
    .fetch_optional(&state.db)
    .await?;

    let (requester_id,) = row.ok_or_else(|| {
        AppError::NotFound("Pending friend request not found".to_string())
    })?;

    let me = sqlx::query_as::<_, User>(
        "SELECT id, username, display_name, password_hash, avatar_url, created_at FROM users WHERE id = $1",
    )
    .bind(auth.user_id)
    .fetch_one(&state.db)
    .await?;

    let delivered = state.ws_registry.send_to_user(
        requester_id,
        ServerFrame::FriendAccepted {
            request_id,
            by_user_id: me.id,
            by_username: me.username.clone(),
            by_display_name: me.display_name.clone(),
        },
    );
    if delivered == 0 {
        let db_clone = state.db.clone();
        let push_clone = std::sync::Arc::clone(&state.push_service);
        tokio::spawn(async move {
            push_clone
                .send_friend_wakeup(
                    &db_clone,
                    requester_id,
                    "friend_accepted",
                    request_id,
                    me.id,
                    &me.username,
                    &me.display_name,
                    me.avatar_url.as_deref(),
                )
                .await;
        });
    }

    Ok(Json(serde_json::json!({ "ok": true, "status": "accepted" })))
}

pub async fn decline_friend_request(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(request_id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    let res = sqlx::query(
        "DELETE FROM friendships WHERE id = $1 AND (addressee_id = $2 OR requester_id = $2) AND status = 'pending'",
    )
    .bind(request_id)
    .bind(auth.user_id)
    .execute(&state.db)
    .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(
            "Pending friend request not found".to_string(),
        ));
    }

    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn list_friend_requests(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<FriendRequestsListResponse>> {
    #[derive(sqlx::FromRow)]
    struct ReqRow {
        id: Uuid,
        user_id: Uuid,
        username: String,
        display_name: String,
        avatar_url: Option<String>,
        status: String,
        created_at: DateTime<Utc>,
    }

    let incoming_rows = sqlx::query_as::<_, ReqRow>(
        r#"
        SELECT f.id, u.id AS user_id, u.username, u.display_name, u.avatar_url, f.status, f.created_at
        FROM friendships f
        JOIN users u ON u.id = f.requester_id
        WHERE f.addressee_id = $1 AND f.status = 'pending'
        ORDER BY f.created_at DESC
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;

    let outgoing_rows = sqlx::query_as::<_, ReqRow>(
        r#"
        SELECT f.id, u.id AS user_id, u.username, u.display_name, u.avatar_url, f.status, f.created_at
        FROM friendships f
        JOIN users u ON u.id = f.addressee_id
        WHERE f.requester_id = $1 AND f.status = 'pending'
        ORDER BY f.created_at DESC
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;

    let map_row = |r: ReqRow| FriendRequestDto {
        id: r.id,
        user: PublicUser {
            id: r.user_id,
            username: r.username,
            display_name: r.display_name,
            avatar_url: r.avatar_url,
        },
        status: r.status,
        created_at: r.created_at,
    };

    Ok(Json(FriendRequestsListResponse {
        incoming: incoming_rows.into_iter().map(map_row).collect(),
        outgoing: outgoing_rows.into_iter().map(map_row).collect(),
    }))
}

pub async fn list_friends(
    State(state): State<AppState>,
    auth: AuthContext,
) -> AppResult<Json<Vec<FriendDto>>> {
    #[derive(sqlx::FromRow)]
    struct FriendRow {
        id: Uuid,
        username: String,
        display_name: String,
        avatar_url: Option<String>,
        last_seen_at: DateTime<Utc>,
    }

    let rows = sqlx::query_as::<_, FriendRow>(
        r#"
        SELECT u.id, u.username, u.display_name, u.avatar_url, u.last_seen_at
        FROM friendships f
        JOIN users u ON u.id = CASE
            WHEN f.requester_id = $1 THEN f.addressee_id
            ELSE f.requester_id
        END
        WHERE f.status = 'accepted'
          AND (f.requester_id = $1 OR f.addressee_id = $1)
        ORDER BY u.display_name ASC
        "#,
    )
    .bind(auth.user_id)
    .fetch_all(&state.db)
    .await?;

    let friends = rows
        .into_iter()
        .map(|r| {
            let is_online = state.ws_registry.is_user_online(r.id);
            FriendDto {
                user: PublicUser {
                    id: r.id,
                    username: r.username,
                    display_name: r.display_name,
                    avatar_url: r.avatar_url,
                },
                is_online,
                last_seen_at: if is_online { None } else { Some(r.last_seen_at) },
            }
        })
        .collect();

    Ok(Json(friends))
}

pub async fn remove_friend(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(friend_user_id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    sqlx::query(
        r#"
        DELETE FROM friendships
        WHERE (requester_id = $1 AND addressee_id = $2)
           OR (requester_id = $2 AND addressee_id = $1)
        "#,
    )
    .bind(auth.user_id)
    .bind(friend_user_id)
    .execute(&state.db)
    .await?;

    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Debug, Serialize)]
pub struct RelationshipResponse {
    pub user_id: Uuid,
    pub can_message: bool,
    pub reason: Option<String>,
    pub friendship_status: String,
    pub is_blocked_by_me: bool,
    pub is_blocked_by_them: bool,
    pub peer_message_policy: String,
    pub peer_has_active_device: bool,
}

pub async fn get_relationship(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(target_user_id): Path<Uuid>,
) -> AppResult<Json<RelationshipResponse>> {
    let peer_message_policy: String =
        sqlx::query_scalar("SELECT message_policy FROM users WHERE id = $1")
            .bind(target_user_id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| AppError::NotFound("User not found".to_string()))?;

    let is_blocked_by_me: bool = sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM user_blocks WHERE blocker_id = $1 AND blocked_id = $2 LIMIT 1",
    )
    .bind(auth.user_id)
    .bind(target_user_id)
    .fetch_optional(&state.db)
    .await?
    .is_some();

    let is_blocked_by_them: bool = sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM user_blocks WHERE blocker_id = $1 AND blocked_id = $2 LIMIT 1",
    )
    .bind(target_user_id)
    .bind(auth.user_id)
    .fetch_optional(&state.db)
    .await?
    .is_some();

    let friendship_row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
        r#"
        SELECT requester_id, addressee_id, status
        FROM friendships
        WHERE (requester_id = $1 AND addressee_id = $2)
           OR (requester_id = $2 AND addressee_id = $1)
        LIMIT 1
        "#,
    )
    .bind(auth.user_id)
    .bind(target_user_id)
    .fetch_optional(&state.db)
    .await?;

    let friendship_status = match friendship_row {
        Some((_, _, status)) if status == "accepted" => "accepted".to_string(),
        Some((req_id, _, status)) if status == "pending" && req_id == auth.user_id => {
            "pending_outgoing".to_string()
        }
        Some((_, _, status)) if status == "pending" => "pending_incoming".to_string(),
        _ => "none".to_string(),
    };

    let peer_has_active_device: bool = sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM devices d JOIN identity_keys ik ON ik.device_id = d.id WHERE d.user_id = $1 LIMIT 1",
    )
    .bind(target_user_id)
    .fetch_optional(&state.db)
    .await?
    .is_some();

    let (can_message, reason) = if is_blocked_by_me {
        (false, Some("blocked_user".to_string()))
    } else if is_blocked_by_them {
        (false, Some("blocked_by_user".to_string()))
    } else if peer_message_policy == "friends" && friendship_status != "accepted" {
        (false, Some("friends_only".to_string()))
    } else if !peer_has_active_device {
        (false, Some("user_logged_out".to_string()))
    } else {
        (true, None)
    };

    Ok(Json(RelationshipResponse {
        user_id: target_user_id,
        can_message,
        reason,
        friendship_status,
        is_blocked_by_me,
        is_blocked_by_them,
        peer_message_policy,
        peer_has_active_device,
    }))
}
