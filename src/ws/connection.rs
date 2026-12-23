use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    services::{auth_service::AuthContext, group_service, message_service, social_service},
    state::AppState,
    ws::protocol::{ClientFrame, ServerFrame},
};

pub async fn handle_socket(socket: WebSocket, state: AppState, auth: AuthContext) {
    let (mut ws_sender, mut ws_receiver) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerFrame>();
    let conn_id = Uuid::new_v4();

    // 1. Flush queued offline messages in strict FIFO order BEFORE exposing socket to live deliveries
    let mut sent_ids = std::collections::HashSet::new();
    match message_service::flush_offline_messages_to_tx(&state.db, &tx, auth.device_id, &sent_ids).await {
        Ok(ids) => sent_ids.extend(ids),
        Err(e) => tracing::error!(error = ?e, "failed to flush offline messages (pre-register)"),
    }

    // 2. Register this connection so live deliveries route here
    state
        .ws_registry
        .register(auth.user_id, auth.device_id, conn_id, tx.clone());
    tracing::info!(user_id = %auth.user_id, device_id = %auth.device_id, conn_id = %conn_id, "WS connected");

    // 3. Catch up any messages inserted during the pre-register DB query without duplicating
    if let Err(e) =
        message_service::flush_offline_messages_to_tx(&state.db, &tx, auth.device_id, &sent_ids).await
    {
        tracing::error!(error = ?e, "failed to flush offline messages (catchup)");
    }

    if let Err(e) = message_service::flush_pending_receipts(
        &state.db,
        &state.ws_registry,
        auth.user_id,
        auth.device_id,
    )
    .await
    {
        tracing::error!(error = ?e, "failed to flush pending receipts");
    }

    let (tx_out, mut rx_out) = mpsc::unbounded_channel::<Message>();
    let tx_ping = tx_out.clone();

    let mut send_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    match msg {
                        Some(frame) => {
                            let is_revoked = matches!(frame, ServerFrame::SessionRevoked { .. });
                            match serde_json::to_string(&frame) {
                                Ok(text) => {
                                    if ws_sender.send(Message::Text(text)).await.is_err() {
                                        break;
                                    }
                                }
                                Err(e) => {
                                    tracing::error!(error = ?e, "failed to serialize WS frame");
                                }
                            }
                            if is_revoked {
                                let _ = ws_sender.send(Message::Close(None)).await;
                                break;
                            }
                        }
                        None => {
                            let _ = ws_sender.send(Message::Close(None)).await;
                            break;
                        }
                    }
                }
                Some(raw_msg) = rx_out.recv() => {
                    if ws_sender.send(raw_msg).await.is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
    });

    let mut ping_interval = tokio::time::interval(std::time::Duration::from_secs(5));
    ping_interval.tick().await; // skip immediate tick
    let mut last_activity = tokio::time::Instant::now();

    loop {
        tokio::select! {
            _ = &mut send_task => {
                break;
            }
            _ = ping_interval.tick() => {
                if last_activity.elapsed() > std::time::Duration::from_secs(12) {
                    tracing::info!(user_id = %auth.user_id, device_id = %auth.device_id, "WS heartbeat timeout, closing dead socket");
                    break;
                }
                if tx_ping.send(Message::Ping(vec![])).is_err() {
                    break;
                }
            }
            next_msg = ws_receiver.next() => {
                match next_msg {
                    Some(Ok(msg)) => {
                        last_activity = tokio::time::Instant::now();
                        match msg {
                            Message::Text(text) => match serde_json::from_str::<ClientFrame>(&text) {
                                Ok(frame) => {
                                    if let Err(err) = handle_client_frame(&state, &auth, &tx, frame).await {
                                        let _ = tx.send(ServerFrame::Error {
                                            message: err.to_string(),
                                            code: None,
                                            recipient_user_id: None,
                                            group_id: None,
                                        });
                                    }
                                }
                                Err(e) => {
                                    let _ = tx.send(ServerFrame::Error {
                                        message: format!("Invalid frame: {e}"),
                                        code: None,
                                        recipient_user_id: None,
                                        group_id: None,
                                    });
                                }
                            },
                            Message::Close(_) => break,
                            Message::Ping(payload) => {
                                let _ = tx_ping.send(Message::Pong(payload));
                            }
                            Message::Pong(_) | Message::Binary(_) => {}
                        }
                    }
                    _ => break,
                }
            }
        }
    }

    send_task.abort();
    let went_offline = state
        .ws_registry
        .unregister(auth.user_id, auth.device_id, conn_id);
    let now = chrono::Utc::now();
    let _ = sqlx::query("UPDATE devices SET last_seen_at = $2 WHERE id = $1")
        .bind(auth.device_id)
        .bind(now)
        .execute(&state.db)
        .await;
    if went_offline {
        let _ = sqlx::query("UPDATE users SET last_seen_at = $2 WHERE id = $1")
            .bind(auth.user_id)
            .bind(now)
            .execute(&state.db)
            .await;
        state
            .ws_registry
            .notify_presence(auth.user_id, false, Some(now));
    }
    tracing::info!(user_id = %auth.user_id, device_id = %auth.device_id, "WS disconnected");
}

