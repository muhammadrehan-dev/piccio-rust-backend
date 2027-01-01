use rand::Rng;
use serde::{Deserialize, Serialize};
use shakmaty::{fen::Fen, uci::UciMove, CastlingMode, Chess, Color, Outcome, Position};
use uuid::Uuid;

// ============================================================================
// 1v1 CHESS (FIDE-Legal via shakmaty)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChessGame {
    pub white_user_id: Uuid,
    pub white_username: String,
    pub black_user_id: Option<Uuid>,
    pub black_username: Option<String>,
    pub invited_user_id: Option<Uuid>,
    pub fen: String,
    pub status: String, // waiting | active | checkmate | stalemate | draw | resigned | cancelled | closed
    pub turn: String,   // white | black
    pub winner_user_id: Option<Uuid>,
    pub last_move: Option<String>,
    pub moves: Vec<String>,
}

impl ChessGame {
    pub fn new(
        white_user_id: Uuid,
        white_username: String,
        opponent_user_id: Option<Uuid>,
        opponent_username: Option<String>,
        invited_user_id: Option<Uuid>,
    ) -> Self {
        let has_opponent = opponent_user_id.is_some();
        let invited = invited_user_id.filter(|&id| id != white_user_id);
        Self {
            white_user_id,
            white_username,
            black_user_id: opponent_user_id,
            black_username: opponent_username,
            invited_user_id: invited,
            fen: Fen::default().to_string(),
            status: if has_opponent { "active" } else { "waiting" }.to_string(),
            turn: "white".to_string(),
            winner_user_id: None,
            last_move: None,
            moves: vec![],
        }
    }

    pub fn join(&mut self, user_id: Uuid, username: String) -> Result<(), String> {
        if self.white_user_id == user_id || self.black_user_id == Some(user_id) {
            return Ok(());
        }
        if let Some(invited) = self.invited_user_id {
            if user_id != invited {
                return Err(
                    "Only the invited player can join — you can watch as a spectator".to_string(),
                );
            }
        }
        if self.black_user_id.is_some() {
            return Err("Chess game already has 2 players".to_string());
        }
        self.black_user_id = Some(user_id);
        self.black_username = Some(username);
        self.status = "active".to_string();
        Ok(())
    }

    pub fn make_move(&mut self, user_id: Uuid, uci_str: &str) -> Result<(), String> {
        if self.status != "active" {
            return Err("Chess game is not active".to_string());
        }
        let fen: Fen = self.fen.parse().map_err(|_| "Corrupt board FEN".to_string())?;
        let pos: Chess = fen
            .into_position(CastlingMode::Standard)
            .map_err(|_| "Invalid chess position".to_string())?;

        let expected_uid = match pos.turn() {
            Color::White => self.white_user_id,
            Color::Black => self
                .black_user_id
                .ok_or_else(|| "Waiting for black player".to_string())?,
        };
        if user_id != expected_uid {
            return Err("Not your turn".to_string());
        }

        let uci: UciMove = uci_str
            .trim()
            .parse()
            .map_err(|_| "Invalid UCI move format (use e.g. e2e4)".to_string())?;
        let mv = uci
            .to_move(&pos)
            .map_err(|_| "Illegal chess move".to_string())?;
        let new_pos = pos
            .play(&mv)
            .map_err(|_| "Illegal chess move".to_string())?;

        self.fen = Fen::from_position(new_pos.clone(), shakmaty::EnPassantMode::Legal).to_string();
        self.last_move = Some(uci_str.trim().to_string());
        self.moves.push(uci_str.trim().to_string());
        self.turn = if new_pos.turn() == Color::White {
            "white".to_string()
        } else {
            "black".to_string()
        };

        if let Some(outcome) = new_pos.outcome() {
            match outcome {
                Outcome::Decisive { winner } => {
                    self.status = "checkmate".to_string();
                    self.winner_user_id = match winner {
                        Color::White => Some(self.white_user_id),
                        Color::Black => self.black_user_id,
                    };
                }
                Outcome::Draw => {
                    self.status = if new_pos.is_stalemate() {
                        "stalemate".to_string()
                    } else {
                        "draw".to_string()
                    };
                }
            }
        }

        Ok(())
    }

