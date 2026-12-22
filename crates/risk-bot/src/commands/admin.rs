use poise::serenity_prelude as serenity;
use risk_core::{EndReason, GamePhase};
use risk_map::{
    decode_any_map, Alignment, AnyMap, HorizontalAlignment, RkmMetadata, VerticalAlignment,
};
use risk_service::{
    build_turn_embed, parse_color, parse_hex_color, DEFAULT_BORDER_RGB, MAX_MAP_BYTES,
};
use risk_storage::{
    read_json, write_bytes_atomic, write_json_atomic, AutomaticPingConfig, BotConfig, Interval,
    NameStyleConfig, ServerConfig,
};

use crate::state::{guild_and_channel, make_error_embed, make_success_embed, BotError, Context};
use crate::util::{
    annotate_turn_spec_handles, download_trusted_attachment, format_player_bold,
    send_public_followup, send_public_followup_with_components, turn_mention_for,
    turn_spec_to_embed,
};

#[derive(poise::ChoiceParameter)]
pub enum PingServiceChoice {
    #[name = "Automatic turn reminders"]
    PingService,
}

#[derive(poise::ChoiceParameter)]
pub enum ServiceActionChoice {
    #[name = "Enable reminders"]
    Enable,
    #[name = "Disable reminders"]
    Disable,
    #[name = "Adjust interval"]
    Adjust,
    #[name = "View status"]
    Status,
}

#[derive(poise::ChoiceParameter)]
pub enum ServerConfigItem {
    #[name = "Kick players who leave the server"]
    KickOnServerExit,
    #[name = "Mention the next player on their turn"]
    MentionOnTurn,
    #[name = "Allow this server's rounds to train Riskgine"]
    AllowTrainingData,
}

#[derive(poise::ChoiceParameter)]
pub enum BotConfigItem {
    #[name = "Register slash commands on startup"]
    RegisterCommandsOnStartup,
    #[name = "Community server invite (shown in /help)"]
    UpstreamInvite,
}

#[derive(poise::ChoiceParameter)]
pub enum VAlignChoice {
    #[name = "TOP"]
    Top,
    #[name = "MIDDLE"]
    Middle,
    #[name = "BOTTOM"]
    Bottom,
}

#[derive(poise::ChoiceParameter)]
pub enum HAlignChoice {
    #[name = "LEFT"]
    Left,
    #[name = "CENTER"]
    Center,
    #[name = "RIGHT"]
    Right,
}

#[derive(poise::ChoiceParameter)]
pub enum AvailabilityChoice {
    #[name = "AVAILABLE"]
    Available,
    #[name = "COMING_SOON"]
    ComingSoon,
    #[name = "RESTRICTED"]
    Restricted,
    #[name = "UNAVAILABLE"]
    Unavailable,
}

#[derive(poise::ChoiceParameter)]
pub enum FlavorChoice {
    #[name = "OFFICIAL"]
    Official,
    #[name = "COMMUNITY"]
    Community,
}

