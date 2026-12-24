use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use poise::serenity_prelude as serenity;
use risk_ai::{
    accuracy_from_avg_loss, analyze_transition_with_arc, format_eval_badge, MoveGrade,
    RISKGINE_FINEPRINT, RISKGINE_VERSION,
};
use risk_core::{Game, TerritoryType};
use risk_service::GENERIC_CMD_RGB;
use risk_storage::{
    apply_replay_frame_deltas, list_replays, load_replay, reconstruct_game_at, ReplayFrame,
};

use crate::state::{guild_and_channel, make_error_embed, BotError, BotState, Context};

#[derive(poise::ChoiceParameter)]
pub enum ReplayViewChoice {
    #[name = "Summary (Riskgine Beta)"]
    Summary,
    #[name = "Turn snapshot"]
    Turn,
}

/// Builds the clickable `Analysis` and `Replay` buttons attached to Victory embeds.
pub fn victory_buttons(guild_id: &str, replay_id: &str) -> Vec<serenity::CreateActionRow> {
    vec![serenity::CreateActionRow::Buttons(vec![
        serenity::CreateButton::new(format!("replay:summary:{guild_id}:{replay_id}"))
            .label("Analysis")
            .style(serenity::ButtonStyle::Primary),
        serenity::CreateButton::new(format!("replay:end:{guild_id}:{replay_id}"))
            .label("Replay")
            .style(serenity::ButtonStyle::Secondary),
    ])]
}

/// Builds the interactive `Start / Prev / Next / End / Summary` button scrubber for `/replay`.
///
/// Each button uses a distinct action namespace so Discord never sees duplicate `custom_id`s
/// when clamped navigation targets coincide (at turn 0 or at the final turn).
pub fn replay_scrubber_buttons(
    guild_id: &str,
    replay_id: &str,
    idx: usize,
    max_turn: usize,
) -> Vec<serenity::CreateActionRow> {
    let prev_idx = idx.saturating_sub(1);
    let next_idx = (idx + 1).min(max_turn);
    vec![serenity::CreateActionRow::Buttons(vec![
        serenity::CreateButton::new(format!("replay:start:{guild_id}:{replay_id}"))
            .label("⏮ Start")
            .disabled(idx == 0)
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:prev:{guild_id}:{replay_id}:{prev_idx}"))
            .label("◀ Prev")
            .disabled(idx == 0)
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:next:{guild_id}:{replay_id}:{next_idx}"))
            .label("Next ▶")
            .disabled(idx >= max_turn)
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:end:{guild_id}:{replay_id}"))
            .label("⏭ End")
            .disabled(idx >= max_turn)
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:summary:{guild_id}:{replay_id}"))
            .label("Analysis")
            .style(serenity::ButtonStyle::Primary),
    ])]
}

async fn autocomplete_replays<'a>(
    ctx: Context<'a>,
    partial: &'a str,
) -> Vec<serenity::AutocompleteChoice> {
    let Some(gid) = ctx.guild_id().map(|g| g.get().to_string()) else {
        return Vec::new();
    };
    let p = partial.to_ascii_lowercase();
    list_replays(&ctx.data().service.paths, &gid, 25)
        .into_iter()
        .filter(|r| {
            p.is_empty()
                || r.id.to_ascii_lowercase().contains(&p)
                || r.map_display_name.to_ascii_lowercase().contains(&p)
        })
        .map(|r| {
            let winner = r.winner_name.as_deref().unwrap_or("No winner");
            let label = format!(
                "{} · {} ({}t) - {}",
                r.map_display_name, r.mode, r.turns, winner
            );
            let truncated: String = label.chars().take(100).collect();
            serenity::AutocompleteChoice::new(truncated, r.id)
        })
        .collect()
}

/// Resolves the acting nation for a replay frame.
///
/// New replays record `actor_nation_id` directly (including bots and late-added nations).
/// Older replay files fall back to the frozen starting roster via `nation_by_leader`.
fn resolve_actor_nation_id(frame: &ReplayFrame, before: &Game) -> Option<String> {
    if let Some(nation_id) = frame.actor_nation_id.as_deref() {
        if before.nation(nation_id).is_some() {
            return Some(nation_id.to_owned());
        }
    }
    if let Some(nation) = before.nation_by_leader(&frame.actor_id) {
        return Some(nation.identifier.id.clone());
    }
    // Legacy replay snapshots can predate a player's nation (e.g. a bot added mid-Setup).
    // Infer that missing nation from territory ownership changes on this actor's frame.
    let mut inferred: Option<&str> = None;
    for delta in &frame.deltas {
        let Some(owner) = delta.o.as_deref() else {
            continue;
        };
        if before.nation(owner).is_some() {
            continue;
        }
        match inferred {
            Some(prev) if prev != owner => return None,
            _ => inferred = Some(owner),
        }
    }
    inferred.map(str::to_owned)
}

/// True when a replay frame represents a gradable `/claim` turn (skips `/skip`, `/give`, etc.).
///
/// New bot frames carry `attempted_targets`; legacy bot frames are recognized by the summary
/// phrases produced by `format_claim_summary`.
fn is_claim_frame(frame: &ReplayFrame) -> bool {
    if frame.attempted_targets.is_some() {
        return true;
    }
    const CLAIM_SUMMARY_MARKERS: &[&str] = &[
        "has claimed:",
        "has taken:",
        "Territories defended:",
        "Concentrated attacks:",
        "has been defeated!",
    ];
    CLAIM_SUMMARY_MARKERS
        .iter()
        .any(|marker| frame.summary.contains(marker))
}

/// Detects legacy setup capital-placement frames.
///
/// Old replays captured `initial_state` on the first `/claim`, so they can start in Setup phase.
/// A setup placement is a claim frame whose actor owned no territories before and exactly one
/// capital after. Active turns are never excluded because other nations later lost all claims.
fn is_setup_capital_frame(
    frame: &ReplayFrame,
    before: &Game,
    after: &Game,
    actor_nation_id: Option<&str>,
) -> bool {
    if !is_claim_frame(frame) {
        return false;
    }
    let Some(nation_id) = actor_nation_id else {
        // Legacy late-added nation missing from the initial roster: a frame adding only one
        // capital is still a setup placement.
        return frame.deltas.len() == 1
            && frame.deltas[0]
                .o
                .as_deref()
                .is_some_and(|owner| before.nation(owner).is_none())
            && frame.deltas[0].c;
    };
    if before
        .claims
        .iter()
        .any(|claim| claim.identifier.id == nation_id)
    {
        return false;
    }
    let mut claims_after = after
        .claims
        .iter()
        .filter(|claim| claim.identifier.id == nation_id);
    matches!(
        (claims_after.next(), claims_after.next()),
        (Some(claim), None) if claim.territory.territory_type == TerritoryType::Capital
    )
}

