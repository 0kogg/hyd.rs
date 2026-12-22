use poise::serenity_prelude as serenity;
use risk_core::{AllianceStatus, EndReason, Feature};
use risk_service::{parse_territories, sanitize_error_message, DEFAULT_BORDER_RGB};

use crate::state::{guild_and_channel, make_error_embed, BotError, Context};
use crate::util::{
    format_player_bold, format_player_name, send_public_followup,
    send_public_followup_with_components,
};

/// Form or request an alliance with another player.
#[poise::command(slash_command, guild_only, aliases("accept"))]
pub async fn ally(
    ctx: Context<'_>,
    #[description = "Player to ally with"] player: serenity::User,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let tid = player.id.get().to_string();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("ally", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let (Some(n1), Some(n2)) = (
        game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()),
        game.nation_by_leader(&tid).map(|n| n.identifier.id.clone()),
    ) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "ally",
                    "One of the players provided is not in the game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let ev = match game.ally(&n1, &n2) {
        Ok(e) => e,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "ally",
                        &sanitize_error_message(&e.to_string()),
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    if ev.end_reason == EndReason::AlliedVictory {
        let a_lbl = format_player_bold(
            &game,
            ctx.cache(),
            &ev.ally_leader.identifier.id,
            &ev.ally_leader.name,
        );
        let b_lbl = format_player_bold(
            &game,
            ctx.cache(),
            &ev.coally_leader.identifier.id,
            &ev.coally_leader.name,
        );
        ctx.data()
            .service
            .commit_game(
                &gid,
                &game,
                risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "ally"),
                Some(ev.end_reason),
            )
            .await?;
        let _ = std::fs::remove_file(ctx.data().service.paths.auto_ping_file(&gid, &cid));
        let winner_names: Vec<String> = game.players.iter().map(|p| p.name.clone()).collect();
        let winner_label = if winner_names.is_empty() {
            None
        } else {
            Some(winner_names.join(" & "))
        };
        let mut desc = format!(
            "{a_lbl} and {b_lbl} have formed an alliance.\n\nAllied victory! The remaining players have won the game."
        );
        let mut final_components = Vec::new();
        if let Some(rid) = risk_storage::finalize_active_replay(
            &ctx.data().service.paths,
            &gid,
            &cid,
            winner_label,
        ) {
            desc.push_str(&format!(
                "\n\nReplay saved (7 days): `/replay id:{rid}` · `/replays`"
            ));
            crate::commands::replays::queue_replay_analysis(ctx.data(), &gid, &rid);
            final_components = crate::commands::replays::victory_buttons(&gid, &rid);
        }
        let png = ctx.data().service.render_game(game).await?;
        let embed = serenity::CreateEmbed::new()
            .color(DEFAULT_BORDER_RGB)
            .title("Allied Victory")
            .description(desc)
            .image("attachment://map.png")
            .footer(serenity::CreateEmbedFooter::new("Thank you for playing!"));
        let _ = send_public_followup_with_components(
            ctx,
            Some("Command successfully processed."),
            None,
            embed,
            Some(serenity::CreateAttachment::bytes((*png).clone(), "map.png")),
            final_components,
        )
        .await?;
    } else {
        ctx.data()
            .service
            .commit_game(
                &gid,
                &game,
                risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "ally"),
                None,
            )
            .await?;
        let a_lbl = format_player_bold(
            &game,
            ctx.cache(),
            &ev.ally_leader.identifier.id,
            &ev.ally_leader.name,
        );
        let b_lbl = format_player_bold(
            &game,
            ctx.cache(),
            &ev.coally_leader.identifier.id,
            &ev.coally_leader.name,
        );
        let (title, desc) = match ev.status {
            AllianceStatus::Complete => (
                "Alliance Formed",
                format!("{a_lbl} and {b_lbl} have formed an alliance."),
            ),
            AllianceStatus::Outgoing => (
                "Alliance Request Sent",
                format!("{a_lbl} has sent an alliance request to {b_lbl}."),
            ),
            AllianceStatus::Incoming => (
                "Alliance Request Received",
                format!("{a_lbl} has received an alliance request from {b_lbl}."),
            ),
            AllianceStatus::None => ("Alliance", format!("{a_lbl} and {b_lbl}")),
        };
        let embed = serenity::CreateEmbed::new()
            .color(DEFAULT_BORDER_RGB)
            .title(title)
            .description(desc)
            .footer(serenity::CreateEmbedFooter::new(&ctx.data().version));
        send_public_followup(
            ctx,
            Some("Command successfully processed."),
            None,
            embed,
            None,
        )
        .await?;
    }
    Ok(())
}