/// Forcibly remove a player from the current game.
#[poise::command(slash_command, guild_only, default_member_permissions = "KICK_MEMBERS")]
pub async fn kick(
    ctx: Context<'_>,
    #[description = "Color of the player to kick"] color: String,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("kick", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let Some(chosen) = parse_color(&color, &game.palette).cloned() else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("kick", "Color not found."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let Some(leader_id) = game
        .nations
        .iter()
        .find(|n| n.color_id == chosen.order)
        .map(|n| n.leader_identifier.id.clone())
    else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("kick", "No nation with that color."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let kicked_name = game
        .player(&leader_id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Player".to_owned());
    let kicked_bold = format_player_bold(&game, ctx.cache(), &leader_id, &kicked_name);

    let before_kick = game.clone();
    game.remove_player(&leader_id)?;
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
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "kick"),
            ended.then_some(
                update_ev
                    .as_ref()
                    .map_or(risk_core::EndReason::None, |e| e.end_reason),
            ),
        )
        .await?;
    let mut summary = format!("{kicked_bold} has been kicked from the game.");
    let map_display = bundle
        .as_ref()
        .map(|b| b.rkm.display_name.as_str())
        .unwrap_or(&game.map_codename);
    risk_storage::record_active_replay_frame(
        &ctx.data().service.paths,
        &gid,
        &cid,
        map_display,
        &before_kick,
        &game,
        &leader_id,
        &kicked_name,
        &format!("{kicked_name} has been kicked from the game."),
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
    if bundle.is_some() {
        let png = ctx.data().service.render_game(game).await?;
        let filename = spec
            .image_filename
            .clone()
            .unwrap_or_else(|| "map.png".to_owned());
        attachment = Some(serenity::CreateAttachment::bytes((*png).clone(), filename));
    }
    let _ = send_public_followup_with_components(
        ctx,
        Some("You have kicked a player from the game."),
        mention,
        turn_spec_to_embed(&spec),
        attachment,
        final_components,
    )
    .await?;
    Ok(())
}

/// End an active game in the current channel.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn end(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let existing_game = ctx.data().service.load_game(&gid, &cid)?;
    if ctx.data().service.delete_game(&gid, &cid).await? {
        let _ = std::fs::remove_file(ctx.data().service.paths.auto_ping_file(&gid, &cid));
        let mut desc = "The game has been ended.".to_owned();
        let mut final_components = Vec::new();
        if let Some(rid) =
            risk_storage::finalize_active_replay(&ctx.data().service.paths, &gid, &cid, None)
        {
            desc.push_str(&format!(
                "\n\nReplay saved (7 days): `/replay id:{rid}` · `/replays`"
            ));
            final_components = crate::commands::replays::victory_buttons(&gid, &rid);
        }
        let mut embed = serenity::CreateEmbed::new()
            .color(DEFAULT_BORDER_RGB)
            .title("Game Ended")
            .description(desc);
        let mut attachment = None;
        if let Some(game) = existing_game.filter(|g| !g.map_codename.is_empty()) {
            if let Ok(png) = ctx.data().service.render_game(game).await {
                embed = embed.image("attachment://map.png");
                attachment = Some(serenity::CreateAttachment::bytes((*png).clone(), "map.png"));
            }
        }
        let _ = send_public_followup_with_components(
            ctx,
            Some("You have ended the game."),
            None,
            embed,
            attachment,
            final_components,
        )
        .await?;
    } else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "end",
                    "There isn't an active round in this channel to end.",
                ))
                .ephemeral(true),
        )
        .await?;
    }
    Ok(())
}

/// Toggle Riskgine (Beta, Experimental) realtime analysis on the current game.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn analysis(
    ctx: Context<'_>,
    #[description = "Force realtime analysis on or off (omitting toggles it)"] enabled: Option<
        bool,
    >,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "analysis",
                    "There isn't an active round in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if game.phase == GamePhase::Ended {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("analysis", "That game has already ended."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let next = enabled.unwrap_or(!game.is_feature_enabled(risk_core::Feature::Analysis));
    game.set_feature_enabled(risk_core::Feature::Analysis, next);
    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "analysis"),
            None,
        )
        .await?;

    let state_word = if next { "enabled" } else { "disabled" };
    let msg = format!(
        "Riskgine (Beta, Experimental) realtime analysis is now **{state_word}** for this game."
    );
    send_public_followup(
        ctx,
        Some(&format!("Realtime analysis {state_word}.")),
        None,
        make_success_embed("analysis", &msg),
        None,
    )
    .await?;
    Ok(())
}

