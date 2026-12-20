use poise::serenity_prelude as serenity;
use risk_core::{AllianceStatus, EndReason, Feature};
use risk_service::{sanitize_error_message, DEFAULT_BORDER_RGB};

use crate::state::{guild_and_channel, make_error_embed, make_success_embed, BotError, Context};
use crate::util::{format_player_bold, format_player_name};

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

    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed(
                "ally",
                "Command successfully processed.",
            ))
            .ephemeral(true),
    )
    .await?;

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
        ctx.data().service.delete_game(&gid, &cid)?;
        let _ = std::fs::remove_file(ctx.data().service.paths.auto_ping_file(&gid, &cid));
        let png = ctx.data().service.render_game(game).await?;
        let embed = serenity::CreateEmbed::new()
            .color(DEFAULT_BORDER_RGB)
            .title("Allied Victory")
            .description(format!(
                "{a_lbl} and {b_lbl} have formed an alliance.\n\nAllied victory! The remaining players have won the game."
            ))
            .image("attachment://map.png")
            .footer(serenity::CreateEmbedFooter::new("Thank you for playing!"));
        ctx.channel_id()
            .send_message(
                ctx.http(),
                serenity::CreateMessage::new()
                    .embed(embed)
                    .add_file(serenity::CreateAttachment::bytes((*png).clone(), "map.png")),
            )
            .await?;
    } else {
        ctx.data().service.save_game(&gid, &game)?;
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
        ctx.channel_id()
            .send_message(ctx.http(), serenity::CreateMessage::new().embed(embed))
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
    ctx.data().service.save_game(&gid, &game)?;

    let title = match prev {
        AllianceStatus::Complete => "Alliance Broken",
        AllianceStatus::Incoming => "Alliance Request Denied",
        AllianceStatus::Outgoing => "Alliance Request Cancelled",
        AllianceStatus::None => "Alliance Updated",
    };
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed(
                "unally",
                "Command successfully processed.",
            ))
            .ephemeral(true),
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
    ctx.channel_id()
        .send_message(
            ctx.http(),
            serenity::CreateMessage::new().embed(
                serenity::CreateEmbed::new()
                    .color(DEFAULT_BORDER_RGB)
                    .title(title)
                    .description(desc)
                    .footer(serenity::CreateEmbedFooter::new(&ctx.data().version)),
            ),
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