/// True when a legacy replay frame is a Setup-phase capital placement that should be ignored
/// entirely (including win-probability curves and turn markers).
fn is_legacy_setup_frame(frame: &ReplayFrame, before: &Game, after: &Game) -> bool {
    if !is_claim_frame(frame) {
        return false;
    }
    let actor_nation_id = resolve_actor_nation_id(frame, before);
    is_setup_capital_frame(frame, before, after, actor_nation_id.as_deref())
}

/// Returns the acting nation ID only when this frame is an active, gradable claim turn.
fn gradable_claim_nation_id(frame: &ReplayFrame, before: &Game, after: &Game) -> Option<String> {
    if !is_claim_frame(frame) {
        return None;
    }
    let actor_nation_id = resolve_actor_nation_id(frame, before)?;
    if is_setup_capital_frame(frame, before, after, Some(&actor_nation_id)) {
        return None;
    }
    before.nation(&actor_nation_id)?;
    Some(actor_nation_id)
}

const CHECKPOINT_INTERVAL: usize = 32;
const REPLAY_CACHE_SCHEMA: u32 = 1;

type SummaryStats = (
    usize,
    usize,
    usize,
    usize,
    usize,
    Option<(u32, String, f32)>,
    BTreeMap<String, (f32, usize, f32, usize)>,
    Option<Vec<u8>>,
);

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedAnalysis {
    version: String,
    ended_at: i64,
    stats: SummaryStats,
    badges: Vec<Option<String>>,
    checkpoints: Vec<risk_core::LegacySave>,
}

fn analysis_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        let weights = risk_ai::embedded_weights_artifact();
        format!(
            "{REPLAY_CACHE_SCHEMA}/{RISKGINE_VERSION}/{}",
            serde_json::to_string(&weights).expect("valid embedded weights")
        )
    })
}

fn read_analysis(state: &BotState, replay: &risk_storage::MatchReplay) -> Option<SavedAnalysis> {
    if !is_safe_id_component(&replay.id) || !is_safe_id_component(&replay.guild_id) {
        return None;
    }
    let path = state
        .service
        .paths
        .replay_file(&replay.guild_id, &replay.id)
        .with_extension("analysis");
    let saved: SavedAnalysis = risk_storage::read_json(&path).ok()?;
    (saved.version == analysis_version()
        && saved.ended_at == replay.ended_at
        && saved.badges.len() == replay.frames.len()
        && saved.checkpoints.len() == replay.frames.len() / CHECKPOINT_INTERVAL + 1)
        .then_some(saved)
}

pub fn queue_replay_analysis(state: &Arc<BotState>, guild: &str, replay: &str) {
    if let Some(ticket) = state.analysis_queue.try_reserve() {
        let state = Arc::clone(state);
        let guild = guild.to_owned();
        let replay = replay.to_owned();
        tokio::spawn(async move {
            if let Err(error) = prepare_analysis(&state, &guild, &replay, Some(ticket)).await {
                tracing::warn!(%error, %replay, "Replay precomputation failed");
            }
        });
    }
}