    pub fn resign(&mut self, user_id: Uuid) -> Result<(), String> {
        if self.status == "waiting" {
            if user_id == self.white_user_id {
                self.status = "cancelled".to_string();
                self.winner_user_id = None;
                return Ok(());
            }
            return Err("Only the creator can cancel a waiting chess game".to_string());
        }
        if self.status != "active" {
            return Err("Chess game is not active".to_string());
        }
        if user_id == self.white_user_id {
            self.status = "resigned".to_string();
            self.winner_user_id = self.black_user_id;
            Ok(())
        } else if self.black_user_id == Some(user_id) {
            self.status = "resigned".to_string();
            self.winner_user_id = Some(self.white_user_id);
            Ok(())
        } else {
            Err("You are not a player in this chess game".to_string())
        }
    }
}

// ============================================================================
// UP TO 4-PLAYER LUDO
// ============================================================================

const LUDO_COLORS: [&str; 4] = ["red", "green", "yellow", "blue"];
const LUDO_START_OFFSET: [i32; 4] = [0, 13, 26, 39];
const LUDO_SAFE_SQUARES: [i32; 8] = [0, 8, 13, 21, 26, 34, 39, 47];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LudoPlayer {
    pub user_id: Uuid,
    pub username: String,
    pub color: String,
    pub start_offset: i32,
    /// -1 = base, 0..=50 = main track steps from start_offset, 51..=55 = home stretch, 56 = finished
    pub tokens: [i32; 4],
    #[serde(default)]
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LudoGame {
    pub host_user_id: Uuid,
    pub phase: String, // waiting | playing | finished
    pub players: Vec<LudoPlayer>,
    pub turn_index: usize,
    pub last_dice: Option<u8>,
    pub awaiting_move: bool,
    pub consecutive_sixes: u8,
    pub winner_user_id: Option<Uuid>,
    #[serde(default)]
    pub turn_deadline_ms: Option<i64>,
}

impl LudoGame {
    fn color_slot(color: &str) -> Option<(usize, &'static str, i32)> {
        match color.trim().to_ascii_lowercase().as_str() {
            "red" => Some((0, "red", LUDO_START_OFFSET[0])),
            "green" => Some((1, "green", LUDO_START_OFFSET[1])),
            "yellow" => Some((2, "yellow", LUDO_START_OFFSET[2])),
            "blue" => Some((3, "blue", LUDO_START_OFFSET[3])),
            _ => None,
        }
    }

    fn pick_color(&self, preferred: Option<&str>) -> Result<(&'static str, i32), String> {
        if let Some(pref) = preferred {
            let (_, cname, offset) = Self::color_slot(pref)
                .ok_or_else(|| "Color must be red, green, yellow, or blue".to_string())?;
            if self.players.iter().any(|p| p.color == cname) {
                return Err(format!("Color '{cname}' is already taken"));
            }
            return Ok((cname, offset));
        }
        for i in 0..4 {
            let cname = LUDO_COLORS[i];
            if !self.players.iter().any(|p| p.color == cname) {
                return Ok((cname, LUDO_START_OFFSET[i]));
            }
        }
        Err("Ludo table is full (max 4 players)".to_string())
    }

    pub fn new(host_user_id: Uuid, host_username: String, preferred_color: Option<&str>) -> Self {
        let (color, start_offset) = preferred_color
            .and_then(Self::color_slot)
            .map(|(_, c, o)| (c, o))
            .unwrap_or((LUDO_COLORS[0], LUDO_START_OFFSET[0]));
        Self {
            host_user_id,
            phase: "waiting".to_string(),
            players: vec![LudoPlayer {
                user_id: host_user_id,
                username: host_username,
                color: color.to_string(),
                start_offset,
                tokens: [-1, -1, -1, -1],
                ready: true,
            }],
            turn_index: 0,
            last_dice: None,
            awaiting_move: false,
            consecutive_sixes: 0,
            winner_user_id: None,
            turn_deadline_ms: None,
        }
    }

    pub fn join(&mut self, user_id: Uuid, username: String, preferred_color: Option<&str>) -> Result<(), String> {
        if let Some(pos) = self.players.iter().position(|p| p.user_id == user_id) {
            if self.phase == "waiting" {
                if let Some(pref) = preferred_color {
                    let (_, cname, offset) = Self::color_slot(pref)
                        .ok_or_else(|| "Color must be red, green, yellow, or blue".to_string())?;
                    if self.players.iter().enumerate().any(|(i, p)| i != pos && p.color == cname) {
                        return Err(format!("Color '{cname}' is already taken"));
                    }
                    self.players[pos].color = cname.to_string();
                    self.players[pos].start_offset = offset;
                }
            }
            return Ok(());
        }
        if self.phase != "waiting" {
            return Err("Ludo game already started".to_string());
        }
        if self.players.len() >= 4 {
            return Err("Ludo table is full (max 4 players)".to_string());
        }
        let (color, start_offset) = self.pick_color(preferred_color)?;
        self.players.push(LudoPlayer {
            user_id,
            username,
            color: color.to_string(),
            start_offset,
            tokens: [-1, -1, -1, -1],
            ready: false,
        });
        Ok(())
    }

    pub fn set_ready(&mut self, user_id: Uuid, ready: bool) -> Result<(), String> {
        if self.phase != "waiting" {
            return Err("Ludo game already started".to_string());
        }
        let Some(p) = self.players.iter_mut().find(|p| p.user_id == user_id) else {
            return Err("Join the Ludo lobby first".to_string());
        };
        p.ready = ready;
        Ok(())
    }

    pub fn start(&mut self, user_id: Uuid) -> Result<(), String> {
        if self.phase != "waiting" {
            return Err("Ludo game already started".to_string());
        }
        if user_id != self.host_user_id {
            return Err("Only host can start the Ludo game".to_string());
        }
        if self.players.len() < 2 {
            return Err("Need at least 2 players to start Ludo".to_string());
        }
        if self.players.iter().any(|p| p.user_id != self.host_user_id && !p.ready) {
            return Err("All joined players must be ready before starting".to_string());
        }
        self.phase = "playing".to_string();
        self.turn_index = 0;
        self.last_dice = None;
        self.awaiting_move = false;
        self.consecutive_sixes = 0;
        self.turn_deadline_ms = Some(chrono::Utc::now().timestamp_millis() + 45_000);
        Ok(())
    }

    pub fn turn_user_id(&self) -> Option<Uuid> {
        if self.phase == "playing" {
            self.players.get(self.turn_index).map(|p| p.user_id)
        } else {
            None
        }
    }

    pub fn roll(&mut self, user_id: Uuid) -> Result<u8, String> {
        if self.phase != "playing" {
            return Err("Ludo game is not active".to_string());
        }
        if self.players[self.turn_index].user_id != user_id {
            return Err("Not your turn".to_string());
        }
        if self.awaiting_move {
            return Err("Move a token before rolling again".to_string());
        }

        let dice: u8 = rand::thread_rng().gen_range(1..=6);
        self.last_dice = Some(dice);

        if dice == 6 {
            self.consecutive_sixes += 1;
            if self.consecutive_sixes >= 3 {
                // Three consecutive 6s forfeits turn
                self.advance_turn();
                return Ok(dice);
            }
        } else {
            self.consecutive_sixes = 0;
        }

        let has_legal = (0..4).any(|i| self.can_move_token(self.turn_index, i, dice));
        if has_legal {
            self.awaiting_move = true;
        } else {
            self.advance_turn();
        }
        Ok(dice)
    }

    fn can_move_token(&self, player_idx: usize, token_idx: usize, dice: u8) -> bool {
        let pos = self.players[player_idx].tokens[token_idx];
        if pos == 56 {
            return false;
        }
        if pos == -1 {
            return dice == 6;
        }
        pos + (dice as i32) <= 56
    }

    pub fn move_token(&mut self, user_id: Uuid, token_idx: usize) -> Result<(), String> {
        if self.phase != "playing" {
            return Err("Ludo game is not active".to_string());
        }
        if self.players[self.turn_index].user_id != user_id {
            return Err("Not your turn".to_string());
        }
        if !self.awaiting_move {
            return Err("Roll the dice first".to_string());
        }
        if token_idx >= 4 {
            return Err("token_index must be 0..3".to_string());
        }
        let dice = self.last_dice.ok_or_else(|| "Roll the dice first".to_string())?;
        if !self.can_move_token(self.turn_index, token_idx, dice) {
            return Err("Token cannot make that move".to_string());
        }

        let p_idx = self.turn_index;
        let cur_pos = self.players[p_idx].tokens[token_idx];
        let new_pos = if cur_pos == -1 { 0 } else { cur_pos + (dice as i32) };
        self.players[p_idx].tokens[token_idx] = new_pos;

        let mut bonus_turn = dice == 6 || new_pos == 56;

        // Check capture on main track (0..=50)
        if (0..=50).contains(&new_pos) {
            let global_sq = (self.players[p_idx].start_offset + new_pos) % 52;
            if !LUDO_SAFE_SQUARES.contains(&global_sq) {
                for other_idx in 0..self.players.len() {
                    if other_idx == p_idx {
                        continue;
                    }
                    let other_offset = self.players[other_idx].start_offset;
                    for t in 0..4 {
                        let o_pos = self.players[other_idx].tokens[t];
                        if (0..=50).contains(&o_pos) && (other_offset + o_pos) % 52 == global_sq {
                            self.players[other_idx].tokens[t] = -1;
                            bonus_turn = true;
                        }
                    }
                }
            }
        }

        if self.players[p_idx].tokens.iter().all(|&t| t == 56) {
            self.phase = "finished".to_string();
            self.winner_user_id = Some(self.players[p_idx].user_id);
            self.awaiting_move = false;
            self.turn_deadline_ms = None;
            return Ok(());
        }

        self.awaiting_move = false;
        if !bonus_turn {
            self.advance_turn();
        } else {
            self.turn_deadline_ms = Some(chrono::Utc::now().timestamp_millis() + 45_000);
        }
        Ok(())
    }

    fn advance_turn(&mut self) {
        self.turn_index = (self.turn_index + 1) % self.players.len();
        self.awaiting_move = false;
        self.consecutive_sixes = 0;
        self.turn_deadline_ms = Some(chrono::Utc::now().timestamp_millis() + 45_000);
    }

    /// Enforces turn timeout by skipping the current player's turn.
    pub fn expire_turn(&mut self, now_ms: i64) -> bool {
        if self.phase != "playing" || self.players.is_empty() {
            return false;
        }
        let Some(deadline) = self.turn_deadline_ms else {
            return false;
        };
        if now_ms < deadline {
            return false;
        }
        self.advance_turn();
        true
    }

    pub fn leave(&mut self, user_id: Uuid) {
        let was_playing = self.phase == "playing";
        let prev_turn_uid = self.turn_user_id();
        let Some(pos) = self.players.iter().position(|p| p.user_id == user_id) else {
            return;
        };
        self.players.remove(pos);
        if self.players.is_empty() || (was_playing && self.players.len() < 2) {
            self.phase = "closed".to_string();
            self.players.clear();
            self.awaiting_move = false;
            self.last_dice = None;
            self.turn_deadline_ms = None;
            return;
        }
        if self.host_user_id == user_id {
            self.host_user_id = self.players[0].user_id;
            self.players[0].ready = true;
        }
        if was_playing {
            if prev_turn_uid == Some(user_id) {
                self.turn_index = pos % self.players.len();
                self.awaiting_move = false;
                self.last_dice = None;
                self.consecutive_sixes = 0;
                self.turn_deadline_ms = Some(chrono::Utc::now().timestamp_millis() + 45_000);
            } else if let Some(t_uid) = prev_turn_uid {
                if let Some(new_t) = self.players.iter().position(|p| p.user_id == t_uid) {
                    self.turn_index = new_t;
                }
            }
        } else if self.turn_index >= self.players.len() {
            self.turn_index = 0;
        }
    }
}