/// Enable, disable, adjust or view automatic turn reminders.
#[poise::command(slash_command, guild_only, default_member_permissions = "MANAGE_GUILD")]
pub async fn services(
    ctx: Context<'_>,
    #[description = "Service"] _service: PingServiceChoice,
    #[description = "Action"] action: ServiceActionChoice,
    #[description = "Target channel (defaults to current)"] channel: Option<serenity::Channel>,
    #[description = "Reminder interval (e.g. 30m, 4h, 7d)"] interval: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, current_cid) = guild_and_channel(ctx)?;
    let target_cid = channel
        .map(|c| c.id().get().to_string())
        .unwrap_or(current_cid);
    let cfg_path = ctx.data().service.paths.auto_ping_file(&gid, &target_cid);

    let msg = match action {
        ServiceActionChoice::Status => match read_json::<AutomaticPingConfig>(&cfg_path) {
            Ok(cfg) => format!(
                "Enabled: **{}**\nInterval: **{}m**",
                cfg.enabled,
                cfg.interval.as_minutes()
            ),
            Err(_) => "Automatic reminders are not configured for that channel.".to_owned(),
        },
        ServiceActionChoice::Disable => {
            let _ = std::fs::remove_file(&cfg_path);
            "Automatic reminders disabled.".to_owned()
        }
        ServiceActionChoice::Enable | ServiceActionChoice::Adjust => {
            let iv = if let Some(s) = interval {
                Interval::parse(&s)
                    .ok_or("Invalid interval. Use e.g. `30m`, `4h`, `7d`.")?
                    .clamp_to_ping_bounds()
            } else if matches!(action, ServiceActionChoice::Adjust) {
                ctx.send(
                    poise::CreateReply::default()
                        .embed(make_error_embed("services", "An interval is required."))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            } else {
                Interval::DEFAULT
            };
            let cfg = AutomaticPingConfig {
                group_id: gid.clone(),
                identifier: risk_core::StringId::new(target_cid),
                enabled: true,
                interval: iv,
                last_ping: Some(risk_core::LegacyInstant::now()),
            };
            let mention_note = gid
                .parse::<u64>()
                .ok()
                .filter(|g| crate::util::should_mention_on_turn(ctx.data(), *g))
                .map(|_| "")
                .unwrap_or(
                    "\nTip: instant per-turn pings are off (`mentionOnTurn: false`). Enable with `/config server item:\"Mention the next player on their turn\" enabled:True`.",
                );
            write_json_atomic(&cfg_path, &cfg)?;
            format!(
                "Automatic reminders enabled (**{}m**).{mention_note}",
                iv.as_minutes()
            )
        }
    };

    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("services", &msg))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// View or change this server's settings and owner-only bot settings.
#[poise::command(slash_command, guild_only, subcommands("server", "bot", "view"))]
pub async fn config(_ctx: Context<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Update a server setting (requires Manage Server).
#[poise::command(slash_command, guild_only)]
pub async fn server(
    ctx: Context<'_>,
    #[description = "Setting to change"] item: ServerConfigItem,
    #[description = "Enable or disable"] enabled: bool,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let has_manage = ctx
        .author_member()
        .await
        .and_then(|m| m.permissions)
        .is_some_and(|p| p.manage_guild());
    if !has_manage {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "config",
                    "Requires Manage Server permission.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let gid = ctx.guild_id().ok_or("Guild only")?.get();
    let path = ctx.data().service.paths.server_config_file(gid);
    let mut cfg =
        read_json::<ServerConfig>(&path).unwrap_or_else(|_| ServerConfig::default_for(gid));
    let state_word = if enabled { "enabled" } else { "disabled" };
    let status_msg = match item {
        ServerConfigItem::KickOnServerExit => {
            cfg.kick_on_server_exit = enabled;
            format!("**kickOnServerExit** is now `{state_word}`.")
        }
        ServerConfigItem::MentionOnTurn => {
            cfg.mention_on_turn = enabled;
            format!("**mentionOnTurn** is now `{state_word}`.")
        }
        ServerConfigItem::AllowTrainingData => {
            cfg.allow_training_data = enabled;
            if enabled {
                "**allowTrainingData** is now `enabled` — finished rounds in this server may be used to train Riskgine.".to_owned()
            } else {
                "**allowTrainingData** is now `disabled` — finished rounds in this server will NOT be used to train Riskgine.".to_owned()
            }
        }
    };
    {
        let _eligibility = risk_storage::expert::ELIGIBILITY
            .write()
            .map_err(|_| "Research eligibility lock failed.")?;
        write_json_atomic(&path, &cfg)?;
    }
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("config", &status_msg))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Owner only. Train Riskgine locally on consented replays and write only a weights artifact.
#[poise::command(slash_command)]
pub async fn train(
    ctx: Context<'_>,
    #[description = "Save trained weights locally if validation improves (default: preview)"] apply: Option<
        bool,
    >,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let apply = apply.unwrap_or(false);
    if !ctx.data().is_owner(ctx.author().id.get()) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("train", "Owner only."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let paths = ctx.data().service.paths.clone();
    let result =
        tokio::task::spawn_blocking(move || risk_ai::train::train_from_paths(&paths, apply))
            .await
            .map_err(|e| format!("Training task panicked: {e}"))?;
    match result {
        Ok(outcome) => {
            let msg = format!(
                "Riskgine training completed locally.\n\
                 - Games used: **{}** ({} inputs skipped)\n\
                 - Positions: **{}** | Move samples: **{}**\n\
                 - Train loss: `{:.4}` -> `{:.4}`\n\
                 - Validation loss: {}\n\
                 - Training sources: {}\n\
                 - Held-out sources: {}\n\
                 - Improved: **{}** | Saved weights: **{}**\n\
                 - Only the weights-only artifact is written; no replays, boards, or player data are uploaded.",
                outcome.replays_used,
                outcome.replays_skipped,
                outcome.positions,
                outcome.move_samples,
                outcome.train_loss_before,
                outcome.train_loss_after,
                if outcome.independent_validation {
                    format!("`{:.4}` → `{:.4}`", outcome.validation_loss_before, outcome.validation_loss_after)
                } else {
                    "unavailable (requires a separate game)".to_owned()
                },
                outcome.sources,
                outcome.held_out_sources,
                outcome.improved,
                if outcome.applied {
                    outcome
                        .artifact_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "yes".to_owned())
                } else {
                    "no (preview or validation did not improve)".to_owned()
                }
            );
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_success_embed("train", &msg))
                    .ephemeral(true),
            )
            .await?;
        }
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("train", &e))
                    .ephemeral(true),
            )
            .await?;
        }
    }
    Ok(())
}

