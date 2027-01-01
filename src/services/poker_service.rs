use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PokerPublicPlayer {
    pub user_id: Uuid,
    pub username: String,
    pub chips: i64,
    pub bet: i64,
    pub folded: bool,
    pub all_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hole_cards: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PokerPlayer {
    pub user_id: Uuid,
    pub username: String,
    pub chips: i64,
    pub bet_this_round: i64,
    pub total_bet: i64,
    pub folded: bool,
    pub all_in: bool,
    pub acted_this_round: bool,
    pub hole: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PokerTable {
    pub group_id: Uuid,
    pub host_user_id: Uuid,
    pub phase: String,
    pub deck: Vec<String>,
    pub community: Vec<String>,
    pub players: Vec<PokerPlayer>,
    pub pot: i64,
    pub current_bet: i64,
    pub turn_index: usize,
    pub dealer_index: usize,
    pub winners: Vec<Uuid>,
    pub winning_hand: Option<String>,
    #[serde(default)]
    pub turn_deadline_ms: Option<i64>,
}

impl PokerTable {
    pub fn new(group_id: Uuid, host_user_id: Uuid, host_username: String, chips: i64) -> Self {
        Self {
            group_id,
            host_user_id,
            phase: "waiting".to_string(),
            deck: vec![],
            community: vec![],
            players: vec![PokerPlayer {
                user_id: host_user_id,
                username: host_username,
                chips: chips.max(0),
                bet_this_round: 0,
                total_bet: 0,
                folded: false,
                all_in: false,
                acted_this_round: false,
                hole: vec![],
            }],
            pot: 0,
            current_bet: 0,
            turn_index: 0,
            dealer_index: 0,
            winners: vec![],
            winning_hand: None,
            turn_deadline_ms: None,
        }
    }

    pub fn join(&mut self, user_id: Uuid, username: String, chips: i64) -> Result<(), String> {
        if let Some(existing) = self.players.iter_mut().find(|p| p.user_id == user_id) {
            if matches!(self.phase.as_str(), "waiting" | "showdown") {
                existing.chips = chips.max(0);
            }
            return Ok(());
        }
        if chips <= 0 {
            return Err("You have 0 chips in this group; ask a member to send you chips".to_string());
        }
        if self.players.len() >= 8 {
            return Err("Poker table is full (max 8 players)".to_string());
        }
        if self.phase != "waiting" && self.phase != "showdown" {
            return Err("Wait for current hand to finish before joining".to_string());
        }
        self.players.push(PokerPlayer {
            user_id,
            username,
            chips,
            bet_this_round: 0,
            total_bet: 0,
            folded: false,
            all_in: false,
            acted_this_round: false,
            hole: vec![],
        });
        Ok(())
    }

    pub fn start_hand(&mut self) -> Result<(), String> {
        self.players.retain(|p| p.chips > 0);
        if self.players.len() < 2 {
            return Err("Need at least 2 players with chips to start".to_string());
        }

        let mut deck = fresh_shuffled_deck();
        self.community.clear();
        self.winners.clear();
        self.winning_hand = None;
        self.pot = 0;
        self.current_bet = 0;

        for p in &mut self.players {
            p.bet_this_round = 0;
            p.total_bet = 0;
            p.folded = false;
            p.all_in = false;
            p.acted_this_round = false;
            p.hole = vec![deck.pop().unwrap(), deck.pop().unwrap()];
        }

        let n = self.players.len();
        self.dealer_index = (self.dealer_index + 1) % n;
        let sb_idx = (self.dealer_index + 1) % n;
        let bb_idx = (self.dealer_index + 2) % n;

        self.post_blind(sb_idx, 10);
        self.post_blind(bb_idx, 20);
        self.current_bet = 20.min(self.players[bb_idx].bet_this_round.max(self.players[sb_idx].bet_this_round));
        self.turn_index = (bb_idx + 1) % n;
        self.deck = deck;
        self.phase = "preflop".to_string();
        self.turn_deadline_ms = Some(chrono::Utc::now().timestamp_millis() + 45_000);
        Ok(())
    }

    fn post_blind(&mut self, idx: usize, amount: i64) {
        let p = &mut self.players[idx];
        let paid = amount.min(p.chips);
        p.chips -= paid;
        p.bet_this_round += paid;
        p.total_bet += paid;
        if p.chips == 0 {
            p.all_in = true;
        }
        self.pot += paid;
    }

    pub fn apply_action(&mut self, user_id: Uuid, action: &str, amount: Option<i64>) -> Result<(), String> {
        if matches!(self.phase.as_str(), "waiting" | "showdown") {
            return Err("No active hand in progress".to_string());
        }
        if self.players[self.turn_index].user_id != user_id {
            return Err("Not your turn".to_string());
        }

        let idx = self.turn_index;
        match action {
            "fold" => {
                self.players[idx].folded = true;
                self.players[idx].acted_this_round = true;
            }
            "check" => {
                if self.players[idx].bet_this_round < self.current_bet {
                    return Err("Cannot check when facing a bet".to_string());
                }
                self.players[idx].acted_this_round = true;
            }
            "call" => {
                let to_call = (self.current_bet - self.players[idx].bet_this_round).max(0);
                let paid = to_call.min(self.players[idx].chips);
                self.players[idx].chips -= paid;
                self.players[idx].bet_this_round += paid;
                self.players[idx].total_bet += paid;
                if self.players[idx].chips == 0 {
                    self.players[idx].all_in = true;
                }
                self.players[idx].acted_this_round = true;
                self.pot += paid;
            }
            "raise" => {
                let raise_to = amount.ok_or_else(|| "Raise requires amount".to_string())?;
                if raise_to <= self.current_bet {
                    return Err("Raise amount must exceed current bet".to_string());
                }
                let needed = raise_to - self.players[idx].bet_this_round;
                let paid = needed.min(self.players[idx].chips);
                self.players[idx].chips -= paid;
                self.players[idx].bet_this_round += paid;
                self.players[idx].total_bet += paid;
                if self.players[idx].chips == 0 {
                    self.players[idx].all_in = true;
                }
                self.pot += paid;
                if self.players[idx].bet_this_round > self.current_bet {
                    self.current_bet = self.players[idx].bet_this_round;
                    for (i, p) in self.players.iter_mut().enumerate() {
                        if i != idx && !p.folded && !p.all_in {
                            p.acted_this_round = false;
                        }
                    }
                }
                self.players[idx].acted_this_round = true;
            }
            "all_in" => {
                let paid = self.players[idx].chips;
                self.players[idx].chips = 0;
                self.players[idx].bet_this_round += paid;
                self.players[idx].total_bet += paid;
                self.players[idx].all_in = true;
                self.pot += paid;
                if self.players[idx].bet_this_round > self.current_bet {
                    self.current_bet = self.players[idx].bet_this_round;
                    for (i, p) in self.players.iter_mut().enumerate() {
                        if i != idx && !p.folded && !p.all_in {
                            p.acted_this_round = false;
                        }
                    }
                }
                self.players[idx].acted_this_round = true;
            }
            _ => return Err("Invalid poker action".to_string()),
        }

        // Check if only 1 non-folded player remains
        let active_indices: Vec<usize> = self
            .players
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.folded)
            .map(|(i, _)| i)
            .collect();

        if active_indices.len() == 1 {
            let winner_idx = active_indices[0];
            self.players[winner_idx].chips += self.pot;
            self.winners = vec![self.players[winner_idx].user_id];
            self.winning_hand = Some("Opponents folded".to_string());
            self.phase = "showdown".to_string();
            self.turn_deadline_ms = None;
            return Ok(());
        }

        // Check if betting round is complete
        let round_done = self
            .players
            .iter()
            .all(|p| p.folded || p.all_in || (p.acted_this_round && p.bet_this_round == self.current_bet));

        if round_done {
            self.advance_phase();
        } else {
            self.advance_turn();
        }

        Ok(())
    }

    fn advance_turn(&mut self) {
        let n = self.players.len();
        for step in 1..=n {
            let candidate = (self.turn_index + step) % n;
            let p = &self.players[candidate];
            if !p.folded && !p.all_in {
                self.turn_index = candidate;
                self.turn_deadline_ms = Some(chrono::Utc::now().timestamp_millis() + 45_000);
                return;
            }
        }
    }

    fn advance_phase(&mut self) {
        for p in &mut self.players {
            p.bet_this_round = 0;
            p.acted_this_round = false;
        }
        self.current_bet = 0;

        let can_bet_count = self.players.iter().filter(|p| !p.folded && !p.all_in).count();

        match self.phase.as_str() {
            "preflop" => {
                self.community.push(self.deck.pop().unwrap());
                self.community.push(self.deck.pop().unwrap());
                self.community.push(self.deck.pop().unwrap());
                self.phase = "flop".to_string();
            }
            "flop" => {
                self.community.push(self.deck.pop().unwrap());
                self.phase = "turn".to_string();
            }
            "turn" => {
                self.community.push(self.deck.pop().unwrap());
                self.phase = "river".to_string();
            }
            _ => {
                self.resolve_showdown();
                return;
            }
        }

        if can_bet_count < 2 {
            // Everyone is all-in; auto-run remaining streets to showdown
            while self.community.len() < 5 {
                self.community.push(self.deck.pop().unwrap());
            }
            self.resolve_showdown();
            return;
        }

        self.turn_index = self.dealer_index;
        self.advance_turn();
    }

    pub fn remove_player(&mut self, user_id: Uuid) {
        let Some(pos) = self.players.iter().position(|p| p.user_id == user_id) else {
            return;
        };

        let prev_turn_uid = self.turn_user_id();
        let prev_dealer_uid = self.players.get(self.dealer_index).map(|p| p.user_id);
        let in_hand = !matches!(self.phase.as_str(), "waiting" | "showdown" | "closed");

        self.players.remove(pos);

        if self.players.is_empty() {
            self.phase = "closed".to_string();
            self.pot = 0;
            self.current_bet = 0;
            self.turn_index = 0;
            self.dealer_index = 0;
            self.turn_deadline_ms = None;
            return;
        }

        if self.host_user_id == user_id {
            self.host_user_id = self.players[0].user_id;
        }

        if let Some(d_uid) = prev_dealer_uid {
            if let Some(new_d) = self.players.iter().position(|p| p.user_id == d_uid) {
                self.dealer_index = new_d;
            } else {
                self.dealer_index = pos % self.players.len();
            }
        } else {
            self.dealer_index = self.dealer_index.min(self.players.len() - 1);
        }

        if !in_hand {
            self.turn_index = self.turn_index.min(self.players.len() - 1);
            return;
        }

        let active_indices: Vec<usize> = self
            .players
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.folded)
            .map(|(i, _)| i)
            .collect();

        if active_indices.len() == 1 {
            let w_idx = active_indices[0];
            self.players[w_idx].chips += self.pot;
            self.winners = vec![self.players[w_idx].user_id];
            self.winning_hand = Some("Opponents left".to_string());
            self.phase = "showdown".to_string();
            self.turn_deadline_ms = None;
            self.turn_index = w_idx;
            return;
        }

        if active_indices.is_empty() {
            self.phase = "showdown".to_string();
            self.turn_deadline_ms = None;
            return;
        }

        if prev_turn_uid != Some(user_id) {
            if let Some(t_uid) = prev_turn_uid {
                if let Some(new_t) = self.players.iter().position(|p| p.user_id == t_uid) {
                    self.turn_index = new_t;
                }
            }
        } else {
            self.turn_index = pos % self.players.len();
            if self.players[self.turn_index].folded || self.players[self.turn_index].all_in {
                self.advance_turn();
            } else {
                self.turn_deadline_ms = Some(chrono::Utc::now().timestamp_millis() + 45_000);
            }
        }

        let round_done = self
            .players
            .iter()
            .all(|p| p.folded || p.all_in || (p.acted_this_round && p.bet_this_round == self.current_bet));
        if round_done {
            self.advance_phase();
        }
    }

    fn resolve_showdown(&mut self) {
        let mut hand_scores: Vec<Option<((u8, Vec<u8>), String)>> = vec![None; self.players.len()];
        for (i, p) in self.players.iter().enumerate() {
            if !p.folded {
                let mut seven = p.hole.clone();
                seven.extend(self.community.iter().cloned());
                hand_scores[i] = Some(evaluate_best_hand(&seven));
            }
        }

        let mut levels: Vec<i64> = self
            .players
            .iter()
            .filter(|p| p.total_bet > 0)
            .map(|p| p.total_bet)
            .collect();
        levels.sort_unstable();
        levels.dedup();

        let mut prev_level = 0i64;
        let mut distributed = 0i64;
        let mut overall_winners: Vec<Uuid> = Vec::new();
        let mut best_label: Option<String> = None;

        for level in levels {
            let slice = level - prev_level;
            let contributors = self.players.iter().filter(|p| p.total_bet >= level).count() as i64;
            let sub_pot = slice * contributors;
            if sub_pot <= 0 {
                prev_level = level;
                continue;
            }
            distributed += sub_pot;

            let mut pot_best: Option<(u8, Vec<u8>)> = None;
            let mut pot_winners: Vec<usize> = Vec::new();
            let mut pot_label = String::new();

            for (i, p) in self.players.iter().enumerate() {
                if p.folded || p.total_bet < level {
                    continue;
                }
                if let Some((score, label)) = &hand_scores[i] {
                    match &pot_best {
                        None => {
                            pot_best = Some(score.clone());
                            pot_label = label.clone();
                            pot_winners = vec![i];
                        }
                        Some(cur) if score > cur => {
                            pot_best = Some(score.clone());
                            pot_label = label.clone();
                            pot_winners = vec![i];
                        }
                        Some(cur) if score == cur => {
                            pot_winners.push(i);
                        }
                        _ => {}
                    }
                }
            }

            if !pot_winners.is_empty() {
                let share = sub_pot / (pot_winners.len() as i64);
                let rem = sub_pot % (pot_winners.len() as i64);
                for (k, &idx) in pot_winners.iter().enumerate() {
                    self.players[idx].chips += share + if k == 0 { rem } else { 0 };
                    let uid = self.players[idx].user_id;
                    if !overall_winners.contains(&uid) {
                        overall_winners.push(uid);
                    }
                }
                if best_label.is_none() {
                    best_label = Some(pot_label);
                }
            }
            prev_level = level;
        }

        // Any remainder (e.g. from a player who folded & left mid-hand) goes to overall winners
        let leftover = (self.pot - distributed).max(0);
        if leftover > 0 && !overall_winners.is_empty() {
            let winner_indices: Vec<usize> = overall_winners
                .iter()
                .filter_map(|uid| self.players.iter().position(|p| p.user_id == *uid))
                .collect();
            if !winner_indices.is_empty() {
                let share = leftover / (winner_indices.len() as i64);
                let rem = leftover % (winner_indices.len() as i64);
                for (k, &idx) in winner_indices.iter().enumerate() {
                    self.players[idx].chips += share + if k == 0 { rem } else { 0 };
                }
            }
        }

        self.winners = overall_winners;
        self.winning_hand = best_label;
        self.phase = "showdown".to_string();
        self.turn_deadline_ms = None;
    }

    pub fn turn_user_id(&self) -> Option<Uuid> {
        if matches!(self.phase.as_str(), "waiting" | "showdown" | "closed") {
            None
        } else {
            self.players.get(self.turn_index).map(|p| p.user_id)
        }
    }

    /// Enforces turn timeout: checks if no bet is owed, otherwise folds.
    pub fn expire_turn(&mut self, now_ms: i64) -> bool {
        if matches!(self.phase.as_str(), "waiting" | "showdown" | "closed") {
            return false;
        }
        let Some(deadline) = self.turn_deadline_ms else {
            return false;
        };
        if now_ms < deadline {
            return false;
        }
        let Some(uid) = self.turn_user_id() else {
            return false;
        };
        let action = if self.players[self.turn_index].bet_this_round >= self.current_bet {
            "check"
        } else {
            "fold"
        };
        self.apply_action(uid, action, None).is_ok()
    }

    pub fn public_players(&self) -> Vec<PokerPublicPlayer> {
        let reveal = self.phase == "showdown" && self.winning_hand.as_deref() != Some("Opponents folded");
        self.players
            .iter()
            .map(|p| PokerPublicPlayer {
                user_id: p.user_id,
                username: p.username.clone(),
                chips: p.chips,
                bet: p.bet_this_round,
                folded: p.folded,
                all_in: p.all_in,
                hole_cards: if reveal && !p.folded {
                    Some(p.hole.clone())
                } else {
                    None
                },
            })
            .collect()
    }
}

