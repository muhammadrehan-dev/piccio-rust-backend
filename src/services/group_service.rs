use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    models::{Group, GroupMemberDto},
    ws::{protocol::ServerFrame, registry::ConnectionRegistry},
};

pub async fn create_group(
    db: &PgPool,
    creator_id: Uuid,
    name: &str,
    description: Option<&str>,
    member_ids: &[Uuid],
) -> AppResult<Group> {
    let mut tx = db.begin().await?;
    let group_id = Uuid::new_v4();

    let group = sqlx::query_as::<_, Group>(
        r#"
        INSERT INTO groups (id, name, description, created_by)
        VALUES ($1, $2, $3, $4)
        RETURNING id, name, description, avatar_url, edit_info_policy, send_message_policy, add_member_policy, created_by, created_at, updated_at
        "#,
    )
    .bind(group_id)
    .bind(name)
    .bind(description)
    .bind(creator_id)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO group_members (group_id, user_id, role)
        VALUES ($1, $2, 'admin')
        "#,
    )
    .bind(group_id)
    .bind(creator_id)
    .execute(&mut *tx)
    .await?;

    for &member_id in member_ids {
        if member_id == creator_id {
            continue;
        }
        sqlx::query(
            r#"
            INSERT INTO group_members (group_id, user_id, role)
            VALUES ($1, $2, 'member')
            ON CONFLICT (group_id, user_id) DO NOTHING
            "#,
        )
        .bind(group_id)
        .bind(member_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(group)
}

pub async fn list_user_groups(db: &PgPool, user_id: Uuid) -> AppResult<Vec<Group>> {
    let groups = sqlx::query_as::<_, Group>(
        r#"
        SELECT g.id, g.name, g.description, g.avatar_url, g.edit_info_policy, g.send_message_policy, g.add_member_policy, g.created_by, g.created_at, g.updated_at
        FROM groups g
        JOIN group_members gm ON gm.group_id = g.id
        WHERE gm.user_id = $1
        ORDER BY g.updated_at DESC
        "#,
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;
    Ok(groups)
}

pub async fn require_membership(db: &PgPool, group_id: Uuid, user_id: Uuid) -> AppResult<String> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT role FROM group_members WHERE group_id = $1 AND user_id = $2",
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_optional(db)
    .await?;

    row.map(|r| r.0)
        .ok_or_else(|| AppError::Forbidden("Not a member of this group".to_string()))
}

pub async fn require_admin(db: &PgPool, group_id: Uuid, user_id: Uuid) -> AppResult<()> {
    let role = require_membership(db, group_id, user_id).await?;
    if role != "admin" {
        return Err(AppError::Forbidden("Admin role required".to_string()));
    }
    Ok(())
}

pub async fn get_group_members(db: &PgPool, group_id: Uuid) -> AppResult<Vec<GroupMemberDto>> {
    let members = sqlx::query_as::<_, GroupMemberDto>(
        r#"
        SELECT gm.user_id, u.username, u.display_name, u.avatar_url, gm.role, gm.poker_chips, gm.joined_at
        FROM group_members gm
        JOIN users u ON u.id = gm.user_id
        WHERE gm.group_id = $1
        ORDER BY gm.joined_at ASC
        "#,
    )
    .bind(group_id)
    .fetch_all(db)
    .await?;
    Ok(members)
}

pub async fn add_member(db: &PgPool, group_id: Uuid, user_id: Uuid) -> AppResult<()> {
    sqlx::query(
        r#"
        INSERT INTO group_members (group_id, user_id, role)
        VALUES ($1, $2, 'member')
        ON CONFLICT (group_id, user_id) DO NOTHING
        "#,
    )
    .bind(group_id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn remove_member(db: &PgPool, group_id: Uuid, user_id: Uuid) -> AppResult<()> {
    sqlx::query("DELETE FROM group_members WHERE group_id = $1 AND user_id = $2")
        .bind(group_id)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn get_group_recipient_devices(
    db: &PgPool,
    group_id: Uuid,
    exclude_device_id: Uuid,
) -> AppResult<Vec<(Uuid, Uuid)>> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"
        SELECT d.user_id, d.id
        FROM group_members gm
        JOIN devices d ON d.user_id = gm.user_id
        WHERE gm.group_id = $1 AND d.id <> $2
        "#,
    )
    .bind(group_id)
    .bind(exclude_device_id)
    .fetch_all(db)
    .await?;
    Ok(rows)
}

pub async fn broadcast_group_updated(
    db: &PgPool,
    registry: &ConnectionRegistry,
    group_id: Uuid,
) {
    let device_ids: Vec<(Uuid,)> = sqlx::query_as(
        r#"
        SELECT d.id
        FROM group_members gm
        JOIN devices d ON d.user_id = gm.user_id
        WHERE gm.group_id = $1
        "#,
    )
    .bind(group_id)
    .fetch_all(db)
    .await
    .unwrap_or_default();

    for (device_id,) in device_ids {
        registry.send_to_device(device_id, ServerFrame::GroupUpdated { group_id });
    }
}
