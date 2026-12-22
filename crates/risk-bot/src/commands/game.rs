use poise::serenity_prelude as serenity;
use rand::rngs::OsRng;
use rand::seq::SliceRandom;
use risk_core::{
    compute_all_unsupplied_with_campaign, BlitzAttack, BlitzPocketEvent, CampaignAttack,
    ClaimOverride, EndReason, Feature, Game, GameMode, GamePhase, StandardAttack, TerritoryType,
};
use risk_service::{
    build_turn_embed, parse_color, parse_territories, sanitize_error_message, to_title_case,
    DEFAULT_BORDER_RGB, MAX_PALETTE_BYTES,
};

use crate::commands::setup::{PaletteChoice, PALETTE_PRESETS};
use crate::state::{guild_and_channel, make_error_embed, make_success_embed, BotError, Context};
use crate::util::{
    annotate_turn_spec_handles, download_trusted_attachment, format_player_bold,
    format_player_name, parse_rkp_or_preset, send_public_followup,
    send_public_followup_with_components, spawn_riskgine_card_edit, turn_mention_for,
    turn_spec_to_embed,
};

#[derive(poise::ChoiceParameter)]
pub enum OverrideChoice {
    #[name = "Auto"]
    Auto,
    #[name = "Exact"]
    Exact,
}

