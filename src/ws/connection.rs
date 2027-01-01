use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    services::{
        auth_service::AuthContext,
        games_service::{ChessGame, LudoGame},
        group_service, message_service,
        poker_service::PokerTable,
        social_service,
    },
    state::AppState,
    ws::protocol::{ClientFrame, JamTrack, ServerFrame, VoiceParticipant},
};

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct StoredJamState {
    host_user_id: Uuid,
    track: Option<JamTrack>,
    is_playing: bool,
    position_ms: i64,
    updated_at_ms: i64,
    queue: Vec<JamTrack>,
}

impl StoredJamState {
    fn current_position(&self, now_ms: i64) -> i64 {
        if self.is_playing {
            (self.position_ms + (now_ms - self.updated_at_ms).max(0)).max(0)
        } else {
            self.position_ms.max(0)
        }
    }
}

async fn resolve_jam_room(
    state: &AppState,
    auth: &AuthContext,
    recipient_user_id: Option<Uuid>,
    group_id: Option<Uuid>,
) -> crate::error::AppResult<(String, Vec<(Uuid, Uuid)>)> {
    if let Some(gid) = group_id {
        group_service::require_membership(&state.db, gid, auth.user_id).await?;
        let devices: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT d.user_id, d.id FROM group_members gm JOIN devices d ON d.user_id = gm.user_id WHERE gm.group_id = $1",
        )
        .bind(gid)
        .fetch_all(&state.db)
        .await?;
        return Ok((format!("jam:group:{gid}"), devices));
    }
    if let Some(peer_uid) = recipient_user_id {
        social_service::check_can_message(&state.db, auth.user_id, peer_uid).await?;
        state.ws_registry.track_dm_peer(auth.user_id, peer_uid);
        let (a, b) = if auth.user_id < peer_uid {
            (auth.user_id, peer_uid)
        } else {
            (peer_uid, auth.user_id)
        };
        let devices: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT user_id, id FROM devices WHERE user_id = $1 OR user_id = $2",
        )
        .bind(auth.user_id)
        .bind(peer_uid)
        .fetch_all(&state.db)
        .await?;
        return Ok((format!("jam:dm:{a}:{b}"), devices));
    }
    Err(crate::error::AppError::Validation(
        "Either recipient_user_id or group_id is required for jam".to_string(),
    ))
}

async fn broadcast_poker_state(state: &AppState, table: &PokerTable) {
    let devices: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT d.id FROM group_members gm JOIN devices d ON d.user_id = gm.user_id WHERE gm.group_id = $1",
    )
    .bind(table.group_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let turn_user_id = table.turn_user_id();
    let frame = ServerFrame::PokerState {
        group_id: table.group_id,
        phase: table.phase.clone(),
        pot: table.pot,
        current_bet: table.current_bet,
        turn_user_id,
        community: table.community.clone(),
        players: table.public_players(),
        winners: table.winners.clone(),
        winning_hand: table.winning_hand.clone(),
        turn_deadline_ms: table.turn_deadline_ms,
    };

    for (dev_id,) in devices {
        state.ws_registry.send_to_device(dev_id, frame.clone());
    }

    if let Some(turn_uid) = turn_user_id {
        if !state.ws_registry.is_user_online(turn_uid) {
            let db_clone = state.db.clone();
            let push_clone = std::sync::Arc::clone(&state.push_service);
            let gid = table.group_id;
            tokio::spawn(async move {
                push_clone
                    .send_game_turn_wakeup(&db_clone, turn_uid, "poker", Some(gid), None)
                    .await;
            });
        }
    }
}

async fn send_poker_hands(state: &AppState, table: &PokerTable) {
    for p in &table.players {
        if !p.hole.is_empty() {
            state.ws_registry.send_to_user(
                p.user_id,
                ServerFrame::PokerHand {
                    group_id: table.group_id,
                    cards: p.hole.clone(),
                },
            );
        }
    }
}

async fn load_poker_table(state: &AppState, group_id: Uuid) -> crate::error::AppResult<Option<PokerTable>> {
    let mut conn = state
        .redis
        .get()
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("Redis error: {e}")))?;
    let raw: Option<String> = redis::cmd("GET")
        .arg(format!("poker:group:{group_id}"))
        .query_async(&mut conn)
        .await
        .unwrap_or(None);
    Ok(raw.and_then(|s| serde_json::from_str::<PokerTable>(&s).ok()))
}

async fn get_member_chips(db: &sqlx::PgPool, group_id: Uuid, user_id: Uuid) -> crate::error::AppResult<i64> {
    let chips: i64 = sqlx::query_scalar(
        "SELECT poker_chips FROM group_members WHERE group_id = $1 AND user_id = $2",
    )
    .bind(group_id)
    .bind(user_id)
    .fetch_one(db)
    .await?;
    Ok(chips)
}

async fn sync_table_chips_to_db(db: &sqlx::PgPool, table: &PokerTable) -> crate::error::AppResult<()> {
    for p in &table.players {
        sqlx::query(
            "UPDATE group_members SET poker_chips = $3 WHERE group_id = $1 AND user_id = $2",
        )
        .bind(table.group_id)
        .bind(p.user_id)
        .bind(p.chips)
        .execute(db)
        .await?;
    }
    Ok(())
}

async fn resolve_room_prefix(
    state: &AppState,
    auth: &AuthContext,
    prefix: &str,
    recipient_user_id: Option<Uuid>,
    group_id: Option<Uuid>,
) -> crate::error::AppResult<(String, Vec<(Uuid, Uuid)>)> {
    if let Some(gid) = group_id {
        group_service::require_membership(&state.db, gid, auth.user_id).await?;
        let devices: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT d.user_id, d.id FROM group_members gm JOIN devices d ON d.user_id = gm.user_id WHERE gm.group_id = $1",
        )
        .bind(gid)
        .fetch_all(&state.db)
        .await?;
        return Ok((format!("{prefix}:group:{gid}"), devices));
    }
    if let Some(peer_uid) = recipient_user_id {
        social_service::check_can_message(&state.db, auth.user_id, peer_uid).await?;
        state.ws_registry.track_dm_peer(auth.user_id, peer_uid);
        let (a, b) = if auth.user_id < peer_uid {
            (auth.user_id, peer_uid)
        } else {
            (peer_uid, auth.user_id)
        };
        let devices: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT user_id, id FROM devices WHERE user_id = $1 OR user_id = $2",
        )
        .bind(auth.user_id)
        .bind(peer_uid)
        .fetch_all(&state.db)
        .await?;
        return Ok((format!("{prefix}:dm:{a}:{b}"), devices));
    }
    Err(crate::error::AppError::Validation(
        "Either recipient_user_id or group_id is required".to_string(),
    ))
}