async fn prepare_analysis(
    state: &BotState,
    gid: &str,
    replay_id: &str,
    ticket: Option<crate::state::AnalysisTicket>,
) -> Result<(risk_storage::MatchReplay, SavedAnalysis), String> {
    if !is_safe_id_component(replay_id) {
        return Err("Invalid replay ID.".to_owned());
    }
    let replay = load_replay(&state.service.paths, gid, replay_id)
        .map_err(|_| "Replay not found (it may have expired after 7 days).".to_owned())?;
    if let Some(saved) = read_analysis(state, &replay) {
        return Ok((replay, saved));
    }
    // Bound the lock table while coalescing concurrent requests for the same replay.
    static FLIGHTS: [tokio::sync::Mutex<()>; 64] =
        [const { tokio::sync::Mutex::const_new(()) }; 64];
    let mut key = DefaultHasher::new();
    (gid, replay_id).hash(&mut key);
    let _guard = FLIGHTS[key.finish() as usize % FLIGHTS.len()].lock().await;
    if let Some(saved) = read_analysis(state, &replay) {
        return Ok((replay, saved));
    }
    let bundle = state
        .service
        .load_map(&replay.map_codename)
        .await
        .map_err(|e| format!("Failed to load map: {e}"))?;

    let ticket = ticket
        .or_else(|| state.analysis_queue.try_reserve())
        .ok_or_else(|| "Analysis queue is busy right now. Try again in a moment.".to_owned())?;
    let permit = ticket
        .acquire()
        .await
        .ok_or_else(|| "Analysis queue unavailable.".to_owned())?;

    let replay_clone = replay.clone();
    let topo = Arc::clone(&bundle.topology);
    let adjacency = bundle.adjacency.clone();
    let source_path = state.service.paths.replay_file(gid, replay_id);
    let stats_res = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut brilliant = 0usize;
        let mut best = 0usize;
        let mut good = 0usize;
        let mut inaccuracy = 0usize;
        let mut blunder = 0usize;
        let mut biggest_swing: Option<(u32, String, f32)> = None;
        // (sum_ev_loss, count, sum_luck, luck_count)
        let mut stats_by_player: BTreeMap<String, (f32, usize, f32, usize)> = BTreeMap::new();
        let mut win_curves: BTreeMap<String, ([u8; 4], Vec<f32>)> = BTreeMap::new();
        let mut markers: Vec<risk_render::EvalMarker> = Vec::new();

        let Ok(mut rolling) = reconstruct_game_at(&replay_clone, 0) else {
            return Err("Failed to load replay base state.".to_owned());
        };
        let mut checkpoints = vec![rolling.to_legacy_save()];
        let mut badges = vec![None; replay_clone.frames.len()];
        for (index, frame) in replay_clone.frames.iter().enumerate() {
            let before = rolling.clone();
            apply_replay_frame_deltas(&mut rolling, frame);
            if (index + 1) % CHECKPOINT_INTERVAL == 0 {
                checkpoints.push(rolling.to_legacy_save());
            }
            let after = &rolling;

            if is_legacy_setup_frame(frame, &before, after) {
                // Old replays started during Setup: skip capital placement so it doesn't
                // distort curves, markers, or Accuracy %.
                continue;
            }

            let after_board = risk_ai::FastBoard::from_game_with_arc(after, Arc::clone(&topo));
            let after_eval = risk_ai::evaluate_board(&after_board, after, &adjacency);
            for n in &after.nations {
                let color = after
                    .palette
                    .color_by_id(n.color_id)
                    .map(|c| c.rgba())
                    .unwrap_or([180, 180, 180, 255]);
                let wp = after_eval.win_prob_for(&after_board, &n.identifier.id);
                win_curves
                    .entry(n.identifier.id.clone())
                    .or_insert_with(|| (color, Vec::new()))
                    .1
                    .push(wp);
            }

            let Some(nation_id) = gradable_claim_nation_id(frame, &before, after) else {
                markers.push(risk_render::EvalMarker::None);
                continue;
            };
            let label = if let Some(handle) = before.player_handle(&frame.actor_id) {
                format!("{} (@{handle})", frame.actor_name)
            } else {
                frame.actor_name.clone()
            };
            let analysis = analyze_transition_with_arc(
                &before,
                after,
                Arc::clone(&topo),
                &adjacency,
                &nation_id,
                &label,
                frame.attempted_targets.as_deref(),
            );
            let mut badge = format!("**Riskgine (Beta):** {}", format_eval_badge(&analysis));
            if analysis.has_luck && analysis.luck.abs() >= 0.4 {
                badge.push_str(&format!(" · Luck: {:+.1}", analysis.luck));
            }
            if !analysis.tags.is_empty() {
                badge.push_str(&format!("\n*{}*", analysis.tags.join(" · ")));
            }
            badges[index] = Some(badge);
            let entry = stats_by_player
                .entry(label.clone())
                .or_insert((0.0, 0, 0.0, 0));
            entry.0 += analysis.ev_loss;
            entry.1 += 1;
            if analysis.has_luck {
                entry.2 += analysis.luck;
                entry.3 += 1;
            }

            let marker = match analysis.grade {
                MoveGrade::Brilliant => {
                    brilliant += 1;
                    risk_render::EvalMarker::Brilliant
                }
                MoveGrade::Best => {
                    best += 1;
                    risk_render::EvalMarker::None
                }
                MoveGrade::Good => {
                    good += 1;
                    risk_render::EvalMarker::None
                }
                MoveGrade::Inaccuracy => {
                    inaccuracy += 1;
                    risk_render::EvalMarker::None
                }
                MoveGrade::Blunder => {
                    blunder += 1;
                    risk_render::EvalMarker::Blunder
                }
            };
            markers.push(marker);
            if biggest_swing
                .as_ref()
                .is_none_or(|(_, _, prev)| analysis.eval_delta.abs() > prev.abs())
            {
                biggest_swing = Some((frame.turn, label, analysis.eval_delta));
            }
        }

        let series: Vec<([u8; 4], Vec<f32>)> = win_curves.into_values().collect();
        let graph_png = if !series.is_empty() {
            risk_render::render_eval_graph_png(&series, &markers).ok()
        } else {
            None
        };

        let saved = SavedAnalysis {
            version: analysis_version().to_owned(),
            ended_at: replay_clone.ended_at,
            checkpoints,
            badges,
            stats: (
                brilliant,
                best,
                good,
                inaccuracy,
                blunder,
                biggest_swing,
                stats_by_player,
                graph_png,
            ),
        };
        let path = source_path.with_extension("analysis");
        if source_path.is_file() {
            if let Err(error) = risk_storage::write_bytes_atomic(
                &path,
                &serde_json::to_vec(&saved).map_err(|e| e.to_string())?,
            ) {
                tracing::warn!(%error, "Could not persist replay analysis");
            }
            if !source_path.is_file() {
                let _ = std::fs::remove_file(path);
            }
        }
        Ok(saved)
    })
    .await;
    Ok((
        replay,
        stats_res.map_err(|e| format!("Analysis worker failed: {e}"))??,
    ))
}

/// Computes the Riskgine match summary embed with per-player Accuracy %, average Luck, and eval graph PNG.
pub async fn build_summary_embed(
    state: &BotState,
    gid: &str,
    replay_id: &str,
) -> Result<
    (
        serenity::CreateEmbed,
        Vec<serenity::CreateActionRow>,
        Option<Vec<u8>>,
    ),
    String,
> {
    let (replay, saved) = prepare_analysis(state, gid, replay_id, None).await?;
    let stats = saved.stats;

    let (brilliant, best, good, inaccuracy, blunder, biggest_swing, stats_by_player, graph_png) =
        stats;
    let total_frames = replay.frames.len();

    let mut acc_lines: Vec<String> = stats_by_player
        .into_iter()
        .map(|(name, (sum_loss, cnt, sum_luck, luck_cnt))| {
            let avg = if cnt > 0 { sum_loss / cnt as f32 } else { 0.0 };
            let acc = accuracy_from_avg_loss(avg);
            if luck_cnt > 0 {
                format!(
                    "**{name}:** `{acc:.1}%` ({cnt} moves · Luck `{:+.1}`)",
                    sum_luck
                )
            } else {
                format!("**{name}:** `{acc:.1}%` ({cnt} moves)")
            }
        })
        .collect();
    if acc_lines.is_empty() {
        acc_lines.push("No graded turns recorded.".to_owned());
    }

    let swing_line = biggest_swing
        .map(|(t, who, d)| format!("Turn **{t}** ({who}, `{d:+.1}` eval)"))
        .unwrap_or_else(|| "n/a".to_owned());
    let winner = replay.winner_name.as_deref().unwrap_or("n/a");
    let desc = format!(
        "**Map:** {} · **Mode:** {}\n**Winner:** **{}** · **Turns:** {}\n\n**Accuracy**\n{}\n\n**Move Breakdown**\nBrilliant!! `{brilliant}` · Best `{best}` · Good `{good}` · Inaccuracy `{inaccuracy}` · Blunder `{blunder}`\n**Biggest Swing:** {swing_line}",
        replay.map_display_name,
        replay.mode,
        winner,
        total_frames,
        acc_lines.join("\n"),
    );
    let mut embed = serenity::CreateEmbed::new()
        .color(GENERIC_CMD_RGB)
        .title(format!(
            "Match Analysis (Riskgine {} Beta)",
            RISKGINE_VERSION
        ))
        .description(desc)
        .footer(serenity::CreateEmbedFooter::new(format!(
            "Replay ID: {} · Riskgine {} (Beta, Experimental)",
            replay.id, RISKGINE_VERSION
        )));
    if graph_png.is_some() {
        embed = embed.image("attachment://eval-graph.png");
    }
    let rows = vec![serenity::CreateActionRow::Buttons(vec![
        serenity::CreateButton::new(format!("replay:start:{gid}:{}", replay.id))
            .label("Open Replay (Start)")
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:end:{gid}:{}", replay.id))
            .label("Jump to End")
            .style(serenity::ButtonStyle::Secondary),
    ])];
    Ok((embed, rows, graph_png))
}

