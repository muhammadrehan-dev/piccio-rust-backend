use axum::{
    async_trait,
    extract::{FromRequestParts, Path, Query, State},
    http::{header::AUTHORIZATION, request::Parts},
    response::Html,
    Json,
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    error::{AppError, AppResult},
    state::AppState,
};

pub struct AdminContext;

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[async_trait]
impl FromRequestParts<AppState> for AdminContext {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let provided = parts
            .headers
            .get("x-admin-key")
            .and_then(|v| v.to_str().ok())
            .or_else(|| {
                parts
                    .headers
                    .get(AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("Bearer "))
            })
            .ok_or_else(|| AppError::Unauthorized("Missing admin credentials".to_string()))?;

        if !constant_time_eq(provided.as_bytes(), state.config.admin_api_key.as_bytes()) {
            return Err(AppError::Unauthorized("Invalid admin key".to_string()));
        }

        Ok(AdminContext)
    }
}

#[derive(Debug, Serialize)]
pub struct PlatformCount {
    pub platform: String,
    pub count: i64,
}

#[derive(Debug, Serialize)]
pub struct DailySignup {
    pub day: NaiveDate,
    pub count: i64,
}

#[derive(Debug, Serialize)]
pub struct AdminAnalyticsResponse {
    pub total_users: i64,
    pub new_users_24h: i64,
    pub new_users_7d: i64,
    pub online_users_now: usize,
    pub online_devices_now: usize,
    pub total_devices: i64,
    pub devices_by_platform: Vec<PlatformCount>,
    pub total_groups: i64,
    pub queued_offline_messages: i64,
    pub delivered_pending_ttl_messages: i64,
    pub pending_receipts: i64,
    pub active_calls: i64,
    pub calls_24h: i64,
    pub media_objects_count: i64,
    pub media_total_bytes: i64,
    pub user_signups_daily: Vec<DailySignup>,
}

pub async fn get_analytics(
    State(state): State<AppState>,
    _admin: AdminContext,
) -> AppResult<Json<AdminAnalyticsResponse>> {
    let total_users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.db)
        .await?;
    let new_users_24h: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM users WHERE created_at >= now() - interval '24 hours'",
    )
    .fetch_one(&state.db)
    .await?;
    let new_users_7d: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM users WHERE created_at >= now() - interval '7 days'",
    )
    .fetch_one(&state.db)
    .await?;

    let total_devices: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices")
        .fetch_one(&state.db)
        .await?;

    let platform_rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT platform, COUNT(*) FROM devices GROUP BY platform ORDER BY COUNT(*) DESC",
    )
    .fetch_all(&state.db)
    .await?;

    let total_groups: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM groups")
        .fetch_one(&state.db)
        .await?;

    let queued_offline_messages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM offline_messages WHERE delivered_at IS NULL",
    )
    .fetch_one(&state.db)
    .await?;

    let delivered_pending_ttl_messages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM offline_messages WHERE delivered_at IS NOT NULL",
    )
    .fetch_one(&state.db)
    .await?;

    let pending_receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pending_receipts")
        .fetch_one(&state.db)
        .await?;

    let active_calls: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM calls WHERE status IN ('ringing', 'active') AND started_at >= now() - interval '4 hours'",
    )
    .fetch_one(&state.db)
    .await?;

    let calls_24h: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM calls WHERE started_at >= now() - interval '24 hours'",
    )
    .fetch_one(&state.db)
    .await?;

    let (media_objects_count, media_total_bytes): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0)::BIGINT FROM media_objects",
    )
    .fetch_one(&state.db)
    .await?;

    let signup_rows: Vec<(NaiveDate, i64)> = sqlx::query_as(
        r#"
        SELECT (created_at AT TIME ZONE 'UTC')::date AS day, COUNT(*)
        FROM users
        WHERE created_at >= now() - interval '7 days'
        GROUP BY day
        ORDER BY day ASC
        "#,
    )
    .fetch_all(&state.db)
    .await?;

    Ok(Json(AdminAnalyticsResponse {
        total_users,
        new_users_24h,
        new_users_7d,
        online_users_now: state.ws_registry.online_user_count(),
        online_devices_now: state.ws_registry.online_device_count(),
        total_devices,
        devices_by_platform: platform_rows
            .into_iter()
            .map(|(platform, count)| PlatformCount { platform, count })
            .collect(),
        total_groups,
        queued_offline_messages,
        delivered_pending_ttl_messages,
        pending_receipts,
        active_calls,
        calls_24h,
        media_objects_count,
        media_total_bytes,
        user_signups_daily: signup_rows
            .into_iter()
            .map(|(day, count)| DailySignup { day, count })
            .collect(),
    }))
}

