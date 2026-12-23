use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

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
    #[serde(rename = "ping")]
    Ping,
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