/// Break or deny an alliance with another player.
#[poise::command(slash_command, guild_only, aliases("deny"))]
pub async fn unally(
    ctx: Context<'_>,
    #[description = "Player to unally"] player: serenity::User,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let tid = player.id.get().to_string();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "unally",
                    "No game exists in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let (Some(n1), Some(n2)) = (
        game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()),
        game.nation_by_leader(&tid).map(|n| n.identifier.id.clone()),
    ) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "unally",
                    "One of the players provided is not in the game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let prev = game.alliance_status(&n1, &n2);
    if prev == AllianceStatus::None {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "unally",
                    "You are not in an alliance with that player.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let ev = game.unally(&n1, &n2)?;
    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "unally"),
            None,
        )
        .await?;

    let title = match prev {
        AllianceStatus::Complete => "Alliance Broken",
        AllianceStatus::Incoming => "Alliance Request Denied",
        AllianceStatus::Outgoing => "Alliance Request Cancelled",
        AllianceStatus::None => "Alliance Updated",
    };
    let a_lbl = format_player_bold(
        &game,
        ctx.cache(),
        &ev.ally_leader.identifier.id,
        &ev.ally_leader.name,
    );
    let b_lbl = format_player_bold(
        &game,
        ctx.cache(),
        &ev.coally_leader.identifier.id,
        &ev.coally_leader.name,
    );
    let desc = match prev {
        AllianceStatus::Complete => format!("{a_lbl} and {b_lbl} have broken their alliance."),
        AllianceStatus::Incoming => {
            format!("{a_lbl} has rejected {b_lbl}'s alliance request.")
        }
        AllianceStatus::Outgoing => {
            format!("{a_lbl} has cancelled their alliance request to {b_lbl}.")
        }
        AllianceStatus::None => format!("{a_lbl} and {b_lbl}"),
    };
    send_public_followup(
        ctx,
        Some("Command successfully processed."),
        None,
        serenity::CreateEmbed::new()
            .color(DEFAULT_BORDER_RGB)
            .title(title)
            .description(desc)
            .footer(serenity::CreateEmbedFooter::new(&ctx.data().version)),
        None,
    )
    .await?;
    Ok(())
}

