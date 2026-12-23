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

    // 8. Presence check (online / last seen)
    let pres_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/users/{bob_id}/presence"))
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pres_res.status(), StatusCode::OK);
    let pres = json_body(pres_res).await;
    assert_eq!(pres["is_online"], false);
    assert!(pres["last_seen_at"].is_string());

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
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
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
                .header(header::AUTHORIZATION, format!("Bearer {alice_token}"))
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
