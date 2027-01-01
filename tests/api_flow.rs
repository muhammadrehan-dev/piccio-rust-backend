use axum::{
    body::Body,
    http::{header, Request, StatusCode},
};
use deadpool_redis::{Config as RedisConfig, Runtime};
use http_body_util::BodyExt;
use piccio::{build_app, config::Config, state::AppState};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

async fn setup_app() -> axum::Router {
    dotenvy::dotenv().ok();
    let config = Config::from_env().expect("config from env");
    let db = PgPoolOptions::new()
        .max_connections(5)
        .connect(&config.database_url)
        .await
        .expect("connect db");
    sqlx::migrate!("./migrations")
        .run(&db)
        .await
        .expect("run migrations");
    let redis = RedisConfig::from_url(&config.redis_url)
        .create_pool(Some(Runtime::Tokio1))
        .expect("redis pool");
    build_app(AppState::new(config, db, redis))
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn test_health_auth_prekeys_groups_and_calls() {
    let app = setup_app().await;

    // 1. Health check
    let res = app
        .clone()
        .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = json_body(res).await;
    assert_eq!(body["status"], "ok");

    // 2. Register Alice and Bob
    let suffix = Uuid::new_v4().simple().to_string();
    let alice_user = format!("alice_{}", &suffix[..8]);
    let bob_user = format!("bob_{}", &suffix[..8]);

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "username": alice_user,
                        "display_name": "Alice",
                        "password": "StrongPassword123!"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let alice_auth = json_body(res).await;
    let alice_id = alice_auth["user"]["id"].as_str().unwrap().to_string();
    let alice_token = alice_auth["access_token"].as_str().unwrap().to_string();

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "username": bob_user,
                        "display_name": "Bob",
                        "password": "StrongPassword123!"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bob_auth = json_body(res).await;
    let bob_id = bob_auth["user"]["id"].as_str().unwrap().to_string();
    let bob_token = bob_auth["access_token"].as_str().unwrap().to_string();

    // 3. Bob uploads PreKey bundle with 2 OPKs
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/keys/bundle")
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "registration_id": 12345,
                        "identity_key": "bob_identity_pub_base64",
                        "signed_prekey": {
                            "key_id": 1,
                            "public_key": "bob_spk_pub_base64",
                            "signature": "bob_spk_sig_base64"
                        },
                        "one_time_prekeys": [
                            { "key_id": 100, "public_key": "opk_100" },
                            { "key_id": 101, "public_key": "opk_101" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 4. Alice fetches Bob's bundle twice -> atomic OPK pop
    let res1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/keys/bundle/{bob_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res1.status(), StatusCode::OK);
    let b1 = json_body(res1).await;
    assert_eq!(b1["devices"][0]["one_time_prekey"]["key_id"], 100);

    let res2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/keys/bundle/{bob_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res2.status(), StatusCode::OK);
    let b2 = json_body(res2).await;
    assert_eq!(b2["devices"][0]["one_time_prekey"]["key_id"], 101);

    // 5. Alice creates a group with Bob
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/groups")
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Piccio Core",
                        "member_ids": [bob_id]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let group_resp = json_body(res).await;
    let group_id = group_resp["group"]["id"].as_str().unwrap().to_string();
    assert_eq!(group_resp["members"].as_array().unwrap().len(), 2);

    // 6. Alice requests ICE servers & LiveKit group call token
    let ice_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/calls/ice-servers")
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ice_res.status(), StatusCode::OK);

    let lk_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/calls/group-token")
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "group_id": group_id,
                        "call_type": "video"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(lk_res.status(), StatusCode::OK);
    let lk_body = json_body(lk_res).await;
    assert!(lk_body["token"].as_str().unwrap().len() > 20);

    // 7. Profile update, device list, logout, and device delete
    let me_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "display_name": "Alice Updated" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_res.status(), StatusCode::OK);
    assert_eq!(json_body(me_res).await["display_name"], "Alice Updated");

    let dev_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/devices")
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dev_res.status(), StatusCode::OK);
    let devices = json_body(dev_res).await;
    assert_eq!(devices.as_array().unwrap().len(), 1);
    assert_eq!(devices[0]["is_current"], true);

    let logout_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout")
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_res.status(), StatusCode::OK);

    // 8. Presence check (online / last seen) & relationship when peer is logged out
    let pres_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/users/{alice_id}/presence"))
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pres_res.status(), StatusCode::OK);
    let pres = json_body(pres_res).await;
    assert_eq!(pres["is_online"], false);
    assert!(pres["last_seen_at"].is_string());

    let rel_logged_out = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/users/{alice_id}/relationship"))
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rel_logged_out.status(), StatusCode::OK);
    let rel_json = json_body(rel_logged_out).await;
    assert_eq!(rel_json["can_message"], false);
    assert_eq!(rel_json["reason"], "user_logged_out");
    assert_eq!(rel_json["peer_has_active_device"], false);

    // 9. Admin analytics & users
    let admin_key = Config::from_env().unwrap().admin_api_key;
    let unauth_admin = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/admin/analytics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_admin.status(), StatusCode::UNAUTHORIZED);

    let analytics_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/admin/analytics")
                .header("x-admin-key", &admin_key)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(analytics_res.status(), StatusCode::OK);
    let analytics = json_body(analytics_res).await;
    assert!(analytics["total_users"].as_i64().unwrap() >= 2);

    let users_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/admin/users?q={alice_user}"))
                .header("x-admin-key", &admin_key)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(users_res.status(), StatusCode::OK);
    let users_body = json_body(users_res).await;
    assert_eq!(users_body["total"], 1);
    assert_eq!(users_body["users"][0]["username"], alice_user);

    // 10. Persistent avatar upload, serve, and delete
    let fake_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
    let av_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/me/avatar")
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .header(header::CONTENT_TYPE, "image/jpeg")
                .body(Body::from(fake_jpeg.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(av_res.status(), StatusCode::OK);
    let av_user = json_body(av_res).await;
    let avatar_url = av_user["avatar_url"].as_str().unwrap();
    assert!(avatar_url.contains("/avatars/"));
    let avatar_path = avatar_url.split(".me").nth(1).unwrap().split('?').next().unwrap();

    let serve_res = app
        .clone()
        .oneshot(Request::builder().uri(avatar_path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(serve_res.status(), StatusCode::OK);
    assert_eq!(
        serve_res.headers().get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=604800"
    );

    let del_av_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/auth/me/avatar")
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_av_res.status(), StatusCode::OK);
    assert!(json_body(del_av_res).await["avatar_url"].is_null());

    // 11. Single active device: login with new device revokes old device & JWT
    let relogin_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "username": alice_user,
                        "password": "StrongPassword123!",
                        "device_name": "New Pixel"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(relogin_res.status(), StatusCode::OK);
    let new_token = json_body(relogin_res).await["access_token"]
        .as_str()
        .unwrap()
        .to_string();

    let old_me_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_me_res.status(), StatusCode::UNAUTHORIZED);

    let new_devs_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/devices")
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(new_devs_res.status(), StatusCode::OK);
    assert_eq!(json_body(new_devs_res).await.as_array().unwrap().len(), 1);

    // 12. Privacy policies, friend requests, group add enforcement, and block/unblock
    let bob_priv = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/privacy")
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "group_add_policy": "friends", "message_policy": "friends" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bob_priv.status(), StatusCode::OK);

    // Creating a group with Bob before becoming friends should fail (403)
    let forbidden_grp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/groups")
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Blocked Group", "member_ids": [bob_id] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden_grp.status(), StatusCode::FORBIDDEN);

    // Alice sends friend request to Bob
    let freq = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/friends/request")
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "user_id": bob_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(freq.status(), StatusCode::OK);
    let freq_body = json_body(freq).await;
    assert_eq!(freq_body["status"], "pending");
    let req_id = freq_body["id"].as_str().unwrap().to_string();

    // Bob accepts friend request
    let acc = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/friends/requests/{req_id}/accept"))
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acc.status(), StatusCode::OK);

    // Now Alice can add Bob to a new group
    let allowed_grp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/groups")
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "Friends Group", "member_ids": [bob_id] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allowed_grp.status(), StatusCode::OK);
    let fg_body = json_body(allowed_grp).await;
    let fg_id = fg_body["group"]["id"].as_str().unwrap().to_string();

    // Group edit, group avatar, and role promotion
    let upd_grp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/groups/{fg_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "name": "Friends Group Updated",
                        "send_message_policy": "admins",
                        "add_member_policy": "all"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd_grp.status(), StatusCode::OK);
    assert_eq!(json_body(upd_grp).await["send_message_policy"], "admins");

    let gav_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/groups/{fg_id}/avatar"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "image/jpeg")
                .body(Body::from(fake_jpeg.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(gav_res.status(), StatusCode::OK);
    assert!(json_body(gav_res).await["avatar_url"]
        .as_str()
        .unwrap()
        .contains("/avatars/group_"));

    let del_gav = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/groups/{fg_id}/avatar"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_gav.status(), StatusCode::OK);

    let role_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/groups/{fg_id}/members/{bob_id}/role"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "role": "admin" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(role_res.status(), StatusCode::OK);

    // Group message info endpoint returns 200 OK
    let dummy_gmsg_id = Uuid::new_v4();
    let ginfo_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/groups/{fg_id}/messages/{dummy_gmsg_id}/info"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ginfo_res.status(), StatusCode::OK);
    let ginfo = json_body(ginfo_res).await;
    assert!(ginfo["read_by"].is_array());
    assert!(ginfo["delivered_to"].is_array());
    assert!(ginfo["pending"].is_array());

    // Group poker closed-loop 20,000 chip economy & transfer
    let tr_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/groups/{fg_id}/poker/transfer"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "to_user_id": bob_id, "amount": 5000 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tr_res.status(), StatusCode::OK);
    let tr_body = json_body(tr_res).await;
    assert_eq!(tr_body["from_balance"], 15000);
    assert_eq!(tr_body["to_balance"], 25000);

    // Overdraft transfer should fail (400)
    let bad_tr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/groups/{fg_id}/poker/transfer"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "to_user_id": bob_id, "amount": 99999 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_tr.status(), StatusCode::BAD_REQUEST);

    // Pre-chat relationship check (accepted friends -> can_message: true)
    let rel_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/users/{bob_id}/relationship"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rel_ok.status(), StatusCode::OK);
    assert_eq!(json_body(rel_ok).await["can_message"], true);

    // Bob blocks Alice -> relationship shows blocked_by_user, then unblocks
    let blk = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/users/{alice_id}/block"))
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blk.status(), StatusCode::OK);

    let rel_blk = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/users/{bob_id}/relationship"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rel_blk.status(), StatusCode::OK);
    let rel_blk_body = json_body(rel_blk).await;
    assert_eq!(rel_blk_body["can_message"], false);
    assert_eq!(rel_blk_body["reason"], "blocked_by_user");

    let blk_freq = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/friends/request")
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "user_id": bob_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blk_freq.status(), StatusCode::FORBIDDEN);

    let unblk = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/users/{alice_id}/block"))
                .header(header::AUTHORIZATION, format!("Bearer {bob_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unblk.status(), StatusCode::OK);

    // Revoke queued message endpoint returns 200 OK
    let dummy_msg_id = Uuid::new_v4();
    let rev_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/messages/{dummy_msg_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rev_res.status(), StatusCode::OK);

    // 12b. 2FA TOTP setup, verify, login enforcement, and disable
    let tfa_setup = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/2fa/setup")
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tfa_setup.status(), StatusCode::OK);
    let tfa_body = json_body(tfa_setup).await;
    let secret = tfa_body["secret"].as_str().unwrap();
    let code = piccio::services::auth_service::totp_code_at(secret, chrono::Utc::now().timestamp())
        .unwrap();

    let tfa_verify = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/2fa/verify")
                .header(header::AUTHORIZATION, format!("Bearer {new_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "code": code }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tfa_verify.status(), StatusCode::OK);

    // Login without TOTP code should fail with totp_required
    let login_no_totp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "username": alice_user,
                        "password": "StrongPassword123!"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_no_totp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(json_body(login_no_totp).await["error"]["code"], "totp_required");

    // Login with valid TOTP code succeeds
    let login_with_totp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "username": alice_user,
                        "password": "StrongPassword123!",
                        "totp_code": code
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_with_totp.status(), StatusCode::OK);
    let totp_token = json_body(login_with_totp).await["access_token"]
        .as_str()
        .unwrap()
        .to_string();

    // 12d. Music onboarding, play event, like, offline index, and recommendation feed
    let mp_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/music/profile")
                .header(header::AUTHORIZATION, format!("Bearer {totp_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "favorite_genres": ["Pop", "Lo-Fi"],
                        "favorite_languages": ["English", "Urdu"],
                        "favorite_artists": [{ "name": "Arijit Singh", "artwork_url": null }],
                        "onboarding_completed": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mp_put.status(), StatusCode::OK);

    let play_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/music/events/play")
                .header(header::AUTHORIZATION, format!("Bearer {totp_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "track_id": "YALvuUpY_b0",
                        "title": "Apna Bana Le",
                        "artist": "Arijit Singh",
                        "duration_ms": 262000,
                        "listened_ms": 240000,
                        "completed": true,
                        "skipped": false,
                        "source": "music_tab"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(play_res.status(), StatusCode::OK);

    let like_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/music/likes")
                .header(header::AUTHORIZATION, format!("Bearer {totp_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "track_id": "YALvuUpY_b0",
                        "title": "Apna Bana Le",
                        "artist": "Arijit Singh",
                        "duration_ms": 262000
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(like_res.status(), StatusCode::OK);

    let feed_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/music/feed")
                .header(header::AUTHORIZATION, format!("Bearer {totp_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(feed_res.status(), StatusCode::OK);
    let feed = json_body(feed_res).await;
    assert_eq!(feed["onboarding_completed"], true);
    assert_eq!(feed["stats"]["liked_count"], 1);
    assert_eq!(feed["stats"]["history_count"], 1);
    assert_eq!(feed["top_artists"][0]["name"], "Arijit Singh");
    assert_eq!(feed["listen_again"][0]["track_id"], "YALvuUpY_b0");

    // 12c. QR code login flow (web companion without logging out mobile)
    let qr_create = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/qr/session")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qr_create.status(), StatusCode::OK);
    let qr_token = json_body(qr_create).await["qr_token"]
        .as_str()
        .unwrap()
        .to_string();

    let qr_approve = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/qr/approve")
                .header(header::AUTHORIZATION, format!("Bearer {totp_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "qr_token": qr_token, "device_name": "Chrome Web" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qr_approve.status(), StatusCode::OK);

    let qr_poll = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/auth/qr/status/{qr_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qr_poll.status(), StatusCode::OK);
    let qr_auth = json_body(qr_poll).await;
    assert_eq!(qr_auth["status"], "approved");
    assert!(qr_auth["access_token"].as_str().unwrap().len() > 20);

    // 13. Clean up test users so live DB stays clean
    for uid in [alice_id, bob_id] {
        let del_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/admin/users/{uid}"))
                    .header("x-admin-key", &admin_key)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_res.status(), StatusCode::OK);
    }
}

#[test]
fn test_poker_table_flow() {
    use piccio::services::poker_service::PokerTable;
    let gid = Uuid::new_v4();
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();

    let mut table = PokerTable::new(gid, u1, "alice".to_string(), 1000);
    table.join(u2, "bob".to_string(), 1000).unwrap();
    table.start_hand().unwrap();

    assert_eq!(table.phase, "preflop");
    assert_eq!(table.pot, 30);
    assert_eq!(table.players[0].hole.len(), 2);
    assert_eq!(table.players[1].hole.len(), 2);

    let first_actor = table.turn_user_id().unwrap();
    table.apply_action(first_actor, "fold", None).unwrap();
    assert_eq!(table.phase, "showdown");
    assert_eq!(table.winners.len(), 1);
}

#[test]
fn test_chess_and_ludo_engines() {
    use piccio::services::games_service::{ChessGame, LudoGame};
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let u3 = Uuid::new_v4();

    // Chess 1v1
    let mut chess = ChessGame::new(u1, "alice".into(), Some(u2), Some("bob".into()), None);
    assert_eq!(chess.status, "active");
    chess.make_move(u1, "e2e4").unwrap();
    assert_eq!(chess.turn, "black");
    assert!(chess.make_move(u1, "d2d4").is_err()); // not white's turn
    chess.make_move(u2, "e7e5").unwrap();
    assert_eq!(chess.moves.len(), 2);

    // Group Chess invite lock: only invited_user_id can join Seat 2
    let mut inv_chess = ChessGame::new(u1, "alice".into(), None, None, Some(u2));
    assert_eq!(inv_chess.invited_user_id, Some(u2));
    assert!(inv_chess.join(u3, "carol".into()).is_err());
    inv_chess.join(u2, "bob".into()).unwrap();
    assert_eq!(inv_chess.status, "active");

    // Ludo up to 4 players with preferred team color selection + ready lobby
    let mut ludo = LudoGame::new(u1, "alice".into(), Some("blue"));
    assert_eq!(ludo.players[0].color, "blue");
    ludo.join(u2, "bob".into(), Some("red")).unwrap();
    assert_eq!(ludo.players[1].color, "red");
    assert!(ludo.join(u3, "carol".into(), Some("red")).is_err()); // already taken
    ludo.join(u3, "carol".into(), None).unwrap();
    assert!(ludo.start(u1).is_err()); // players not ready yet
    ludo.set_ready(u2, true).unwrap();
    ludo.set_ready(u3, true).unwrap();
    ludo.start(u1).unwrap();
    assert_eq!(ludo.phase, "playing");
    assert!(ludo.turn_deadline_ms.is_some());
    assert_eq!(ludo.players.len(), 3);
    let d = ludo.roll(u1).unwrap();
    assert!((1..=6).contains(&d));

    // Chess waiting cancel & Ludo leave auto-close
    let mut waiting_chess = ChessGame::new(u1, "alice".into(), None, None, None);
    waiting_chess.resign(u1).unwrap();
    assert_eq!(waiting_chess.status, "cancelled");

    ludo.leave(u2);
    assert_eq!(ludo.phase, "playing");
    ludo.leave(u3);
    assert_eq!(ludo.phase, "closed");
    assert!(ludo.players.is_empty());

    // Ludo turn timer expiry skips turn
    let mut ludo_timer = LudoGame::new(u1, "a".into(), None);
    ludo_timer.join(u2, "b".into(), None).unwrap();
    ludo_timer.set_ready(u2, true).unwrap();
    ludo_timer.start(u1).unwrap();
    assert_eq!(ludo_timer.turn_user_id(), Some(u1));
    let expired_at = ludo_timer.turn_deadline_ms.unwrap() + 1;
    assert!(ludo_timer.expire_turn(expired_at));
    assert_eq!(ludo_timer.turn_user_id(), Some(u2));
}

#[test]
fn test_poker_leave_turn_order() {
    use piccio::services::poker_service::PokerTable;
    let gid = Uuid::new_v4();
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let u3 = Uuid::new_v4();

    let mut table = PokerTable::new(gid, u1, "a".into(), 1000);
    table.join(u2, "b".into(), 1000).unwrap();
    table.join(u3, "c".into(), 1000).unwrap();
    table.start_hand().unwrap();
    assert!(table.turn_deadline_ms.is_some());

    let cur_turn = table.turn_user_id().unwrap();
    let non_turn = [u1, u2, u3].into_iter().find(|&u| u != cur_turn).unwrap();
    table.remove_player(non_turn);
    assert_eq!(table.phase, "preflop");
    assert_eq!(table.turn_user_id(), Some(cur_turn));

    // Expired turn folds/checks and leaves 1 player -> showdown
    let deadline = table.turn_deadline_ms.unwrap();
    assert!(table.expire_turn(deadline + 1));
    assert_eq!(table.phase, "showdown");
    assert_eq!(table.winners.len(), 1);
}

#[tokio::test]
async fn test_v1_security_hardening() {
    let app = setup_app().await;
    let suffix = Uuid::new_v4().to_string()[..8].to_string();
    let uname = format!("sec_{suffix}");

    // Register user
    let reg = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/register")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "username": uname,
                        "display_name": "Sec User",
                        "password": "StrongPassword!123",
                        "device_name": "Phone1",
                        "platform": "android"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reg.status(), StatusCode::OK);
    let reg_json = json_body(reg).await;
    let token = reg_json["access_token"].as_str().unwrap().to_string();
    let refresh_tok = reg_json["refresh_token"].as_str().unwrap().to_string();
    let user_id = reg_json["user"]["id"].as_str().unwrap().to_string();

    // 1. WS ?token= query param must be rejected (401) over real HTTP/WS upgrade
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app_srv = app.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app_srv).await;
        });
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req_bytes = format!(
            "GET /ws?token={token} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req_bytes.as_bytes()).await.unwrap();
        let mut buf = [0u8; 256];
        let n = stream.read(&mut buf).await.unwrap();
        let head = String::from_utf8_lossy(&buf[..n]);
        assert!(head.starts_with("HTTP/1.1 401"), "Expected 401, got: {head}");
    }

    // 2. TOTP setup -> verify returns recovery codes -> second totp_setup returns 409 Conflict
    let setup_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/2fa/setup")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(setup_res.status(), StatusCode::OK);
    let setup_json = json_body(setup_res).await;
    let secret_b32 = setup_json["secret"].as_str().unwrap().to_string();
    let code = piccio::services::auth_service::totp_code_at(
        &secret_b32,
        chrono::Utc::now().timestamp(),
    )
    .unwrap();

    let verify_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/2fa/verify")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "code": code }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(verify_res.status(), StatusCode::OK);
    let verify_json = json_body(verify_res).await;
    let recovery_codes = verify_json["recovery_codes"].as_array().unwrap().clone();
    assert_eq!(recovery_codes.len(), 8);

    // Re-calling totp/setup while enabled must NOT turn off 2FA and must return 409
    let setup_again = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/2fa/setup")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(setup_again.status(), StatusCode::CONFLICT);

    // 3. Refresh token rotation & reuse revocation
    let ref1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/refresh")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "refresh_token": refresh_tok }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ref1.status(), StatusCode::OK);

    // Reusing the old refresh_tok must fail with 401 and revoke the session
    let ref_reuse = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/refresh")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "refresh_token": refresh_tok }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ref_reuse.status(), StatusCode::UNAUTHORIZED);

    // Old access token is now invalid because device was deleted
    let me_after_reuse = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_after_reuse.status(), StatusCode::UNAUTHORIZED);

    // Cleanup test user
    let admin_key = std::env::var("ADMIN_KEY").unwrap_or_else(|_| "piccio-dev-admin-key".into());
    let _ = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/admin/users/{user_id}"))
                .header("x-admin-key", &admin_key)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
}