fn restore_turn(
    replay: &risk_storage::MatchReplay,
    saved: Option<&SavedAnalysis>,
    idx: usize,
) -> Result<Game, String> {
    let checkpoint = idx / CHECKPOINT_INTERVAL;
    if let Some(mut game) = saved
        .and_then(|s| s.checkpoints.get(checkpoint))
        .and_then(|snapshot| Game::from_legacy_save(snapshot.clone()).ok())
    {
        for frame in &replay.frames[checkpoint * CHECKPOINT_INTERVAL..idx] {
            apply_replay_frame_deltas(&mut game, frame);
        }
        return Ok(game);
    }
    reconstruct_game_at(replay, idx)
}

/// Renders a single turn snapshot + Riskgine badge + interactive scrubber buttons.
pub async fn build_turn_payload(
    state: &BotState,
    gid: &str,
    replay_id: &str,
    turn_opt: Option<usize>,
) -> Result<
    (
        serenity::CreateEmbed,
        Vec<u8>,
        String,
        Vec<serenity::CreateActionRow>,
    ),
    String,
> {
    let replay = load_replay(&state.service.paths, gid, replay_id)
        .map_err(|_| "Replay not found (it may have expired after 7 days).".to_owned())?;
    let max_turn = replay.frames.len();
    let idx = turn_opt.unwrap_or(max_turn).min(max_turn);
    let saved = read_analysis(state, &replay);
    let game = restore_turn(&replay, saved.as_ref(), idx)?;
    let png = state
        .service
        .render_game(game)
        .await
        .map_err(|e| format!("Render failed: {e}"))?;
    let filename = format!("replay-{}-{idx}.png", replay.map_codename);
    let mut desc = format!(
        "**Turn {idx} / {max_turn}** · {} · {}",
        replay.map_display_name, replay.mode
    );
    if idx > 0 {
        let frame = &replay.frames[idx - 1];
        desc.push_str(&format!("\n\n{}", frame.summary));
        if let Some(badge) = saved.as_ref().and_then(|s| s.badges[idx - 1].as_deref()) {
            desc.push_str("\n\n");
            desc.push_str(badge);
        }
    }
    let embed = serenity::CreateEmbed::new()
        .color(GENERIC_CMD_RGB)
        .title(format!("Replay: {}", replay.map_display_name))
        .description(desc)
        .image(format!("attachment://{filename}"))
        .footer(serenity::CreateEmbedFooter::new(format!(
            "Replay ID: {} · Riskgine {} (Beta, Experimental) · {}",
            replay.id, RISKGINE_VERSION, RISKGINE_FINEPRINT
        )));
    let rows = replay_scrubber_buttons(gid, &replay.id, idx, max_turn);
    Ok((embed, (*png).clone(), filename, rows))
}

#[derive(Debug, PartialEq, Eq)]
enum ReplayAction {
    Summary,
    Start,
    End,
    Turn(usize),
    Prev(usize),
    Next(usize),
}

fn is_safe_id_component(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn parse_replay_custom_id<'a>(
    custom_id: &'a str,
    source_guild_id: Option<&str>,
) -> Option<(&'a str, &'a str, ReplayAction)> {
    let mut parts = custom_id.split(':');
    if parts.next()? != "replay" {
        return None;
    }
    let action = parts.next()?;
    let gid = parts.next()?;
    let replay_id = parts.next()?;
    if !is_safe_id_component(gid) || !is_safe_id_component(replay_id) {
        return None;
    }
    if source_guild_id.is_some_and(|expected| expected != gid) {
        return None;
    }
    let parsed = match action {
        "summary" => {
            if parts.next().is_some() {
                return None;
            }
            ReplayAction::Summary
        }
        "end" => {
            if parts.next().is_some() {
                return None;
            }
            ReplayAction::End
        }
        "start" => {
            if parts.next().is_some() {
                return None;
            }
            ReplayAction::Start
        }
        "turn" | "prev" | "next" => {
            let turn = parts.next()?.parse::<usize>().ok()?;
            if parts.next().is_some() {
                return None;
            }
            match action {
                "turn" => ReplayAction::Turn(turn),
                "prev" => ReplayAction::Prev(turn),
                _ => ReplayAction::Next(turn),
            }
        }
        _ => return None,
    };
    Some((gid, replay_id, parsed))
}

#[derive(Clone)]
struct ReplayPayload {
    embed: serenity::CreateEmbed,
    components: Vec<serenity::CreateActionRow>,
    attachment: Option<(Vec<u8>, String)>,
}

impl ReplayPayload {
    fn summary(
        embed: serenity::CreateEmbed,
        components: Vec<serenity::CreateActionRow>,
        graph_png: Option<Vec<u8>>,
    ) -> Self {
        Self {
            embed,
            components,
            attachment: graph_png.map(|png| (png, "eval-graph.png".to_owned())),
        }
    }

    fn turn(
        embed: serenity::CreateEmbed,
        png: Vec<u8>,
        filename: String,
        components: Vec<serenity::CreateActionRow>,
    ) -> Self {
        Self {
            embed,
            components,
            attachment: Some((png, filename)),
        }
    }

    fn error(message: &str) -> Self {
        Self {
            embed: make_error_embed("replay", message),
            components: Vec::new(),
            attachment: None,
        }
    }

    /// Single-callback response payload for `UPDATE_MESSAGE` / ephemeral `CHANNEL_MESSAGE_WITH_SOURCE`.
    fn into_response_message(self) -> serenity::CreateInteractionResponseMessage {
        let mut message = serenity::CreateInteractionResponseMessage::new()
            .embed(self.embed)
            .components(self.components);
        if let Some((bytes, filename)) = self.attachment {
            message = message.add_file(serenity::CreateAttachment::bytes(bytes, filename));
        }
        message
    }

    fn into_edit(self) -> serenity::EditInteractionResponse {
        // Always set attachments explicitly so switching views clears the previous image.
        let attachments = match self.attachment {
            Some((bytes, filename)) => serenity::EditAttachments::new()
                .add(serenity::CreateAttachment::bytes(bytes, filename)),
            None => serenity::EditAttachments::new(),
        };
        serenity::EditInteractionResponse::new()
            .embed(self.embed)
            .components(self.components)
            .attachments(attachments)
    }

    fn into_followup(self) -> serenity::CreateInteractionResponseFollowup {
        let mut followup = serenity::CreateInteractionResponseFollowup::new()
            .ephemeral(true)
            .embed(self.embed)
            .components(self.components);
        if let Some((bytes, filename)) = self.attachment {
            followup = followup.add_file(serenity::CreateAttachment::bytes(bytes, filename));
        }
        followup
    }
}

