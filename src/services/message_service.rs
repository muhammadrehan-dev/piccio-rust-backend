use std::sync::Arc;

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    error::AppResult,
    models::OfflineMessage,
    services::push_service::PushService,
    ws::{protocol::ServerFrame, registry::ConnectionRegistry},
};

pub async fn deliver_or_queue(
    db: &PgPool,
    registry: &ConnectionRegistry,
    push: &Arc<PushService>,
    sender_user_id: Uuid,
    sender_device_id: Uuid,
    recipient_user_id: Uuid,
    recipient_device_id: Uuid,
    group_id: Option<Uuid>,
    message_type: &str,
    ciphertext: &str,
) -> AppResult<Uuid> {
    let message_id = Uuid::new_v4();
    let created_at = chrono::Utc::now();

    let frame = ServerFrame::MessageDeliver {
        id: message_id,
        sender_user_id,
        sender_device_id,
        group_id,
        message_type: message_type.to_string(),
        ciphertext: ciphertext.to_string(),
        created_at,
    };

    // Always persist until receiver sends message.ack (prevents message loss on half-open WS)
    sqlx::query(
        r#"
        INSERT INTO offline_messages (
            id, sender_user_id, sender_device_id, recipient_user_id,
            recipient_device_id, group_id, message_type, ciphertext, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        "#,
    )
    .bind(message_id)
    .bind(sender_user_id)
    .bind(sender_device_id)
    .bind(recipient_user_id)
    .bind(recipient_device_id)
    .bind(group_id)
    .bind(message_type)
    .bind(ciphertext)
    .bind(created_at)
    .execute(db)
    .await?;

    let _ = sqlx::query(
        r#"
        INSERT INTO message_receipts (message_id, sender_user_id, recipient_user_id, group_id, created_at)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (message_id) DO NOTHING
        "#,
    )
    .bind(message_id)
    .bind(sender_user_id)
    .bind(recipient_user_id)
    .bind(group_id)
    .bind(created_at)
    .execute(db)
    .await;

    let pushed_ws = registry.send_to_device(recipient_device_id, frame);

    let db_clone = db.clone();
    let push_clone = Arc::clone(push);
    tokio::spawn(async move {
        if pushed_ws {
            // If WS was half-open and client didn't ACK within 3s, wake via HIGH-priority FCM
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let delivered: Option<(Option<chrono::DateTime<chrono::Utc>>,)> =
                sqlx::query_as("SELECT delivered_at FROM offline_messages WHERE id = $1")
                    .bind(message_id)
                    .fetch_optional(&db_clone)
                    .await
                    .ok()
                    .flatten();
            if let Some((Some(_),)) = delivered {
                return;
            }
        }
        push_clone
            .send_message_wakeup(&db_clone, recipient_device_id, sender_user_id, group_id)
            .await;
    });

    Ok(message_id)
}

pub async fn flush_offline_messages_to_tx(
    db: &PgPool,
    tx: &tokio::sync::mpsc::UnboundedSender<ServerFrame>,
    device_id: Uuid,
    already_sent: &std::collections::HashSet<Uuid>,
) -> AppResult<Vec<Uuid>> {
    let messages = sqlx::query_as::<_, OfflineMessage>(
        r#"
        SELECT id, sender_user_id, sender_device_id, recipient_user_id,
               recipient_device_id, group_id, message_type, ciphertext, created_at
        FROM offline_messages
        WHERE recipient_device_id = $1
          AND delivered_at IS NULL
        ORDER BY created_at ASC
        LIMIT 500
        "#,
    )
    .bind(device_id)
    .fetch_all(db)
    .await?;

    let mut sent_ids = Vec::with_capacity(messages.len());
    for msg in messages {
        if already_sent.contains(&msg.id) {
            continue;
        }
        let frame = ServerFrame::MessageDeliver {
            id: msg.id,
            sender_user_id: msg.sender_user_id,
            sender_device_id: msg.sender_device_id,
            group_id: msg.group_id,
            message_type: msg.message_type,
            ciphertext: msg.ciphertext,
            created_at: msg.created_at,
        };
        if tx.send(frame).is_ok() {
            sent_ids.push(msg.id);
        }
    }

    Ok(sent_ids)
}

pub async fn ack_message(db: &PgPool, message_id: Uuid, recipient_device_id: Uuid) -> AppResult<()> {
    sqlx::query(
        r#"
        UPDATE offline_messages
        SET delivered_at = COALESCE(delivered_at, now())
        WHERE id = $1 AND recipient_device_id = $2
        "#,
    )
    .bind(message_id)
    .bind(recipient_device_id)
    .execute(db)
    .await?;

    Ok(())
}

pub async fn send_or_queue_receipt(
    db: &PgPool,
    registry: &ConnectionRegistry,
    recipient_user_id: Uuid,
    from_user_id: Uuid,
    from_device_id: Uuid,
    message_id: Uuid,
    group_id: Option<Uuid>,
    status: &str,
) -> AppResult<()> {
    let at = chrono::Utc::now();
    let frame = ServerFrame::MessageStatus {
        message_id,
        user_id: from_user_id,
        device_id: from_device_id,
        group_id,
        status: status.to_string(),
        at,
    };

    if registry.send_to_user(recipient_user_id, frame) > 0 {
        return Ok(());
    }

    sqlx::query(
        r#"
        INSERT INTO pending_receipts (
            id, recipient_user_id, from_user_id, from_device_id,
            message_id, group_id, status, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(recipient_user_id)
    .bind(from_user_id)
    .bind(from_device_id)
    .bind(message_id)
    .bind(group_id)
    .bind(status)
    .bind(at)
    .execute(db)
    .await?;

    Ok(())
}

pub async fn flush_pending_receipts(
    db: &PgPool,
    registry: &ConnectionRegistry,
    user_id: Uuid,
    device_id: Uuid,
) -> AppResult<()> {
    #[derive(sqlx::FromRow)]
    struct ReceiptRow {
        id: Uuid,
        from_user_id: Uuid,
        from_device_id: Uuid,
        message_id: Uuid,
        group_id: Option<Uuid>,
        status: String,
        created_at: chrono::DateTime<chrono::Utc>,
    }

    let rows = sqlx::query_as::<_, ReceiptRow>(
        r#"
        SELECT id, from_user_id, from_device_id, message_id, group_id, status, created_at
        FROM pending_receipts
        WHERE recipient_user_id = $1
        ORDER BY created_at ASC
        LIMIT 500
        "#,
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;

    for row in rows {
        let sent = registry.send_to_device(
            device_id,
            ServerFrame::MessageStatus {
                message_id: row.message_id,
                user_id: row.from_user_id,
                device_id: row.from_device_id,
                group_id: row.group_id,
                status: row.status,
                at: row.created_at,
            },
        );
        if sent {
            let _ = sqlx::query("DELETE FROM pending_receipts WHERE id = $1")
                .bind(row.id)
                .execute(db)
                .await;
        }
    }

    Ok(())
}

pub fn make_receipt_payload(message_id: Uuid, status: &str) -> serde_json::Value {
    json!({
        "message_id": message_id,
        "status": status
    })
}

pub fn spawn_retention_cleanup(db: PgPool) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(900));
        loop {
            interval.tick().await;

            match sqlx::query(
                "DELETE FROM offline_messages WHERE delivered_at IS NOT NULL AND delivered_at < now() - interval '24 hours'",
            )
            .execute(&db)
            .await
            {
                Ok(res) if res.rows_affected() > 0 => {
                    tracing::info!(
                        deleted = res.rows_affected(),
                        "Purged delivered offline_messages (>24h after receipt)"
                    );
                }
                Err(e) => tracing::error!(error = ?e, "Failed to purge offline_messages"),
                _ => {}
            }

            match sqlx::query_scalar::<_, String>(
                "DELETE FROM media_objects WHERE downloaded_at IS NOT NULL AND downloaded_at < now() - interval '24 hours' RETURNING storage_path",
            )
            .fetch_all(&db)
            .await
            {
                Ok(paths) if !paths.is_empty() => {
                    let count = paths.len();
                    for path in paths {
                        let _ = tokio::fs::remove_file(&path).await;
                    }
                    tracing::info!(deleted = count, "Purged downloaded encrypted media (>24h after receipt)");
                }
                Err(e) => tracing::error!(error = ?e, "Failed to purge media_objects"),
                _ => {}
            }

            let _ = sqlx::query(
                "DELETE FROM refresh_tokens WHERE expires_at < now() OR revoked_at < now() - interval '24 hours'",
            )
            .execute(&db)
            .await;

            let _ = sqlx::query("DELETE FROM calls WHERE started_at < now() - interval '24 hours'")
                .execute(&db)
                .await;

            let _ = sqlx::query(
                "DELETE FROM pending_receipts WHERE created_at < now() - interval '24 hours'",
            )
            .execute(&db)
            .await;

            let _ = sqlx::query(
                "DELETE FROM group_message_receipts WHERE created_at < now() - interval '24 hours'",
            )
            .execute(&db)
            .await;

            let _ = sqlx::query(
                "DELETE FROM message_receipts WHERE created_at < now() - interval '24 hours'",
            )
            .execute(&db)
            .await;
        }
    });
}