async fn load_redis_json<T: serde::de::DeserializeOwned>(
    state: &AppState,
    key: &str,
) -> crate::error::AppResult<Option<T>> {
    let mut conn = state
        .redis
        .get()
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("Redis error: {e}")))?;
    let raw: Option<String> = redis::cmd("GET")
        .arg(key)
        .query_async(&mut conn)
        .await
        .unwrap_or(None);
    Ok(raw.and_then(|s| serde_json::from_str::<T>(&s).ok()))
}

async fn save_redis_json<T: serde::Serialize>(
    state: &AppState,
    key: &str,
    val: &T,
) -> crate::error::AppResult<()> {
    let mut conn = state
        .redis
        .get()
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("Redis error: {e}")))?;
    let json_str = serde_json::to_string(val)
        .map_err(|e| crate::error::AppError::Internal(format!("Serialize error: {e}")))?;
    let _: () = redis::cmd("SET")
        .arg(key)
        .arg(json_str)
        .arg("EX")
        .arg(14400)
        .query_async(&mut conn)
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("Redis SET error: {e}")))?;
    Ok(())
}

async fn del_redis_key(state: &AppState, key: &str) {
    if let Ok(mut conn) = state.redis.get().await {
        let _: Result<(), _> = redis::cmd("DEL").arg(key).query_async(&mut conn).await;
    }
}

async fn cleanup_user_rooms_on_disconnect(state: &AppState, user_id: Uuid) {
    // 1. Group rooms
    let group_ids: Vec<(Uuid,)> =
        sqlx::query_as("SELECT group_id FROM group_members WHERE user_id = $1")
            .bind(user_id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();

    for (gid,) in group_ids {
        let devices: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT d.user_id, d.id FROM group_members gm JOIN devices d ON d.user_id = gm.user_id WHERE gm.group_id = $1",
        )
        .bind(gid)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();

        // Poker: if user was seated and no seated player remains online -> close & broadcast
        if let Ok(Some(mut table)) = load_poker_table(state, gid).await {
            if table.players.iter().any(|p| p.user_id == user_id) {
                let any_online = table
                    .players
                    .iter()
                    .any(|p| p.user_id != user_id && state.ws_registry.is_user_online(p.user_id));
                if !any_online {
                    let _ = sync_table_chips_to_db(&state.db, &table).await;
                    del_redis_key(state, &format!("poker:group:{gid}")).await;
                    table.phase = "closed".to_string();
                    table.players.clear();
                    broadcast_poker_state(state, &table).await;
                }
            }
        }

        // Chess (group): if user was a player and neither player is online -> close
        let chess_key = format!("chess:group:{gid}");
        if let Ok(Some(mut cg)) = load_redis_json::<ChessGame>(state, &chess_key).await {
            let is_player = cg.white_user_id == user_id || cg.black_user_id == Some(user_id);
            if is_player {
                let white_on = state.ws_registry.is_user_online(cg.white_user_id);
                let black_on = cg
                    .black_user_id
                    .map(|id| state.ws_registry.is_user_online(id))
                    .unwrap_or(false);
                if !white_on && !black_on {
                    del_redis_key(state, &chess_key).await;
                    cg.status = "closed".to_string();
                    broadcast_chess_state(state, &devices, Some(gid), None, user_id, &cg);
                }
            }
        }

        // Ludo (group): if user was a player and no player remains online -> close
        let ludo_key = format!("ludo:group:{gid}");
        if let Ok(Some(mut lg)) = load_redis_json::<LudoGame>(state, &ludo_key).await {
            if lg.players.iter().any(|p| p.user_id == user_id) {
                let any_on = lg
                    .players
                    .iter()
                    .any(|p| p.user_id != user_id && state.ws_registry.is_user_online(p.user_id));
                if !any_on {
                    del_redis_key(state, &ludo_key).await;
                    lg.phase = "closed".to_string();
                    lg.players.clear();
                    broadcast_ludo_state(state, &devices, Some(gid), None, user_id, &lg);
                }
            }
        }

        // Jam (group): if no group member remains online -> stop jam
        let jam_key = format!("jam:group:{gid}");
        if let Ok(Some(mut jam)) = load_redis_json::<StoredJamState>(state, &jam_key).await {
            let any_member_on = devices
                .iter()
                .any(|(uid, _)| *uid != user_id && state.ws_registry.is_user_online(*uid));
            if !any_member_on {
                del_redis_key(state, &jam_key).await;
                jam.is_playing = false;
                jam.track = None;
                broadcast_jam_state(
                    state,
                    &devices,
                    Some(gid),
                    None,
                    user_id,
                    &jam,
                    false,
                    chrono::Utc::now().timestamp_millis(),
                );
            }
        }

        // Voice (group): remove disconnected user
        let voice_key = format!("voice:group:{gid}");
        if let Ok(Some(mut parts)) = load_redis_json::<Vec<VoiceParticipant>>(state, &voice_key).await {
            let before = parts.len();
            parts.retain(|p| p.user_id != user_id);
            if parts.len() != before {
                if parts.is_empty() {
                    del_redis_key(state, &voice_key).await;
                } else {
                    let _ = save_redis_json(state, &voice_key, &parts).await;
                }
                broadcast_voice_state(state, &devices, Some(gid), None, user_id, &parts);
            }
        }
    }

    // 2. 1:1 DM rooms
    for peer_uid in state.ws_registry.take_dm_peers(user_id) {
        if state.ws_registry.is_user_online(peer_uid) {
            continue;
        }
        let (a, b) = if user_id < peer_uid {
            (user_id, peer_uid)
        } else {
            (peer_uid, user_id)
        };
        del_redis_key(state, &format!("chess:dm:{a}:{b}")).await;
        del_redis_key(state, &format!("ludo:dm:{a}:{b}")).await;
        del_redis_key(state, &format!("jam:dm:{a}:{b}")).await;
        del_redis_key(state, &format!("voice:dm:{a}:{b}")).await;
    }
}

