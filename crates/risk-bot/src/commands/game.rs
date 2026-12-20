use poise::serenity_prelude as serenity;
use rand::rngs::OsRng;
use risk_core::{ClaimOverride, EndReason, Feature, GamePhase, StandardAttack, TerritoryType};
use risk_service::{
    build_turn_embed, parse_color, parse_territories, sanitize_error_message, to_title_case,
    DEFAULT_BORDER_RGB, MAX_PALETTE_BYTES,
};

use crate::commands::setup::PaletteChoice;
use crate::state::{guild_and_channel, make_error_embed, make_success_embed, BotError, Context};
use crate::util::{
    download_trusted_attachment, parse_rkp_or_preset, should_mention_on_turn, turn_spec_to_embed,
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
    let mut rng = OsRng;
    let claim_ev = match game.claim(
        &nation_id,
        &parsed,
        ov,
        &bundle.adjacency,
        &StandardAttack,
        &mut rng,
    ) {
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

    let update_ev = game.update(true, &bundle.adjacency)?;
    let ended = game.phase == GamePhase::Ended;
    if ended {
        ctx.data().service.delete_game(&gid, &cid)?;
        let _ = std::fs::remove_file(ctx.data().service.paths.auto_ping_file(&gid, &cid));
    } else {
        ctx.data().service.save_game(&gid, &game)?;
    }

    let summary = format!(
        "**{}** claimed {} free, won {}, defended {}.",
        claim_ev.leader.name,
        claim_ev.free_claims.len(),
        claim_ev.won_claims.len(),
        claim_ev.defended_claims.len()
    );
    let png = ctx.data().service.render_game(game.clone()).await?;
    let spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        Some(&update_ev),
        &summary,
        Some(&bundle.adjacency),
    );

    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("claim", "Claim successfully processed."))
            .ephemeral(true),
    )
    .await?;

    let mut msg = serenity::CreateMessage::new()
        .embed(turn_spec_to_embed(&spec))
        .add_file(serenity::CreateAttachment::bytes(
            (*png).clone(),
            spec.image_filename.unwrap_or_else(|| "map.png".to_owned()),
        ));
    if !ended {
        if let Some(active_id) = spec.active_player_id {
            if let Ok(gid_num) = gid.parse::<u64>() {
                if should_mention_on_turn(ctx.data(), gid_num) {
                    msg = msg.content(format!("<@{active_id}> it is your turn."));
                }
            }
        }
    }
    ctx.channel_id().send_message(ctx.http(), msg).await?;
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
    let update_ev = game.update(true, &bundle.adjacency)?;
    let ended = game.phase == GamePhase::Ended;
    if ended {
        ctx.data().service.delete_game(&gid, &cid)?;
    } else {
        ctx.data().service.save_game(&gid, &game)?;
    }

    let summary = update_ev
        .previous
        .as_ref()
        .map(|p| format!("**{}** was skipped.", p.name))
        .unwrap_or_else(|| "Turn skipped.".to_owned());
    let spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        Some(&update_ev),
        &summary,
        Some(&bundle.adjacency),
    );

    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("skip", "Player successfully skipped."))
            .ephemeral(true),
    )
    .await?;

    let mut msg = serenity::CreateMessage::new().embed(turn_spec_to_embed(&spec));
    if !ended {
        let png = ctx.data().service.render_game(game).await?;
        msg = msg.add_file(serenity::CreateAttachment::bytes(
            (*png).clone(),
            spec.image_filename.unwrap_or_else(|| "map.png".to_owned()),
        ));
        if let Some(active_id) = spec.active_player_id {
            if let Ok(gid_num) = gid.parse::<u64>() {
                if should_mention_on_turn(ctx.data(), gid_num) {
                    msg = msg.content(format!("<@{active_id}> it is your turn."));
                }
            }
        }
    }
    ctx.channel_id().send_message(ctx.http(), msg).await?;
    Ok(())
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
    let spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        None,
        "",
        Some(&bundle.adjacency),
    );

    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("turn", "The current turn is below."))
            .ephemeral(true),
    )
    .await?;

    ctx.channel_id()
        .send_message(
            ctx.http(),
            serenity::CreateMessage::new()
                .embed(turn_spec_to_embed(&spec))
                .add_file(serenity::CreateAttachment::bytes(
                    (*png).clone(),
                    spec.image_filename.unwrap_or_else(|| "map.png".to_owned()),
                )),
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
        palette.as_ref().map(PaletteChoice::as_str),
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
    ctx.data().service.save_game(&gid, &game)?;

    let fonts_dir = ctx.data().service.paths.fonts_dir();
    let pal_clone = next_pal.clone();
    let png = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        let mut typo = risk_render::TypographyEngine::new(&fonts_dir);
        let (w, h, rgba) = risk_render::render_palette_display(&pal_clone, &mut typo);
        risk_render::encode_png(w, h, &rgba).map_err(|e| e.to_string())
    })
    .await??;

    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("palette", "Received command request."))
            .ephemeral(true),
    )
    .await?;
    ctx.channel_id()
        .send_message(
            ctx.http(),
            serenity::CreateMessage::new()
                .embed(
                    make_success_embed(
                        "palette",
                        &format!(
                            "The palette was successfully updated to **{}**.",
                            next_pal.name
                        ),
                    )
                    .image("attachment://palette-display.png"),
                )
                .add_file(serenity::CreateAttachment::bytes(
                    png,
                    "palette-display.png",
                )),
        )
        .await?;
    Ok(())
}

