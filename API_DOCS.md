  # Piccio Backend — Flutter / Android Integration Documentation

  - **REST Base URL**: `https://piccio.muhammadrehan-dev.me/api/v1`
  - **WebSocket URL**: `wss://piccio.muhammadrehan-dev.me/ws` *(authenticate via `Authorization: Bearer <access_token>` header or `Sec-WebSocket-Protocol: bearer.<access_token>`; `?token=` query params are rejected)*
  - **Health Check**: `GET https://piccio.muhammadrehan-dev.me/health`

  All authenticated endpoints require:
  ```http
  Authorization: Bearer <access_token>
  Content-Type: application/json
  ```

  All error responses follow:
  ```json
  {
    "error": {
      "code": "validation_error | unauthorized | forbidden | not_found | conflict | database_error | internal_error",
      "message": "Human-readable description"
    }
  }
  ```

  ---

  ## 1. Authentication & Devices

  ### Register
  `POST /api/v1/auth/register`

  ```json
  {
    "username": "rehan",
    "display_name": "Muhammad Rehan",
    "password": "StrongPassword123!",
    "device_name": "Pixel 8",
    "platform": "android"
  }
  ```
  Response (`200 OK`):
  ```json
  {
    "user": {
      "id": "uuid",
      "username": "rehan",
      "display_name": "Muhammad Rehan",
      "avatar_url": null
    },
    "device_id": "uuid",
    "access_token": "jwt...",
    "refresh_token": "opaque_token...",
    "expires_in": 900
  }
  ```
  > Save `device_id`, `access_token`, and `refresh_token` in `flutter_secure_storage`.

  ### Login (Single Active Device + Optional 2FA TOTP)
  `POST /api/v1/auth/login`

  Pass `device_id` on subsequent logins from the same device so your existing E2EE keys remain linked to that `device_id`.
  If 2FA is enabled on the account and `totp_code` is omitted, the server returns `401` with `error.code = "totp_required"` — prompt the user for their 6-digit Authenticator code and resubmit with `"totp_code": "123456"`.
  If you log in with a **new** `device_id` (or omit `device_id`), the server **automatically revokes and deletes all previous devices** for that user, sends `{"type": "session.revoked", "reason": "logged_in_on_new_device"}` over their WebSocket, and rejects their old JWTs/refresh tokens with `401 Unauthorized`.

  ### Two-Factor Authentication (TOTP Authenticator)
  - `GET /api/v1/auth/2fa/status` (Bearer) → `{ "totp_enabled": true | false }`
  - `POST /api/v1/auth/2fa/setup` (Bearer) → `{ "secret": "BASE32...", "otpauth_uri": "otpauth://totp/Piccio:..." }`
  - `POST /api/v1/auth/2fa/verify` (Bearer) → `{ "code": "123456" }` → enables 2FA
  - `POST /api/v1/auth/2fa/disable` (Bearer) → `{ "password": "...", "code": "123456" }` → disables 2FA

  ### Web Companion QR Code Login (`web.piccio.muhammadrehan-dev.me`)
  - `POST /api/v1/auth/qr/session` (Public) → `{ "qr_token": "...", "expires_in": 120 }` (Web displays QR `piccio://qr-login?token=<qr_token>`)
  - `GET /api/v1/auth/qr/status/{qr_token}` (Public) → `{ "status": "pending" }` or one-time `{ "status": "approved", "user": PublicUser, "device_id": "...", "access_token": "...", "refresh_token": "...", "expires_in": 900 }`
  - `POST /api/v1/auth/qr/approve` (Bearer, from mobile app after scanning QR) → `{ "qr_token": "...", "device_name": "Piccio Web" }` (links web companion without logging out mobile)
  ```json
  {
    "username": "rehan",
    "password": "StrongPassword123!",
    "device_id": "optional-existing-device-uuid",
    "device_name": "Pixel 8",
    "platform": "android"
  }
  ```
  Response (`200 OK`): Same as Register.

  ### Refresh Access Token
  `POST /api/v1/auth/refresh`
  ```json
  { "refresh_token": "opaque_token..." }
  ```
  Response (`200 OK`): Same as Register (rotates `refresh_token`).

  ### Current User, Profile & Avatar Upload
  - `GET /api/v1/auth/me` (Bearer) → returns `PublicUser`
  - `PUT /api/v1/auth/me` (Bearer):
  ```json
  { "display_name": "New Name", "avatar_url": "https://..." }
  ```
  - `POST /api/v1/auth/me/avatar` (Bearer, raw binary body, `Content-Type: image/jpeg` or `image/webp`, max `512 KB`, magic-byte validated):
    Saves permanently (excluded from 24h cleanup) and updates `avatar_url` to `https://piccio.muhammadrehan-dev.me/avatars/{user_id}.{ext}?v={unix_timestamp}`. Returns updated `PublicUser`.
  - `DELETE /api/v1/auth/me/avatar` (Bearer) → deletes the avatar file, sets `avatar_url = null`, returns updated `PublicUser`.
  - `GET /avatars/{filename}` (Public, no auth) → serves avatar image with `Cache-Control: public, max-age=604800`.

  ### Logout
  `POST /api/v1/auth/logout` (Bearer) — revokes active refresh tokens and clears the push token for the current device.

  ### Search Users & Presence (Online / Last Seen)
  - `GET /api/v1/users/search?q=rehan` (Bearer)
  - `GET /api/v1/users/{user_id}/presence` (Bearer) → `{ "user_id": "uuid", "is_online": false, "last_seen_at": "2026-12-18T15:00:00Z" }` (`last_seen_at` is `null` when `is_online` is `true`)

  ### Linked Devices
  - `GET /api/v1/devices` (Bearer) → list of your registered devices (`id`, `device_name`, `platform`, `last_seen_at`, `created_at`, `is_current`)
  - `DELETE /api/v1/devices/{device_id}` (Bearer) → revokes/removes a linked device and its PreKeys
  - `PUT /api/v1/devices/push-token` (Bearer):
  ```json
  { "push_token": "fcm_device_registration_token" }
  ```

  ---

  ## 2. E2EE Key Directory (Signal Protocol / X3DH)

  On first login/registration, generate the Signal identity keypair, signed prekey, and a batch of one-time prekeys (e.g. 50–100) on the Android client (`libsignal_protocol_dart`), then upload the **public** keys.

  ### Upload Key Bundle
  `POST /api/v1/keys/bundle` (Bearer)
  ```json
  {
    "registration_id": 12345,
    "identity_key": "base64_public_identity_key",
    "signed_prekey": {
      "key_id": 1,
      "public_key": "base64_spk_pub",
      "signature": "base64_spk_signature"
    },
    "one_time_prekeys": [
      { "key_id": 100, "public_key": "base64_opk_100" },
      { "key_id": 101, "public_key": "base64_opk_101" }
    ]
  }
  ```

  ### Fetch Recipient PreKey Bundles (Atomic OPK Pop)
  `GET /api/v1/keys/bundle/{user_id}` (Bearer)

  Returns all active devices for `{user_id}` and atomically consumes **one** `one_time_prekey` per device:
  ```json
  {
    "user_id": "uuid",
    "devices": [
      {
        "device_id": "uuid",
        "registration_id": 12345,
        "identity_key": "base64_public_identity_key",
        "signed_prekey": {
          "key_id": 1,
          "public_key": "base64_spk_pub",
          "signature": "base64_spk_signature"
        },
        "one_time_prekey": {
          "key_id": 100,
          "public_key": "base64_opk_100"
        }
      }
    ]
  }
  ```

  ### Check & Replenish One-Time PreKeys
  - `GET /api/v1/keys/count` (Bearer) → `{ "device_id": "uuid", "count": 42 }`
  - `POST /api/v1/keys/opk` (Bearer):
  ```json
  {
    "one_time_prekeys": [
      { "key_id": 200, "public_key": "base64_opk_200" }
    ]
  }
  ```

  ---

  ## 3. Groups

  ### Create Group
  `POST /api/v1/groups` (Bearer)
  ```json
  {
    "name": "Piccio Team",
    "description": "Optional description",
    "member_ids": ["user-uuid-1", "user-uuid-2"]
  }
  ```
  Response (`200 OK`):
  ```json
  {
    "group": {
      "id": "group-uuid",
      "name": "Piccio Team",
      "description": "Optional description",
      "avatar_url": null,
      "created_by": "creator-uuid",
      "created_at": "2026-12-18T12:00:00Z",
      "updated_at": "2026-12-18T12:00:00Z"
    },
    "members": [
      {
        "user_id": "uuid",
        "username": "rehan",
        "display_name": "Muhammad Rehan",
        "role": "admin",
        "joined_at": "2026-12-18T12:00:00Z"
      }
    ]
  }
  ```

  ### List / Get / Edit / Avatar / Manage Members
  - `GET /api/v1/groups` (Bearer) → list of groups you belong to (includes `edit_info_policy`, `send_message_policy`, `add_member_policy`)
  - `GET /api/v1/groups/{group_id}` (Bearer) → `{ group, members }` (each member includes `avatar_url`)
  - `PUT /api/v1/groups/{group_id}` (Bearer, respects `edit_info_policy`) → update `name`, `description`, `edit_info_policy` (`"admins" | "all"`), `send_message_policy` (`"all" | "admins"`), `add_member_policy` (`"admins" | "all"`). Returns updated `Group` and broadcasts `group.updated`.
  - `POST /api/v1/groups/{group_id}/avatar` (Bearer, raw JPEG/WebP ≤ 512 KB) → saves `/avatars/group_{group_id}.{ext}?v={ts}` permanently, returns updated `Group` and broadcasts `group.updated`.
  - `DELETE /api/v1/groups/{group_id}/avatar` (Bearer) → clears group avatar, returns updated `Group` and broadcasts `group.updated`.
  - `POST /api/v1/groups/{group_id}/members` (Bearer, respects `add_member_policy` + user's `group_add_policy`) → `{ "user_id": "uuid" }`
  - `PUT /api/v1/groups/{group_id}/members/{user_id}/role` (Bearer, admin only) → `{ "role": "admin" | "member" }`
  - `DELETE /api/v1/groups/{group_id}/members/{user_id}` (Bearer, admin or self)
  - `GET /api/v1/groups/{group_id}/messages/{message_id}/info` (Bearer, group member) → WhatsApp-style **Message Info** showing who read, who received (not yet read), and who is still pending (retained for 24h):
  ```json
  {
    "message_id": "uuid",
    "group_id": "uuid",
    "read_by": [{ "user_id": "uuid", "username": "...", "display_name": "...", "avatar_url": null, "delivered_at": "...", "read_at": "..." }],
    "delivered_to": [{ "user_id": "uuid", "username": "...", "display_name": "...", "avatar_url": null, "delivered_at": "..." }],
    "pending": [{ "user_id": "uuid", "username": "...", "display_name": "...", "avatar_url": null }]
  }
  ```

  ---

  ## 4. Real-Time WebSocket (`/ws`)

  Connect with:
  `wss://piccio.muhammadrehan-dev.me/ws`
  using `Authorization: Bearer <access_token>` header (Android OkHttp) or `Sec-WebSocket-Protocol: bearer.<access_token>` (browser WebSocket). Query-string `?token=` is rejected with `401 Unauthorized`.
  Add `?background=true` when connecting from `FirebaseMessagingService` so the user is **not** marked `online` during background FCM wake-ups.

  On connect, the server automatically flushes any queued offline messages for your `device_id`.

  > **Ephemeral Server Policy (24 Hours After Receipt)**: Online messages are pushed directly over WebSocket and never stored on the server. Offline messages stay queued until the receiver comes online and sends `message.ack` (marking `delivered_at`), and encrypted media stays until downloaded (`downloaded_at`); both are automatically deleted from the server **24 hours after the receiver has received them**.

  ### Client → Server Frames

  1. **Heartbeat**
  ```json
  { "type": "ping" }
  ```

  2. **Send 1:1 or Group Encrypted Message**
  ```json
  {
    "type": "message.send",
    "client_msg_id": "local-uuid",
    "recipient_user_id": "uuid-for-1-to-1",
    "recipient_device_id": "optional-specific-device-uuid",
    "group_id": "uuid-for-group-chat",
    "message_type": "signal_ciphertext",
    "ciphertext": "base64_encrypted_payload"
  }
  ```
  > Set either `recipient_user_id` (1:1) or `group_id` (group).

#### Zero-Knowledge `message_type` Payloads (Encrypted Inside `ciphertext`)
To preserve end-to-end encryption, reactions, edits, and deletes are encrypted inside `ciphertext` and sent via `message.send` (so they work over the exact same Signal ratchet, offline queue, and FCM wake-up pipeline):

- **Text / Media / Reply / Forward** (`message_type: "signal_ciphertext"`):
  Plaintext JSON before encryption:
  ```json
  {
    "text": "Hello",
    "media": { "media_id": "...", "aes_key": "...", "iv": "...", "mime_type": "..." },
    "reply_to": { "message_id": "<uuid>", "sender_user_id": "<uuid>", "preview": "Quoted text..." },
    "forwarded": true
  }
  ```
  *(Omit optional fields when unused. When `forwarded: true`, client shows a `"Forwarded"` tag on the bubble.)*
- **Pin / Unpin Message** (`message_type: "pin"`):
  Plaintext JSON before encryption: `{ "target_message_id": "<server-msg-uuid>", "action": "pin" | "unpin", "preview": "Pinned message preview...", "expires_at": "optional-iso" }`
  *(Client stores pinned message ID in local Room DB and renders a pinned banner at the top of the chat; in groups, honor `edit_info_policy` if `"admins"`.)*
- **Emoji Reaction** (`message_type: "reaction"`):
  Plaintext JSON before encryption: `{ "target_message_id": "<server-msg-uuid>", "emoji": "❤️", "action": "add" | "remove" }`
- **Edit Message** (`message_type: "edit"`):
  Plaintext JSON before encryption: `{ "target_message_id": "<server-msg-uuid>", "text": "Updated message text", "edited_at": "2026-12-23T13:18:00Z" }`
  *(Client updates the target message in local DB with the new `text`, sets `is_edited = true`, and renders an `"Edited"` tag next to the timestamp.)*
- **Delete for Everyone** (`message_type: "delete"`):
  Plaintext JSON before encryption: `{ "target_message_id": "<server-msg-uuid>" }`
  *(Client sets `is_deleted = true`, clears plaintext/media in local DB, and renders `"This message was deleted"` in the bubble. Optionally also call `DELETE /api/v1/messages/{message_id}` to purge the un-delivered ciphertext from `offline_messages` if the receiver hasn't ACKed it yet.)*

  3. **Acknowledge Delivered Message (Double Tick ✓✓ & starts 24h TTL)**
  ```json
  {
    "type": "message.ack",
    "message_id": "server-message-uuid",
    "sender_user_id": "original-sender-uuid",
    "group_id": null,
    "status": "delivered"
  }
  ```

  4. **Mark Messages as Read (Blue Tick ✓✓)**
  ```json
  {
    "type": "message.read",
    "message_ids": ["msg-uuid-1", "msg-uuid-2"],
    "sender_user_id": "original-sender-uuid",
    "group_id": null
  }
  ```

  5. **Subscribe to Online / Last Seen Presence**
  ```json
  {
    "type": "presence.subscribe",
    "user_ids": ["contact-uuid-1", "contact-uuid-2"]
  }
  ```

  6. **Typing Indicator**
  ```json
  {
    "type": "typing",
    "recipient_user_id": "uuid-or-null",
    "group_id": "uuid-or-null",
    "is_typing": true
  }
  ```

  7. **Voice / Video Call Signaling (1:1 & Group)**
  ```json
  { "type": "call.invite", "call_id": "uuid", "target_user_id": "uuid", "group_id": null, "call_type": "video", "sdp_offer": "..." }
  { "type": "call.ringing", "call_id": "uuid", "target_user_id": "uuid" }
  { "type": "call.accept", "call_id": "uuid", "target_user_id": "uuid", "sdp_answer": "..." }
  { "type": "call.reject", "call_id": "uuid", "target_user_id": "uuid", "reason": "declined" }
  { "type": "call.ice", "call_id": "uuid", "target_user_id": "uuid", "candidate": { "candidate": "...", "sdpMid": "0", "sdpMLineIndex": 0 } }
  { "type": "call.end", "call_id": "uuid", "target_user_id": "uuid", "group_id": null }
  { "type": "call.screenshare", "call_id": "uuid", "target_user_id": "uuid-or-null", "group_id": "uuid-or-null", "active": true }
  ```

  8. **Music Jamming / Listen Together (1:1 & Group, SimpMusic-style)**
  ```json
  { "type": "jam.start", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "track": { "track_id": "yt_video_id", "title": "Song", "artist": "Artist", "artwork_url": "https://...", "duration_ms": 210000 }, "position_ms": 0 }
  { "type": "jam.control", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "action": "play | pause | seek | queue_add | next | stop", "position_ms": 45000, "track": null }
  { "type": "jam.sync", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  ```
  Server broadcasts `jam.state` (`{ "type": "jam.state", "group_id": ..., "peer_user_id": ..., "host_user_id": "...", "active": true, "track": {...}, "is_playing": true, "position_ms": 45000, "server_time_ms": 1735390000000, "queue": [...] }`) so all clients stay synced to the millisecond using `ExoPlayer`/`Media3` + YouTube Music / InnerTube audio resolution on-device.

  9. **Group Texas Hold'em Poker (Closed-Loop 20,000 Chip Economy)**
  Every group member starts with **20,000** `poker_chips` persisted in that group (`GET /groups/{group_id}` includes `poker_chips` on each member). Wins and losses persist across hands; if a player hits `0` chips, another group member must lend/send them chips (`POST /api/v1/groups/{group_id}/poker/transfer` or WS `poker.transfer`).
  ```json
  { "type": "poker.create", "group_id": "uuid" }
  { "type": "poker.join", "group_id": "uuid" }
  { "type": "poker.start", "group_id": "uuid" }
  { "type": "poker.action", "group_id": "uuid", "action": "fold | check | call | raise | all_in", "amount": 60 }
  { "type": "poker.transfer", "group_id": "uuid", "to_user_id": "uuid", "amount": 5000 }
  { "type": "poker.leave", "group_id": "uuid" }
  { "type": "poker.sync", "group_id": "uuid" }
  ```
  REST Chip Transfer: `POST /api/v1/groups/{group_id}/poker/transfer` (Bearer) → `{ "to_user_id": "uuid", "amount": 5000 }` → `{ "ok": true, "from_balance": 15000, "to_balance": 25000 }`.
  Server sends:
  - `poker.hand` *(privately to each player)*: `{ "type": "poker.hand", "group_id": "uuid", "cards": ["Ah", "Kd"] }`
  - `poker.state` *(broadcast to group)*: `{ "type": "poker.state", "group_id": "uuid", "phase": "waiting|preflop|flop|turn|river|showdown|closed", "pot": 40, "current_bet": 20, "turn_user_id": "uuid", "turn_deadline_ms": 1735689645000, "community": ["Ts","Jh","Qc"], "players": [{ "user_id": "...", "username": "...", "chips": 19980, "bet": 20, "folded": false, "all_in": false, "hole_cards": null }], "winners": [], "winning_hand": null }`
  *(Auto-closes to `phase: "closed", players: []` when the last player leaves or all seated players disconnect; `poker.sync` returns `phase: "closed", players: []` when no table is active.)*
  - `poker.transferred` *(broadcast to group)*: `{ "type": "poker.transferred", "group_id": "uuid", "from_user_id": "uuid", "to_user_id": "uuid", "amount": 5000 }`

  10. **1v1 Chess (FIDE-Legal, DM or Group + Optional Invited Opponent)**
  ```json
  { "type": "chess.create", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "invited_user_id": "uuid-or-null" }
  { "type": "chess.join", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "chess.move", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "uci": "e2e4" }
  { "type": "chess.resign", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "chess.cancel", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "chess.sync", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  ```
  Server broadcasts `chess.state` (`{ "type": "chess.state", "group_id": ..., "peer_user_id": ..., "game": { "white_user_id", "black_user_id", "invited_user_id": "uuid-or-null", "fen", "status": "waiting|active|checkmate|stalemate|draw|resigned|cancelled|closed", "turn": "white|black", "winner_user_id", "last_move", "moves" } }`). If `invited_user_id` is set, only that user can join Seat 2 (other group members watch as spectators), and an offline invitee receives a `HIGH`-priority FCM push (`type: "chess_invite"`).

  11. **Up to 4-Player Ludo (DM or Group)**
  ```json
  { "type": "ludo.create", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "color": "red | green | yellow | blue (optional)" }
  { "type": "ludo.join", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "color": "red | green | yellow | blue (optional)" }
  { "type": "ludo.ready", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "ready": true }
  { "type": "ludo.start", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "ludo.roll", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "ludo.move", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "token_index": 0 }
  { "type": "ludo.leave", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "ludo.sync", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  ```
  Server broadcasts `ludo.state` (`{ "type": "ludo.state", "group_id": ..., "peer_user_id": ..., "turn_user_id": "uuid", "game": { "phase": "waiting|playing|finished|closed", "players": [{ "user_id", "username", "color": "red|green|yellow|blue", "start_offset", "tokens": [-1,-1,-1,-1], "ready": true }], "last_dice", "awaiting_move", "winner_user_id", "turn_deadline_ms" } }`).
  *(Token values: `-1` = home base, `0..50` = outer track steps from player's `start_offset`, `51..55` = home stretch, `56` = finished. Offline players receive a `HIGH`-priority FCM push `type: "game_turn"` when it becomes their turn in Poker or Ludo.)*

  12. **In-Game Drop-In Voice Chat & Simple In-Game Chat**
  ```json
  { "type": "voice.join", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "voice.leave", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "voice.sync", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null" }
  { "type": "game.chat", "recipient_user_id": "uuid-or-null", "group_id": "uuid-or-null", "game": "poker | chess | ludo", "text": "Nice move!" }
  ```
  - Server broadcasts `voice.state` (`{ "type": "voice.state", "group_id": ..., "peer_user_id": ..., "participants": [{ "user_id", "username" }] }`) so players can see who is in voice chat and drop in via `POST /api/v1/calls/group-token` (which now accepts either `group_id` or `peer_user_id` for 1:1/group LiveKit voice).
  - Server broadcasts `game.chat` (`{ "type": "game.chat", "group_id": ..., "peer_user_id": ..., "from_user_id", "from_username", "game", "text", "at" }`) to all players in the game room.

  ### Server → Client Frames
  - `message.sent` (**Single Tick ✓**): `{ "type": "message.sent", "client_msg_id": "...", "message_ids": ["uuid"] }`
  - `message.status` (**Double Tick ✓✓ / Blue Tick ✓✓**): `{ "type": "message.status", "message_id": "uuid", "user_id": "receiver-uuid", "device_id": "uuid", "group_id": null, "status": "delivered" | "read", "at": "..." }`
  - `presence` (**Online / Last Seen**): `{ "type": "presence", "user_id": "uuid", "is_online": true, "last_seen_at": null }`
  - `message.deliver`: `{ "type": "message.deliver", "id": "uuid", "sender_user_id": "uuid", "sender_device_id": "uuid", "group_id": null, "message_type": "...", "ciphertext": "...", "created_at": "..." }`
  - `typing`: `{ "type": "typing", "from_user_id": "uuid", "group_id": null, "is_typing": true }`
  - `call.invite` / `call.ringing` / `call.accept` / `call.reject` / `call.ice` / `call.end`
  - `pong`: `{ "type": "pong" }`
  - `session.revoked`: `{ "type": "session.revoked", "reason": "logged_in_on_new_device" }` (sent before closing an old device's WebSocket when the user logs in on a new device)
  - `friend.request`: `{ "type": "friend.request", "request_id": "uuid", "from_user_id": "uuid", "from_username": "...", "from_display_name": "..." }`
  - `friend.accepted`: `{ "type": "friend.accepted", "request_id": "uuid", "by_user_id": "uuid", "by_username": "...", "by_display_name": "..." }`
  - `group.updated`: `{ "type": "group.updated", "group_id": "uuid" }`
  - `error`: `{ "type": "error", "message": "...", "code": "blocked_by_user | blocked_user | friends_only | group_admins_only | not_group_member | stale_device", "recipient_user_id": "uuid", "group_id": "uuid" }` *(optional fields omitted when N/A; on `stale_device`, re-fetch `GET /keys/bundle/{recipient_user_id}`, rebuild the Signal session, and resend; on `not_group_member`, disable group chat composer)*

  ---

  ## 4b. User Permissions, Blocking & Friend Requests

  ### Privacy Settings
  - `GET /api/v1/privacy` (Bearer) → `{ "group_add_policy": "everyone", "message_policy": "everyone" }`
  - `PUT /api/v1/privacy` (Bearer):
  ```json
  {
    "group_add_policy": "everyone | friends | nobody",
    "message_policy": "everyone | friends"
  }
  ```
  > When `message_policy` is `"friends"`, non-friends cannot send 1:1 messages or calls until a friend request is accepted. When `group_add_policy` is `"friends"` or `"nobody"`, group creation/add-member enforces it with `403 Forbidden`.

  ### Block / Unblock & Pre-Chat Relationship
  - `GET /api/v1/users/{user_id}/relationship` (Bearer) → pre-chat eligibility check before opening keyboard:
  ```json
  {
    "user_id": "uuid",
    "can_message": false,
    "reason": "blocked_by_user | blocked_user | friends_only | user_logged_out | null",
    "friendship_status": "none | pending_incoming | pending_outgoing | accepted",
    "is_blocked_by_me": false,
    "is_blocked_by_them": true,
    "peer_message_policy": "everyone | friends",
    "peer_has_active_device": false
  }
  ```
  - `POST /api/v1/users/{user_id}/block` (Bearer) — blocks user, removes any friendship, blocks 1:1 messages/calls, hides online/last-seen, and blocks group adds.
  - `DELETE /api/v1/users/{user_id}/block` (Bearer) — unblocks user.
  - `GET /api/v1/users/blocked` (Bearer) → `[ { "user": PublicUser, "blocked_at": "..." } ]`

  ### Friends & Friend Requests
  - `POST /api/v1/friends/request` (Bearer) → `{ "user_id": "uuid" }` → `{ "id": "request-uuid", "status": "pending" | "accepted" }` *(auto-accepts if the other user already sent a pending request)*
  - `GET /api/v1/friends/requests` (Bearer) → `{ "incoming": [...], "outgoing": [...] }`
  - `POST /api/v1/friends/requests/{request_id}/accept` (Bearer) → `{ "ok": true, "status": "accepted" }`
  - `POST /api/v1/friends/requests/{request_id}/decline` (Bearer) → `{ "ok": true }`
  - `GET /api/v1/friends` (Bearer) → `[ { "user": PublicUser, "is_online": bool, "last_seen_at": "..." } ]`
  - `DELETE /api/v1/friends/{user_id}` (Bearer) → unfriends user.

  ---

  ## 5. Voice & Video Calls (1:1 WebRTC + Multi-Party LiveKit)

  ### Get STUN / TURN ICE Servers (1:1 Calls)
  `GET /api/v1/calls/ice-servers` (Bearer)
  ```json
  {
    "ice_servers": [
      { "urls": ["stun:stun.l.google.com:19302"] },
      {
        "urls": ["turn:..."],
        "username": "expiry:user_id",
        "credential": "hmac_password"
      }
    ],
    "ttl_seconds": 43200
  }
  ```

  ### Get LiveKit Room Token (Multi-Party Group Calls)
  `POST /api/v1/calls/group-token` (Bearer)
  ```json
  { "group_id": "group-uuid", "call_type": "video" }
  ```
  Response (`200 OK`):
  ```json
  {
    "livekit_url": "ws://...",
    "room_name": "piccio-group-<group_id>",
    "token": "livekit_jwt..."
  }
  ```
  > Use `livekit_client` in Flutter with E2EE enabled (SFrame) using your group's shared secret key.

  ---

  ## 6. Encrypted Media Attachments

  Encrypt the file on-device (AES-256-GCM) first, upload the ciphertext, and send the `media_id` + decryption key/IV inside your E2EE chat message.

  - **Upload**: `POST /api/v1/media/upload` (Bearer, raw binary body, `Content-Type: application/octet-stream`, max 25 MB)
    → `{ "media_id": "uuid", "size_bytes": 123456 }`
  - **Download**: `GET /api/v1/media/{media_id}` (Bearer)
    → raw encrypted bytes

  ---

  ## 7. Android Push Notifications (FCM Data-Only Wake-Ups)

  Piccio sends **content-free** `data` messages (no plaintext) with **`android.priority = "HIGH"`** so Doze mode wakes killed Android apps immediately:

  - **New Offline Message** (`android.priority = "HIGH"`):
    - `type`: `"new_message"`
    - `sender_user_id`: `"uuid"`
    - `group_id`: `"uuid"` *(optional, present for group messages)*
    - **Android Action**: Connect/reconnect WebSocket (or wait for flush) and decrypt incoming `message.deliver` frames, then show local notification.

  - **Incoming Call** (`android.priority = "HIGH"`):
    - `type`: `"incoming_call"`
    - `call_id`: `"uuid"`
    - `caller_user_id`: `"uuid"`
    - `call_type`: `"audio"` | `"video"`
    - `group_id`: `"uuid"` *(optional)*
    - **Android Action**: Trigger CallKit / `flutter_callkit_incoming` full-screen incoming call UI and connect WebSocket to send `call.ringing` / `call.accept` / `call.reject`.

  - **Friend Request / Accepted** (`android.priority = "HIGH"`, sent when recipient is offline on `/ws`):
    - `type`: `"friend_request"` | `"friend_accepted"`
    - `request_id`: `"uuid"`
    - `from_user_id`: `"uuid"`
    - `from_username`: `"username"`
    - `from_display_name`: `"Display Name"`
    - `from_avatar_url`: `"https://..."` *(optional)*

---

## 8. Synced Music Taste, Library & Personalized Feed (`/api/v1/music/...`)

Metadata-only (zero audio bytes stored on server). All endpoints require `Authorization: Bearer <access_token>`.

- **Onboarding & Taste Profile**:
  - `GET /api/v1/music/profile` → `{ onboarding_completed, favorite_genres, favorite_languages, favorite_artists, updated_at }`
  - `PUT /api/v1/music/profile` → `{ favorite_genres, favorite_languages, favorite_artists: [{ name, artwork_url }], onboarding_completed: true }` (seeds artist affinity `>= 10.0`)
- **Listening Events & History**:
  - `POST /api/v1/music/events/play` → `{ track_id, title, artist, artwork_url, duration_ms, listened_ms, completed, skipped, source }` (`+2.0` completed, `+0.5` partial >= 20s, `-1.5` skipped)
  - `GET /api/v1/music/history?limit=50&offset=0` → `{ items, total }`
  - `DELETE /api/v1/music/history` / `DELETE /api/v1/music/history/{id}`
- **Liked Songs**:
  - `GET /api/v1/music/likes?limit=200&offset=0` → `{ items, total }`
  - `POST /api/v1/music/likes` → `{ track_id, title, artist, artwork_url, duration_ms }` (`+5.0` affinity)
  - `DELETE /api/v1/music/likes/{track_id}` (`-3.0` affinity)
- **Offline Saved Metadata Index**:
  - `GET /api/v1/music/offline` → `{ items }`
  - `POST /api/v1/music/offline` → `{ track_id, title, artist, artwork_url, duration_ms }`
  - `DELETE /api/v1/music/offline/{track_id}`
- **Spotify-Style Personalized Feed**:
  - `GET /api/v1/music/feed` → `{ onboarding_completed, top_artists, listen_again, quick_picks_seeds, daily_mixes, because_you_listened_to, collaborative_picks, stats }`