/// List your current allies and pending alliance requests.
#[poise::command(slash_command, guild_only, subcommands("list", "graph"))]
pub async fn alliances(_ctx: Context<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Show a player's allies and pending requests.
#[poise::command(slash_command, guild_only)]
pub async fn list(
    ctx: Context<'_>,
    #[description = "Target player (default: you)"] player: Option<serenity::User>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let target_id = player
        .as_ref()
        .map(|u| u.id.get())
        .unwrap_or_else(|| ctx.author().id.get())
        .to_string();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "alliances",
                    "No game exists in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if !game.is_feature_enabled(Feature::Alliances) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "alliances",
                    "Alliances are not enabled on this game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(nation) = game.nation_by_leader(&target_id) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("alliances", "Player is not in the game."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let target_name = game
        .player(&target_id)
        .map(|p| format_player_name(&game, ctx.cache(), &p.identifier.id, &p.name))
        .unwrap_or_else(|| "Player".to_owned());

    let mut complete = Vec::new();
    let mut outgoing = Vec::new();
    let mut incoming = Vec::new();
    for other in &game.nations {
        if other.identifier.id == nation.identifier.id {
            continue;
        }
        let name = game
            .player(&other.leader_identifier.id)
            .map(|p| format_player_bold(&game, ctx.cache(), &p.identifier.id, &p.name))
            .unwrap_or_else(|| "**Unknown**".to_owned());
        match game.alliance_status(&nation.identifier.id, &other.identifier.id) {
            AllianceStatus::Complete => complete.push(name),
            AllianceStatus::Outgoing => outgoing.push(name),
            AllianceStatus::Incoming => incoming.push(name),
            AllianceStatus::None => {}
        }
    }

    let join_or_none = |v: Vec<String>| {
        if v.is_empty() {
            "None".to_owned()
        } else {
            v.join("\n")
        }
    };
    let color = game
        .palette
        .color_by_id(nation.color_id)
        .map(|c| c.argb() & 0x00FF_FFFF)
        .unwrap_or(DEFAULT_BORDER_RGB);

    let embed = serenity::CreateEmbed::new()
        .color(color)
        .title(format!("{target_name}'s Allies"))
        .field("Allies", join_or_none(complete), true)
        .field("Outgoing Requests", join_or_none(outgoing), true)
        .field("Incoming Requests", join_or_none(incoming), true);
    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

/// Show a visual summary of alliance relationships.
#[poise::command(slash_command, guild_only)]
pub async fn graph(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "alliances",
                    "No game exists in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if !game.is_feature_enabled(Feature::Alliances) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "alliances",
                    "Alliances are not enabled on this game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let png = tokio::task::spawn_blocking(move || risk_render::render_alliance_graph_png(&game))
        .await??;

    let embed = serenity::CreateEmbed::new()
        .color(DEFAULT_BORDER_RGB)
        .title("Alliances Graph")
        .image("attachment://ally-graph.png");
    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .attachment(serenity::CreateAttachment::bytes(png, "ally-graph.png"))
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Transfer one or more non-capital territories to a mutual ally.
#[poise::command(slash_command, guild_only, aliases("cede"))]
pub async fn give(
    ctx: Context<'_>,
    #[description = "Mutual ally to receive the territories"] player: serenity::User,
    #[description = "Territories to give (e.g. 1A, 2A..4A)"] territories: String,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let tid = player.id.get().to_string();

    let parsed = match parse_territories(&territories) {
        Ok(list) if !list.is_empty() => list,
        Ok(_) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "give",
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
                    .embed(make_error_embed("give", &e))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("give", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let (Some(n1), Some(n2)) = (
        game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()),
        game.nation_by_leader(&tid).map(|n| n.identifier.id.clone()),
    ) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "give",
                    "One of the players provided is not in the game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let before_give = game.clone();
    let ev = match game.give_territories(&n1, &n2, &parsed) {
        Ok(e) => e,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "give",
                        &sanitize_error_message(&e.to_string()),
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "give"),
            None,
        )
        .await?;
    let from_lbl = format_player_bold(
        &game,
        ctx.cache(),
        &ev.from_leader.identifier.id,
        &ev.from_leader.name,
    );
    let to_lbl = format_player_bold(
        &game,
        ctx.cache(),
        &ev.to_leader.identifier.id,
        &ev.to_leader.name,
    );
    let tile_list = ev.transferred.join(", ");
    risk_storage::record_active_replay_frame(
        &ctx.data().service.paths,
        &gid,
        &cid,
        &game.map_codename,
        &before_give,
        &game,
        &ev.from_leader.identifier.id,
        &ev.from_leader.name,
        &format!(
            "{} gave {} to {}.",
            ev.from_leader.name, tile_list, ev.to_leader.name
        ),
    );
    let png = ctx.data().service.render_game(game).await?;
    let embed = serenity::CreateEmbed::new()
        .color(DEFAULT_BORDER_RGB)
        .title("Territories Transferred")
        .description(format!("{from_lbl} gave **{tile_list}** to {to_lbl}."))
        .image("attachment://map.png");
    send_public_followup(
        ctx,
        Some("Territories transferred."),
        None,
        embed,
        Some(serenity::CreateAttachment::bytes((*png).clone(), "map.png")),
    )
    .await?;
    Ok(())
}