/// Owner only. Benchmark this host locally and refresh the cached RAC search profile.
#[poise::command(slash_command)]
pub async fn calibrate(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !ctx.data().is_owner(ctx.author().id.get()) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("calibrate", "Owner only."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let paths = ctx.data().service.paths.clone();
    let result = tokio::task::spawn_blocking(move || risk_ai::calibrate_and_save(&paths))
        .await
        .map_err(|e| format!("Calibration task panicked: {e}"))?;
    match result {
        Ok(profile) => {
            if let Ok(mut slot) = ctx.data().calibration.write() {
                *slot = profile.clone();
            }
            let msg = format!(
                "Local Adaptive Calibration (RAC) complete.\n\
                 - Evaluator throughput: **{:.0} evals/s**\n\
                 - Speed factor: `{:.2}x` | Iteration scale: `{:.2}x` | Budget scale: `{:.2}x`\n\
                 - Suggested MCTS TT entries: **{}**\n\
                 - Cached locally at `res/config/riskgine/calibration.json`.\n\
                 - No hardware identifiers, replays, or player data are uploaded.",
                profile.evals_per_sec,
                profile.speed_factor,
                profile.iteration_scale,
                profile.budget_scale,
                profile.tt_entries
            );
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_success_embed("calibrate", &msg))
                    .ephemeral(true),
            )
            .await?;
        }
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("calibrate", &e))
                    .ephemeral(true),
            )
            .await?;
        }
    }
    Ok(())
}

