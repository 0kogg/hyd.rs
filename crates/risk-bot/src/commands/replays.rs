use std::collections::BTreeMap;
use std::sync::Arc;

use poise::serenity_prelude as serenity;
use risk_ai::{
    accuracy_from_avg_loss, analyze_transition_with_arc, format_eval_badge, MoveGrade,
    RISKGINE_FINEPRINT, RISKGINE_VERSION,
};
use risk_service::GENERIC_CMD_RGB;
use risk_storage::{apply_replay_frame_deltas, list_replays, load_replay, reconstruct_game_at};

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
pub fn replay_scrubber_buttons(
    guild_id: &str,
    replay_id: &str,
    idx: usize,
    max_turn: usize,
) -> Vec<serenity::CreateActionRow> {
    let prev_idx = idx.saturating_sub(1);
    let next_idx = (idx + 1).min(max_turn);
    vec![serenity::CreateActionRow::Buttons(vec![
        serenity::CreateButton::new(format!("replay:turn:{guild_id}:{replay_id}:0"))
            .label("⏮ Start")
            .disabled(idx == 0)
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:turn:{guild_id}:{replay_id}:{prev_idx}"))
            .label("◀ Prev")
            .disabled(idx == 0)
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:turn:{guild_id}:{replay_id}:{next_idx}"))
            .label("Next ▶")
            .disabled(idx >= max_turn)
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:turn:{guild_id}:{replay_id}:{max_turn}"))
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

/// True once every nation has at least one territory on the board (i.e. Setup is finished).
fn is_active_board(game: &risk_core::Game) -> bool {
    !game.nations.is_empty()
        && game.nations.iter().all(|n| {
            game.claims
                .iter()
                .any(|c| c.identifier.id == n.identifier.id)
        })
}

/// True when a replay frame represents a gradable `/claim` turn (skips `/skip` and `/give`).
fn is_claim_frame(frame: &risk_storage::ReplayFrame) -> bool {
    if frame.attempted_targets.is_some() {
        return true;
    }
    frame.summary.contains("has claimed:")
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
    let replay = load_replay(&state.service.paths, gid, replay_id)
        .map_err(|_| "Replay not found (it may have expired after 7 days).".to_owned())?;
    let bundle = state
        .service
        .load_map(&replay.map_codename)
        .await
        .map_err(|e| format!("Failed to load map: {e}"))?;

    let ticket = state
        .analysis_queue
        .try_reserve()
        .ok_or_else(|| "Analysis queue is busy right now. Try again in a moment.".to_owned())?;
    let permit = ticket
        .acquire()
        .await
        .ok_or_else(|| "Analysis queue unavailable.".to_owned())?;

    let replay_clone = replay.clone();
    let topo = Arc::clone(&bundle.topology);
    let adjacency = bundle.adjacency.clone();
    let stats_res = tokio::task::spawn_blocking(move || {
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
        for frame in &replay_clone.frames {
            let before = rolling.clone();
            apply_replay_frame_deltas(&mut rolling, frame);
            let after = &rolling;

            let ready = is_active_board(&before);
            if !ready {
                // Skip Setup capital placement so turn 1 doesn't distort graphs or Accuracy %.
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

            if !is_claim_frame(frame) {
                markers.push(risk_render::EvalMarker::None);
                continue;
            }
            let Some(nation_id) = before
                .nation_by_leader(&frame.actor_id)
                .map(|n| n.identifier.id.clone())
            else {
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

        Ok((
            brilliant,
            best,
            good,
            inaccuracy,
            blunder,
            biggest_swing,
            stats_by_player,
            graph_png,
        ))
    })
    .await;
    drop(permit);
    let stats = stats_res.map_err(|e| format!("Analysis worker failed: {e}"))??;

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
        serenity::CreateButton::new(format!("replay:turn:{gid}:{}:0", replay.id))
            .label("Open Replay (Start)")
            .style(serenity::ButtonStyle::Secondary),
        serenity::CreateButton::new(format!("replay:turn:{gid}:{}:{total_frames}", replay.id))
            .label("Jump to End")
            .style(serenity::ButtonStyle::Secondary),
    ])];
    Ok((embed, rows, graph_png))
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
    let game = reconstruct_game_at(&replay, idx)?;
    let bundle = state
        .service
        .load_map(&replay.map_codename)
        .await
        .map_err(|e| format!("Failed to load map: {e}"))?;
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
        if let (Ok(before), Ok(after)) = (
            reconstruct_game_at(&replay, idx - 1),
            reconstruct_game_at(&replay, idx),
        ) {
            if is_active_board(&before) && is_claim_frame(frame) {
                if let Some(nid) = before
                    .nation_by_leader(&frame.actor_id)
                    .map(|n| n.identifier.id.clone())
                {
                    let analysis = analyze_transition_with_arc(
                        &before,
                        &after,
                        std::sync::Arc::clone(&bundle.topology),
                        &bundle.adjacency,
                        &nid,
                        &frame.actor_name,
                        frame.attempted_targets.as_deref(),
                    );
                    desc.push_str(&format!(
                        "\n\n**Riskgine (Beta):** {}",
                        format_eval_badge(&analysis)
                    ));
                    if analysis.has_luck && analysis.luck.abs() >= 0.4 {
                        desc.push_str(&format!(" · Luck: {:+.1}", analysis.luck));
                    }
                    if !analysis.tags.is_empty() {
                        desc.push_str(&format!("\n*{}*", analysis.tags.join(" · ")));
                    }
                }
            }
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
    let parts: Vec<&str> = cid.split(':').collect();
    if parts.len() < 4 {
        return Ok(true);
    }
    let action = parts[1];
    let gid = parts[2];
    let replay_id = parts[3];

    // Update the existing ephemeral viewer in place while scrubbing; only open a new ephemeral
    // message when clicking Analysis/Replay from a public Victory embed.
    let in_place = interaction
        .message
        .flags
        .is_some_and(|f| f.contains(serenity::MessageFlags::EPHEMERAL));
    let _ = if in_place {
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

    match action {
        "summary" => match build_summary_embed(state, gid, replay_id).await {
            Ok((embed, rows, graph_png)) => {
                let mut atts = serenity::EditAttachments::new();
                if let Some(png) = graph_png {
                    atts = atts.add(serenity::CreateAttachment::bytes(png, "eval-graph.png"));
                }
                let edit = serenity::EditInteractionResponse::new()
                    .embed(embed)
                    .components(rows)
                    .attachments(atts);
                let _ = interaction.edit_response(&ctx.http, edit).await;
            }
            Err(e) => {
                let _ = interaction
                    .edit_response(
                        &ctx.http,
                        serenity::EditInteractionResponse::new()
                            .embed(make_error_embed("replay", &e)),
                    )
                    .await;
            }
        },
        "end" | "turn" => {
            let turn_opt = if action == "end" {
                None
            } else {
                parts.get(4).and_then(|s| s.parse::<usize>().ok())
            };
            match build_turn_payload(state, gid, replay_id, turn_opt).await {
                Ok((embed, png, filename, rows)) => {
                    let atts = serenity::EditAttachments::new()
                        .add(serenity::CreateAttachment::bytes(png, filename));
                    let _ = interaction
                        .edit_response(
                            &ctx.http,
                            serenity::EditInteractionResponse::new()
                                .embed(embed)
                                .components(rows)
                                .attachments(atts),
                        )
                        .await;
                }
                Err(e) => {
                    let _ = interaction
                        .edit_response(
                            &ctx.http,
                            serenity::EditInteractionResponse::new()
                                .embed(make_error_embed("replay", &e)),
                        )
                        .await;
                }
            }
        }
        _ => {}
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
                ctx.send(
                    poise::CreateReply::default()
                        .embed(make_error_embed(
                            "replay",
                            "No finished match replays from the last 7 days.",
                        ))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            first.id.clone()
        }
    };

    match view.unwrap_or(ReplayViewChoice::Summary) {
        ReplayViewChoice::Summary => {
            match build_summary_embed(ctx.data(), &gid, &chosen_id).await {
                Ok((embed, rows, graph_png)) => {
                    let mut reply = poise::CreateReply::default()
                        .embed(embed)
                        .components(rows)
                        .ephemeral(true);
                    if let Some(png) = graph_png {
                        reply = reply
                            .attachment(serenity::CreateAttachment::bytes(png, "eval-graph.png"));
                    }
                    ctx.send(reply).await?;
                }
                Err(e) => {
                    ctx.send(
                        poise::CreateReply::default()
                            .embed(make_error_embed("replay", &e))
                            .ephemeral(true),
                    )
                    .await?;
                }
            }
        }
        ReplayViewChoice::Turn => {
            match build_turn_payload(ctx.data(), &gid, &chosen_id, turn).await {
                Ok((embed, png, filename, rows)) => {
                    ctx.send(
                        poise::CreateReply::default()
                            .embed(embed)
                            .components(rows)
                            .attachment(serenity::CreateAttachment::bytes(png, filename))
                            .ephemeral(true),
                    )
                    .await?;
                }
                Err(e) => {
                    ctx.send(
                        poise::CreateReply::default()
                            .embed(make_error_embed("replay", &e))
                            .ephemeral(true),
                    )
                    .await?;
                }
            }
        }
    }
    Ok(())
}