/// Claim some territory.
#[poise::command(slash_command, guild_only, aliases("attack", "take"))]
pub async fn claim(
    ctx: Context<'_>,
    #[description = "Specify which territories to claim (e.g. 1A, 2A..4A)"] territories: String,
    #[description = "Override default claim count matching"] r#override: Option<OverrideChoice>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();

    let parsed = match parse_territories(&territories) {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "claim",
                        "Please specify at least one territory.",
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("claim", &e))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    let ov = match r#override {
        Some(OverrideChoice::Auto) => ClaimOverride::Auto,
        Some(OverrideChoice::Exact) => ClaimOverride::Exact,
        None => ClaimOverride::None,
    };

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("claim", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let Some(nation_id) = game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "claim",
                    "You do not have a nation in this game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let before_game = game.clone();
    let analysis_enabled = game.is_feature_enabled(Feature::Analysis);
    let trace =
        risk_storage::expert::Channel::new(&ctx.data().service.paths, &gid, &cid)?.has_active();
    let mut rng = OsRng;
    let claim_res = if game.mode == GameMode::Blitzkrieg {
        game.claim_traced(
            &nation_id,
            &parsed,
            ov,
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
            &parsed,
            ov,
            &bundle.adjacency,
            &resolver,
            &mut rng,
            trace,
        )
    } else {
        game.claim_traced(
            &nation_id,
            &parsed,
            ov,
            &bundle.adjacency,
            &StandardAttack,
            &mut rng,
            trace,
        )
    };
    let claim_ev = match claim_res {
        Ok(ev) => ev,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "claim",
                        &sanitize_error_message(&e.to_string()),
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    let blitz_pockets = game.resolve_blitzkrieg_pockets(&nation_id, &bundle.adjacency);
    let blitz_notes = format_blitzkrieg_report(&blitz_pockets, &game);
    let camp_report = game.tick_nation_campaign_turn(&nation_id, &bundle.adjacency, &mut rng);
    let update_ev = game.update(true, &bundle.adjacency)?;
    let ended = game.phase == GamePhase::Ended;
    ctx.data().service.commit_game(&gid, &game, {
        let mut action = risk_storage::expert::Action::new(&uid, "claim");
        action.replay_turn = Some(0);
        if trace {
            action.detail = serde_json::json!({
                "submitted": parsed, "override": format!("{ov:?}"),
                "steps": claim_ev.steps, "stacked_attempts": claim_ev.stacked_attempts,
                "initial_legal_frontier": before_game.claimable_territories(&nation_id, &bundle.adjacency),
                "claim_allowance": before_game.allowed_claim_amount(&nation_id, &bundle.adjacency),
                "blitz_pockets": blitz_pockets,
                "campaign_resolution": camp_report,
                "defeated": update_ev.defeated,
            });
        }
        action
    }, ended.then_some(update_ev.end_reason)).await?;
    if ended {
        let _ = std::fs::remove_file(ctx.data().service.paths.auto_ping_file(&gid, &cid));
    }

    let mut summary = risk_service::format_claim_summary(&claim_ev, &update_ev, &game);
    summary.push_str(&blitz_notes);
    append_campaign_report(&mut summary, &camp_report);

    let attempted_targets: Vec<String> = claim_ev
        .free_claims
        .iter()
        .chain(claim_ev.won_claims.iter())
        .chain(claim_ev.defended_claims.iter())
        .map(|c| c.territory.identity.raw_value.clone())
        .collect();
    risk_storage::record_active_replay_frame_with_attempts(
        &ctx.data().service.paths,
        &gid,
        &cid,
        &bundle.rkm.display_name,
        &before_game,
        &game,
        &uid,
        &claim_ev.leader.name,
        &summary,
        Some(attempted_targets.clone()),
    );
    let mut final_components = Vec::new();
    if ended {
        let winner_name = game.players.front().map(|p| p.name.clone());
        if let Some(rid) =
            risk_storage::finalize_active_replay(&ctx.data().service.paths, &gid, &cid, winner_name)
        {
            summary.push_str(&format!(
                "\n\nReplay saved (7 days): `/replay id:{rid}` · `/replays`"
            ));
            crate::commands::replays::queue_replay_analysis(ctx.data(), &gid, &rid);
            final_components = crate::commands::replays::victory_buttons(&gid, &rid);
        }
    }

    let png = ctx.data().service.render_game(game.clone()).await?;
    let mut spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        Some(&update_ev),
        &summary,
        Some(&bundle.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());

    let mention = turn_mention_for(ctx.data(), &gid, &spec, ended);
    let filename = spec
        .image_filename
        .clone()
        .unwrap_or_else(|| "map.png".to_owned());
    let base_embed = turn_spec_to_embed(&spec);
    let sent_msg = send_public_followup_with_components(
        ctx,
        Some("Claim successfully processed."),
        mention,
        base_embed.clone(),
        Some(serenity::CreateAttachment::bytes((*png).clone(), filename)),
        final_components,
    )
    .await?;

    let actor_display = format_player_name(&game, ctx.cache(), &uid, &claim_ev.leader.name);
    if analysis_enabled && before_game.phase == GamePhase::Active && game.phase == GamePhase::Active
    {
        if let Some(msg) = sent_msg {
            spawn_riskgine_card_edit(
                std::sync::Arc::clone(&ctx.serenity_context().http),
                std::sync::Arc::clone(&ctx.data().analysis_queue),
                msg,
                base_embed,
                before_game,
                game.clone(),
                std::sync::Arc::clone(&bundle.topology),
                bundle.adjacency.clone(),
                nation_id,
                actor_display,
                Some(attempted_targets),
            );
        }
    }
    drop(_guard);
    if !ended
        && game
            .current_player()
            .is_some_and(|p| crate::commands::bot_ai::is_riskgine_bot_id(&p.identifier.id))
    {
        crate::commands::bot_ai::advance_bot_turns(
            ctx.serenity_context().http.clone(),
            ctx.channel_id(),
            ctx.data().clone(),
            ctx.cache(),
            &gid,
            &cid,
        )
        .await;
    }
    Ok(())
}

/// Skip your turn, or skip the current player with Timeout Members permission.
#[poise::command(slash_command, guild_only)]
pub async fn skip(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let has_mod = ctx
        .author_member()
        .await
        .and_then(|m| m.permissions)
        .is_some_and(|p| p.moderate_members());

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("skip", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let is_current = game
        .current_player()
        .is_some_and(|p| p.identifier.id == uid);
    if !is_current && !has_mod {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "skip",
                    "You do not have permission to skip this player.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let before_game = game.clone();
    let skipped_player = game.current_player().cloned();
    let mut rng = OsRng;
    let skipped_nid = game
        .current_player()
        .and_then(|p| game.nation_by_leader(&p.identifier.id))
        .map(|n| n.identifier.id.clone());
    let (blitz_notes, camp_report) = if let Some(nid) = skipped_nid {
        let pockets = game.resolve_blitzkrieg_pockets(&nid, &bundle.adjacency);
        let notes = format_blitzkrieg_report(&pockets, &game);
        let report = game.tick_nation_campaign_turn(&nid, &bundle.adjacency, &mut rng);
        (notes, report)
    } else {
        (String::new(), risk_core::CampaignTurnReport::default())
    };
    let update_ev = game.update(true, &bundle.adjacency)?;
    let ended = game.phase == GamePhase::Ended;
    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            {
                let mut action =
                    risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "skip");
                action.replay_turn = Some(0);
                action
            },
            ended.then_some(update_ev.end_reason),
        )
        .await?;

    let mut summary = risk_service::format_skip_summary(&update_ev);
    summary.push_str(&blitz_notes);
    append_campaign_report(&mut summary, &camp_report);
    if let Some(ref sp) = skipped_player {
        risk_storage::record_active_replay_frame(
            &ctx.data().service.paths,
            &gid,
            &cid,
            &bundle.rkm.display_name,
            &before_game,
            &game,
            &sp.identifier.id,
            &sp.name,
            &summary,
        );
    }
    let mut final_components = Vec::new();
    if ended {
        let winner_name = game.players.front().map(|p| p.name.clone());
        if let Some(rid) =
            risk_storage::finalize_active_replay(&ctx.data().service.paths, &gid, &cid, winner_name)
        {
            summary.push_str(&format!(
                "\n\nReplay saved (7 days): `/replay id:{rid}` · `/replays`"
            ));
            crate::commands::replays::queue_replay_analysis(ctx.data(), &gid, &rid);
            final_components = crate::commands::replays::victory_buttons(&gid, &rid);
        }
    }
    let mut spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        Some(&update_ev),
        &summary,
        Some(&bundle.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());

    let next_is_bot = !ended
        && game
            .current_player()
            .is_some_and(|p| crate::commands::bot_ai::is_riskgine_bot_id(&p.identifier.id));
    let mut attachment = None;
    if !ended {
        let png = ctx.data().service.render_game(game).await?;
        let filename = spec
            .image_filename
            .clone()
            .unwrap_or_else(|| "map.png".to_owned());
        attachment = Some(serenity::CreateAttachment::bytes((*png).clone(), filename));
    }
    let mention = turn_mention_for(ctx.data(), &gid, &spec, ended);
    let _ = send_public_followup_with_components(
        ctx,
        Some("Player successfully skipped."),
        mention,
        turn_spec_to_embed(&spec),
        attachment,
        final_components,
    )
    .await?;
    drop(_guard);
    if next_is_bot {
        crate::commands::bot_ai::advance_bot_turns(
            ctx.serenity_context().http.clone(),
            ctx.channel_id(),
            ctx.data().clone(),
            ctx.cache(),
            &gid,
            &cid,
        )
        .await;
    }
    Ok(())
}

fn format_blitzkrieg_report(pockets: &[BlitzPocketEvent], game: &Game) -> String {
    let mut out = String::new();
    for ev in pockets {
        let from_name = game
            .nation(&ev.from_nation_id)
            .and_then(|n| game.player(&n.leader_identifier.id))
            .map(|p| p.name.as_str())
            .unwrap_or(ev.from_nation_id.as_str());
        let tile_preview = if ev.tiles.len() <= 6 {
            ev.tiles.join(", ")
        } else {
            format!(
                "{} (+{} more)",
                ev.tiles[..6].join(", "),
                ev.tiles.len() - 6
            )
        };
        let count = ev.tiles.len();
        let noun = if count == 1 { "tile" } else { "tiles" };
        if let Some(ref winner_id) = ev.to_nation_id {
            let winner_name = game
                .nation(winner_id)
                .and_then(|n| game.player(&n.leader_identifier.id))
                .map(|p| p.name.as_str())
                .unwrap_or(winner_id.as_str());
            out.push_str(&format!(
                "\nPocket annexed: **{winner_name}** took {count} {noun} from **{from_name}** ({tile_preview})."
            ));
        } else {
            out.push_str(&format!(
                "\nPocket collapsed: {count} {noun} from **{from_name}** turned neutral ({tile_preview})."
            ));
        }
    }
    out
}

fn append_campaign_report(summary: &mut String, report: &risk_core::CampaignTurnReport) {
    if !report.collapsed.is_empty() {
        summary.push_str(&format!(
            "\nUnsupplied collapse: **{}** reverted to unclaimed.",
            report.collapsed.join(", ")
        ));
    }
    if !report.auto_repaired.is_empty() {
        summary.push_str(&format!(
            "\nRepair Depot restored: `{}`.",
            report.auto_repaired.join("`, `")
        ));
    }
    if report.upkeep_paid > 0 {
        summary.push_str(&format!(
            "\nNuclear Silo upkeep: -{} funds.",
            report.upkeep_paid
        ));
    }
    if !report.upgraded_settlements.is_empty() {
        let items: Vec<String> = report
            .upgraded_settlements
            .iter()
            .map(|(tid, tier)| format!("`{tid}` -> {}", tier.as_str()))
            .collect();
        summary.push_str(&format!("\nSettlement growth: {}.", items.join(", ")));
    }
    if let Some(ref ev) = report.event_note {
        summary.push_str(&format!("\nEvent: {ev}"));
    }
}

/// Show the current map and whose turn it is.
#[poise::command(slash_command, guild_only)]
pub async fn turn(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("turn", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if game.phase != GamePhase::Active {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "turn",
                    "The game must be in an active state to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let png = ctx.data().service.render_game(game.clone()).await?;
    let mut spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        None,
        "",
        Some(&bundle.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());

    let filename = spec
        .image_filename
        .clone()
        .unwrap_or_else(|| "map.png".to_owned());
    send_public_followup(
        ctx,
        Some("The current turn is below."),
        None,
        turn_spec_to_embed(&spec),
        Some(serenity::CreateAttachment::bytes((*png).clone(), filename)),
    )
    .await?;
    Ok(())
}

/// View or change the palette of the current game.
#[poise::command(slash_command, guild_only)]
pub async fn palette(
    ctx: Context<'_>,
    #[description = "Palette preset"] palette: Option<PaletteChoice>,
    #[description = "Custom palette JSON file"] file: Option<serenity::Attachment>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let changing = palette.is_some() || file.is_some();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "palette",
                    "No game exists in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    if !changing {
        let pal_clone = game.palette.clone();
        let fonts_dir = ctx.data().service.paths.fonts_dir();
        let png = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let mut typo = risk_render::TypographyEngine::new(&fonts_dir);
            let (w, h, rgba) = risk_render::render_palette_display(&pal_clone, &mut typo);
            risk_render::encode_png(w, h, &rgba).map_err(|e| e.to_string())
        })
        .await??;
        let embed = make_success_embed(
            "palette",
            &format!("The current palette is **{}**.", game.palette.name),
        )
        .image("attachment://palette-display.png");
        ctx.send(
            poise::CreateReply::default()
                .embed(embed)
                .attachment(serenity::CreateAttachment::bytes(
                    png,
                    "palette-display.png",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if game.player(&uid).is_none() {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "palette",
                    "Only players in the game may change the palette.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if matches!(palette, Some(PaletteChoice::Random)) && file.is_some() {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "palette",
                    "Do not use both random and a custom file at once.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let mut rng = OsRng;

    let (resolved_palette, palette_random) = match palette.as_ref() {
        Some(PaletteChoice::Random) => {
            let max_players = game.constants.maximum_players as usize;
            let candidates: Vec<&'static str> = PALETTE_PRESETS
                .iter()
                .copied()
                .filter(|name| {
                    let preset = risk_core::palette_preset(Some(name));
                    preset.sorted_color_set.len() == max_players && preset.name != game.palette.name
                })
                .collect();
            let Some(&picked) = candidates.choose(&mut rng) else {
                ctx.send(
                    poise::CreateReply::default()
                        .embed(make_error_embed(
                            "palette",
                            "No other preset palette matches this game's player count.",
                        ))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            (Some(picked), true)
        }
        Some(other) => (other.as_str(), false),
        None => (None, false),
    };

    let bytes = if let Some(att) = file {
        Some(
            download_trusted_attachment(&ctx.data().http_client, &att.url, MAX_PALETTE_BYTES)
                .await?,
        )
    } else {
        None
    };
    let next_pal = parse_rkp_or_preset(
        &ctx.data().service.paths,
        resolved_palette,
        bytes.as_deref(),
    )?;
    if let Err(e) = game.set_palette(next_pal.clone()) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("palette", &e.to_string()))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "palette"),
            None,
        )
        .await?;

    let fonts_dir = ctx.data().service.paths.fonts_dir();
    let pal_clone = next_pal.clone();
    let png = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        let mut typo = risk_render::TypographyEngine::new(&fonts_dir);
        let (w, h, rgba) = risk_render::render_palette_display(&pal_clone, &mut typo);
        risk_render::encode_png(w, h, &rgba).map_err(|e| e.to_string())
    })
    .await??;

    send_public_followup(
        ctx,
        Some("Received command request."),
        None,
        make_success_embed(
            "palette",
            &format!(
                "The palette was successfully updated to **{}**{}.",
                next_pal.name,
                if palette_random { " (random)" } else { "" }
            ),
        )
        .image("attachment://palette-display.png"),
        Some(serenity::CreateAttachment::bytes(
            png,
            "palette-display.png",
        )),
    )
    .await?;
    Ok(())
}

/// Show statistics about the current game and the players in it.
#[poise::command(slash_command, guild_only)]
pub async fn stats(
    ctx: Context<'_>,
    #[description = "Provide a color from the current game palette."] color: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("stats", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if game.phase != GamePhase::Active {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "stats",
                    "The game must be in the active phase to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let total_territories = bundle.rkm.vertices.len();
    let map_title = &bundle.rkm.display_name;

    if let Some(color_str) = color.filter(|s| !s.trim().is_empty()) {
        let Some(chosen) = parse_color(&color_str, &game.palette) else {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "stats",
                        "No nation with that color could be found.",
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        };
        let Some(nation) = game.nations.iter().find(|n| n.color_id == chosen.order) else {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "stats",
                        "No nation with that color could be found.",
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        };
        let Some(player) = game.player(&nation.leader_identifier.id) else {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "stats",
                        "No player with that color could be found.",
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        };

        let owned = game
            .claims
            .iter()
            .filter(|c| c.identifier.id == nation.identifier.id)
            .count();
        let has_capital = game.claims.iter().any(|c| {
            c.identifier.id == nation.identifier.id
                && c.territory.territory_type == TerritoryType::Capital
        });
        let allowance = game.allowed_claim_amount(&nation.identifier.id, &bundle.adjacency);
        let total_players = game.players.len();
        let turn_pos = game
            .players
            .iter()
            .position(|p| p.identifier.id == player.identifier.id)
            .map(|i| i + 1);
        let turn_value = match turn_pos {
            Some(pos) => format!(
                "#{pos} of {total_players}{}",
                if pos == 1 { " (Current)" } else { "" }
            ),
            None => "-".to_owned(),
        };

        let mut embed = serenity::CreateEmbed::new()
            .color(chosen.argb() & 0x00FF_FFFF)
            .title(format!(
                "{} · {}",
                format_player_name(&game, ctx.cache(), &player.identifier.id, &player.name),
                to_title_case(&chosen.name)
            ))
            .description(format!("{map_title} · {}", game.mode.display_name()))
            .field(
                "Territories",
                format!(
                    "{owned}/{total_territories} ({})",
                    format_percent(owned, total_territories)
                ),
                true,
            )
            .field(
                "Claim Allowance",
                format!(
                    "{allowance} {}",
                    if allowance == 1 {
                        "territory"
                    } else {
                        "territories"
                    }
                ),
                true,
            )
            .field("Turn Position", turn_value, true)
            .field("Capital", if has_capital { "Intact" } else { "Lost" }, true);

        if game.is_feature_enabled(Feature::Alliances) {
            let mut allies: Vec<_> = game
                .allied_nation_ids(&nation.identifier.id)
                .into_iter()
                .filter_map(|id| game.nation(&id))
                .collect();
            allies.sort_by_key(|n| n.color_id);
            if allies.is_empty() {
                embed = embed.field("Allies", "None", true);
            } else {
                let ally_lines: Vec<String> = allies
                    .iter()
                    .map(|ally| {
                        let ally_color = game
                            .palette
                            .color_by_id(ally.color_id)
                            .map(|c| c.name.as_str())
                            .unwrap_or("Unknown");
                        let ally_name = game
                            .player(&ally.leader_identifier.id)
                            .map(|p| {
                                format_player_bold(&game, ctx.cache(), &p.identifier.id, &p.name)
                            })
                            .unwrap_or_else(|| "**Unknown**".to_owned());
                        format!("{ally_name} · {ally_color}")
                    })
                    .collect();
                embed = add_chunked_field(
                    embed,
                    &format!("Allies ({})", allies.len()),
                    &ally_lines,
                    "None",
                );
            }
        } else {
            embed = embed.field("Allies", "Disabled", true);
        }

        if game.is_feature_enabled(Feature::Analysis) {
            let board = risk_ai::FastBoard::from_game(&game, &bundle.adjacency);
            let eval = risk_ai::evaluate_board(&board, &game, &bundle.adjacency);
            let wp = eval.win_prob_for(&board, &nation.identifier.id);
            let pct = (wp * 100.0).round().clamp(0.0, 100.0) as i32;
            embed = embed.field(
                "Riskgine Win % (Beta)",
                format!("{}  **{pct}%**", risk_ai::format_win_bar(wp, 10)),
                false,
            );
        }

        embed = embed.footer(serenity::CreateEmbedFooter::new(&ctx.data().version));
        ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
            .await?;
        return Ok(());
    }

    let alliances_enabled = game.is_feature_enabled(Feature::Alliances);
    let campaign_enabled = game.is_feature_enabled(Feature::Campaign);
    let analysis_enabled = game.is_feature_enabled(Feature::Analysis);
    let analysis_eval = if analysis_enabled {
        let board = risk_ai::FastBoard::from_game(&game, &bundle.adjacency);
        let eval = risk_ai::evaluate_board(&board, &game, &bundle.adjacency);
        Some((board, eval))
    } else {
        None
    };
    let claimed_territories = game.claims.len();
    let mut mode_parts = vec![game.mode.display_name()];
    if alliances_enabled {
        mode_parts.push("Alliances");
    }
    if campaign_enabled {
        mode_parts.push("Campaign");
    }
    if analysis_enabled {
        mode_parts.push("Analysis");
    }
    let mode_label = mode_parts.join(" · ");
    let current_turn = match game.current_player() {
        Some(p) => {
            let label = format_player_name(&game, ctx.cache(), &p.identifier.id, &p.name);
            let cname = game
                .nation_by_leader(&p.identifier.id)
                .and_then(|n| game.palette.color_by_id(n.color_id))
                .map(|c| c.name.as_str());
            match cname {
                Some(c) => format!("{label} ({c})"),
                None => label,
            }
        }
        None => "-".to_owned(),
    };

    type StatRow = (usize, usize, String, String, bool, usize, Option<f32>);
    let mut rows: Vec<StatRow> = game
        .players
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let nation = game.nation_by_leader(&p.identifier.id);
            let count = nation
                .map(|n| {
                    game.claims
                        .iter()
                        .filter(|c| c.identifier.id == n.identifier.id)
                        .count()
                })
                .unwrap_or(0);
            let has_capital = nation.is_some_and(|n| {
                game.claims.iter().any(|c| {
                    c.identifier.id == n.identifier.id
                        && c.territory.territory_type == TerritoryType::Capital
                })
            });
            let cname = nation
                .and_then(|n| game.palette.color_by_id(n.color_id))
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Unknown".to_owned());
            let ally_count = if alliances_enabled {
                nation
                    .map(|n| game.allied_nation_ids(&n.identifier.id).len())
                    .unwrap_or(0)
            } else {
                0
            };
            let win_prob = analysis_eval.as_ref().and_then(|(board, eval)| {
                nation.map(|n| eval.win_prob_for(board, &n.identifier.id))
            });
            (
                count,
                idx + 1,
                format_player_bold(&game, ctx.cache(), &p.identifier.id, &p.name),
                cname,
                has_capital,
                ally_count,
                win_prob,
            )
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let lines: Vec<String> = rows
        .iter()
        .enumerate()
        .map(
            |(rank, (count, _, name, cname, has_capital, ally_count, win_prob))| {
                let t_word = if *count == 1 {
                    "territory"
                } else {
                    "territories"
                };
                let cap = if *has_capital {
                    "Capital"
                } else {
                    "No capital"
                };
                let mut line = format!(
                    "{}. {name} · {cname}: **{count}** {t_word} ({}) · {cap}",
                    rank + 1,
                    format_percent(*count, total_territories)
                );
                if alliances_enabled {
                    let a_word = if *ally_count == 1 { "ally" } else { "allies" };
                    line.push_str(&format!(" · {ally_count} {a_word}"));
                }
                if let Some(wp) = win_prob {
                    let pct = (*wp * 100.0).round().clamp(0.0, 100.0) as i32;
                    line.push_str(&format!(
                        "\n   {}  **{pct}% win**",
                        risk_ai::format_win_bar(*wp, 8)
                    ));
                }
                line
            },
        )
        .collect();

    let mut embed = serenity::CreateEmbed::new()
        .color(DEFAULT_BORDER_RGB)
        .title(format!("{map_title} · Standings"))
        .field("Mode", mode_label, true)
        .field(
            "Claimed",
            format!(
                "{claimed_territories} / {total_territories} ({})",
                format_percent(claimed_territories, total_territories)
            ),
            true,
        )
        .field("Current Turn", current_turn, true);
    embed = add_chunked_field(embed, "Standings", &lines, "*No active players.*");
    embed = embed.footer(serenity::CreateEmbedFooter::new(format!(
        "Use /stats color:<color> for player details · {}",
        ctx.data().version
    )));
    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

fn format_percent(part: usize, total: usize) -> String {
    if total == 0 {
        return "0.0%".to_owned();
    }
    format!("{:.1}%", (part as f64 * 100.0) / total as f64)
}

fn add_chunked_field(
    mut embed: serenity::CreateEmbed,
    title: &str,
    lines: &[String],
    empty_value: &str,
) -> serenity::CreateEmbed {
    const MAX_LEN: usize = 1024;
    if lines.is_empty() {
        return embed.field(title, empty_value, false);
    }
    let mut chunk = String::new();
    let mut current_title = title.to_owned();
    for raw in lines {
        let line = if raw.len() > MAX_LEN {
            format!("{}...", &raw[..MAX_LEN - 3])
        } else {
            raw.clone()
        };
        let extra = if chunk.is_empty() {
            line.len()
        } else {
            line.len() + 1
        };
        if chunk.len() + extra > MAX_LEN {
            embed = embed.field(current_title, std::mem::take(&mut chunk), false);
            current_title = format!("{title} (cont.)");
        }
        if !chunk.is_empty() {
            chunk.push('\n');
        }
        chunk.push_str(&line);
    }
    if !chunk.is_empty() {
        embed = embed.field(current_title, chunk, false);
    }
    embed
}

/// Leave the current game.
#[poise::command(slash_command, guild_only, aliases("forfeit"))]
pub async fn leave(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("leave", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let Some(leaving_raw) = game.player(&uid).map(|p| p.name.clone()) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "leave",
                    "You are not in the game, so you cannot leave it.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let leaving_bold = format_player_bold(&game, ctx.cache(), &uid, &leaving_raw);

    let before_leave = game.clone();
    game.remove_player(&uid)?;
    let bundle = if !game.map_codename.is_empty() {
        Some(ctx.data().service.load_map(&game.map_codename).await?)
    } else {
        None
    };
    let update_ev = if let Some(ref b) = bundle {
        Some(game.update(false, &b.adjacency)?)
    } else {
        None
    };
    let ended = game.phase == GamePhase::Ended
        || update_ev
            .as_ref()
            .is_some_and(|e| e.end_reason != EndReason::None);
    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "leave"),
            ended.then_some(update_ev.as_ref().map_or(EndReason::None, |e| e.end_reason)),
        )
        .await?;
    let mut summary = format!("{leaving_bold} has left the game.");
    let map_display = bundle
        .as_ref()
        .map(|b| b.rkm.display_name.as_str())
        .unwrap_or(&game.map_codename);
    risk_storage::record_active_replay_frame(
        &ctx.data().service.paths,
        &gid,
        &cid,
        map_display,
        &before_leave,
        &game,
        &uid,
        &leaving_raw,
        &format!("{leaving_raw} has left the game."),
    );
    let mut final_components = Vec::new();
    if ended {
        let _ = std::fs::remove_file(ctx.data().service.paths.auto_ping_file(&gid, &cid));
        let winner_name = game.players.front().map(|p| p.name.clone());
        if let Some(rid) =
            risk_storage::finalize_active_replay(&ctx.data().service.paths, &gid, &cid, winner_name)
        {
            summary.push_str(&format!(
                "\n\nReplay saved (7 days): `/replay id:{rid}` · `/replays`"
            ));
            crate::commands::replays::queue_replay_analysis(ctx.data(), &gid, &rid);
            final_components = crate::commands::replays::victory_buttons(&gid, &rid);
        }
    }

    let mut spec = build_turn_embed(
        &game,
        bundle
            .as_ref()
            .map(|b| b.rkm.display_name.as_str())
            .unwrap_or(""),
        update_ev.as_ref(),
        &summary,
        bundle.as_ref().map(|b| &b.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());
    let mention = turn_mention_for(ctx.data(), &gid, &spec, ended);
    let mut attachment = None;
    if !ended && !game.map_codename.is_empty() {
        let png = ctx.data().service.render_game(game).await?;
        let filename = spec
            .image_filename
            .clone()
            .unwrap_or_else(|| "map.png".to_owned());
        attachment = Some(serenity::CreateAttachment::bytes((*png).clone(), filename));
    }
    let _ = send_public_followup_with_components(
        ctx,
        Some("You have left the game."),
        mention,
        turn_spec_to_embed(&spec),
        attachment,
        final_components,
    )
    .await?;
    Ok(())
}