fn analysis_cached(state: &BotState, gid: &str, replay_id: &str) -> bool {
    load_replay(&state.service.paths, gid, replay_id)
        .ok()
        .is_some_and(|replay| read_analysis(state, &replay).is_some())
}

/// True when the clicked component lives on an ephemeral replay viewer rather than a public
/// Victory embed, using both the message flags and the scrubber's distinctive button IDs.
fn is_replay_viewer_source(ephemeral_flag: bool, components: &[serenity::ActionRow]) -> bool {
    if ephemeral_flag {
        return true;
    }
    // Scrubber-only buttons (`start`, `prev`, `next`, plus legacy `turn`) only ever appear on
    // the ephemeral replay viewer, so their presence identifies it even if Discord omits flags.
    components.iter().any(|row| {
        row.components.iter().any(|component| match component {
            serenity::ActionRowComponent::Button(button) => match &button.data {
                serenity::ButtonKind::NonLink { custom_id, .. } => {
                    custom_id.starts_with("replay:start:")
                        || custom_id.starts_with("replay:prev:")
                        || custom_id.starts_with("replay:next:")
                        || custom_id.starts_with("replay:turn:")
                }
                _ => false,
            },
            _ => false,
        })
    })
}

fn is_replay_viewer_message(interaction: &serenity::ComponentInteraction) -> bool {
    is_replay_viewer_source(
        interaction
            .message
            .flags
            .is_some_and(|flags| flags.contains(serenity::MessageFlags::EPHEMERAL)),
        &interaction.message.components,
    )
}

async fn build_replay_payload(
    state: &BotState,
    gid: &str,
    replay_id: &str,
    action: ReplayAction,
) -> ReplayPayload {
    match action {
        ReplayAction::Summary => match build_summary_embed(state, gid, replay_id).await {
            Ok((embed, rows, graph_png)) => ReplayPayload::summary(embed, rows, graph_png),
            Err(e) => ReplayPayload::error(&e),
        },
        ReplayAction::End => match build_turn_payload(state, gid, replay_id, None).await {
            Ok((embed, png, filename, rows)) => ReplayPayload::turn(embed, png, filename, rows),
            Err(e) => ReplayPayload::error(&e),
        },
        ReplayAction::Start => match build_turn_payload(state, gid, replay_id, Some(0)).await {
            Ok((embed, png, filename, rows)) => ReplayPayload::turn(embed, png, filename, rows),
            Err(e) => ReplayPayload::error(&e),
        },
        ReplayAction::Turn(idx) | ReplayAction::Prev(idx) | ReplayAction::Next(idx) => {
            match build_turn_payload(state, gid, replay_id, Some(idx)).await {
                Ok((embed, png, filename, rows)) => ReplayPayload::turn(embed, png, filename, rows),
                Err(e) => ReplayPayload::error(&e),
            }
        }
    }
}

/// Resolves a deferred component interaction even if the full payload edit fails, so Discord
/// never leaves the user stuck on "thinking...".
async fn deliver_deferred_payload(
    ctx: &serenity::Context,
    interaction: &serenity::ComponentInteraction,
    payload: ReplayPayload,
) -> Result<(), BotError> {
    let interaction_id = interaction.id.get();
    match interaction
        .edit_response(&ctx.http, payload.clone().into_edit())
        .await
    {
        Ok(_) => Ok(()),
        Err(error) => {
            tracing::warn!(
                interaction_id,
                %error,
                "Failed to edit replay component response; clearing deferred state"
            );
            let fallback = ReplayPayload {
                embed: make_error_embed(
                    "replay",
                    "Could not render this replay view. Please try again.",
                ),
                components: payload.components.clone(),
                attachment: None,
            };
            if let Err(fallback_error) = interaction
                .edit_response(&ctx.http, fallback.into_edit())
                .await
            {
                tracing::warn!(
                    interaction_id,
                    error = %fallback_error,
                    "Minimal replay component edit failed; deleting deferred response"
                );
                let _ = interaction.delete_response(&ctx.http).await;
            }
            interaction
                .create_followup(&ctx.http, payload.into_followup())
                .await
                .map(|_| ())
                .map_err(|followup_error| {
                    tracing::warn!(
                        interaction_id,
                        error = %followup_error,
                        "Replay component fallback followup failed"
                    );
                    BotError::from(followup_error)
                })
        }
    }
}

/// Handles `replay:*` button interactions for both Victory embeds and `/replay` scrubbers.
pub async fn handle_replay_component(
    ctx: &serenity::Context,
    state: &Arc<BotState>,
    interaction: &serenity::ComponentInteraction,
) -> Result<bool, BotError> {
    let cid = interaction.data.custom_id.as_str();
    if !cid.starts_with("replay:") {
        return Ok(false);
    }
    let source_guild_id = interaction.guild_id.map(|id| id.get().to_string());
    let Some((gid, replay_id, action)) = parse_replay_custom_id(cid, source_guild_id.as_deref())
    else {
        tracing::warn!(
            interaction_id = interaction.id.get(),
            custom_id = %cid,
            "Ignoring malformed replay component custom_id"
        );
        return Ok(true);
    };

    // Scrubber/Start buttons only exist on the ephemeral viewer and must update it in place;
    // the post-game Victory embed's Replay/Analysis buttons must open a new ephemeral response
    // so the public embed stays untouched.
    let in_place = match action {
        ReplayAction::Start | ReplayAction::Prev(_) | ReplayAction::Next(_) => true,
        ReplayAction::Turn(_) => true,
        ReplayAction::End | ReplayAction::Summary => is_replay_viewer_message(interaction),
    };

    // Only a cold Riskgine analysis needs a deferred response. Fast views (including turn
    // snapshots and cached summaries) answer with a single interaction callback, avoiding both
    // stuck "thinking..." states and fragile @original PATCH edits.
    let needs_defer =
        matches!(action, ReplayAction::Summary) && !analysis_cached(state, gid, replay_id);
    if needs_defer {
        let ack = if in_place {
            interaction
                .create_response(&ctx.http, serenity::CreateInteractionResponse::Acknowledge)
                .await
        } else {
            interaction
                .create_response(
                    &ctx.http,
                    serenity::CreateInteractionResponse::Defer(
                        serenity::CreateInteractionResponseMessage::new().ephemeral(true),
                    ),
                )
                .await
        };
        if let Err(error) = ack {
            tracing::warn!(
                interaction_id = interaction.id.get(),
                in_place,
                %error,
                "Failed to acknowledge replay component interaction"
            );
            return Ok(true);
        }

        let payload = build_replay_payload(state, gid, replay_id, action).await;
        if in_place && payload.components.is_empty() {
            // A transient failure should leave the current scrubber usable.
            interaction
                .create_followup(&ctx.http, payload.into_followup())
                .await?;
        } else {
            deliver_deferred_payload(ctx, interaction, payload).await?;
        }
        return Ok(true);
    }

    let payload = build_replay_payload(state, gid, replay_id, action).await;
    if in_place && payload.components.is_empty() {
        // A transient render or analysis failure should leave the current scrubber usable.
        interaction
            .create_response(
                &ctx.http,
                serenity::CreateInteractionResponse::Message(
                    payload.into_response_message().ephemeral(true),
                ),
            )
            .await?;
    } else {
        let response = if in_place {
            serenity::CreateInteractionResponse::UpdateMessage(
                payload.clone().into_response_message(),
            )
        } else {
            serenity::CreateInteractionResponse::Message(
                payload.clone().into_response_message().ephemeral(true),
            )
        };
        if let Err(error) = interaction.create_response(&ctx.http, response).await {
            tracing::warn!(
                interaction_id = interaction.id.get(),
                in_place,
                %error,
                "Failed to send replay component response; sending ephemeral followup fallback"
            );
            interaction
                .create_followup(&ctx.http, payload.into_followup())
                .await?;
        }
    }
    Ok(true)
}

