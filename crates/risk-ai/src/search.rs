use risk_core::Game;
use risk_map::AdjacencyTable;

use crate::board::FastBoard;
use crate::eval::evaluate_board;

/// Chess-style move classification emitted by Riskgine (Beta / Experimental).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MoveGrade {
    Brilliant,
    Best,
    Good,
    Inaccuracy,
    Blunder,
}

impl MoveGrade {
    pub fn label(self) -> &'static str {
        match self {
            Self::Brilliant => "Brilliant!!",
            Self::Best => "Best",
            Self::Good => "Good",
            Self::Inaccuracy => "Inaccuracy",
            Self::Blunder => "Blunder",
        }
    }

    pub fn commentary(self, display_name: &str) -> String {
        match self {
            Self::Brilliant => format!("Brilliant move from {display_name}!"),
            Self::Best => format!("Best-style claim from {display_name}."),
            Self::Good => format!("Solid move from {display_name}."),
            Self::Inaccuracy => format!("Inaccuracy from {display_name}."),
            Self::Blunder => format!("Oh, that's a blunder from {display_name}!"),
        }
    }
}

/// Evaluation of a single transition (`before` -> `after`) for `actor_nation_id`.
#[derive(Clone, Debug)]
pub struct MoveAnalysis {
    pub grade: MoveGrade,
    /// Eval change from the actor's perspective (positive = gained ground/advantage).
    pub eval_delta: f32,
    pub before_win_prob: f32,
    pub after_win_prob: f32,
    pub suggested_targets: Vec<String>,
    pub commentary: String,
}

/// Scores candidate frontier tiles and returns the top-`k` recommended territory IDs
/// using a fast greedy EV beam (exact dice probability LUT, zero RNG).
pub fn recommend_move(
    game: &Game,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    limit: usize,
) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let board = FastBoard::from_game(game, adjacency);
    let Some(ni) = board.nation_index(nation_id) else {
        return Vec::new();
    };
    let mut scored: Vec<(f64, usize)> = Vec::new();
    let mut seen = vec![false; board.ids.len()];
    for ti in 0..board.ids.len() {
        if board.owner[ti] != Some(ni) {
            continue;
        }
        for &nb in &board.adj[ti] {
            if seen[nb] || board.owner[nb] == Some(ni) {
                continue;
            }
            seen[nb] = true;
            let p_win = board.attack_win_prob(ni, nb);
            let mut value = match board.owner[nb] {
                None => 1.35, // Free expansion is almost always high EV.
                Some(_) => {
                    let mut v = 1.65;
                    if board.is_capital[nb] {
                        v += 2.5;
                    }
                    v
                }
            };
            // Bonus for connecting to more friendly tiles (interior consolidation).
            let friendly_adj = board.adj[nb]
                .iter()
                .filter(|&&k| board.owner[k] == Some(ni))
                .count();
            value += friendly_adj as f64 * 0.25;
            if board.campaign_enabled {
                let tid = &board.ids[nb];
                if game.campaign.settlements.contains_key(tid) {
                    value += 0.9;
                }
                if game.campaign.buildings.contains_key(tid) {
                    value += 0.8;
                }
            }
            scored.push((value * p_win, nb));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, idx)| board.ids[idx].clone())
        .collect()
}

/// Evaluates a completed move (`before` -> `after`) for `actor_nation_id`.
/// Formats the playful commentary using `display_label` (e.g. `Nickname (@username)`).
pub fn analyze_transition(
    before: &Game,
    after: &Game,
    adjacency: &AdjacencyTable,
    actor_nation_id: &str,
    display_label: &str,
) -> MoveAnalysis {
    let before_board = FastBoard::from_game(before, adjacency);
    let after_board = FastBoard::from_game(after, adjacency);
    let before_eval = evaluate_board(&before_board, before, adjacency);
    let after_eval = evaluate_board(&after_board, after, adjacency);

    let b_score = before_eval.score_for(&before_board, actor_nation_id);
    let a_score = after_eval.score_for(&after_board, actor_nation_id);
    let b_prob = before_eval.win_prob_for(&before_board, actor_nation_id);
    let a_prob = after_eval.win_prob_for(&after_board, actor_nation_id);
    let eval_delta = a_score - b_score;

    let allowed = before
        .allowed_claim_amount(actor_nation_id, adjacency)
        .min(6) as usize;
    let suggested_targets = recommend_move(before, adjacency, actor_nation_id, allowed);

    let grade = if eval_delta >= 4.5 {
        MoveGrade::Brilliant
    } else if eval_delta >= 2.2 {
        MoveGrade::Best
    } else if eval_delta >= 0.4 {
        MoveGrade::Good
    } else if eval_delta >= -1.5 {
        MoveGrade::Inaccuracy
    } else {
        MoveGrade::Blunder
    };

    MoveAnalysis {
        grade,
        eval_delta,
        before_win_prob: b_prob,
        after_win_prob: a_prob,
        suggested_targets,
        commentary: grade.commentary(display_label),
    }
}

/// Formats a compact chess-style eval bar string (`+3.4 | 78%`).
pub fn format_eval_badge(analysis: &MoveAnalysis) -> String {
    let pct = (analysis.after_win_prob * 100.0).round() as i32;
    format!(
        "**{}** ({:+.1} · {}% win chance)",
        analysis.grade.label(),
        analysis.eval_delta,
        pct.clamp(0, 100)
    )
}