#[derive(Debug, Deserialize)]
pub struct AdminUsersQuery {
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AdminUserRow {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub is_online: bool,
    pub device_count: i64,
    pub group_count: i64,
}

#[derive(Debug, Serialize)]
pub struct AdminUsersResponse {
    pub total: i64,
    pub users: Vec<AdminUserRow>,
}

pub async fn list_users(
    State(state): State<AppState>,
    _admin: AdminContext,
    Query(query): Query<AdminUsersQuery>,
) -> AppResult<Json<AdminUsersResponse>> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);
    let pattern = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", s.to_lowercase()));

    let total: i64 = if let Some(ref pat) = pattern {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM users WHERE username ILIKE $1 OR display_name ILIKE $1",
        )
        .bind(pat)
        .fetch_one(&state.db)
        .await?
    } else {
        sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&state.db)
            .await?
    };

    #[derive(sqlx::FromRow)]
    struct DbUserRow {
        id: Uuid,
        username: String,
        display_name: String,
        created_at: DateTime<Utc>,
        last_seen_at: DateTime<Utc>,
        device_count: i64,
        group_count: i64,
    }

    let rows = if let Some(ref pat) = pattern {
        sqlx::query_as::<_, DbUserRow>(
            r#"
            SELECT
                u.id,
                u.username,
                u.display_name,
                u.created_at,
                u.last_seen_at,
                (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id) AS device_count,
                (SELECT COUNT(*) FROM group_members gm WHERE gm.user_id = u.id) AS group_count
            FROM users u
            WHERE u.username ILIKE $1 OR u.display_name ILIKE $1
            ORDER BY u.created_at DESC
            LIMIT $2 OFFSET $3
            "#,
        )
        .bind(pat)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as::<_, DbUserRow>(
            r#"
            SELECT
                u.id,
                u.username,
                u.display_name,
                u.created_at,
                u.last_seen_at,
                (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id) AS device_count,
                (SELECT COUNT(*) FROM group_members gm WHERE gm.user_id = u.id) AS group_count
            FROM users u
            ORDER BY u.created_at DESC
            LIMIT $1 OFFSET $2
            "#,
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.db)
        .await?
    };

    let users = rows
        .into_iter()
        .map(|r| AdminUserRow {
            is_online: state.ws_registry.is_user_online(r.id),
            id: r.id,
            username: r.username,
            display_name: r.display_name,
            created_at: r.created_at,
            last_seen_at: r.last_seen_at,
            device_count: r.device_count,
            group_count: r.group_count,
        })
        .collect();

    Ok(Json(AdminUsersResponse { total, users }))
}

pub async fn delete_user(
    State(state): State<AppState>,
    _admin: AdminContext,
    Path(user_id): Path<Uuid>,
) -> AppResult<Json<serde_json::Value>> {
    let mut tx = state.db.begin().await?;

    sqlx::query("DELETE FROM calls WHERE caller_user_id = $1 OR callee_user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query("DELETE FROM groups WHERE created_by = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    let res = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::NotFound("User not found".to_string()));
    }

    tx.commit().await?;
    state.ws_registry.disconnect_user(user_id);
    Ok(Json(serde_json::json!({ "ok": true })))
}

pub async fn admin_dashboard() -> Html<&'static str> {
    Html(ADMIN_HTML)
}