fn fresh_shuffled_deck() -> Vec<String> {
    let ranks = ['2', '3', '4', '5', '6', '7', '8', '9', 'T', 'J', 'Q', 'K', 'A'];
    let suits = ['s', 'h', 'd', 'c'];
    let mut deck = Vec::with_capacity(52);
    for &r in &ranks {
        for &s in &suits {
            deck.push(format!("{r}{s}"));
        }
    }
    deck.shuffle(&mut rand::thread_rng());
    deck
}

fn parse_card(c: &str) -> (u8, u8) {
    let b = c.as_bytes();
    let rank = match b[0] {
        b'2'..=b'9' => b[0] - b'0',
        b'T' => 10,
        b'J' => 11,
        b'Q' => 12,
        b'K' => 13,
        b'A' => 14,
        _ => 2,
    };
    let suit = b[1];
    (rank, suit)
}

fn evaluate_best_hand(cards: &[String]) -> ((u8, Vec<u8>), String) {
    let parsed: Vec<(u8, u8)> = cards.iter().map(|c| parse_card(c)).collect();
    let n = parsed.len();
    let mut best: Option<((u8, Vec<u8>), &'static str)> = None;

    for a in 0..n {
        for b in (a + 1)..n {
            for c in (b + 1)..n {
                for d in (c + 1)..n {
                    for e in (d + 1)..n {
                        let five = [parsed[a], parsed[b], parsed[c], parsed[d], parsed[e]];
                        let res = score_five(&five);
                        if best.as_ref().map(|cur| res.0 > cur.0).unwrap_or(true) {
                            best = Some(res);
                        }
                    }
                }
            }
        }
    }

    let (score, label) = best.unwrap_or(((0, vec![]), "High Card"));
    (score, label.to_string())
}

fn score_five(five: &[(u8, u8); 5]) -> ((u8, Vec<u8>), &'static str) {
    let mut ranks: Vec<u8> = five.iter().map(|x| x.0).collect();
    ranks.sort_unstable_by(|a, b| b.cmp(a));
    let is_flush = five.iter().all(|x| x.1 == five[0].1);

    let mut unique = ranks.clone();
    unique.dedup();
    let straight_high = if unique.len() == 5 {
        if unique[0] - unique[4] == 4 {
            Some(unique[0])
        } else if unique == [14, 5, 4, 3, 2] {
            Some(5)
        } else {
            None
        }
    } else {
        None
    };

    if is_flush && straight_high.is_some() {
        let hi = straight_high.unwrap();
        let label = if hi == 14 { "Royal Flush" } else { "Straight Flush" };
        return ((8, vec![hi]), label);
    }

    let mut counts = [0u8; 15];
    for &r in &ranks {
        counts[r as usize] += 1;
    }
    let mut groups: Vec<(u8, u8)> = (2..=14)
        .filter(|&r| counts[r] > 0)
        .map(|r| (counts[r], r as u8))
        .collect();
    groups.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let pattern: Vec<u8> = groups.iter().map(|g| g.0).collect();
    let tie: Vec<u8> = groups.iter().map(|g| g.1).collect();

    match pattern.as_slice() {
        [4, 1] => ((7, tie), "Four of a Kind"),
        [3, 2] => ((6, tie), "Full House"),
        _ if is_flush => ((5, ranks), "Flush"),
        _ if straight_high.is_some() => ((4, vec![straight_high.unwrap()]), "Straight"),
        [3, 1, 1] => ((3, tie), "Three of a Kind"),
        [2, 2, 1] => ((2, tie), "Two Pair"),
        [2, 1, 1, 1] => ((1, tie), "One Pair"),
        _ => ((0, ranks), "High Card"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_pot_short_stack_wins_main_big_stacks_contest_side() {
        let gid = Uuid::new_v4();
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();
        let u3 = Uuid::new_v4();

        let mut table = PokerTable::new(gid, u1, "short".into(), 0);
        table.players = vec![
            PokerPlayer {
                user_id: u1,
                username: "short".into(),
                chips: 0,
                bet_this_round: 0,
                total_bet: 100,
                folded: false,
                all_in: true,
                acted_this_round: true,
                hole: vec!["As".into(), "Ks".into()],
            },
            PokerPlayer {
                user_id: u2,
                username: "mid".into(),
                chips: 0,
                bet_this_round: 0,
                total_bet: 300,
                folded: false,
                all_in: true,
                acted_this_round: true,
                hole: vec!["Ac".into(), "2d".into()],
            },
            PokerPlayer {
                user_id: u3,
                username: "high".into(),
                chips: 0,
                bet_this_round: 0,
                total_bet: 300,
                folded: false,
                all_in: true,
                acted_this_round: true,
                hole: vec!["Qd".into(), "Kd".into()],
            },
        ];
        table.pot = 700;
        table.community = vec![
            "Qs".into(),
            "Js".into(),
            "Ts".into(),
            "9c".into(),
            "5h".into(),
        ];
        table.resolve_showdown();

        assert_eq!(table.players[0].chips, 300);
        assert_eq!(table.players[1].chips, 0);
        assert_eq!(table.players[2].chips, 400);
        assert!(table.winners.contains(&u1));
        assert!(table.winners.contains(&u3));
    }

    #[test]
    fn split_pot_ties_evenly() {
        let gid = Uuid::new_v4();
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();

        let mut table = PokerTable::new(gid, u1, "p1".into(), 0);
        table.players = vec![
            PokerPlayer {
                user_id: u1,
                username: "p1".into(),
                chips: 0,
                bet_this_round: 0,
                total_bet: 250,
                folded: false,
                all_in: true,
                acted_this_round: true,
                hole: vec!["Ah".into(), "2c".into()],
            },
            PokerPlayer {
                user_id: u2,
                username: "p2".into(),
                chips: 0,
                bet_this_round: 0,
                total_bet: 250,
                folded: false,
                all_in: true,
                acted_this_round: true,
                hole: vec!["Ad".into(), "3c".into()],
            },
        ];
        table.pot = 500;
        table.community = vec![
            "Ks".into(),
            "Qs".into(),
            "Jd".into(),
            "9h".into(),
            "7c".into(),
        ];
        table.resolve_showdown();

        assert_eq!(table.players[0].chips, 250);
        assert_eq!(table.players[1].chips, 250);
        assert_eq!(table.winners.len(), 2);
    }
}
