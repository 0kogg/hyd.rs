use std::collections::BTreeSet;

use risk_core::{Game, GameMode, TerritoryType};
use risk_map::AdjacencyTable;

use crate::board::FastBoard;
use crate::eval::evaluate_board;

/// Chess-style move classification emitted by Riskgine v1.2 (Beta / Experimental).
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

    pub fn commentary(self, display_name: &str, seed: u64) -> String {
        let pool: &[&str] = match self {
            Self::Brilliant => &[
                "Brilliant move from {name}!",
                "{name} just cooked something nasty.",
                "Absolute masterclass from {name}!",
                "Wait, did {name} just spot that line?!",
                "Textbook dominance from {name}.",
            ],
            Self::Best => &[
                "Best move from {name}.",
                "Clean and sharp from {name}.",
                "{name} found the top line.",
                "Strong turn from {name}.",
                "Right on the money from {name}.",
            ],
            Self::Good => &[
                "Solid move from {name}.",
                "Reasonable turn from {name}.",
                "Keeps the momentum going for {name}.",
                "Nothing fancy, just solid play from {name}.",
                "Decent pickup by {name}.",
            ],
            Self::Inaccuracy => &[
                "Inaccuracy from {name}.",
                "Slightly questionable turn from {name}.",
                "{name} left some value on the table.",
                "Not quite optimal from {name}.",
                "A bit loose from {name}.",
            ],
            Self::Blunder => &[
                "Oh, that's a blunder from {name}!",
                "{name} might regret that one...",
                "Big miss from {name}!",
                "Ouch, rough turn from {name}.",
                "Riskgine just winced at {name}'s move.",
            ],
        };
        let template = pool[(seed as usize) % pool.len()];
        template.replace("{name}", display_name)
    }
}

/// Evaluation of a single transition (`before` -> `after`) for `actor_nation_id`.
#[derive(Clone, Debug)]
pub struct MoveAnalysis {
    pub grade: MoveGrade,
    /// Actual eval change from the actor's perspective (positive = gained ground/advantage).
    pub eval_delta: f32,
    /// Expected eval loss relative to Riskgine's best candidate line (0.0 = optimal or better).
    pub ev_loss: f32,
    pub before_win_prob: f32,
    pub after_win_prob: f32,
    pub suggested_targets: Vec<String>,
    /// Short factual reason tags explaining why the move earned its grade.
    pub tags: Vec<&'static str>,
    pub commentary: String,
}

/// Scores candidate frontier tiles and returns the top-`k` recommended territory IDs
/// using a fast greedy EV beam with Campaign-aware exact dice probabilities (zero RNG).
/// In `Blitzkrieg`, expands the frontier step-by-step to capture profitable snake chains.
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
    let unsupplied = board.unsupplied_tiles(game, adjacency);

    if board.mode == GameMode::Blitzkrieg {
        // Greedy snake rollout respecting Blitzkrieg progressive adjacency.
        let mut owned: BTreeSet<usize> = board
            .owner
            .iter()
            .enumerate()
            .filter_map(|(ti, &o)| (o == Some(ni)).then_some(ti))
            .collect();
        let mut picked = Vec::new();
        while picked.len() < limit {
            let mut best: Option<(f64, usize)> = None;
            for &ti in &owned {
                for &nb in &board.adj[ti] {
                    if owned.contains(&nb) {
                        continue;
                    }
                    let val = tile_ev(game, &board, ni, nb, &unsupplied);
                    if best.is_none_or(|(bv, _)| val > bv) {
                        best = Some((val, nb));
                    }
                }
            }
            let Some((_, next)) = best else {
                break;
            };
            owned.insert(next);
            picked.push(board.ids[next].clone());
        }
        return picked;
    }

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
            let ev = tile_ev(game, &board, ni, nb, &unsupplied);
            scored.push((ev, nb));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, idx)| board.ids[idx].clone())
        .collect()
}

