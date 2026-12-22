use std::sync::Arc;

use poise::serenity_prelude as serenity;
use rand::rngs::OsRng;
use rand::seq::SliceRandom;
use risk_ai::{recommend_move, search_best_move_mcts_with_arc, MctsConfig};
use risk_core::{
    compute_all_unsupplied_with_campaign, BlitzAttack, CampaignAttack, ClaimOverride, Feature,
    GameMode, GamePhase, StandardAttack,
};
use risk_service::{build_turn_embed, parse_color, DEFAULT_BORDER_RGB};

use crate::state::{guild_and_channel, make_error_embed, BotError, BotState, Context};
use crate::util::{
    annotate_turn_spec_handles, send_public_followup, spawn_riskgine_card_edit, turn_mention_for,
    turn_spec_to_embed,
};

pub const BOT_ID_PREFIX: &str = "riskgine:";

#[derive(poise::ChoiceParameter)]
pub enum BotDifficulty {
    #[name = "Normal (Beam)"]
    Normal,
    #[name = "Hard (MCTS)"]
    Hard,
}

impl BotDifficulty {
    fn tag(&self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }
}

pub fn is_riskgine_bot_id(id: &str) -> bool {
    id.starts_with(BOT_ID_PREFIX)
}

/// Add a Riskgine AI opponent (Beta) to the current game during setup.
#[poise::command(slash_command, guild_only)]
pub async fn addbot(
    ctx: Context<'_>,
    #[description = "Color for the bot (defaults to first open color)"] color: Option<String>,
    #[description = "Bot strength"] difficulty: Option<BotDifficulty>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "addbot",
                    "No game exists in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if game.phase != GamePhase::Setup {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "addbot",
                    "Bots can only be added during setup.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if game.map_codename.is_empty() {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "addbot",
                    "Select a map with `/map` before adding a bot.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let chosen_color = if let Some(cstr) = color {
        let Some(c) = parse_color(&cstr, &game.palette).cloned() else {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("addbot", "Color not found in palette."))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        };
        c
    } else {
        let taken: std::collections::HashSet<i32> =
            game.nations.iter().map(|n| n.color_id).collect();
        let Some(c) = game
            .palette
            .sorted_color_set
            .iter()
            .find(|c| !taken.contains(&c.order))
            .cloned()
        else {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("addbot", "No open colors left."))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        };
        c
    };

    let diff = difficulty.unwrap_or(BotDifficulty::Normal);
    let idx = game
        .players
        .iter()
        .filter(|p| is_riskgine_bot_id(&p.identifier.id))
        .count()
        + 1;
    let bot_id = format!("{BOT_ID_PREFIX}{}:{idx}", diff.tag());
    let bot_name = format!(
        "Riskgine {} #{idx}",
        if diff.tag() == "hard" { "Hard" } else { "Bot" }
    );

    if let Err(e) = game.add_player(bot_id.clone(), bot_name.clone()) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("addbot", &e.to_string()))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let nation = match game.create_nation(&chosen_color, &bot_id) {
        Ok(n) => n,
        Err(e) => {
            let _ = game.remove_player(&bot_id);
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("addbot", &e.to_string()))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    // Pick a free starting capital automatically.
    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let taken_tids: std::collections::HashSet<&str> = game
        .claims
        .iter()
        .map(|c| c.territory.identity.raw_value.as_str())
        .collect();
    let mut open_tids: Vec<String> = bundle
        .adjacency
        .territory_ids()
        .filter(|tid| !taken_tids.contains(*tid))
        .map(str::to_owned)
        .collect();
    let mut rng = OsRng;
    open_tids.shuffle(&mut rng);
    if let Some(cap_tid) = open_tids.into_iter().next() {
        let _ = game.claim(
            &nation.identifier.id,
            &[cap_tid],
            ClaimOverride::None,
            &bundle.adjacency,
            &StandardAttack,
            &mut rng,
        );
    }

    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "addbot"),
            None,
        )
        .await?;
    let embed = serenity::CreateEmbed::new()
        .color(DEFAULT_BORDER_RGB)
        .title("Bot Added (Beta)")
        .description(format!(
            "**{bot_name}** joined as **{}**.",
            chosen_color.name
        ));
    send_public_followup(ctx, Some("Bot added to the game."), None, embed, None).await?;
    Ok(())
}