/// Update an owner-only bot setting.
#[poise::command(slash_command, guild_only)]
pub async fn bot(
    ctx: Context<'_>,
    #[description = "Setting to change"] item: BotConfigItem,
    #[description = "Enable or disable"] enabled: Option<bool>,
    #[description = "Community invite URL (blank resets to env default)"] invite: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !ctx.data().is_owner(ctx.author().id.get()) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("config", "Owner only."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let path = ctx.data().service.paths.bot_config_file();
    let mut cfg = read_json::<BotConfig>(&path).unwrap_or_default();
    let status_msg = match item {
        BotConfigItem::RegisterCommandsOnStartup => {
            let Some(val) = enabled else {
                ctx.send(
                    poise::CreateReply::default()
                        .embed(make_error_embed(
                            "config",
                            "Please set `enabled` to `True` or `False`.",
                        ))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            cfg.register_commands_on_startup = val;
            format!(
                "**registerCommandsOnStartup** is now `{}`.",
                if val { "enabled" } else { "disabled" }
            )
        }
        BotConfigItem::UpstreamInvite => {
            cfg.upstream_invite = invite.unwrap_or_default().trim().to_owned();
            if cfg.upstream_invite.is_empty() {
                "**upstreamInvite** reset to env default.".to_owned()
            } else {
                format!("**upstreamInvite** updated to `{}`.", cfg.upstream_invite)
            }
        }
    };
    write_json_atomic(&path, &cfg)?;
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("config", &status_msg))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// View current configuration.
#[poise::command(slash_command, guild_only)]
pub async fn view(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let gid = ctx.guild_id().ok_or("Guild only")?.get();
    let cfg = read_json::<ServerConfig>(&ctx.data().service.paths.server_config_file(gid))
        .unwrap_or_else(|_| ServerConfig::default_for(gid));
    let mut desc = format!(
        "**kickOnServerExit:** `{}`\n**mentionOnTurn:** `{}`\n**allowTrainingData:** `{}`{}",
        cfg.kick_on_server_exit,
        cfg.mention_on_turn,
        cfg.allow_training_data,
        if cfg.allow_training_data {
            ""
        } else {
            " (opted out of Riskgine training)"
        },
    );
    if ctx.data().is_owner(ctx.author().id.get()) {
        let bot_cfg =
            read_json::<BotConfig>(&ctx.data().service.paths.bot_config_file()).unwrap_or_default();
        desc.push_str(&format!(
            "\n\n**registerCommandsOnStartup:** `{}`\n**upstreamInvite:** `{}`",
            bot_cfg.register_commands_on_startup,
            if bot_cfg.upstream_invite.is_empty() {
                "(env default)"
            } else {
                &bot_cfg.upstream_invite
            }
        ));
    }
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("config", &desc))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Owner only. Add a new .rkm map to the game.
#[poise::command(slash_command, default_member_permissions = "ADMINISTRATOR")]
pub async fn addmap(
    ctx: Context<'_>,
    #[description = ".rkm or .rsm map file"] file: serenity::Attachment,
    #[description = "Vertical UI alignment"] vertical_align: VAlignChoice,
    #[description = "Horizontal UI alignment"] horizontal_align: HAlignChoice,
    #[description = "Overwrite existing map"] overwrite: Option<bool>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !ctx.data().is_owner(ctx.author().id.get()) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("addmap", "Owner only."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let bytes =
        download_trusted_attachment(&ctx.data().http_client, &file.url, MAX_MAP_BYTES).await?;
    let decoded = decode_any_map(&bytes)?;
    let is_rsm = matches!(decoded, AnyMap::Rsm(_));
    let rkm = decoded.to_rkm_map();
    if rkm.codename.contains('/') || rkm.codename.contains('\\') || rkm.codename.contains("..") {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("addmap", "Invalid map codename."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let map_path = if is_rsm {
        ctx.data().service.paths.rsm_map_file(&rkm.codename)
    } else {
        ctx.data().service.paths.map_file(&rkm.codename)
    };
    let meta_path = ctx.data().service.paths.map_metadata_file(&rkm.codename);
    let replacing = map_path.exists()
        || ctx
            .data()
            .service
            .paths
            .find_map_file(&rkm.codename)
            .exists()
        || meta_path.exists();
    if replacing && !overwrite.unwrap_or(false) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "addmap",
                    "A map with that name already exists.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if replacing {
        if let Some(conflict) = find_save_conflict(&ctx.data().service.paths.saves_dir(), &rkm) {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("addmap", &conflict))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    }

    let meta = RkmMetadata {
        flavor: "COMMUNITY".to_owned(),
        availability: "COMING_SOON".to_owned(),
        alignment: Alignment {
            vertical: match vertical_align {
                VAlignChoice::Top => VerticalAlignment::Top,
                VAlignChoice::Middle => VerticalAlignment::Middle,
                VAlignChoice::Bottom => VerticalAlignment::Bottom,
            },
            horizontal: match horizontal_align {
                HAlignChoice::Left => HorizontalAlignment::Left,
                HAlignChoice::Center => HorizontalAlignment::Center,
                HAlignChoice::Right => HorizontalAlignment::Right,
            },
        },
        autogen_title: true,
    };
    let prev_meta = std::fs::read(&meta_path).ok();
    write_json_atomic(&meta_path, &meta)?;
    if let Err(err) = write_bytes_atomic(&map_path, &bytes) {
        match prev_meta {
            Some(old) => {
                let _ = write_bytes_atomic(&meta_path, &old);
            }
            None => {
                let _ = std::fs::remove_file(&meta_path);
            }
        }
        return Err(err.into());
    }
    ctx.data().service.invalidate_map_catalog();

    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed(
                "addmap",
                &format!(
                    "Successfully added map: **{}**\nOverwritten: **{replacing}**\nFlavor: **COMMUNITY**\nAvailability: **COMING_SOON**",
                    rkm.display_name
                ),
            ))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Checks up to 1,024 saved games before overwriting a map, matching `AddMap.findSaveConflict`.
fn find_save_conflict(saves_dir: &std::path::Path, map: &risk_map::RkmMap) -> Option<String> {
    const MAX_SAVES_TO_CHECK: usize = 1024;
    if !saves_dir.is_dir() {
        return None;
    }
    let identities: std::collections::HashSet<&str> =
        map.vertices.iter().map(|v| v.id.as_str()).collect();
    let mut checked = 0usize;
    let Ok(groups) = std::fs::read_dir(saves_dir) else {
        return None;
    };
    for group in groups.flatten() {
        let gp = group.path();
        if !gp.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&gp) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            checked += 1;
            if checked > MAX_SAVES_TO_CHECK {
                return Some(format!(
                    "Cannot overwrite the map because more than {MAX_SAVES_TO_CHECK} saves need to be checked."
                ));
            }
            let Ok(save) = read_json::<risk_core::LegacySave>(&path) else {
                continue;
            };
            if !save.map_codename.eq_ignore_ascii_case(&map.codename) {
                continue;
            }
            for claim in &save.claims {
                let tid = claim.territory.identity.raw_value.as_str();
                if !identities.contains(tid) {
                    return Some(format!(
                        "Cannot overwrite the map because an existing save claims a territory missing from the replacement ({tid})."
                    ));
                }
            }
        }
    }
    None
}

/// Owner only. Adjust metadata for an existing map.
#[poise::command(
    slash_command,
    default_member_permissions = "ADMINISTRATOR",
    subcommands("alignment", "availability", "flavor")
)]
pub async fn adjustmap(_ctx: Context<'_>) -> Result<(), BotError> {
    Ok(())
}

