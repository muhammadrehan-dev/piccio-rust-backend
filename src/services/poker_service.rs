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

    fn resolve_showdown(&mut self) {
        let mut best_score: Option<(u8, Vec<u8>)> = None;
        let mut winner_indices = Vec::new();
        let mut best_label = String::new();

        for (i, p) in self.players.iter().enumerate() {
            if p.folded {
                continue;
            }
            let mut seven = p.hole.clone();
            seven.extend(self.community.iter().cloned());
            let (score, label) = evaluate_best_hand(&seven);
            match &best_score {
                None => {
                    best_score = Some(score);
                    best_label = label;
                    winner_indices = vec![i];
                }
                Some(cur) if score > *cur => {
                    best_score = Some(score);
                    best_label = label;
                    winner_indices = vec![i];
                }
                Some(cur) if score == *cur => {
                    winner_indices.push(i);
                }
                _ => {}
            }
        }

        if !winner_indices.is_empty() {
            let share = self.pot / (winner_indices.len() as i64);
            let rem = self.pot % (winner_indices.len() as i64);
            for (k, &idx) in winner_indices.iter().enumerate() {
                self.players[idx].chips += share + if k == 0 { rem } else { 0 };
            }
            self.winners = winner_indices
                .iter()
                .map(|&i| self.players[i].user_id)
                .collect();
            self.winning_hand = Some(best_label);
        }
        self.phase = "showdown".to_string();
    }

    pub fn turn_user_id(&self) -> Option<Uuid> {
        if matches!(self.phase.as_str(), "waiting" | "showdown") {
            None
        } else {
            self.players.get(self.turn_index).map(|p| p.user_id)
        }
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