fn broadcast_chess_state(
    state: &AppState,
    devices: &[(Uuid, Uuid)],
    group_id: Option<Uuid>,
    recipient_user_id: Option<Uuid>,
    sender_user_id: Uuid,
    game: &ChessGame,
) {
    for &(uid, dev_id) in devices {
        let peer_user_id = if group_id.is_some() {
            None
        } else if uid == sender_user_id {
            recipient_user_id
        } else {
            Some(sender_user_id)
        };
        state.ws_registry.send_to_device(
            dev_id,
            ServerFrame::ChessState {
                group_id,
                peer_user_id,
                game: game.clone(),
            },
        );
    }
}

fn broadcast_ludo_state(
    state: &AppState,
    devices: &[(Uuid, Uuid)],
    group_id: Option<Uuid>,
    recipient_user_id: Option<Uuid>,
    sender_user_id: Uuid,
    game: &LudoGame,
) {
    let turn_user_id = game.turn_user_id();
    for &(uid, dev_id) in devices {
        let peer_user_id = if group_id.is_some() {
            None
        } else if uid == sender_user_id {
            recipient_user_id
        } else {
            Some(sender_user_id)
        };
        state.ws_registry.send_to_device(
            dev_id,
            ServerFrame::LudoState {
                group_id,
                peer_user_id,
                turn_user_id,
                game: game.clone(),
            },
        );
    }
    if let Some(turn_uid) = turn_user_id {
        if turn_uid != sender_user_id && !state.ws_registry.is_user_online(turn_uid) {
            let db_clone = state.db.clone();
            let push_clone = std::sync::Arc::clone(&state.push_service);
            let peer_for_push = if group_id.is_some() { None } else { Some(sender_user_id) };
            tokio::spawn(async move {
                push_clone
                    .send_game_turn_wakeup(&db_clone, turn_uid, "ludo", group_id, peer_for_push)
                    .await;
            });
        }
    }
}

fn broadcast_voice_state(
    state: &AppState,
    devices: &[(Uuid, Uuid)],
    group_id: Option<Uuid>,
    recipient_user_id: Option<Uuid>,
    sender_user_id: Uuid,
    participants: &[VoiceParticipant],
) {
    for &(uid, dev_id) in devices {
        let peer_user_id = if group_id.is_some() {
            None
        } else if uid == sender_user_id {
            recipient_user_id
        } else {
            Some(sender_user_id)
        };
        state.ws_registry.send_to_device(
            dev_id,
            ServerFrame::VoiceState {
                group_id,
                peer_user_id,
                participants: participants.to_vec(),
            },
        );
    }
}

async fn save_poker_table(state: &AppState, table: &PokerTable) -> crate::error::AppResult<()> {
    let mut conn = state
        .redis
        .get()
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("Redis error: {e}")))?;
    let json_str = serde_json::to_string(table)
        .map_err(|e| crate::error::AppError::Internal(format!("Serialize poker error: {e}")))?;
    let _: () = redis::cmd("SET")
        .arg(format!("poker:group:{}", table.group_id))
        .arg(json_str)
        .arg("EX")
        .arg(14400)
        .query_async(&mut conn)
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("Redis SET error: {e}")))?;
    Ok(())
}

fn broadcast_jam_state(
    state: &AppState,
    devices: &[(Uuid, Uuid)],
    group_id: Option<Uuid>,
    recipient_user_id: Option<Uuid>,
    sender_user_id: Uuid,
    jam: &StoredJamState,
    active: bool,
    now_ms: i64,
) {
    let pos = jam.current_position(now_ms);
    for &(uid, dev_id) in devices {
        let peer_user_id = if group_id.is_some() {
            None
        } else if uid == sender_user_id {
            recipient_user_id
        } else {
            Some(sender_user_id)
        };
        state.ws_registry.send_to_device(
            dev_id,
            ServerFrame::JamState {
                group_id,
                peer_user_id,
                host_user_id: jam.host_user_id,
                active,
                track: jam.track.clone(),
                is_playing: jam.is_playing,
                position_ms: pos,
                server_time_ms: now_ms,
                queue: jam.queue.clone(),
            },
        );
    }
}

