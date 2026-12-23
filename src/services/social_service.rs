use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

pub async fn is_blocked_either_way(db: &PgPool, user_a: Uuid, user_b: Uuid) -> AppResult<bool> {
    let exists: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM user_blocks
        WHERE (blocker_id = $1 AND blocked_id = $2)
           OR (blocker_id = $2 AND blocked_id = $1)
        LIMIT 1
        "#,
    )
    .bind(user_a)
    .bind(user_b)
    .fetch_optional(db)
    .await?;
    Ok(exists.is_some())
}

pub async fn are_friends(db: &PgPool, user_a: Uuid, user_b: Uuid) -> AppResult<bool> {
    let exists: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1 FROM friendships
        WHERE status = 'accepted'
          AND ((requester_id = $1 AND addressee_id = $2)
            OR (requester_id = $2 AND addressee_id = $1))
        LIMIT 1
        "#,
    )
    .bind(user_a)
    .bind(user_b)
    .fetch_optional(db)
    .await?;
    Ok(exists.is_some())
}

pub enum MessageBlockReason {
    BlockedByUser,
    BlockedUser,
    FriendsOnly,
}

impl MessageBlockReason {
    pub fn code(&self) -> &'static str {
        match self {
            MessageBlockReason::BlockedByUser => "blocked_by_user",
            MessageBlockReason::BlockedUser => "blocked_user",
            MessageBlockReason::FriendsOnly => "friends_only",
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            MessageBlockReason::BlockedByUser => "You have been blocked by this user",
            MessageBlockReason::BlockedUser => "You have blocked this user",
            MessageBlockReason::FriendsOnly => {
                "Recipient only accepts messages from friends (send a friend request first)"
            }
        }
    }
}

pub async fn check_can_message_detailed(
    db: &PgPool,
    sender_id: Uuid,
    recipient_id: Uuid,
) -> AppResult<Result<(), MessageBlockReason>> {
    let blocked_by_me: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM user_blocks WHERE blocker_id = $1 AND blocked_id = $2 LIMIT 1",
    )
    .bind(sender_id)
    .bind(recipient_id)
    .fetch_optional(db)
    .await?;
    if blocked_by_me.is_some() {
        return Ok(Err(MessageBlockReason::BlockedUser));
    }

    let blocked_by_them: Option<(i32,)> = sqlx::query_as(
        "SELECT 1 FROM user_blocks WHERE blocker_id = $1 AND blocked_id = $2 LIMIT 1",
    )
    .bind(recipient_id)
    .bind(sender_id)
    .fetch_optional(db)
    .await?;
    if blocked_by_them.is_some() {
        return Ok(Err(MessageBlockReason::BlockedByUser));
    }

    let policy: Option<(String,)> =
        sqlx::query_as("SELECT message_policy FROM users WHERE id = $1")
            .bind(recipient_id)
            .fetch_optional(db)
            .await?;

    let Some((policy,)) = policy else {
        return Err(AppError::NotFound("Recipient user not found".to_string()));
    };

    if policy == "friends" && !are_friends(db, sender_id, recipient_id).await? {
        return Ok(Err(MessageBlockReason::FriendsOnly));
    }

    Ok(Ok(()))
}

pub async fn check_can_message(
    db: &PgPool,
    sender_id: Uuid,
    recipient_id: Uuid,
) -> AppResult<()> {
    match check_can_message_detailed(db, sender_id, recipient_id).await? {
        Ok(()) => Ok(()),
        Err(reason) => Err(AppError::Forbidden(reason.message().to_string())),
    }
}

pub async fn check_can_add_to_group(
    db: &PgPool,
    actor_id: Uuid,
    target_user_id: Uuid,
) -> AppResult<()> {
    if actor_id == target_user_id {
        return Ok(());
    }

    if is_blocked_either_way(db, actor_id, target_user_id).await? {
        return Err(AppError::Forbidden(
            "Cannot add user to group due to block settings".to_string(),
        ));
    }

    let policy: Option<(String,)> =
        sqlx::query_as("SELECT group_add_policy FROM users WHERE id = $1")
            .bind(target_user_id)
            .fetch_optional(db)
            .await?;

    let Some((policy,)) = policy else {
        return Err(AppError::NotFound("Target user not found".to_string()));
    };

    match policy.as_str() {
        "nobody" => Err(AppError::Forbidden(
            "User does not allow being added to groups".to_string(),
        )),
        "friends" => {
            if !are_friends(db, actor_id, target_user_id).await? {
                return Err(AppError::Forbidden(
                    "Only friends can add this user to groups".to_string(),
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