/// Auto-plays consecutive Riskgine AI turns when a bot is up next (capped to 6 turns per trigger).
pub async fn advance_bot_turns(
    http: Arc<serenity::Http>,
    channel_id: serenity::ChannelId,
    state: Arc<BotState>,
    cache: &serenity::Cache,
    gid: &str,
    cid: &str,
) {
    for _step in 0..6 {
        let (mut game, bot_id, bot_name, nation_id, bundle) = {
            let lock = state.service.game_lock(gid, cid);
            let _guard = lock.lock().await;
            let Ok(Some(game)) = state.service.load_game(gid, cid) else {
                return;
            };
            if game.phase != GamePhase::Active {
                return;
            }
            let Some(cur) = game.current_player().cloned() else {
                return;
            };
            if !is_riskgine_bot_id(&cur.identifier.id) {
                return;
            }
            let Some(nation_id) = game
                .nation_by_leader(&cur.identifier.id)
                .map(|n| n.identifier.id.clone())
            else {
                return;
            };
            let Ok(bundle) = state.service.load_map(&game.map_codename).await else {
                return;
            };
            (game, cur.identifier.id, cur.name, nation_id, bundle)
        };

        let before_game = game.clone();
        let is_hard = bot_id.contains(":hard:");
        let limit = game
            .allowed_claim_amount(&nation_id, &bundle.adjacency)
            .min(8) as usize;
        let game_for_ai = game.clone();
        let adj_for_ai = bundle.adjacency.clone();
        let topo_for_ai = std::sync::Arc::clone(&bundle.topology);
        let nid_for_ai = nation_id.clone();
        let calibration = state
            .calibration
            .read()
            .map(|c| c.clone())
            .unwrap_or_else(|_| risk_ai::calibrate_local());
        let _ai_permit = match state.analysis_queue.try_reserve() {
            Some(ticket) => ticket.acquire().await,
            None => None,
        };
        let (chosen, search) = tokio::task::spawn_blocking(move || {
            if is_hard {
                let base_cfg = MctsConfig {
                    budget_ms: 150,
                    max_iterations: 48,
                    rollout_plies: 3,
                    exploration: 1.15,
                    tt_entries: 4096,
                };
                let cfg = calibration.adjust_mcts_config(base_cfg);
                let result = search_best_move_mcts_with_arc(
                    &game_for_ai,
                    topo_for_ai,
                    &adj_for_ai,
                    &nid_for_ai,
                    limit,
                    cfg,
                );
                (
                    result.best_targets,
                    Some((
                        cfg,
                        result.expected_score,
                        result.iterations,
                        result.tt_hits,
                        result.extended_quiescence,
                    )),
                )
            } else {
                (
                    recommend_move(&game_for_ai, &adj_for_ai, &nid_for_ai, limit),
                    None,
                )
            }
        })
        .await
        .unwrap_or_default();
        drop(_ai_permit);

        let lock = state.service.game_lock(gid, cid);
        let guard = lock.lock().await;
        if !matches!(state.service.load_game(gid, cid), Ok(Some(current)) if current == before_game)
        {
            return;
        }
        let trace = risk_storage::expert::Channel::new(&state.service.paths, gid, cid)
            .is_ok_and(|store| store.has_active());
        let mut action = risk_storage::expert::Action::new(&bot_id, "bot_claim");
        action.replay_turn = Some(0);
        let mut rng = OsRng;
        let claim_res = if game.mode == GameMode::Blitzkrieg {
            game.claim_traced(
                &nation_id,
                &chosen,
                ClaimOverride::Auto,
                &bundle.adjacency,
                &BlitzAttack,
                &mut rng,
                trace,
            )
        } else if game.is_feature_enabled(Feature::Campaign) {
            let unsupplied = compute_all_unsupplied_with_campaign(
                &game.claims,
                &bundle.adjacency,
                Some(&game.campaign),
            );
            let camp_snapshot = game.campaign.clone();
            let resolver = CampaignAttack {
                biomes: &bundle.biomes,
                unsupplied: &unsupplied,
                state: &camp_snapshot,
            };
            game.claim_traced(
                &nation_id,
                &chosen,
                ClaimOverride::Auto,
                &bundle.adjacency,
                &resolver,
                &mut rng,
                trace,
            )
        } else {
            game.claim_traced(
                &nation_id,
                &chosen,
                ClaimOverride::Auto,
                &bundle.adjacency,
                &StandardAttack,
                &mut rng,
                trace,
            )
        };

        if trace {
            action.detail = serde_json::json!({
                "recommended": chosen,
                "algorithm": if is_hard { "mcts" } else { "default" },
                "claim_limit": limit,
                "search": search.map(|(cfg, score, iterations, hits, quiescence)| serde_json::json!({
                    "budget_ms": cfg.budget_ms, "max_iterations": cfg.max_iterations,
                    "rollout_plies": cfg.rollout_plies, "exploration": cfg.exploration,
                    "tt_entries": cfg.tt_entries, "expected_score": score, "iterations": iterations,
                    "tt_hits": hits, "extended_quiescence": quiescence,
                })),
                "steps": claim_res.as_ref().ok().map(|e| &e.steps),
                "failure": claim_res.as_ref().err().map(ToString::to_string),
            });
        }
        let attempted_targets: Option<Vec<String>> = claim_res.as_ref().ok().map(|ev| {
            ev.free_claims
                .iter()
                .chain(ev.won_claims.iter())
                .chain(ev.defended_claims.iter())
                .map(|c| c.territory.identity.raw_value.clone())
                .collect()
        });
        let summary = match claim_res {
            Ok(ev) => {
                let _ = game.resolve_blitzkrieg_pockets(&nation_id, &bundle.adjacency);
                let _ = game.tick_nation_campaign_turn(&nation_id, &bundle.adjacency, &mut rng);
                let Ok(update_ev) = game.update(true, &bundle.adjacency) else {
                    return;
                };
                let s = risk_service::format_claim_summary(&ev, &update_ev, &game);
                (s, Some(update_ev))
            }
            Err(_) => {
                let _ = game.resolve_blitzkrieg_pockets(&nation_id, &bundle.adjacency);
                let _ = game.tick_nation_campaign_turn(&nation_id, &bundle.adjacency, &mut rng);
                let Ok(update_ev) = game.update(true, &bundle.adjacency) else {
                    return;
                };
                (
                    risk_service::format_skip_summary(&update_ev),
                    Some(update_ev),
                )
            }
        };

        let ended = game.phase == GamePhase::Ended;
        let mut final_components = Vec::new();
        let mut text = summary.0;
        {
            if let Err(error) = state
                .service
                .commit_game(
                    gid,
                    &game,
                    action,
                    ended.then(|| {
                        summary
                            .1
                            .as_ref()
                            .map_or(risk_core::EndReason::None, |e| e.end_reason)
                    }),
                )
                .await
            {
                tracing::warn!(%error, "Bot turn commit failed");
                return;
            }
            risk_storage::record_active_replay_frame_with_attempts(
                &state.service.paths,
                gid,
                cid,
                &bundle.rkm.display_name,
                &before_game,
                &game,
                &bot_id,
                &bot_name,
                &text,
                attempted_targets.clone(),
            );
            if ended {
                let _ = std::fs::remove_file(state.service.paths.auto_ping_file(gid, cid));
                let winner = game.players.front().map(|p| p.name.clone());
                if let Some(rid) =
                    risk_storage::finalize_active_replay(&state.service.paths, gid, cid, winner)
                {
                    text.push_str(&format!(
                        "\n\nReplay saved (7 days): `/replay id:{rid}` · `/replays`"
                    ));
                    crate::commands::replays::queue_replay_analysis(&state, gid, &rid);
                    final_components = crate::commands::replays::victory_buttons(gid, &rid);
                }
            }
        }
        drop(guard);

        let mut spec = build_turn_embed(
            &game,
            &bundle.rkm.display_name,
            summary.1.as_ref(),
            &text,
            Some(&bundle.adjacency),
        );
        annotate_turn_spec_handles(&mut spec, &game, cache);
        let mention = turn_mention_for(&state, gid, &spec, ended);
        let base_embed = turn_spec_to_embed(&spec);
        let Ok(png) = state.service.render_game(game.clone()).await else {
            return;
        };
        let filename = spec
            .image_filename
            .clone()
            .unwrap_or_else(|| "map.png".to_owned());
        let mut msg = serenity::CreateMessage::new()
            .embed(base_embed.clone())
            .add_file(serenity::CreateAttachment::bytes((*png).clone(), filename));
        if let Some(mention_text) = mention {
            msg = msg
                .content(mention_text)
                .allowed_mentions(serenity::CreateAllowedMentions::new().all_users(true));
        }
        if !final_components.is_empty() {
            msg = msg.components(final_components);
        }
        let sent_msg = match channel_id.send_message(&http, msg).await {
            Ok(sent) => sent,
            Err(error) => {
                tracing::warn!(%error, "Bot turn message failed to send");
                return;
            }
        };
        let analysis_enabled = before_game.is_feature_enabled(Feature::Analysis);
        if analysis_enabled
            && before_game.phase == GamePhase::Active
            && game.phase == GamePhase::Active
        {
            spawn_riskgine_card_edit(
                Arc::clone(&http),
                Arc::clone(&state.analysis_queue),
                sent_msg,
                base_embed,
                before_game,
                game,
                Arc::clone(&bundle.topology),
                bundle.adjacency.clone(),
                nation_id,
                bot_name,
                attempted_targets,
            );
        }
        if ended {
            return;
        }
    }
}