pub async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    auth: AuthContext,
    is_background: bool,
) {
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
        .register(auth.user_id, auth.device_id, conn_id, is_background, tx.clone());
    tracing::info!(user_id = %auth.user_id, device_id = %auth.device_id, conn_id = %conn_id, is_background = is_background, "WS connected");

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
    if !is_background {
        let _ = sqlx::query("UPDATE devices SET last_seen_at = $2 WHERE id = $1")
            .bind(auth.device_id)
            .bind(now)
            .execute(&state.db)
            .await;
    }
    if went_offline {
        let _ = sqlx::query("UPDATE users SET last_seen_at = $2 WHERE id = $1")
            .bind(auth.user_id)
            .bind(now)
            .execute(&state.db)
            .await;
        state
            .ws_registry
            .notify_presence(auth.user_id, false, Some(now));
        cleanup_user_rooms_on_disconnect(&state, auth.user_id).await;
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
            sender_user_id: _,
            group_id: _,
            status,
        } => {
            let status_str = status.as_deref().unwrap_or("delivered");
            let verified: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
                "SELECT sender_user_id, group_id FROM message_receipts WHERE message_id = $1 AND recipient_user_id = $2",
            )
            .bind(message_id)
            .bind(auth.user_id)
            .fetch_optional(&state.db)
            .await?;

            let verified = match verified {
                Some(v) => Some(v),
                None => sqlx::query_as(
                    "SELECT sender_user_id, group_id FROM offline_messages WHERE id = $1 AND recipient_user_id = $2",
                )
                .bind(message_id)
                .bind(auth.user_id)
                .fetch_optional(&state.db)
                .await?,
            };

            if let Some((suid, verified_group_id)) = verified {
                if status_str == "delivered" {
                    message_service::ack_message(&state.db, message_id, auth.device_id).await?;
                    let _ = sqlx::query(
                        "UPDATE group_message_receipts SET delivered_at = COALESCE(delivered_at, now()) WHERE message_id = $1 AND user_id = $2",
                    )
                    .bind(message_id)
                    .bind(auth.user_id)
                    .execute(&state.db)
                    .await;
                } else if status_str == "read" {
                    let _ = sqlx::query(
                        "UPDATE group_message_receipts SET delivered_at = COALESCE(delivered_at, now()), read_at = COALESCE(read_at, now()) WHERE message_id = $1 AND user_id = $2",
                    )
                    .bind(message_id)
                    .bind(auth.user_id)
                    .execute(&state.db)
                    .await;
                }
                message_service::send_or_queue_receipt(
                    &state.db,
                    &state.ws_registry,
                    suid,
                    auth.user_id,
                    auth.device_id,
                    message_id,
                    verified_group_id,
                    status_str,
                )
                .await?;
            }
        }
        ClientFrame::MessageRead {
            message_ids,
            sender_user_id: _,
            group_id: _,
        } => {
            for message_id in message_ids {
                let verified: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(
                    "SELECT sender_user_id, group_id FROM message_receipts WHERE message_id = $1 AND recipient_user_id = $2",
                )
                .bind(message_id)
                .bind(auth.user_id)
                .fetch_optional(&state.db)
                .await?;

                let verified = match verified {
                    Some(v) => Some(v),
                    None => sqlx::query_as(
                        "SELECT sender_user_id, group_id FROM offline_messages WHERE id = $1 AND recipient_user_id = $2",
                    )
                    .bind(message_id)
                    .bind(auth.user_id)
                    .fetch_optional(&state.db)
                    .await?,
                };

                if let Some((suid, verified_group_id)) = verified {
                    let _ = sqlx::query(
                        "UPDATE group_message_receipts SET delivered_at = COALESCE(delivered_at, now()), read_at = COALESCE(read_at, now()) WHERE message_id = $1 AND user_id = $2",
                    )
                    .bind(message_id)
                    .bind(auth.user_id)
                    .execute(&state.db)
                    .await;

                    message_service::send_or_queue_receipt(
                        &state.db,
                        &state.ws_registry,
                        suid,
                        auth.user_id,
                        auth.device_id,
                        message_id,
                        verified_group_id,
                        "read",
                    )
                    .await?;
                }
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
                let role = match group_service::require_membership(&state.db, gid, auth.user_id).await {
                    Ok(r) => r,
                    Err(_) => {
                        let _ = tx.send(ServerFrame::Error {
                            message: "You are no longer a member of this group".to_string(),
                            code: Some("not_group_member".to_string()),
                            recipient_user_id: None,
                            group_id: Some(gid),
                        });
                        return Ok(());
                    }
                };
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
                    let exists: Option<(Uuid,)> = sqlx::query_as(
                        "SELECT id FROM devices WHERE id = $1 AND user_id = $2",
                    )
                    .bind(target_device_id)
                    .bind(target_user_id)
                    .fetch_optional(&state.db)
                    .await?;

                    if exists.is_none() {
                        let _ = tx.send(ServerFrame::Error {
                            message: "Recipient device no longer exists; fetch new PreKey bundle"
                                .to_string(),
                            code: Some("stale_device".to_string()),
                            recipient_user_id: Some(target_user_id),
                            group_id: None,
                        });
                        return Ok(());
                    }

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
                let role = match group_service::require_membership(&state.db, gid, auth.user_id).await {
                    Ok(r) => r,
                    Err(_) => {
                        let _ = tx.send(ServerFrame::Error {
                            message: "You are no longer a member of this group".to_string(),
                            code: Some("not_group_member".to_string()),
                            recipient_user_id: None,
                            group_id: Some(gid),
                        });
                        return Ok(());
                    }
                };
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
                let role = match group_service::require_membership(&state.db, gid, auth.user_id).await {
                    Ok(r) => r,
                    Err(_) => {
                        let _ = tx.send(ServerFrame::Error {
                            message: "You are no longer a member of this group".to_string(),
                            code: Some("not_group_member".to_string()),
                            recipient_user_id: None,
                            group_id: Some(gid),
                        });
                        return Ok(());
                    }
                };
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
        ClientFrame::CallScreenshare {
            call_id,
            target_user_id,
            group_id,
            active,
        } => {
            if let Some(gid) = group_id {
                group_service::require_membership(&state.db, gid, auth.user_id).await?;
                let targets =
                    group_service::get_group_recipient_devices(&state.db, gid, auth.device_id)
                        .await?;
                for (_, device_id) in targets {
                    state.ws_registry.send_to_device(
                        device_id,
                        ServerFrame::CallScreenshare {
                            call_id,
                            from_user_id: auth.user_id,
                            group_id: Some(gid),
                            active,
                        },
                    );
                }
            } else if let Some(target_uid) = target_user_id {
                state.ws_registry.send_to_user(
                    target_uid,
                    ServerFrame::CallScreenshare {
                        call_id,
                        from_user_id: auth.user_id,
                        group_id: None,
                        active,
                    },
                );
            }
        }
        ClientFrame::JamStart {
            recipient_user_id,
            group_id,
            track,
            position_ms,
        } => {
            let (room_key, devices) =
                resolve_jam_room(state, auth, recipient_user_id, group_id).await?;
            let now_ms = chrono::Utc::now().timestamp_millis();
            let jam = StoredJamState {
                host_user_id: auth.user_id,
                track: Some(track),
                is_playing: true,
                position_ms: position_ms.unwrap_or(0).max(0),
                updated_at_ms: now_ms,
                queue: vec![],
            };
            if let Ok(mut conn) = state.redis.get().await {
                if let Ok(json_str) = serde_json::to_string(&jam) {
                    let _: Result<(), _> = redis::cmd("SET")
                        .arg(&room_key)
                        .arg(json_str)
                        .arg("EX")
                        .arg(14400)
                        .query_async(&mut conn)
                        .await;
                }
            }
            broadcast_jam_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &jam,
                true,
                now_ms,
            );
        }
        ClientFrame::JamControl {
            recipient_user_id,
            group_id,
            action,
            position_ms,
            track,
        } => {
            let (room_key, devices) =
                resolve_jam_room(state, auth, recipient_user_id, group_id).await?;
            let now_ms = chrono::Utc::now().timestamp_millis();
            let mut conn = state.redis.get().await.map_err(|e| {
                crate::error::AppError::Internal(format!("Redis error: {e}"))
            })?;
            let raw: Option<String> = redis::cmd("GET")
                .arg(&room_key)
                .query_async(&mut conn)
                .await
                .unwrap_or(None);

            let mut jam = raw
                .and_then(|s| serde_json::from_str::<StoredJamState>(&s).ok())
                .unwrap_or(StoredJamState {
                    host_user_id: auth.user_id,
                    track: None,
                    is_playing: false,
                    position_ms: 0,
                    updated_at_ms: now_ms,
                    queue: vec![],
                });

            let mut active = true;
            let cur_pos = jam.current_position(now_ms);
            match action.as_str() {
                "play" => {
                    jam.position_ms = position_ms.unwrap_or(cur_pos).max(0);
                    jam.is_playing = true;
                    jam.updated_at_ms = now_ms;
                }
                "pause" => {
                    jam.position_ms = position_ms.unwrap_or(cur_pos).max(0);
                    jam.is_playing = false;
                    jam.updated_at_ms = now_ms;
                }
                "seek" => {
                    jam.position_ms = position_ms.unwrap_or(cur_pos).max(0);
                    jam.updated_at_ms = now_ms;
                }
                "queue_add" => {
                    if let Some(t) = track {
                        jam.queue.push(t);
                    }
                }
                "next" => {
                    if let Some(t) = track {
                        jam.track = Some(t);
                    } else if !jam.queue.is_empty() {
                        jam.track = Some(jam.queue.remove(0));
                    }
                    jam.position_ms = 0;
                    jam.is_playing = jam.track.is_some();
                    jam.updated_at_ms = now_ms;
                }
                "stop" => {
                    active = false;
                    jam.is_playing = false;
                    jam.track = None;
                    jam.queue.clear();
                    let _: Result<(), _> = redis::cmd("DEL")
                        .arg(&room_key)
                        .query_async(&mut conn)
                        .await;
                }
                _ => {
                    return Err(crate::error::AppError::Validation(
                        "Invalid jam action".to_string(),
                    ));
                }
            }

            if active {
                if let Ok(json_str) = serde_json::to_string(&jam) {
                    let _: Result<(), _> = redis::cmd("SET")
                        .arg(&room_key)
                        .arg(json_str)
                        .arg("EX")
                        .arg(14400)
                        .query_async(&mut conn)
                        .await;
                }
            }

            broadcast_jam_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &jam,
                active,
                now_ms,
            );
        }
        ClientFrame::JamSync {
            recipient_user_id,
            group_id,
        } => {
            let (room_key, _) =
                resolve_jam_room(state, auth, recipient_user_id, group_id).await?;
            let now_ms = chrono::Utc::now().timestamp_millis();
            let raw: Option<String> = if let Ok(mut conn) = state.redis.get().await {
                redis::cmd("GET")
                    .arg(&room_key)
                    .query_async(&mut conn)
                    .await
                    .unwrap_or(None)
            } else {
                None
            };

            if let Some(jam) = raw.and_then(|s| serde_json::from_str::<StoredJamState>(&s).ok()) {
                let pos = jam.current_position(now_ms);
                let _ = tx.send(ServerFrame::JamState {
                    group_id,
                    peer_user_id: if group_id.is_some() { None } else { recipient_user_id },
                    host_user_id: jam.host_user_id,
                    active: true,
                    track: jam.track,
                    is_playing: jam.is_playing,
                    position_ms: pos,
                    server_time_ms: now_ms,
                    queue: jam.queue,
                });
            } else {
                let _ = tx.send(ServerFrame::JamState {
                    group_id,
                    peer_user_id: if group_id.is_some() { None } else { recipient_user_id },
                    host_user_id: auth.user_id,
                    active: false,
                    track: None,
                    is_playing: false,
                    position_ms: 0,
                    server_time_ms: now_ms,
                    queue: vec![],
                });
            }
        }
        ClientFrame::PokerCreate {
            group_id,
            starting_chips: _,
        } => {
            group_service::require_membership(&state.db, group_id, auth.user_id).await?;
            if let Some(existing) = load_poker_table(state, group_id).await? {
                if !matches!(existing.phase.as_str(), "closed" | "showdown") {
                    return Err(crate::error::AppError::Conflict(
                        "A poker game is already active in this group".to_string(),
                    ));
                }
            }
            let chips = get_member_chips(&state.db, group_id, auth.user_id).await?;
            if chips <= 0 {
                return Err(crate::error::AppError::Validation(
                    "You have 0 chips in this group; ask a member to send you chips".to_string(),
                ));
            }
            let table = PokerTable::new(
                group_id,
                auth.user_id,
                auth.username.clone(),
                chips,
            );
            save_poker_table(state, &table).await?;
            broadcast_poker_state(state, &table).await;
        }
        ClientFrame::PokerJoin {
            group_id,
            starting_chips: _,
        } => {
            group_service::require_membership(&state.db, group_id, auth.user_id).await?;
            let chips = get_member_chips(&state.db, group_id, auth.user_id).await?;
            let mut table = load_poker_table(state, group_id).await?.ok_or_else(|| {
                crate::error::AppError::NotFound("No active poker table in group".to_string())
            })?;
            table
                .join(auth.user_id, auth.username.clone(), chips)
                .map_err(crate::error::AppError::Validation)?;
            save_poker_table(state, &table).await?;
            broadcast_poker_state(state, &table).await;
        }
        ClientFrame::PokerStart { group_id } => {
            group_service::require_membership(&state.db, group_id, auth.user_id).await?;
            let mut table = load_poker_table(state, group_id).await?.ok_or_else(|| {
                crate::error::AppError::NotFound("No active poker table in group".to_string())
            })?;
            // Refresh each seated player's stack from DB before dealing
            for p in &mut table.players {
                if let Ok(db_chips) = get_member_chips(&state.db, group_id, p.user_id).await {
                    p.chips = db_chips;
                }
            }
            table
                .start_hand()
                .map_err(crate::error::AppError::Validation)?;
            sync_table_chips_to_db(&state.db, &table).await?;
            save_poker_table(state, &table).await?;
            send_poker_hands(state, &table).await;
            broadcast_poker_state(state, &table).await;
        }
        ClientFrame::PokerAction {
            group_id,
            action,
            amount,
        } => {
            group_service::require_membership(&state.db, group_id, auth.user_id).await?;
            let mut table = load_poker_table(state, group_id).await?.ok_or_else(|| {
                crate::error::AppError::NotFound("No active poker table in group".to_string())
            })?;
            table
                .apply_action(auth.user_id, &action, amount)
                .map_err(crate::error::AppError::Validation)?;
            if table.phase == "showdown" {
                sync_table_chips_to_db(&state.db, &table).await?;
            }
            save_poker_table(state, &table).await?;
            broadcast_poker_state(state, &table).await;
        }
        ClientFrame::PokerLeave { group_id } => {
            group_service::require_membership(&state.db, group_id, auth.user_id).await?;
            if let Some(mut table) = load_poker_table(state, group_id).await? {
                table.remove_player(auth.user_id);
                sync_table_chips_to_db(&state.db, &table).await?;
                if table.phase == "closed" || table.players.is_empty() {
                    del_redis_key(state, &format!("poker:group:{group_id}")).await;
                    table.phase = "closed".to_string();
                    table.pot = 0;
                    table.current_bet = 0;
                    table.turn_deadline_ms = None;
                    broadcast_poker_state(state, &table).await;
                } else {
                    save_poker_table(state, &table).await?;
                    broadcast_poker_state(state, &table).await;
                }
            }
        }
        ClientFrame::PokerSync { group_id } => {
            group_service::require_membership(&state.db, group_id, auth.user_id).await?;
            if let Some(table) = load_poker_table(state, group_id).await? {
                if let Some(p) = table.players.iter().find(|p| p.user_id == auth.user_id) {
                    if !p.hole.is_empty() {
                        let _ = tx.send(ServerFrame::PokerHand {
                            group_id,
                            cards: p.hole.clone(),
                        });
                    }
                }
                let _ = tx.send(ServerFrame::PokerState {
                    group_id,
                    phase: table.phase.clone(),
                    pot: table.pot,
                    current_bet: table.current_bet,
                    turn_user_id: table.turn_user_id(),
                    community: table.community.clone(),
                    players: table.public_players(),
                    winners: table.winners,
                    winning_hand: table.winning_hand,
                    turn_deadline_ms: table.turn_deadline_ms,
                });
            } else {
                let _ = tx.send(ServerFrame::PokerState {
                    group_id,
                    phase: "closed".to_string(),
                    pot: 0,
                    current_bet: 0,
                    turn_user_id: None,
                    community: vec![],
                    players: vec![],
                    winners: vec![],
                    winning_hand: None,
                    turn_deadline_ms: None,
                });
            }
        }
        ClientFrame::PokerTransfer {
            group_id,
            to_user_id,
            amount,
        } => {
            let (from_chips, to_chips) = crate::routes::groups::execute_poker_transfer(
                state,
                group_id,
                auth.user_id,
                to_user_id,
                amount,
            )
            .await?;
            let _ = tx.send(ServerFrame::PokerTransferred {
                group_id,
                from_user_id: auth.user_id,
                to_user_id,
                amount,
            });
            let _ = (from_chips, to_chips);
        }
        ClientFrame::ChessCreate {
            recipient_user_id,
            group_id,
            invited_user_id,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "chess", recipient_user_id, group_id).await?;
            if let Some(existing) = load_redis_json::<ChessGame>(state, &key).await? {
                if matches!(existing.status.as_str(), "waiting" | "active") {
                    return Err(crate::error::AppError::Conflict(
                        "A chess game is already active in this chat".to_string(),
                    ));
                }
            }
            if let (Some(gid), Some(inv_uid)) = (group_id, invited_user_id) {
                group_service::require_membership(&state.db, gid, inv_uid).await?;
            }
            let (opp_id, opp_name) = if let Some(peer_uid) = recipient_user_id {
                let uname: Option<String> =
                    sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
                        .bind(peer_uid)
                        .fetch_optional(&state.db)
                        .await?;
                (Some(peer_uid), uname)
            } else {
                (None, None)
            };
            let game = ChessGame::new(
                auth.user_id,
                auth.username.clone(),
                opp_id,
                opp_name,
                invited_user_id,
            );
            save_redis_json(state, &key, &game).await?;
            broadcast_chess_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
            if let (Some(gid), Some(inv_uid)) = (group_id, invited_user_id) {
                if inv_uid != auth.user_id && !state.ws_registry.is_user_online(inv_uid) {
                    let db_clone = state.db.clone();
                    let push_clone = std::sync::Arc::clone(&state.push_service);
                    let from_uid = auth.user_id;
                    let from_uname = auth.username.clone();
                    tokio::spawn(async move {
                        push_clone
                            .send_chess_invite_wakeup(&db_clone, inv_uid, gid, from_uid, &from_uname)
                            .await;
                    });
                }
            }
        }
        ClientFrame::ChessJoin {
            recipient_user_id,
            group_id,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "chess", recipient_user_id, group_id).await?;
            let mut game: ChessGame = load_redis_json(state, &key)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("No chess game found".to_string()))?;
            game.join(auth.user_id, auth.username.clone())
                .map_err(crate::error::AppError::Validation)?;
            save_redis_json(state, &key, &game).await?;
            broadcast_chess_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::ChessMove {
            recipient_user_id,
            group_id,
            uci,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "chess", recipient_user_id, group_id).await?;
            let mut game: ChessGame = load_redis_json(state, &key)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("No chess game found".to_string()))?;
            game.make_move(auth.user_id, &uci)
                .map_err(crate::error::AppError::Validation)?;
            save_redis_json(state, &key, &game).await?;
            broadcast_chess_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::ChessResign {
            recipient_user_id,
            group_id,
        }
        | ClientFrame::ChessCancel {
            recipient_user_id,
            group_id,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "chess", recipient_user_id, group_id).await?;
            let mut game: ChessGame = load_redis_json(state, &key)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("No chess game found".to_string()))?;
            game.resign(auth.user_id)
                .map_err(crate::error::AppError::Validation)?;
            if game.status == "cancelled" {
                del_redis_key(state, &key).await;
            } else {
                save_redis_json(state, &key, &game).await?;
            }
            broadcast_chess_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::ChessSync {
            recipient_user_id,
            group_id,
        } => {
            let (key, _) =
                resolve_room_prefix(state, auth, "chess", recipient_user_id, group_id).await?;
            if let Some(game) = load_redis_json::<ChessGame>(state, &key).await? {
                let _ = tx.send(ServerFrame::ChessState {
                    group_id,
                    peer_user_id: if group_id.is_some() { None } else { recipient_user_id },
                    game,
                });
            }
        }
        ClientFrame::LudoCreate {
            recipient_user_id,
            group_id,
            color,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "ludo", recipient_user_id, group_id).await?;
            if let Some(existing) = load_redis_json::<LudoGame>(state, &key).await? {
                if matches!(existing.phase.as_str(), "waiting" | "playing") {
                    return Err(crate::error::AppError::Conflict(
                        "A Ludo game is already active in this chat".to_string(),
                    ));
                }
            }
            let mut game = LudoGame::new(auth.user_id, auth.username.clone(), color.as_deref());
            if let Some(peer_uid) = recipient_user_id {
                if let Ok(Some(uname)) =
                    sqlx::query_scalar::<_, String>("SELECT username FROM users WHERE id = $1")
                        .bind(peer_uid)
                        .fetch_optional(&state.db)
                        .await
                {
                    let _ = game.join(peer_uid, uname, None);
                }
            }
            save_redis_json(state, &key, &game).await?;
            broadcast_ludo_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::LudoJoin {
            recipient_user_id,
            group_id,
            color,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "ludo", recipient_user_id, group_id).await?;
            let mut game: LudoGame = load_redis_json(state, &key)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("No ludo game found".to_string()))?;
            game.join(auth.user_id, auth.username.clone(), color.as_deref())
                .map_err(crate::error::AppError::Validation)?;
            save_redis_json(state, &key, &game).await?;
            broadcast_ludo_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::LudoReady {
            recipient_user_id,
            group_id,
            ready,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "ludo", recipient_user_id, group_id).await?;
            let mut game: LudoGame = load_redis_json(state, &key)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("No ludo game found".to_string()))?;
            game.set_ready(auth.user_id, ready.unwrap_or(true))
                .map_err(crate::error::AppError::Validation)?;
            save_redis_json(state, &key, &game).await?;
            broadcast_ludo_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::LudoStart {
            recipient_user_id,
            group_id,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "ludo", recipient_user_id, group_id).await?;
            let mut game: LudoGame = load_redis_json(state, &key)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("No ludo game found".to_string()))?;
            game.start(auth.user_id)
                .map_err(crate::error::AppError::Validation)?;
            save_redis_json(state, &key, &game).await?;
            broadcast_ludo_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::LudoRoll {
            recipient_user_id,
            group_id,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "ludo", recipient_user_id, group_id).await?;
            let mut game: LudoGame = load_redis_json(state, &key)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("No ludo game found".to_string()))?;
            game.roll(auth.user_id)
                .map_err(crate::error::AppError::Validation)?;
            save_redis_json(state, &key, &game).await?;
            broadcast_ludo_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::LudoMove {
            recipient_user_id,
            group_id,
            token_index,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "ludo", recipient_user_id, group_id).await?;
            let mut game: LudoGame = load_redis_json(state, &key)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("No ludo game found".to_string()))?;
            game.move_token(auth.user_id, token_index)
                .map_err(crate::error::AppError::Validation)?;
            save_redis_json(state, &key, &game).await?;
            broadcast_ludo_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &game,
            );
        }
        ClientFrame::LudoLeave {
            recipient_user_id,
            group_id,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "ludo", recipient_user_id, group_id).await?;
            if let Some(mut game) = load_redis_json::<LudoGame>(state, &key).await? {
                game.leave(auth.user_id);
                if game.phase == "closed" {
                    del_redis_key(state, &key).await;
                } else {
                    save_redis_json(state, &key, &game).await?;
                }
                broadcast_ludo_state(
                    state,
                    &devices,
                    group_id,
                    recipient_user_id,
                    auth.user_id,
                    &game,
                );
            }
        }
        ClientFrame::LudoSync {
            recipient_user_id,
            group_id,
        } => {
            let (key, _) =
                resolve_room_prefix(state, auth, "ludo", recipient_user_id, group_id).await?;
            if let Some(game) = load_redis_json::<LudoGame>(state, &key).await? {
                let _ = tx.send(ServerFrame::LudoState {
                    group_id,
                    peer_user_id: if group_id.is_some() { None } else { recipient_user_id },
                    turn_user_id: game.turn_user_id(),
                    game,
                });
            }
        }
        ClientFrame::VoiceJoin {
            recipient_user_id,
            group_id,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "voice", recipient_user_id, group_id).await?;
            let mut participants: Vec<VoiceParticipant> =
                load_redis_json(state, &key).await?.unwrap_or_default();
            if !participants.iter().any(|p| p.user_id == auth.user_id) {
                participants.push(VoiceParticipant {
                    user_id: auth.user_id,
                    username: auth.username.clone(),
                });
            }
            save_redis_json(state, &key, &participants).await?;
            broadcast_voice_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &participants,
            );
        }
        ClientFrame::VoiceLeave {
            recipient_user_id,
            group_id,
        } => {
            let (key, devices) =
                resolve_room_prefix(state, auth, "voice", recipient_user_id, group_id).await?;
            let mut participants: Vec<VoiceParticipant> =
                load_redis_json(state, &key).await?.unwrap_or_default();
            participants.retain(|p| p.user_id != auth.user_id);
            save_redis_json(state, &key, &participants).await?;
            broadcast_voice_state(
                state,
                &devices,
                group_id,
                recipient_user_id,
                auth.user_id,
                &participants,
            );
        }
        ClientFrame::VoiceSync {
            recipient_user_id,
            group_id,
        } => {
            let (key, _) =
                resolve_room_prefix(state, auth, "voice", recipient_user_id, group_id).await?;
            let participants: Vec<VoiceParticipant> =
                load_redis_json(state, &key).await?.unwrap_or_default();
            let _ = tx.send(ServerFrame::VoiceState {
                group_id,
                peer_user_id: if group_id.is_some() { None } else { recipient_user_id },
                participants,
            });
        }
        ClientFrame::GameChat {
            recipient_user_id,
            group_id,
            game,
            text,
        } => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed.len() > 300 {
                return Err(crate::error::AppError::Validation(
                    "Game chat text must be 1-300 characters".to_string(),
                ));
            }
            let (_, devices) =
                resolve_room_prefix(state, auth, "gamechat", recipient_user_id, group_id).await?;
            let at = chrono::Utc::now();
            for &(uid, dev_id) in &devices {
                let peer_user_id = if group_id.is_some() {
                    None
                } else if uid == auth.user_id {
                    recipient_user_id
                } else {
                    Some(auth.user_id)
                };
                state.ws_registry.send_to_device(
                    dev_id,
                    ServerFrame::GameChat {
                        group_id,
                        peer_user_id,
                        from_user_id: auth.user_id,
                        from_username: auth.username.clone(),
                        game: game.clone(),
                        text: trimmed.to_string(),
                        at,
                    },
                );
            }
        }
    }
    Ok(())
}