#[poise::command(slash_command)]
pub async fn alignment(
    ctx: Context<'_>,
    map: String,
    vertical_align: VAlignChoice,
    horizontal_align: HAlignChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !ctx.data().is_owner(ctx.author().id.get()) {
        return Ok(());
    }
    let path = ctx.data().service.paths.map_metadata_file(&map);
    let mut meta: RkmMetadata = read_json(&path)?;
    meta.alignment = Alignment {
        vertical: match vertical_align {
            VAlignChoice::Top => VerticalAlignment::Top,
            VAlignChoice::Middle => VerticalAlignment::Middle,
            VAlignChoice::Bottom => VerticalAlignment::Bottom,
        },
        horizontal: match horizontal_align {
            HAlignChoice::Left => HorizontalAlignment::Left,
            HAlignChoice::Center => HorizontalAlignment::Center,
            HAlignChoice::Right => HorizontalAlignment::Right,
        },
    };
    write_json_atomic(&path, &meta)?;
    ctx.data().service.invalidate_map_catalog();
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("adjustmap", "Alignment updated."))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

#[poise::command(slash_command)]
pub async fn availability(
    ctx: Context<'_>,
    map: String,
    availability: AvailabilityChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !ctx.data().is_owner(ctx.author().id.get()) {
        return Ok(());
    }
    let path = ctx.data().service.paths.map_metadata_file(&map);
    let mut meta: RkmMetadata = read_json(&path)?;
    meta.availability = match availability {
        AvailabilityChoice::Available => "AVAILABLE",
        AvailabilityChoice::ComingSoon => "COMING_SOON",
        AvailabilityChoice::Restricted => "RESTRICTED",
        AvailabilityChoice::Unavailable => "UNAVAILABLE",
    }
    .to_owned();
    write_json_atomic(&path, &meta)?;
    ctx.data().service.invalidate_map_catalog();
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("adjustmap", "Availability updated."))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