fn tile_ev(
    game: &Game,
    board: &FastBoard,
    ni: usize,
    nb: usize,
    unsupplied: &BTreeSet<String>,
) -> f64 {
    let p_win = board.attack_win_prob_with_game(game, ni, nb, unsupplied);
    let mut value = match board.owner[nb] {
        None => 1.35,
        Some(_) => {
            let mut v = 1.65;
            if board.is_capital[nb] {
                v += if board.mode == GameMode::Regicide {
                    12.0
                } else {
                    2.6
                };
            }
            v
        }
    };
    let friendly_adj = board.adj[nb]
        .iter()
        .filter(|&&k| board.owner[k] == Some(ni))
        .count();
    value += friendly_adj as f64 * 0.25;
    if !unsupplied.is_empty() && unsupplied.contains(&board.ids[nb]) {
        value += 0.4; // Weak unsupplied enemy tiles are prime targets.
    }
    if board.owner[nb].is_some() {
        let cut = board.supply_cut_count(nb);
        if cut > 0 {
            let weight = if board.mode == GameMode::Blitzkrieg {
                0.85
            } else if board.campaign_enabled {
                0.45
            } else {
                0.25
            };
            value += (cut as f64 * weight).min(4.0);
        }
    }
    value * p_win
}

/// Evaluates a completed move (`before` -> `after`) for `actor_nation_id` using
/// **opportunity-cost grading** (actual result vs Riskgine's best candidate line)
/// plus 1-step enemy counter-threat scoring.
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

    // Build expected-value reference board from Riskgine's best candidate move so grading
    // catches missed opportunities even when `eval_delta > 0`.
    let best_expected_delta = expected_delta_for_targets(
        before,
        &before_board,
        adjacency,
        actor_nation_id,
        &suggested_targets,
    );
    let ev_loss = (best_expected_delta - eval_delta).max(0.0);

    let grade = if eval_delta > best_expected_delta + 1.2 && eval_delta >= 2.0 {
        MoveGrade::Brilliant
    } else if ev_loss <= 0.6 && eval_delta >= -0.2 {
        MoveGrade::Best
    } else if ev_loss <= 1.8 && eval_delta >= -0.5 {
        MoveGrade::Good
    } else if ev_loss <= 3.6 && eval_delta >= -1.8 {
        MoveGrade::Inaccuracy
    } else {
        MoveGrade::Blunder
    };

    let seed = before_board.hash ^ after_board.hash.rotate_left(17);
    let mut commentary = grade.commentary(display_label, seed);
    if matches!(grade, MoveGrade::Inaccuracy | MoveGrade::Blunder) && !suggested_targets.is_empty()
    {
        commentary.push_str(&format!(" Best line: `{}`.", suggested_targets.join(", ")));
    }

    let mut tags = Vec::new();
    if let (Some(b_ni), Some(a_ni)) = (
        before_board.nation_index(actor_nation_id),
        after_board.nation_index(actor_nation_id),
    ) {
        let threshold = before_board.constants.claim_increase_threshold.max(1);
        let b_cnt = before_board.territory_count(b_ni);
        let a_cnt = after_board.territory_count(a_ni);
        if a_cnt / threshold as usize > b_cnt / threshold as usize {
            tags.push("Crossed +1 claim");
        }
        let b_cap_threats = before_board.capital_enemy_neighbors(b_ni);
        let a_cap_threats = after_board.capital_enemy_neighbors(a_ni);
        if a_cap_threats > b_cap_threats {
            tags.push("Exposed capital");
        } else if a_cap_threats < b_cap_threats {
            tags.push("Secured capital");
        }
        if before_board.campaign_enabled {
            let b_unsup = before_board.unsupplied_tiles(before, adjacency);
            let a_unsup = after_board.unsupplied_tiles(after, adjacency);
            let b_own_unsup = b_unsup
                .iter()
                .filter(|tid| {
                    before_board
                        .id_to_idx
                        .get(*tid)
                        .and_then(|&ti| before_board.owner[ti])
                        == Some(b_ni)
                })
                .count();
            let a_own_unsup = a_unsup
                .iter()
                .filter(|tid| {
                    after_board
                        .id_to_idx
                        .get(*tid)
                        .and_then(|&ti| after_board.owner[ti])
                        == Some(a_ni)
                })
                .count();
            let b_enemy_unsup = b_unsup.len().saturating_sub(b_own_unsup);
            let a_enemy_unsup = a_unsup.len().saturating_sub(a_own_unsup);
            if a_enemy_unsup > b_enemy_unsup {
                tags.push("Cut supply line");
            }
            if a_own_unsup > b_own_unsup {
                tags.push("Self-cutoff");
            }
            let gained_settlement = after.claims.iter().any(|c| {
                c.identifier.id == actor_nation_id
                    && before
                        .claim_by_territory(&c.territory.identity.raw_value)
                        .map(|x| x.identifier.id.as_str())
                        != Some(actor_nation_id)
                    && after
                        .campaign
                        .settlements
                        .contains_key(&c.territory.identity.raw_value)
            });
            if gained_settlement {
                tags.push("Took settlement");
            }
            let gained_building = after.claims.iter().any(|c| {
                c.identifier.id == actor_nation_id
                    && before
                        .claim_by_territory(&c.territory.identity.raw_value)
                        .map(|x| x.identifier.id.as_str())
                        != Some(actor_nation_id)
                    && after
                        .campaign
                        .buildings
                        .contains_key(&c.territory.identity.raw_value)
            });
            if gained_building {
                tags.push("Took building");
            }
        }
        if matches!(grade, MoveGrade::Inaccuracy | MoveGrade::Blunder) {
            let b_unsup = before_board.unsupplied_tiles(before, adjacency);
            let missed_easy = suggested_targets.iter().any(|tid| {
                before_board.id_to_idx.get(tid).is_some_and(|&ti| {
                    before_board.attack_win_prob_with_game(before, b_ni, ti, &b_unsup) >= 0.80
                        && after_board.owner[ti] != Some(a_ni)
                })
            });
            if missed_easy {
                tags.push("Missed high-odds capture");
            }
        }
    }

    MoveAnalysis {
        grade,
        eval_delta,
        ev_loss,
        before_win_prob: b_prob,
        after_win_prob: a_prob,
        suggested_targets,
        tags,
        commentary,
    }
}