async fn scan_redis_keys(state: &AppState, pattern: &str) -> Vec<String> {
    let Ok(mut conn) = state.redis.get().await else {
        return Vec::new();
    };
    let mut cursor: u64 = 0;
    let mut out = Vec::new();
    loop {
        let res: Result<(u64, Vec<String>), _> = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(pattern)
            .arg("COUNT")
            .arg(100)
            .query_async(&mut conn)
            .await;
        match res {
            Ok((next, batch)) => {
                out.extend(batch);
                if next == 0 {
                    break;
                }
                cursor = next;
            }
            Err(_) => break,
        }
    }
    out
}

pub fn spawn_turn_timer_enforcer(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
        loop {
            interval.tick().await;
            let now_ms = chrono::Utc::now().timestamp_millis();

            // 1. Enforce Poker turn timers
            for key in scan_redis_keys(&state, "poker:group:*").await {
                let Some(gid_str) = key.strip_prefix("poker:group:") else {
                    continue;
                };
                let Ok(gid) = Uuid::parse_str(gid_str) else {
                    continue;
                };
                if let Ok(Some(mut table)) = load_poker_table(&state, gid).await {
                    if table.expire_turn(now_ms) {
                        if table.phase == "showdown" {
                            let _ = sync_table_chips_to_db(&state.db, &table).await;
                        }
                        if save_poker_table(&state, &table).await.is_ok() {
                            broadcast_poker_state(&state, &table).await;
                        }
                    }
                }
            }

            // 2. Enforce Group Ludo turn timers
            for key in scan_redis_keys(&state, "ludo:group:*").await {
                let Some(gid_str) = key.strip_prefix("ludo:group:") else {
                    continue;
                };
                let Ok(gid) = Uuid::parse_str(gid_str) else {
                    continue;
                };
                if let Ok(Some(mut game)) = load_redis_json::<LudoGame>(&state, &key).await {
                    if game.expire_turn(now_ms) && save_redis_json(&state, &key, &game).await.is_ok()
                    {
                        let devices: Vec<(Uuid, Uuid)> = sqlx::query_as(
                            "SELECT gm.user_id, d.id FROM group_members gm JOIN devices d ON d.user_id = gm.user_id WHERE gm.group_id = $1",
                        )
                        .bind(gid)
                        .fetch_all(&state.db)
                        .await
                        .unwrap_or_default();
                        broadcast_ludo_state(
                            &state,
                            &devices,
                            Some(gid),
                            None,
                            game.host_user_id,
                            &game,
                        );
                    }
                }
            }

            // 3. Enforce DM Ludo turn timers
            for key in scan_redis_keys(&state, "ludo:dm:*").await {
                let Some(rest) = key.strip_prefix("ludo:dm:") else {
                    continue;
                };
                let mut parts = rest.split(':');
                let (Some(a_str), Some(b_str), None) = (parts.next(), parts.next(), parts.next()) else {
                    continue;
                };
                let (Ok(a), Ok(b)) = (Uuid::parse_str(a_str), Uuid::parse_str(b_str)) else {
                    continue;
                };
                if let Ok(Some(mut game)) = load_redis_json::<LudoGame>(&state, &key).await {
                    if game.expire_turn(now_ms) && save_redis_json(&state, &key, &game).await.is_ok()
                    {
                        let devices: Vec<(Uuid, Uuid)> = sqlx::query_as(
                            "SELECT user_id, id FROM devices WHERE user_id IN ($1, $2)",
                        )
                        .bind(a)
                        .bind(b)
                        .fetch_all(&state.db)
                        .await
                        .unwrap_or_default();
                        broadcast_ludo_state(&state, &devices, None, Some(b), a, &game);
                    }
                }
            }
        }
    });
}