const ADMIN_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Piccio Admin</title>
  <style>
    :root {
      --bg: #0b1020;
      --card: #121a2e;
      --border: #223055;
      --text: #e6ecf8;
      --muted: #8ea0c6;
      --accent: #4f8cff;
      --green: #22c55e;
      --red: #ef4444;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      font-family: Inter, system-ui, -apple-system, sans-serif;
      background: var(--bg);
      color: var(--text);
    }
    .wrap { max-width: 1200px; margin: 0 auto; padding: 24px; }
    header {
      display: flex; flex-wrap: wrap; gap: 12px;
      align-items: center; justify-content: space-between;
      margin-bottom: 24px;
    }
    h1 { margin: 0; font-size: 22px; }
    .sub { color: var(--muted); font-size: 13px; }
    .auth-box, .search-box { display: flex; gap: 8px; align-items: center; }
    input {
      background: var(--card); color: var(--text);
      border: 1px solid var(--border); border-radius: 8px;
      padding: 8px 12px; font-size: 14px; outline: none;
    }
    input:focus { border-color: var(--accent); }
    button {
      background: var(--accent); color: #fff; border: 0;
      border-radius: 8px; padding: 8px 14px; font-size: 14px;
      cursor: pointer; font-weight: 600;
    }
    button.secondary { background: #1e293b; }
    button.danger { background: #7f1d1d; padding: 4px 10px; font-size: 12px; }
    .grid {
      display: grid; gap: 14px;
      grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
      margin-bottom: 24px;
    }
    .card {
      background: var(--card); border: 1px solid var(--border);
      border-radius: 12px; padding: 16px;
    }
    .kpi-label { color: var(--muted); font-size: 12px; text-transform: uppercase; letter-spacing: .04em; }
    .kpi-val { font-size: 28px; font-weight: 700; margin-top: 6px; }
    .kpi-sub { color: var(--muted); font-size: 12px; margin-top: 4px; }
    table { width: 100%; border-collapse: collapse; font-size: 14px; }
    th, td { text-align: left; padding: 10px 12px; border-bottom: 1px solid var(--border); }
    th { color: var(--muted); font-weight: 600; font-size: 12px; text-transform: uppercase; }
    .badge {
      display: inline-block; padding: 2px 8px; border-radius: 999px;
      font-size: 12px; font-weight: 600;
    }
    .online { background: rgba(34,197,94,.16); color: var(--green); }
    .offline { background: rgba(142,160,198,.12); color: var(--muted); }
    .err { color: var(--red); font-size: 13px; margin-bottom: 12px; }
    .row-head { display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; gap: 12px; flex-wrap: wrap; }
  </style>
</head>
<body>
  <div class="wrap">
    <header>
      <div>
        <h1>Piccio Admin</h1>
        <div class="sub">Zero-Knowledge E2EE Chat &amp; Calling Analytics</div>
      </div>
      <div class="auth-box">
        <input id="keyInput" type="password" placeholder="Admin API Key" />
        <button onclick="saveKey()">Connect</button>
        <button class="secondary" onclick="loadAll()">Refresh</button>
      </div>
    </header>

    <div id="err" class="err"></div>

    <div class="grid" id="kpis">
      <div class="card"><div class="kpi-label">Total Users</div><div class="kpi-val" id="k_users">-</div><div class="kpi-sub" id="k_users_sub"></div></div>
      <div class="card"><div class="kpi-label">Online Now</div><div class="kpi-val" id="k_online">-</div><div class="kpi-sub" id="k_online_sub"></div></div>
      <div class="card"><div class="kpi-label">Devices</div><div class="kpi-val" id="k_devices">-</div><div class="kpi-sub" id="k_devices_sub"></div></div>
      <div class="card"><div class="kpi-label">Groups</div><div class="kpi-val" id="k_groups">-</div><div class="kpi-sub">E2EE groups</div></div>
      <div class="card"><div class="kpi-label">Message Queue</div><div class="kpi-val" id="k_queue">-</div><div class="kpi-sub" id="k_queue_sub"></div></div>
      <div class="card"><div class="kpi-label">Calls (24h)</div><div class="kpi-val" id="k_calls">-</div><div class="kpi-sub" id="k_calls_sub"></div></div>
      <div class="card"><div class="kpi-label">Encrypted Media</div><div class="kpi-val" id="k_media">-</div><div class="kpi-sub" id="k_media_sub"></div></div>
    </div>

    <div class="card">
      <div class="row-head">
        <h2 style="margin:0;font-size:17px;">Registered Users (<span id="userTotal">0</span>)</h2>
        <div class="search-box">
          <input id="searchInput" placeholder="Search username or name..." oninput="loadUsers()" />
        </div>
      </div>
      <div style="overflow-x:auto;">
        <table>
          <thead>
            <tr>
              <th>Username</th>
              <th>Display Name</th>
              <th>Status</th>
              <th>Devices</th>
              <th>Groups</th>
              <th>Joined</th>
              <th>Last Seen</th>
              <th></th>
            </tr>
          </thead>
          <tbody id="usersBody"></tbody>
        </table>
      </div>
    </div>
  </div>

  <script>
    const keyInput = document.getElementById('keyInput');
    keyInput.value = sessionStorage.getItem('piccio_admin_key') || '';

    function saveKey() {
      sessionStorage.setItem('piccio_admin_key', keyInput.value.trim());
      loadAll();
    }

    function headers() {
      const k = sessionStorage.getItem('piccio_admin_key') || '';
      return { 'X-Admin-Key': k };
    }

    function fmtBytes(b) {
      if (b < 1024) return b + ' B';
      if (b < 1048576) return (b / 1024).toFixed(1) + ' KB';
      return (b / 1048576).toFixed(1) + ' MB';
    }

    function fmtDate(iso) {
      return new Date(iso).toLocaleString();
    }

    async function loadAnalytics() {
      const res = await fetch('/api/v1/admin/analytics', { headers: headers() });
      if (!res.ok) throw new Error('Unauthorized or failed to load analytics (' + res.status + ')');
      const d = await res.json();
      document.getElementById('k_users').textContent = d.total_users;
      document.getElementById('k_users_sub').textContent = `+${d.new_users_24h} (24h) · +${d.new_users_7d} (7d)`;
      document.getElementById('k_online').textContent = d.online_users_now;
      document.getElementById('k_online_sub').textContent = `${d.online_devices_now} active WS connections`;
      document.getElementById('k_devices').textContent = d.total_devices;
      document.getElementById('k_devices_sub').textContent = d.devices_by_platform.map(p => `${p.platform}: ${p.count}`).join(' · ') || 'none';
      document.getElementById('k_groups').textContent = d.total_groups;
      document.getElementById('k_queue').textContent = d.queued_offline_messages;
      document.getElementById('k_queue_sub').textContent = `${d.delivered_pending_ttl_messages} awaiting 24h purge`;
      document.getElementById('k_calls').textContent = d.calls_24h;
      document.getElementById('k_calls_sub').textContent = `${d.active_calls} active now`;
      document.getElementById('k_media').textContent = d.media_objects_count;
      document.getElementById('k_media_sub').textContent = fmtBytes(d.media_total_bytes);
    }

    async function loadUsers() {
      const q = encodeURIComponent(document.getElementById('searchInput').value.trim());
      const res = await fetch(`/api/v1/admin/users?q=${q}&limit=100`, { headers: headers() });
      if (!res.ok) throw new Error('Failed to load users (' + res.status + ')');
      const d = await res.json();
      document.getElementById('userTotal').textContent = d.total;
      const tbody = document.getElementById('usersBody');
      tbody.innerHTML = d.users.map(u => `
        <tr>
          <td><strong>@${u.username}</strong></td>
          <td>${u.display_name}</td>
          <td><span class="badge ${u.is_online ? 'online' : 'offline'}">${u.is_online ? 'online' : 'offline'}</span></td>
          <td>${u.device_count}</td>
          <td>${u.group_count}</td>
          <td>${fmtDate(u.created_at)}</td>
          <td>${fmtDate(u.last_seen_at)}</td>
          <td><button class="danger" onclick="delUser('${u.id}', '${u.username}')">Delete</button></td>
        </tr>
      `).join('');
    }

    async function delUser(id, username) {
      if (!confirm('Delete user @' + username + '?')) return;
      const res = await fetch('/api/v1/admin/users/' + id, { method: 'DELETE', headers: headers() });
      if (res.ok) loadAll();
    }

    async function loadAll() {
      const err = document.getElementById('err');
      err.textContent = '';
      if (!sessionStorage.getItem('piccio_admin_key')) {
        err.textContent = 'Enter your ADMIN_API_KEY above to view analytics and users.';
        return;
      }
      try {
        await Promise.all([loadAnalytics(), loadUsers()]);
      } catch (e) {
        err.textContent = e.message;
      }
    }

    loadAll();
  </script>
</body>
</html>
"#;
