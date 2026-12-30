# Piccio — Zero-Knowledge E2EE Chat, Calls, Music Jamming & Group Games

- **REST API**: `https://piccio.muhammadrehan-dev.me/api/v1`
- **WebSocket**: `wss://piccio.muhammadrehan-dev.me/ws`
- **Piccio Web (QR Login & Screen Share)**: `https://web.piccio.muhammadrehan-dev.me`
- **LiveKit SFU**: `wss://piccio.muhammadrehan-dev.me/rtc`
- **Admin Dashboard**: `https://piccio.muhammadrehan-dev.me/admin`
- **Full API Reference**: [API_DOCS.md](./API_DOCS.md)

---

## What Was Built & Deployed Today

### 1. Security & Reliability Hardening
- **Stale Device Detection (`stale_device`)**: Sending a 1:1 message to a deleted/replaced `device_id` now returns `{ "type": "error", "code": "stale_device", "recipient_user_id": "..." }` instead of a database foreign-key error, so the Android client automatically fetches the new PreKey bundle and resends.
- **2FA TOTP Authenticator**:
  - `GET /api/v1/auth/2fa/status`
  - `POST /api/v1/auth/2fa/setup` → returns Base32 `secret` & `otpauth_uri`
  - `POST /api/v1/auth/2fa/verify`
  - `POST /api/v1/auth/2fa/disable`
  - `POST /api/v1/auth/login` returns `401` (`error.code = "totp_required"`) when 2FA is enabled and `totp_code` is missing.
- **Strict Startup Secrets**: `config.rs` fails startup if `ADMIN_API_KEY`, `LIVEKIT_API_KEY`, `LIVEKIT_API_SECRET`, or `TURN_SHARED_SECRET` are missing.
- **Abuse & Quota Limits**:
  - `GET /api/v1/keys/bundle/:user_id`: rate-limited (10/min per target, 30/min total per caller) and blocked (`403`) if either user blocked the other.
  - `POST /api/v1/media/upload`: rate-limited (20 uploads / 5 min) + **100 MB** active storage quota per user.
- **Nginx & Logging**:
  - Nginx overwrites both `X-Real-IP` and `X-Forwarded-For` with `$remote_addr` to prevent rate-limit spoofing.
  - Per-push FCM `200 OK` logs downgraded to `debug` (no payloads or token prefixes logged).

---

### 2. Piccio Web (`web.piccio.muhammadrehan-dev.me`) & Screen Sharing
- **WhatsApp-Style QR Code Login**:
  - `POST /api/v1/auth/qr/session` → `GET /api/v1/auth/qr/status/:qr_token` → `POST /api/v1/auth/qr/approve` (from mobile).
  - Links a `platform = "web"` companion device **without logging out your mobile phone** (both work simultaneously).
- **Group Screen Sharing & Web Calls**:
  - Live at `https://web.piccio.muhammadrehan-dev.me` (HTTPS via Certbot).
  - Powered by `livekit-client` (`wss://piccio.muhammadrehan-dev.me/rtc`) with **Mic**, **Camera**, **Share Screen**, and **Leave Call**.
  - Added `call.screenshare` WebSocket frame for 1:1 & group screen-share state signaling.

---

### 3. E2EE Message Actions (Client-Side Encrypted Schemas)
All actions below use `message.send` with encrypted `ciphertext` (zero-knowledge):
- **Copy** (local clipboard)
- **Reply / Quote** (`reply_to` inside `signal_ciphertext`)
- **Forward** (`forwarded: true` inside `signal_ciphertext`)
- **Pin / Unpin** (`message_type: "pin"`)
- **Star / Bookmark** (local Room DB)
- **Reactions / Edit / Delete for Everyone** (`message_type: "reaction" | "edit" | "delete"`)

---

### 4. SimpMusic-Style Free Music & Jamming (1:1 & Groups)
- Audio search & playback happen on-device in Kotlin (YouTube Music / InnerTube / NewPipeExtractor + Jetpack Media3 `ExoPlayer` — zero copyrighted audio stored on the server).
- **Real-Time Jam Sync (`/ws`)**:
  - `jam.start` (`{ recipient_user_id?, group_id?, track: { track_id, title, artist, artwork_url, duration_ms }, position_ms }`)
  - `jam.control` (`action: "play" | "pause" | "seek" | "queue_add" | "next" | "stop"`)
  - `jam.sync` → server broadcasts `jam.state` with `server_time_ms` for millisecond sync.

---

### 5. Multiplayer Group & 1:1 Games + In-Game Voice & Chat

#### A. Group Texas Hold'em Poker (Closed-Loop 20,000-Chip Economy)
- Every group member starts with **20,000** `poker_chips` in PostgreSQL (`group_members.poker_chips`, returned on `GET /api/v1/groups/{group_id}`).
- Wins/losses persist across hands; players at `0` chips must be lent/sent chips by another member:
  - `POST /api/v1/groups/{group_id}/poker/transfer` (`{ to_user_id, amount }`) or WS `poker.transfer` → broadcasts `poker.transferred` + `group.updated`.
- WS Frames: `poker.create`, `poker.join`, `poker.start`, `poker.action` (`fold | check | call | raise | all_in`), `poker.leave`, `poker.sync` → private `poker.hand` & group `poker.state`.

#### B. 1v1 Chess (FIDE-Legal, DM or Group)
- Powered by `shakmaty` on the server (castling, en passant, promotion, checkmate, stalemate, draw).
- WS Frames: `chess.create`, `chess.join`, `chess.move` (`uci: "e2e4"`), `chess.resign`, `chess.sync` → `chess.state`.

#### C. Up to 4-Player Ludo (DM or Group)
- Server-authoritative dice rolls, safe squares, captures, bonus rolls, 3-sixes forfeit, home stretch.
- WS Frames: `ludo.create`, `ludo.join`, `ludo.start`, `ludo.roll`, `ludo.move` (`token_index: 0..3`), `ludo.sync` → `ludo.state`.

#### D. In-Game Drop-In Voice Chat & Simple In-Game Chat
- **Drop-In Voice Chat**: `voice.join`, `voice.leave`, `voice.sync` → broadcasts `voice.state` (`participants: [{ user_id, username }]`), and `POST /api/v1/calls/group-token` accepts either `group_id` or `peer_user_id` for LiveKit voice.
- **Simple In-Game Chat**: `game.chat` (`{ recipient_user_id?, group_id?, game: "poker|chess|ludo", text }`) → broadcasts `game.chat` to players in the room.