async fn handle_client_frame(
    state: &AppState,
    auth: &AuthContext,
    tx: &mpsc::UnboundedSender<ServerFrame>,
    frame: ClientFrame,
) -> crate::error::AppResult<()> {
    match frame {
        ClientFrame::Ping => {
            let _ = tx.send(ServerFrame::Pong);
        }
        ClientFrame::MessageAck {
            message_id,
            sender_user_id,
            group_id,
            status,
        } => {
            let status_str = status.as_deref().unwrap_or("delivered");
            if status_str == "delivered" {
                message_service::ack_message(&state.db, message_id, auth.device_id).await?;
                let _ = sqlx::query(
                    "UPDATE group_message_receipts SET delivered_at = COALESCE(delivered_at, now()) WHERE message_id = $1",
                )
                .bind(message_id)
                .execute(&state.db)
                .await;
            } else if status_str == "read" {
                let _ = sqlx::query(
                    "UPDATE group_message_receipts SET delivered_at = COALESCE(delivered_at, now()), read_at = COALESCE(read_at, now()) WHERE message_id = $1",
                )
                .bind(message_id)
                .execute(&state.db)
                .await;
            }
            let target_sender = if let Some(suid) = sender_user_id {
                Some(suid)
            } else {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT sender_user_id FROM offline_messages WHERE id = $1",
                )
                .bind(message_id)
                .fetch_optional(&state.db)
                .await?
            };
            if let Some(suid) = target_sender {
                message_service::send_or_queue_receipt(
                    &state.db,
                    &state.ws_registry,
                    suid,
                    auth.user_id,
                    auth.device_id,
                    message_id,
                    group_id,
                    status_str,
                )
                .await?;
            }
        }
        ClientFrame::MessageRead {
            message_ids,
            sender_user_id,
            group_id,
        } => {
            for message_id in message_ids {
                let _ = sqlx::query(
                    "UPDATE group_message_receipts SET delivered_at = COALESCE(delivered_at, now()), read_at = COALESCE(read_at, now()) WHERE message_id = $1",
                )
                .bind(message_id)
                .execute(&state.db)
                .await;

                message_service::send_or_queue_receipt(
                    &state.db,
                    &state.ws_registry,
                    sender_user_id,
                    auth.user_id,
                    auth.device_id,
                    message_id,
                    group_id,
                    "read",
                )
                .await?;
            }
        }
        ClientFrame::PresenceSubscribe { user_ids } => {
            let mut allowed = Vec::new();
            for uid in user_ids.into_iter().take(100) {
                if social_service::is_blocked_either_way(&state.db, auth.user_id, uid).await? {
                    let _ = tx.send(ServerFrame::Presence {
                        user_id: uid,
                        is_online: false,
                        last_seen_at: None,
                    });
                } else {
                    allowed.push(uid);
                }
            }
            state
                .ws_registry
                .subscribe_presence(auth.device_id, &allowed);
            for uid in allowed {
                let is_online = state.ws_registry.is_user_online(uid);
                let last_seen_at = if is_online {
                    None
                } else {
                    sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
                        "SELECT last_seen_at FROM users WHERE id = $1",
                    )
                    .bind(uid)
                    .fetch_optional(&state.db)
                    .await?
                };
                let _ = tx.send(ServerFrame::Presence {
                    user_id: uid,
                    is_online,
                    last_seen_at,
                });
            }
        }
        ClientFrame::MessageSend {
            client_msg_id,
            recipient_user_id,
            recipient_device_id,
            group_id,
            message_type,
            ciphertext,
        } => {
            let mut message_ids = Vec::new();
            if let Some(gid) = group_id {
                let role = group_service::require_membership(&state.db, gid, auth.user_id).await?;
                let send_policy: String = sqlx::query_scalar(
                    "SELECT send_message_policy FROM groups WHERE id = $1",
                )
                .bind(gid)
                .fetch_one(&state.db)
                .await?;
                if send_policy == "admins" && role != "admin" {
                    let _ = tx.send(ServerFrame::Error {
                        message: "Only group admins can send messages in this group".to_string(),
                        code: Some("group_admins_only".to_string()),
                        recipient_user_id: None,
                        group_id: Some(gid),
                    });
                    return Ok(());
                }
                let targets =
                    group_service::get_group_recipient_devices(&state.db, gid, auth.device_id)
                        .await?;
                let batch_id = Uuid::new_v4();
                for (target_user_id, target_device_id) in targets {
                    let id = message_service::deliver_or_queue(
                        &state.db,
                        &state.ws_registry,
                        &state.push_service,
                        auth.user_id,
                        auth.device_id,
                        target_user_id,
                        target_device_id,
                        Some(gid),
                        &message_type,
                        &ciphertext,
                    )
                    .await?;
                    let _ = sqlx::query(
                        r#"
                        INSERT INTO group_message_receipts (message_id, batch_id, group_id, sender_user_id, recipient_user_id)
                        VALUES ($1, $2, $3, $4, $5)
                        ON CONFLICT (message_id) DO NOTHING
                        "#,
                    )
                    .bind(id)
                    .bind(batch_id)
                    .bind(gid)
                    .bind(auth.user_id)
                    .bind(target_user_id)
                    .execute(&state.db)
                    .await;
                    message_ids.push(id);
                }
            } else if let Some(target_user_id) = recipient_user_id {
                if let Err(reason) =
                    social_service::check_can_message_detailed(&state.db, auth.user_id, target_user_id)
                        .await?
                {
                    let _ = tx.send(ServerFrame::Error {
                        message: reason.message().to_string(),
                        code: Some(reason.code().to_string()),
                        recipient_user_id: Some(target_user_id),
                        group_id: None,
                    });
                    return Ok(());
                }
                if let Some(target_device_id) = recipient_device_id {
                    let id = message_service::deliver_or_queue(
                        &state.db,
                        &state.ws_registry,
                        &state.push_service,
                        auth.user_id,
                        auth.device_id,
                        target_user_id,
                        target_device_id,
                        None,
                        &message_type,
                        &ciphertext,
                    )
                    .await?;
                    message_ids.push(id);
                } else {
                    let device_ids: Vec<(Uuid,)> =
                        sqlx::query_as("SELECT id FROM devices WHERE user_id = $1")
                            .bind(target_user_id)
                            .fetch_all(&state.db)
                            .await?;
                    for (target_device_id,) in device_ids {
                        let id = message_service::deliver_or_queue(
                            &state.db,
                            &state.ws_registry,
                            &state.push_service,
                            auth.user_id,
                            auth.device_id,
                            target_user_id,
                            target_device_id,
                            None,
                            &message_type,
                            &ciphertext,
                        )
                        .await?;
                        message_ids.push(id);
                    }
                }
            } else {
                return Err(crate::error::AppError::Validation(
                    "Either recipient_user_id or group_id is required".to_string(),
                ));
            }

            let _ = tx.send(ServerFrame::MessageSent {
                client_msg_id,
                message_ids,
            });
        }
        ClientFrame::Typing {
            recipient_user_id,
            group_id,
            is_typing,
        } => {
            if let Some(gid) = group_id {
                let role = group_service::require_membership(&state.db, gid, auth.user_id).await?;
                let send_policy: String = sqlx::query_scalar(
                    "SELECT send_message_policy FROM groups WHERE id = $1",
                )
                .bind(gid)
                .fetch_one(&state.db)
                .await?;
                if send_policy == "admins" && role != "admin" {
                    let _ = tx.send(ServerFrame::Error {
                        message: "Only group admins can send messages in this group".to_string(),
                        code: Some("group_admins_only".to_string()),
                        recipient_user_id: None,
                        group_id: Some(gid),
                    });
                    return Ok(());
                }
                let targets =
                    group_service::get_group_recipient_devices(&state.db, gid, auth.device_id)
                        .await?;
                for (_, device_id) in targets {
                    state.ws_registry.send_to_device(
                        device_id,
                        ServerFrame::Typing {
                            from_user_id: auth.user_id,
                            group_id: Some(gid),
                            is_typing,
                        },
                    );
                }
            } else if let Some(target_user_id) = recipient_user_id {
                if !social_service::is_blocked_either_way(&state.db, auth.user_id, target_user_id).await? {
                    state.ws_registry.send_to_user(
                        target_user_id,
                        ServerFrame::Typing {
                            from_user_id: auth.user_id,
                            group_id: None,
                            is_typing,
                        },
                    );
                }
            }
        }
        ClientFrame::CallInvite {
            call_id,
            target_user_id,
            group_id,
            call_type,
            sdp_offer,
        } => {
            if let Some(gid) = group_id {
                let role = group_service::require_membership(&state.db, gid, auth.user_id).await?;
                let send_policy: String = sqlx::query_scalar(
                    "SELECT send_message_policy FROM groups WHERE id = $1",
                )
                .bind(gid)
                .fetch_one(&state.db)
                .await?;
                if send_policy == "admins" && role != "admin" {
                    let _ = tx.send(ServerFrame::Error {
                        message: "Only group admins can send messages in this group".to_string(),
                        code: Some("group_admins_only".to_string()),
                        recipient_user_id: None,
                        group_id: Some(gid),
                    });
                    return Ok(());
                }
                let targets =
                    group_service::get_group_recipient_devices(&state.db, gid, auth.device_id)
                        .await?;
                let mut offline_users = std::collections::HashSet::new();
                for (target_uid, device_id) in targets {
                    let delivered = state.ws_registry.send_to_device(
                        device_id,
                        ServerFrame::CallInvite {
                            call_id,
                            from_user_id: auth.user_id,
                            from_device_id: auth.device_id,
                            group_id: Some(gid),
                            call_type: call_type.clone(),
                            sdp_offer: sdp_offer.clone(),
                        },
                    );
                    if !delivered {
                        offline_users.insert(target_uid);
                    }
                }
                for target_uid in offline_users {
                    let db_clone = state.db.clone();
                    let push_clone = std::sync::Arc::clone(&state.push_service);
                    let caller_id = auth.user_id;
                    let ct = call_type.clone();
                    tokio::spawn(async move {
                        push_clone
                            .send_call_wakeup(&db_clone, target_uid, caller_id, call_id, &ct, Some(gid))
                            .await;
                    });
                }
            } else if let Some(target_uid) = target_user_id {
                if let Err(reason) =
                    social_service::check_can_message_detailed(&state.db, auth.user_id, target_uid)
                        .await?
                {
                    let _ = tx.send(ServerFrame::Error {
                        message: reason.message().to_string(),
                        code: Some(reason.code().to_string()),
                        recipient_user_id: Some(target_uid),
                        group_id: None,
                    });
                    return Ok(());
                }
                let _ = sqlx::query(
                    r#"
                    INSERT INTO calls (id, caller_user_id, callee_user_id, call_type, mode, status)
                    VALUES ($1, $2, $3, $4, 'p2p', 'ringing')
                    ON CONFLICT (id) DO NOTHING
                    "#,
                )
                .bind(call_id)
                .bind(auth.user_id)
                .bind(target_uid)
                .bind(&call_type)
                .execute(&state.db)
                .await;

                let delivered = state.ws_registry.send_to_user(
                    target_uid,
                    ServerFrame::CallInvite {
                        call_id,
                        from_user_id: auth.user_id,
                        from_device_id: auth.device_id,
                        group_id: None,
                        call_type: call_type.clone(),
                        sdp_offer,
                    },
                );
                if delivered == 0 {
                    let db_clone = state.db.clone();
                    let push_clone = std::sync::Arc::clone(&state.push_service);
                    let caller_id = auth.user_id;
                    let ct = call_type;
                    tokio::spawn(async move {
                        push_clone
                            .send_call_wakeup(&db_clone, target_uid, caller_id, call_id, &ct, None)
                            .await;
                    });
                }
            }
        }
        ClientFrame::CallRinging {
            call_id,
            target_user_id,
        } => {
            state.ws_registry.send_to_user(
                target_user_id,
                ServerFrame::CallRinging {
                    call_id,
                    from_user_id: auth.user_id,
                    from_device_id: auth.device_id,
                },
            );
        }
        ClientFrame::CallAccept {
            call_id,
            target_user_id,
            sdp_answer,
        } => {
            let _ = sqlx::query("UPDATE calls SET status = 'active' WHERE id = $1")
                .bind(call_id)
                .execute(&state.db)
                .await;

            state.ws_registry.send_to_user(
                target_user_id,
                ServerFrame::CallAccept {
                    call_id,
                    from_user_id: auth.user_id,
                    from_device_id: auth.device_id,
                    sdp_answer,
                },
            );
        }
        ClientFrame::CallReject {
            call_id,
            target_user_id,
            reason,
        } => {
            let _ = sqlx::query("UPDATE calls SET status = 'rejected', ended_at = now() WHERE id = $1")
                .bind(call_id)
                .execute(&state.db)
                .await;

            state.ws_registry.send_to_user(
                target_user_id,
                ServerFrame::CallReject {
                    call_id,
                    from_user_id: auth.user_id,
                    reason,
                },
            );
        }
        ClientFrame::CallIce {
            call_id,
            target_user_id,
            candidate,
        } => {
            state.ws_registry.send_to_user(
                target_user_id,
                ServerFrame::CallIce {
                    call_id,
                    from_user_id: auth.user_id,
                    from_device_id: auth.device_id,
                    candidate,
                },
            );
        }
        ClientFrame::CallEnd {
            call_id,
            target_user_id,
            group_id,
        } => {
            let _ = sqlx::query("UPDATE calls SET status = 'ended', ended_at = now() WHERE id = $1")
                .bind(call_id)
                .execute(&state.db)
                .await;

            if let Some(gid) = group_id {
                let targets =
                    group_service::get_group_recipient_devices(&state.db, gid, auth.device_id)
                        .await?;
                for (_, device_id) in targets {
                    state.ws_registry.send_to_device(
                        device_id,
                        ServerFrame::CallEnd {
                            call_id,
                            from_user_id: auth.user_id,
                            group_id: Some(gid),
                        },
                    );
                }
            } else if let Some(target_uid) = target_user_id {
                state.ws_registry.send_to_user(
                    target_uid,
                    ServerFrame::CallEnd {
                        call_id,
                        from_user_id: auth.user_id,
                        group_id: None,
                    },
                );
            }
        }
    }
    Ok(())
}