fn expected_delta_for_targets(
    before: &Game,
    before_board: &FastBoard,
    adjacency: &AdjacencyTable,
    nation_id: &str,
    targets: &[String],
) -> f32 {
    if targets.is_empty() {
        return 0.0;
    }
    let Some(ni) = before_board.nation_index(nation_id) else {
        return 0.0;
    };
    let unsupplied = before_board.unsupplied_tiles(before, adjacency);
    let mut sim_game = before.clone();
    let mut total_prob_weight = 0.0f64;

    for tid in targets {
        let Some(&ti) = before_board.id_to_idx.get(tid) else {
            continue;
        };
        let p = before_board.attack_win_prob_with_game(before, ni, ti, &unsupplied);
        total_prob_weight += p;
        // Apply high-probability captures (>= 0.50) to estimate the realistic best-line board.
        if p >= 0.50 {
            sim_game
                .claims
                .retain(|c| c.territory.identity.raw_value != *tid);
            sim_game.claims.push(risk_core::LegacyClaim {
                identifier: risk_core::StringId::new(nation_id),
                territory: risk_core::LegacyClaimedTerritory {
                    identity: risk_core::LegacyTerritoryIdentity {
                        raw_value: tid.clone(),
                    },
                    territory_type: TerritoryType::Plain,
                },
            });
        }
    }

    let sim_board = FastBoard::from_game(&sim_game, adjacency);
    let before_eval = evaluate_board(before_board, before, adjacency);
    let sim_eval = evaluate_board(&sim_board, &sim_game, adjacency);
    let raw_best =
        sim_eval.score_for(&sim_board, nation_id) - before_eval.score_for(before_board, nation_id);

    // Slight blend with probability-weighted count so risky <50% snipes still credit EV.
    raw_best.max(total_prob_weight as f32 * 0.9)
}

/// Formats a compact chess-style eval bar string (`**Best** (+3.4 · 78% win chance)`).
pub fn format_eval_badge(analysis: &MoveAnalysis) -> String {
    let pct = (analysis.after_win_prob * 100.0).round() as i32;
    format!(
        "**{}** ({:+.1} · {}% win chance)",
        analysis.grade.label(),
        analysis.eval_delta,
        pct.clamp(0, 100)
    )
}

/// Renders a compact unicode win-probability bar (e.g. `🟩🟩🟩🟩⬜⬜⬜⬜⬜⬜`).
pub fn format_win_bar(win_prob: f32, width: usize) -> String {
    let w = width.max(1);
    let filled = ((win_prob.clamp(0.0, 1.0) * w as f32).round() as usize).min(w);
    let mut out = String::with_capacity(w * 4);
    for i in 0..w {
        out.push(if i < filled { '🟩' } else { '⬜' });
    }
    out
}