/// Show statistics about the current game and players.
#[poise::command(slash_command, guild_only)]
pub async fn stats(
    ctx: Context<'_>,
    #[description = "Optional player color for details"] color: Option<String>,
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
                    "The game must be in an active state to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let bundle = ctx.data().service.load_map(&game.map_codename).await?;

    if let Some(color_str) = color.filter(|s| !s.trim().is_empty()) {
        let Some(chosen) = parse_color(&color_str, &game.palette) else {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("stats", "Unknown color."))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        };
        let Some(nation) = game.nations.iter().find(|n| n.color_id == chosen.order) else {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("stats", "No nation with that color."))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        };
        let Some(player) = game.player(&nation.leader_identifier.id) else {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("stats", "Player not found."))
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
        let capital = game
            .claims
            .iter()
            .find(|c| {
                c.identifier.id == nation.identifier.id
                    && c.territory.territory_type == TerritoryType::Capital
            })
            .map(|c| c.territory.identity.raw_value.as_str())
            .unwrap_or("None");
        let allowance = game.allowed_claim_amount(&nation.identifier.id, &bundle.adjacency);
        let pos = game
            .players
            .iter()
            .position(|p| p.identifier.id == player.identifier.id)
            .map(|i| i + 1)
            .unwrap_or(0);
        let allies = game.allied_nation_ids(&nation.identifier.id);
        let ally_text = if !game.is_feature_enabled(Feature::Alliances) {
            "Disabled".to_owned()
        } else if allies.is_empty() {
            "None".to_owned()
        } else {
            allies
                .iter()
                .filter_map(|id| {
                    let n = game.nation(id)?;
                    game.player(&n.leader_identifier.id).map(|p| p.name.clone())
                })
                .collect::<Vec<_>>()
                .join(", ")
        };

        let embed = serenity::CreateEmbed::new()
            .color(chosen.argb() & 0x00FF_FFFF)
            .title(format!("{} · {}", player.name, to_title_case(&chosen.name)))
            .description(format!(
                "{} · {}",
                bundle.rkm.display_name,
                game.mode.display_name()
            ))
            .field("Territories", owned.to_string(), true)
            .field("Claim Allowance", allowance.to_string(), true)
            .field("Turn Position", format!("#{pos}"), true)
            .field("Capital", capital, true)
            .field("Allies", ally_text, false)
            .footer(serenity::CreateEmbedFooter::new(&ctx.data().version));
        ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
            .await?;
        return Ok(());
    }

    let mut rows: Vec<(usize, usize, String, String)> = game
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
            let cname = nation
                .and_then(|n| game.palette.color_by_id(n.color_id))
                .map(|c| c.name.clone())
                .unwrap_or_default();
            (count, idx, p.name.clone(), cname)
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let standings = rows
        .iter()
        .enumerate()
        .map(|(rank, (count, _, name, cname))| {
            format!("{}. **{name}** ({cname}) — {count}", rank + 1)
        })
        .collect::<Vec<_>>()
        .join("\n");

    let embed = serenity::CreateEmbed::new()
        .color(DEFAULT_BORDER_RGB)
        .title(format!("{} · Standings", bundle.rkm.display_name))
        .field("Mode", game.mode.display_name(), true)
        .field(
            "Claimed",
            format!("{}/{}", game.claims.len(), bundle.rkm.vertices.len()),
            true,
        )
        .field(
            "Current Turn",
            game.current_player()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "None".to_owned()),
            true,
        )
        .field("Standings", standings, false)
        .footer(serenity::CreateEmbedFooter::new(format!(
            "Use /stats color:<color> for player details · {}",
            ctx.data().version
        )));
    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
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
    let Some(leaving_name) = game.player(&uid).map(|p| p.name.clone()) else {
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
    if ended {
        ctx.data().service.delete_game(&gid, &cid)?;
        let _ = std::fs::remove_file(ctx.data().service.paths.auto_ping_file(&gid, &cid));
    } else {
        ctx.data().service.save_game(&gid, &game)?;
    }

    let spec = build_turn_embed(
        &game,
        bundle
            .as_ref()
            .map(|b| b.rkm.display_name.as_str())
            .unwrap_or(""),
        update_ev.as_ref(),
        &format!("**{leaving_name}** has left the game."),
        bundle.as_ref().map(|b| &b.adjacency),
    );
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("leave", "You have left the game."))
            .ephemeral(true),
    )
    .await?;

    let mut msg = serenity::CreateMessage::new().embed(turn_spec_to_embed(&spec));
    if !ended && !game.map_codename.is_empty() {
        let png = ctx.data().service.render_game(game).await?;
        msg = msg.add_file(serenity::CreateAttachment::bytes(
            (*png).clone(),
            spec.image_filename.unwrap_or_else(|| "map.png".to_owned()),
        ));
    }
    ctx.channel_id().send_message(ctx.http(), msg).await?;
    Ok(())
}