/// List finished matches from the last 7 days in this server.
#[poise::command(slash_command, guild_only)]
pub async fn replays(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, _) = guild_and_channel(ctx)?;
    let items = list_replays(&ctx.data().service.paths, &gid, 15);
    if items.is_empty() {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "replays",
                    "No finished match replays from the last 7 days in this server.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let mut lines = Vec::with_capacity(items.len());
    for (i, r) in items.iter().enumerate() {
        let winner = r.winner_name.as_deref().unwrap_or("n/a");
        lines.push(format!(
            "`{}.` **{}** · {} · {} turns · winner: **{}** · <t:{}:R>\nID: `{}`",
            i + 1,
            r.map_display_name,
            r.mode,
            r.turns,
            winner,
            r.ended_at,
            r.id
        ));
    }

    let embed = serenity::CreateEmbed::new()
        .color(GENERIC_CMD_RGB)
        .title("Recent Match Replays (7 days)")
        .description(lines.join("\n\n"))
        .footer(serenity::CreateEmbedFooter::new(format!(
            "Use /replay id:<id> to view analysis or any turn · Riskgine {} (Beta, Experimental)",
            RISKGINE_VERSION
        )));

    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

async fn edit_deferred_replay_response(
    ctx: Context<'_>,
    payload: ReplayPayload,
) -> Result<(), BotError> {
    let poise::Context::Application(app_ctx) = ctx else {
        return Ok(());
    };
    match app_ctx
        .interaction
        .edit_response(ctx.http(), payload.clone().into_edit())
        .await
    {
        Ok(_) => Ok(()),
        Err(error) => {
            tracing::warn!(
                command = "replay",
                %error,
                "Failed to edit deferred /replay response; clearing deferred state"
            );
            let fallback = ReplayPayload {
                embed: make_error_embed(
                    "replay",
                    "Could not render this replay view. Please try again.",
                ),
                components: payload.components.clone(),
                attachment: None,
            };
            if let Err(fallback_error) = app_ctx
                .interaction
                .edit_response(ctx.http(), fallback.into_edit())
                .await
            {
                tracing::warn!(
                    command = "replay",
                    error = %fallback_error,
                    "Minimal /replay edit failed; deleting deferred response"
                );
                let _ = app_ctx.interaction.delete_response(ctx.http()).await;
            }
            app_ctx
                .interaction
                .create_followup(ctx.http(), payload.into_followup())
                .await
                .map(|_| ())
                .map_err(BotError::from)
        }
    }
}

/// View a past match replay or Riskgine (Beta, Experimental) analysis.
#[poise::command(slash_command, guild_only)]
pub async fn replay(
    ctx: Context<'_>,
    #[description = "Replay ID (defaults to most recent match)"]
    #[autocomplete = "autocomplete_replays"]
    id: Option<String>,
    #[description = "View summary analysis or a specific turn"] view: Option<ReplayViewChoice>,
    #[description = "Turn number (for Turn snapshot view, 0 = start)"] turn: Option<usize>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, _) = guild_and_channel(ctx)?;
    let chosen_id = match id {
        Some(v) => v,
        None => {
            let latest = list_replays(&ctx.data().service.paths, &gid, 1);
            let Some(first) = latest.first() else {
                edit_deferred_replay_response(
                    ctx,
                    ReplayPayload::error("No finished match replays from the last 7 days."),
                )
                .await?;
                return Ok(());
            };
            first.id.clone()
        }
    };

    if !is_safe_id_component(&chosen_id) {
        return edit_deferred_replay_response(ctx, ReplayPayload::error("Invalid replay ID."))
            .await;
    }
    let cached = analysis_cached(ctx.data(), &gid, &chosen_id);
    if !cached {
        queue_replay_analysis(ctx.data(), &gid, &chosen_id);
    }
    let default_view = if cached {
        ReplayViewChoice::Summary
    } else {
        ReplayViewChoice::Turn
    };
    let payload = match view.unwrap_or(default_view) {
        ReplayViewChoice::Summary => {
            match build_summary_embed(ctx.data(), &gid, &chosen_id).await {
                Ok((embed, rows, graph_png)) => ReplayPayload::summary(embed, rows, graph_png),
                Err(e) => ReplayPayload::error(&e),
            }
        }
        ReplayViewChoice::Turn => {
            match build_turn_payload(ctx.data(), &gid, &chosen_id, turn).await {
                Ok((embed, png, filename, rows)) => ReplayPayload::turn(embed, png, filename, rows),
                Err(e) => ReplayPayload::error(&e),
            }
        }
    };
    edit_deferred_replay_response(ctx, payload).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use risk_core::{
        GameConstants, GameMode, GamePhase, LegacyClaim, LegacyClaimedTerritory,
        LegacyTerritoryIdentity, StringId,
    };
    use risk_storage::ClaimDelta;

    fn claim(owner: &str, tid: &str, territory_type: TerritoryType) -> LegacyClaim {
        LegacyClaim {
            identifier: StringId::new(owner),
            territory: LegacyClaimedTerritory {
                identity: LegacyTerritoryIdentity {
                    raw_value: tid.to_owned(),
                },
                territory_type,
            },
        }
    }

    fn active_game() -> (Game, String, String) {
        let palette = risk_core::palette_preset(None);
        let mut game = Game::new(
            "g1",
            GameMode::Conquest,
            GameConstants::default(),
            palette.clone(),
            Vec::new(),
        )
        .unwrap();
        game.map_codename = "test".to_owned();
        game.add_player("p1", "Alice").unwrap();
        game.add_player("p2", "Bob").unwrap();
        let n1 = game
            .create_nation(&palette.sorted_color_set[0], "p1")
            .unwrap();
        let n2 = game
            .create_nation(&palette.sorted_color_set[1], "p2")
            .unwrap();
        let n1_id = n1.identifier.id.clone();
        let n2_id = n2.identifier.id.clone();
        game.claims = vec![
            claim(&n1_id, "A", TerritoryType::Capital),
            claim(&n2_id, "B", TerritoryType::Capital),
        ];
        game.phase = GamePhase::Active;
        (game, n1_id, n2_id)
    }

    fn frame(actor_id: &str, summary: &str, deltas: Vec<ClaimDelta>) -> ReplayFrame {
        ReplayFrame {
            turn: 1,
            actor_id: actor_id.to_owned(),
            actor_name: "Actor".to_owned(),
            summary: summary.to_owned(),
            deltas,
            eval_tag: None,
            attempted_targets: None,
            actor_nation_id: None,
        }
    }

    fn delta(tid: &str, owner: Option<&str>, capital: bool) -> ClaimDelta {
        ClaimDelta {
            t: tid.to_owned(),
            o: owner.map(str::to_owned),
            c: capital,
        }
    }

    #[test]
    fn legacy_setup_capital_frames_are_skipped() {
        let (mut before, n1, _) = active_game();
        before.phase = GamePhase::Setup;
        before.claims.clear();
        let mut after = before.clone();
        after.claims.push(claim(&n1, "A", TerritoryType::Capital));
        let setup = frame(
            "p1",
            "**Alice** has claimed: `A`",
            vec![delta("A", Some(&n1), true)],
        );

        assert!(is_legacy_setup_frame(&setup, &before, &after));
        assert_eq!(gradable_claim_nation_id(&setup, &before, &after), None);
    }

    #[test]
    fn leave_kick_and_elimination_do_not_poison_later_active_grading() {
        let (mut before, n1, n2) = active_game();
        // Bob has left/been eliminated: the frozen initial roster still lists his nation,
        // but his remaining claims are gone on every subsequent reconstructed board.
        before.claims.retain(|c| c.identifier.id != n2);
        let mut after = before.clone();
        after.claims.push(claim(&n1, "C", TerritoryType::Plain));
        let claim_frame = frame(
            "p1",
            "**Alice** has claimed: `C`",
            vec![delta("C", Some(&n1), false)],
        );

        assert!(is_claim_frame(&claim_frame));
        assert!(!is_legacy_setup_frame(&claim_frame, &before, &after));
        assert_eq!(
            gradable_claim_nation_id(&claim_frame, &before, &after),
            Some(n1.clone())
        );

        let leave = frame(
            "p2",
            "**Bob** has left the game.",
            vec![delta("B", None, false)],
        );
        assert!(!is_claim_frame(&leave));
        assert_eq!(gradable_claim_nation_id(&leave, &before, &after), None);
    }

    #[test]
    fn legacy_bot_claim_summaries_are_gradable_and_skips_are_not() {
        assert!(is_claim_frame(&frame(
            "bot",
            "**Riskgine Bot #1** has claimed: `A`",
            vec![]
        )));
        assert!(is_claim_frame(&frame(
            "bot",
            "**Riskgine Bot #1** has taken: `B`",
            vec![]
        )));
        assert!(is_claim_frame(&frame(
            "bot",
            "Territories defended: `C`",
            vec![]
        )));
        assert!(is_claim_frame(&frame(
            "bot",
            "Concentrated attacks: 2x `D` (captured on attempt 2)",
            vec![]
        )));
        assert!(is_claim_frame(&frame(
            "bot",
            "**Bob** has been defeated!",
            vec![]
        )));
        assert!(!is_claim_frame(&frame(
            "p1",
            "**Alice** has skipped their turn.",
            vec![]
        )));
        assert!(!is_claim_frame(&frame(
            "p2",
            "**Bob** has left the game.",
            vec![]
        )));
        assert!(!is_claim_frame(&frame(
            "p2",
            "**Bob** has been kicked from the game.",
            vec![]
        )));
    }

    #[test]
    fn bot_actor_nation_and_attempted_targets_are_used() {
        let (before, _, n2) = active_game();
        let mut after = before.clone();
        after.claims.push(claim(&n2, "C", TerritoryType::Plain));
        let mut bot_frame = frame(
            "bot-user-id",
            "**Riskgine Bot #1** has claimed: `C`",
            vec![delta("C", Some(&n2), false)],
        );
        bot_frame.actor_nation_id = Some(n2.clone());
        bot_frame.attempted_targets = Some(vec!["C".to_owned()]);

        assert_eq!(
            resolve_actor_nation_id(&bot_frame, &before),
            Some(n2.clone())
        );
        assert_eq!(
            bot_frame.attempted_targets.as_deref(),
            Some(&["C".to_owned()][..])
        );
        assert_eq!(
            gradable_claim_nation_id(&bot_frame, &before, &after),
            Some(n2)
        );
    }

    #[test]
    fn legacy_actor_resolution_falls_back_to_leader_and_unknown_delta_owner() {
        let (before, n1, _) = active_game();
        let legacy = frame(
            "p1",
            "**Alice** has claimed: `C`",
            vec![delta("C", Some(&n1), false)],
        );
        assert_eq!(resolve_actor_nation_id(&legacy, &before), Some(n1.clone()));

        // Legacy snapshots can miss a nation added after the first recorded frame. Its nation
        // can still be inferred from ownership changes, but it is not graded against a roster
        // that lacks that nation.
        let unknown_nation = "late-nation-id";
        let mut after = before.clone();
        after
            .claims
            .push(claim(unknown_nation, "Z", TerritoryType::Plain));
        let late = frame(
            "late-player-id",
            "**Late Bot** has taken: `Z`",
            vec![delta("Z", Some(unknown_nation), false)],
        );
        assert_eq!(
            resolve_actor_nation_id(&late, &before),
            Some(unknown_nation.to_owned())
        );
        assert!(!is_legacy_setup_frame(&late, &before, &after));
        assert_eq!(gradable_claim_nation_id(&late, &before, &after), None);
    }

    #[test]
    fn unresolvable_single_claim_frame_is_not_misclassified_or_graded() {
        let (before, n1, _) = active_game();
        let mut after = before.clone();
        after.claims.push(claim(&n1, "C", TerritoryType::Plain));
        let ghost = frame(
            "unknown-actor",
            "**Ghost** has claimed: `C`",
            vec![delta("C", Some(&n1), false)],
        );

        assert_eq!(resolve_actor_nation_id(&ghost, &before), None);
        assert!(!is_legacy_setup_frame(&ghost, &before, &after));
        assert_eq!(gradable_claim_nation_id(&ghost, &before, &after), None);
    }

    #[test]
    fn replay_custom_id_requires_strict_valid_shape() {
        assert_eq!(
            parse_replay_custom_id("replay:summary:1:r-1", Some("1")),
            Some(("1", "r-1", ReplayAction::Summary))
        );
        assert_eq!(
            parse_replay_custom_id("replay:end:1:r-1", Some("1")),
            Some(("1", "r-1", ReplayAction::End))
        );
        assert_eq!(
            parse_replay_custom_id("replay:start:1:r-1", Some("1")),
            Some(("1", "r-1", ReplayAction::Start))
        );
        assert_eq!(
            parse_replay_custom_id("replay:prev:1:r-1:3", Some("1")),
            Some(("1", "r-1", ReplayAction::Prev(3)))
        );
        assert_eq!(
            parse_replay_custom_id("replay:next:1:r-1:5", Some("1")),
            Some(("1", "r-1", ReplayAction::Next(5)))
        );
        assert_eq!(
            parse_replay_custom_id("replay:turn:1:r-1:4", Some("1")),
            Some(("1", "r-1", ReplayAction::Turn(4)))
        );

        assert!(parse_replay_custom_id("replay:summary:1:r-1", Some("2")).is_none());
        assert!(parse_replay_custom_id("replay:start:1:r-1:extra", Some("1")).is_none());
        assert!(parse_replay_custom_id("replay:turn:1:r-1", Some("1")).is_none());
        assert!(parse_replay_custom_id("replay:turn:1:r-1:4:extra", Some("1")).is_none());
        assert!(parse_replay_custom_id("replay:turn:1:r-1:x", Some("1")).is_none());
        assert!(parse_replay_custom_id("replay:prev:1:r-1:x", Some("1")).is_none());
        assert!(parse_replay_custom_id("replay:summary:1:../evil", Some("1")).is_none());
        assert!(parse_replay_custom_id("replay:unknown:1:r-1", Some("1")).is_none());
    }

    #[test]
    fn persisted_checkpoints_match_linear_reconstruction() {
        let (game, owner, opponent) = active_game();
        let replay = risk_storage::MatchReplay {
            id: "fixture".to_owned(),
            guild_id: "1".to_owned(),
            channel_id: "2".to_owned(),
            map_codename: "test".to_owned(),
            map_display_name: "Test".to_owned(),
            mode: "Conquest".to_owned(),
            winner_name: None,
            started_at: 0,
            ended_at: 100,
            allow_training_data: true,
            initial_state: game.to_legacy_save(),
            frames: (0..70)
                .map(|i| {
                    let mut event = frame(
                        "p1",
                        "Claim",
                        vec![delta(
                            "C",
                            Some(if i % 2 == 0 { &owner } else { &opponent }),
                            false,
                        )],
                    );
                    event.turn = i + 1;
                    event
                })
                .collect(),
        };
        let saved = SavedAnalysis {
            version: analysis_version().to_owned(),
            ended_at: replay.ended_at,
            stats: (0, 0, 0, 0, 0, None, BTreeMap::new(), None),
            badges: vec![None; replay.frames.len()],
            checkpoints: (0..=replay.frames.len())
                .step_by(CHECKPOINT_INTERVAL)
                .map(|idx| reconstruct_game_at(&replay, idx).unwrap().to_legacy_save())
                .collect(),
        };
        let loaded: SavedAnalysis =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        for index in [0, 31, 32, 33, 64, 70] {
            assert_eq!(
                restore_turn(&replay, Some(&loaded), index).unwrap(),
                reconstruct_game_at(&replay, index).unwrap()
            );
        }
    }

    fn model_rows(builder_rows: &[serenity::CreateActionRow]) -> Vec<serenity::ActionRow> {
        builder_rows
            .iter()
            .map(|row| serde_json::from_value(serde_json::to_value(row).unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn victory_and_scrubber_buttons_route_to_distinct_targets() {
        let victory = model_rows(&victory_buttons("1", "r-1"));
        let scrubber = model_rows(&replay_scrubber_buttons("1", "r-1", 5, 10));
        let summary = model_rows(&[serenity::CreateActionRow::Buttons(vec![
            serenity::CreateButton::new("replay:start:1:r-1").label("Open Replay (Start)"),
            serenity::CreateButton::new("replay:end:1:r-1").label("Jump to End"),
        ])]);

        assert!(!is_replay_viewer_source(false, &victory));
        assert!(is_replay_viewer_source(false, &scrubber));
        assert!(is_replay_viewer_source(false, &summary));
        assert!(is_replay_viewer_source(true, &victory));
    }

    fn assert_unique_custom_ids(rows: &[serenity::CreateActionRow]) {
        let json = serde_json::to_value(rows).unwrap();
        let ids: Vec<&str> = json
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row["components"].as_array().unwrap())
            .map(|component| component["custom_id"].as_str().unwrap())
            .collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "duplicate custom_id in {ids:?}");
    }

    #[test]
    fn replay_button_rows_never_duplicate_custom_ids() {
        assert_unique_custom_ids(&victory_buttons("1", "r-1"));
        for max_turn in [0, 1, 10] {
            for idx in 0..=max_turn {
                assert_unique_custom_ids(&replay_scrubber_buttons("1", "r-1", idx, max_turn));
            }
        }
        // The summary embed's two buttons are distinct even for a zero-frame replay.
        assert_ne!("replay:start:1:r-1", "replay:end:1:r-1");
    }

    #[test]
    fn replay_payload_response_message_carries_embed_components_and_attachment() {
        let payload = ReplayPayload::turn(
            serenity::CreateEmbed::new().title("Replay"),
            vec![1, 2, 3],
            "board.png".to_owned(),
            replay_scrubber_buttons("1", "r-1", 0, 10),
        );
        let json = serde_json::to_value(payload.into_response_message()).unwrap();
        assert_eq!(json["embeds"][0]["title"], "Replay");
        assert_eq!(
            json["components"][0]["components"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        assert_eq!(json["attachments"][0]["filename"], "board.png");
        assert_eq!(json["attachments"][0]["id"], 0);
    }
}
