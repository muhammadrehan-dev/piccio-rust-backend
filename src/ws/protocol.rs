use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JamTrack {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    #[serde(rename = "message.send")]
    MessageSend {
        client_msg_id: Option<String>,
        recipient_user_id: Option<Uuid>,
        recipient_device_id: Option<Uuid>,
        group_id: Option<Uuid>,
        message_type: String,
        ciphertext: String,
    },
    #[serde(rename = "message.ack")]
    MessageAck {
        message_id: Uuid,
        sender_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        status: Option<String>,
    },
    #[serde(rename = "message.read")]
    MessageRead {
        message_ids: Vec<Uuid>,
        sender_user_id: Uuid,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "presence.subscribe")]
    PresenceSubscribe { user_ids: Vec<Uuid> },
    #[serde(rename = "typing")]
    Typing {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        is_typing: bool,
    },
    #[serde(rename = "call.invite")]
    CallInvite {
        call_id: Uuid,
        target_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        call_type: String,
        sdp_offer: Option<String>,
    },
    #[serde(rename = "call.ringing")]
    CallRinging {
        call_id: Uuid,
        target_user_id: Uuid,
    },
    #[serde(rename = "call.accept")]
    CallAccept {
        call_id: Uuid,
        target_user_id: Uuid,
        sdp_answer: Option<String>,
    },
    #[serde(rename = "call.reject")]
    CallReject {
        call_id: Uuid,
        target_user_id: Uuid,
        reason: Option<String>,
    },
    #[serde(rename = "call.ice")]
    CallIce {
        call_id: Uuid,
        target_user_id: Uuid,
        candidate: Value,
    },
    #[serde(rename = "call.end")]
    CallEnd {
        call_id: Uuid,
        target_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "call.screenshare")]
    CallScreenshare {
        call_id: Uuid,
        target_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        active: bool,
    },
    #[serde(rename = "jam.start")]
    JamStart {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        track: JamTrack,
        position_ms: Option<i64>,
    },
    #[serde(rename = "jam.control")]
    JamControl {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        action: String,
        position_ms: Option<i64>,
        track: Option<JamTrack>,
    },
    #[serde(rename = "jam.sync")]
    JamSync {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "poker.create")]
    PokerCreate {
        group_id: Uuid,
        starting_chips: Option<i64>,
    },
    #[serde(rename = "poker.join")]
    PokerJoin {
        group_id: Uuid,
        starting_chips: Option<i64>,
    },
    #[serde(rename = "poker.start")]
    PokerStart { group_id: Uuid },
    #[serde(rename = "poker.action")]
    PokerAction {
        group_id: Uuid,
        action: String,
        amount: Option<i64>,
    },
    #[serde(rename = "poker.leave")]
    PokerLeave { group_id: Uuid },
    #[serde(rename = "poker.sync")]
    PokerSync { group_id: Uuid },
    #[serde(rename = "poker.transfer")]
    PokerTransfer {
        group_id: Uuid,
        to_user_id: Uuid,
        amount: i64,
    },
    #[serde(rename = "chess.create")]
    ChessCreate {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        invited_user_id: Option<Uuid>,
    },
    #[serde(rename = "chess.join")]
    ChessJoin {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "chess.move")]
    ChessMove {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        uci: String,
    },
    #[serde(rename = "chess.resign")]
    ChessResign {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "chess.cancel")]
    ChessCancel {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "chess.sync")]
    ChessSync {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "ludo.create")]
    LudoCreate {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        color: Option<String>,
    },
    #[serde(rename = "ludo.join")]
    LudoJoin {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        color: Option<String>,
    },
    #[serde(rename = "ludo.ready")]
    LudoReady {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        ready: Option<bool>,
    },
    #[serde(rename = "ludo.start")]
    LudoStart {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "ludo.roll")]
    LudoRoll {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "ludo.move")]
    LudoMove {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        token_index: usize,
    },
    #[serde(rename = "ludo.leave")]
    LudoLeave {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "ludo.sync")]
    LudoSync {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "voice.join")]
    VoiceJoin {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "voice.leave")]
    VoiceLeave {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "voice.sync")]
    VoiceSync {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
    },
    #[serde(rename = "game.chat")]
    GameChat {
        recipient_user_id: Option<Uuid>,
        group_id: Option<Uuid>,
        game: String,
        text: String,
    },
    #[serde(rename = "ping")]
    Ping,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceParticipant {
    pub user_id: Uuid,
    pub username: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    #[serde(rename = "message.deliver")]
    MessageDeliver {
        id: Uuid,
        sender_user_id: Uuid,
        sender_device_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        message_type: String,
        ciphertext: String,
        created_at: DateTime<Utc>,
    },
    #[serde(rename = "message.sent")]
    MessageSent {
        #[serde(skip_serializing_if = "Option::is_none")]
        client_msg_id: Option<String>,
        message_ids: Vec<Uuid>,
    },
    #[serde(rename = "message.status")]
    MessageStatus {
        message_id: Uuid,
        user_id: Uuid,
        device_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        status: String,
        at: DateTime<Utc>,
    },
    #[serde(rename = "presence")]
    Presence {
        user_id: Uuid,
        is_online: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        last_seen_at: Option<DateTime<Utc>>,
    },
    #[serde(rename = "friend.request")]
    FriendRequest {
        request_id: Uuid,
        from_user_id: Uuid,
        from_username: String,
        from_display_name: String,
    },
    #[serde(rename = "friend.accepted")]
    FriendAccepted {
        request_id: Uuid,
        by_user_id: Uuid,
        by_username: String,
        by_display_name: String,
    },
    #[serde(rename = "typing")]
    Typing {
        from_user_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        is_typing: bool,
    },
    #[serde(rename = "call.invite")]
    CallInvite {
        call_id: Uuid,
        from_user_id: Uuid,
        from_device_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        call_type: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        sdp_offer: Option<String>,
    },
    #[serde(rename = "call.ringing")]
    CallRinging {
        call_id: Uuid,
        from_user_id: Uuid,
        from_device_id: Uuid,
    },
    #[serde(rename = "call.accept")]
    CallAccept {
        call_id: Uuid,
        from_user_id: Uuid,
        from_device_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        sdp_answer: Option<String>,
    },
    #[serde(rename = "call.reject")]
    CallReject {
        call_id: Uuid,
        from_user_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "call.ice")]
    CallIce {
        call_id: Uuid,
        from_user_id: Uuid,
        from_device_id: Uuid,
        candidate: Value,
    },
    #[serde(rename = "call.end")]
    CallEnd {
        call_id: Uuid,
        from_user_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
    },
    #[serde(rename = "call.screenshare")]
    CallScreenshare {
        call_id: Uuid,
        from_user_id: Uuid,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        active: bool,
    },
    #[serde(rename = "jam.state")]
    JamState {
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        peer_user_id: Option<Uuid>,
        host_user_id: Uuid,
        active: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        track: Option<JamTrack>,
        is_playing: bool,
        position_ms: i64,
        server_time_ms: i64,
        queue: Vec<JamTrack>,
    },
    #[serde(rename = "poker.hand")]
    PokerHand {
        group_id: Uuid,
        cards: Vec<String>,
    },
    #[serde(rename = "poker.state")]
    PokerState {
        group_id: Uuid,
        phase: String,
        pot: i64,
        current_bet: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_user_id: Option<Uuid>,
        community: Vec<String>,
        players: Vec<crate::services::poker_service::PokerPublicPlayer>,
        winners: Vec<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        winning_hand: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_deadline_ms: Option<i64>,
    },
    #[serde(rename = "poker.transferred")]
    PokerTransferred {
        group_id: Uuid,
        from_user_id: Uuid,
        to_user_id: Uuid,
        amount: i64,
    },
    #[serde(rename = "chess.state")]
    ChessState {
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        peer_user_id: Option<Uuid>,
        game: crate::services::games_service::ChessGame,
    },
    #[serde(rename = "ludo.state")]
    LudoState {
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        peer_user_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_user_id: Option<Uuid>,
        game: crate::services::games_service::LudoGame,
    },
    #[serde(rename = "voice.state")]
    VoiceState {
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        peer_user_id: Option<Uuid>,
        participants: Vec<VoiceParticipant>,
    },
    #[serde(rename = "game.chat")]
    GameChat {
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        peer_user_id: Option<Uuid>,
        from_user_id: Uuid,
        from_username: String,
        game: String,
        text: String,
        at: DateTime<Utc>,
    },
    #[serde(rename = "group.updated")]
    GroupUpdated { group_id: Uuid },
    #[serde(rename = "pong")]
    Pong,
    #[serde(rename = "session.revoked")]
    SessionRevoked { reason: String },
    #[serde(rename = "error")]
    Error {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        recipient_user_id: Option<Uuid>,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<Uuid>,
    },
}