#[poise::command(slash_command)]
pub async fn flavor(ctx: Context<'_>, map: String, flavor: FlavorChoice) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !ctx.data().is_owner(ctx.author().id.get()) {
        return Ok(());
    }
    let path = ctx.data().service.paths.map_metadata_file(&map);
    let mut meta: RkmMetadata = read_json(&path)?;
    meta.flavor = match flavor {
        FlavorChoice::Official => "OFFICIAL",
        FlavorChoice::Community => "COMMUNITY",
    }
    .to_owned();
    write_json_atomic(&path, &meta)?;
    ctx.data().service.invalidate_map_catalog();
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("adjustmap", "Flavor updated."))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Owner only. Set the bot's display name style across servers.
#[poise::command(
    slash_command,
    default_member_permissions = "ADMINISTRATOR",
    subcommands("set", "reset")
)]
pub async fn namestyle(_ctx: Context<'_>) -> Result<(), BotError> {
    Ok(())
}

#[poise::command(slash_command)]
pub async fn set(
    ctx: Context<'_>,
    font: u8,
    effect: u8,
    color: String,
    second_color: Option<String>,
) -> Result<(), BotError> {
    if !ctx.data().is_owner(ctx.author().id.get()) {
        ctx.say("Owner only.").await?;
        return Ok(());
    }
    let mut colors = vec![parse_hex_color(&color)?];
    if let Some(sc) = second_color {
        colors.push(parse_hex_color(&sc)?);
    }
    let style = NameStyleConfig {
        font: Some(font),
        effect: Some(effect),
        colors: Some(colors),
    };
    style.validate()?;
    ctx.defer_ephemeral().await?;
    let _guard = ctx.data().name_style_lock.lock().await;
    write_json_atomic(&ctx.data().service.paths.name_style_file(), &style)?;
    if let Ok(mut saved) = ctx.data().saved_name_style.write() {
        *saved = Some(style.clone());
    }
    ctx.say("Updating the bot's name style across servers…")
        .await?;
    let res = crate::services::rollout_name_style(ctx.data(), ctx.cache(), &style).await;
    ctx.say(format!(
        "Name style updated: {} updated, {} missing permission, {} unavailable, {} failed.",
        res.updated, res.missing_permission, res.unavailable, res.failed
    ))
    .await?;
    Ok(())
}

#[poise::command(slash_command)]
pub async fn reset(ctx: Context<'_>) -> Result<(), BotError> {
    if !ctx.data().is_owner(ctx.author().id.get()) {
        ctx.say("Owner only.").await?;
        return Ok(());
    }
    ctx.defer_ephemeral().await?;
    let _guard = ctx.data().name_style_lock.lock().await;
    let style = NameStyleConfig::reset();
    write_json_atomic(&ctx.data().service.paths.name_style_file(), &style)?;
    if let Ok(mut saved) = ctx.data().saved_name_style.write() {
        *saved = Some(style.clone());
    }
    ctx.say("Resetting the bot's name style across servers…")
        .await?;
    let res = crate::services::rollout_name_style(ctx.data(), ctx.cache(), &style).await;
    ctx.say(format!(
        "Name style reset: {} updated, {} missing permission, {} unavailable, {} failed.",
        res.updated, res.missing_permission, res.unavailable, res.failed
    ))
    .await?;
    Ok(())
}
