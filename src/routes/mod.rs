pub mod admin;
pub mod auth;
pub mod calls;
pub mod groups;
pub mod health;
pub mod keys;
pub mod media;
pub mod music;
pub mod social;
pub mod ws;

use axum::{
    routing::{delete, get, post, put},
    Router,
};

use crate::state::AppState;

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health::health_check))
        .route("/admin", get(admin::admin_dashboard))
        .route("/avatars/:filename", get(media::serve_avatar))
        .route("/ws", get(ws::ws_handler))
        .nest("/api/v1", v1_router())
}

fn v1_router() -> Router<AppState> {
    Router::new()
        // Auth & Users
        .route("/auth/register", post(auth::register))
        .route("/auth/login", post(auth::login))
        .route("/auth/refresh", post(auth::refresh))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/2fa/status", get(auth::totp_status))
        .route("/auth/2fa/setup", post(auth::totp_setup))
        .route("/auth/2fa/verify", post(auth::totp_verify))
        .route("/auth/2fa/disable", post(auth::totp_disable))
        .route("/auth/qr/session", post(auth::qr_create_session))
        .route("/auth/qr/status/:qr_token", get(auth::qr_poll_status))
        .route("/auth/qr/approve", post(auth::qr_approve))
        .route("/auth/me", get(auth::me).put(auth::update_me))
        .route(
            "/auth/me/avatar",
            post(media::upload_avatar).delete(media::delete_avatar),
        )
        .route("/users/search", get(auth::search_users))
        .route("/users/:user_id/presence", get(auth::get_user_presence))
        .route("/devices", get(auth::list_devices))
        .route("/devices/:device_id", delete(auth::delete_device))
        .route("/devices/push-token", put(auth::update_push_token))
        // Privacy, Blocking & Friends
        .route("/privacy", get(social::get_privacy).put(social::update_privacy))
        .route("/users/blocked", get(social::list_blocked))
        .route("/users/:user_id/relationship", get(social::get_relationship))
        .route(
            "/users/:user_id/block",
            post(social::block_user).delete(social::unblock_user),
        )
        .route("/friends", get(social::list_friends))
        .route("/friends/request", post(social::send_friend_request))
        .route("/friends/requests", get(social::list_friend_requests))
        .route(
            "/friends/requests/:request_id/accept",
            post(social::accept_friend_request),
        )
        .route(
            "/friends/requests/:request_id/decline",
            post(social::decline_friend_request),
        )
        .route("/friends/:user_id", delete(social::remove_friend))
        // E2EE PreKey Directory
        .route("/keys/bundle", post(keys::upload_bundle))
        .route("/keys/bundle/:user_id", get(keys::fetch_bundle))
        .route("/keys/count", get(keys::opk_count))
        .route("/keys/opk", post(keys::replenish_opks))
        // Groups
        .route("/groups", post(groups::create_group).get(groups::list_groups))
        .route(
            "/groups/:group_id",
            get(groups::get_group).put(groups::update_group),
        )
        .route(
            "/groups/:group_id/avatar",
            post(groups::upload_group_avatar).delete(groups::delete_group_avatar),
        )
        .route("/groups/:group_id/members", post(groups::add_member))
        .route(
            "/groups/:group_id/members/:user_id/role",
            put(groups::update_member_role),
        )
        .route(
            "/groups/:group_id/members/:user_id",
            delete(groups::remove_member),
        )
        .route(
            "/groups/:group_id/messages/:message_id/info",
            get(groups::get_group_message_info),
        )
        .route(
            "/groups/:group_id/poker/transfer",
            post(groups::transfer_poker_chips),
        )
        // Calls (1:1 TURN + Multi-party LiveKit SFU)
        .route("/calls/ice-servers", get(calls::ice_servers))
        .route("/calls/group-token", post(calls::group_call_token))
        // Encrypted Media
        .route("/media/upload", post(media::upload_encrypted_media))
        .route("/media/:media_id", get(media::download_encrypted_media))
        // Messages (revoke un-delivered queued message)
        .route("/messages/:message_id", delete(auth::revoke_queued_message))
        // Admin
        .route("/admin/analytics", get(admin::get_analytics))
        .route("/admin/users", get(admin::list_users))
        .route("/admin/users/:user_id", delete(admin::delete_user))
        // Music Taste, Library & Recommendations (metadata only)
        .route("/music/profile", get(music::get_profile).put(music::update_profile))
        .route("/music/events/play", post(music::record_play_event))
        .route("/music/history", get(music::list_history).delete(music::clear_history))
        .route("/music/history/:id", delete(music::delete_history_item))
        .route("/music/likes", get(music::list_likes).post(music::like_track))
        .route("/music/likes/:track_id", delete(music::unlike_track))
        .route("/music/offline", get(music::list_offline).post(music::save_offline_meta))
        .route("/music/offline/:track_id", delete(music::delete_offline_meta))
        .route("/music/feed", get(music::get_feed))
}
