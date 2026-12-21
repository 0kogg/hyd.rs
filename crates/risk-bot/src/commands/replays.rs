use poise::serenity_prelude as serenity;
use risk_ai::{analyze_transition, format_eval_badge, MoveGrade};
use risk_service::GENERIC_CMD_RGB;
use risk_storage::{list_replays, load_replay, reconstruct_game_at};

use crate::state::{guild_and_channel, make_error_embed, BotError, Context};

#[derive(poise::ChoiceParameter)]
pub enum ReplayViewChoice {
    #[name = "Summary (Riskgine Beta)"]
    Summary,
    #[name = "Turn snapshot"]
    Turn,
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
        .footer(serenity::CreateEmbedFooter::new(
            "Use /replay id:<id> to view analysis or any turn · Riskgine (Beta, Experimental)",
        ));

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

    let Ok(replay) = load_replay(&ctx.data().service.paths, &gid, &chosen_id) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "replay",
                    "Replay not found (it may have expired after 7 days).",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let bundle = ctx.data().service.load_map(&replay.map_codename).await?;
    match view.unwrap_or(ReplayViewChoice::Summary) {
        ReplayViewChoice::Summary => {
            let mut brilliant = 0usize;
            let mut best = 0usize;
            let mut good = 0usize;
            let mut inaccuracy = 0usize;
            let mut blunder = 0usize;
            let mut biggest_swing: Option<(u32, String, f32)> = None;

            let total_frames = replay.frames.len();
            for i in 0..total_frames {
                let frame = &replay.frames[i];
                let (Ok(before), Ok(after)) = (
                    reconstruct_game_at(&replay, i),
                    reconstruct_game_at(&replay, i + 1),
                ) else {
                    continue;
                };
                let Some(nation_id) = before
                    .nation_by_leader(&frame.actor_id)
                    .map(|n| n.identifier.id.clone())
                else {
                    continue;
                };
                let label = if let Some(handle) = before.player_handle(&frame.actor_id) {
                    format!("{} (@{handle})", frame.actor_name)
                } else {
                    frame.actor_name.clone()
                };
                let analysis =
                    analyze_transition(&before, &after, &bundle.adjacency, &nation_id, &label);
                match analysis.grade {
                    MoveGrade::Brilliant => brilliant += 1,
                    MoveGrade::Best => best += 1,
                    MoveGrade::Good => good += 1,
                    MoveGrade::Inaccuracy => inaccuracy += 1,
                    MoveGrade::Blunder => blunder += 1,
                }
                if biggest_swing
                    .as_ref()
                    .is_none_or(|(_, _, prev)| analysis.eval_delta.abs() > prev.abs())
                {
                    biggest_swing = Some((frame.turn, label, analysis.eval_delta));
                }
            }

            let swing_line = biggest_swing
                .map(|(t, who, d)| format!("Turn **{t}** ({who}, `{d:+.1}` eval)"))
                .unwrap_or_else(|| "n/a".to_owned());
            let winner = replay.winner_name.as_deref().unwrap_or("n/a");
            let desc = format!(
                "**Map:** {} · **Mode:** {}\n**Winner:** **{}** · **Turns:** {}\n\n**Move Breakdown (Riskgine Beta, Experimental)**\nBrilliant!! `{brilliant}` · Best `{best}` · Good `{good}` · Inaccuracy `{inaccuracy}` · Blunder `{blunder}`\n**Biggest Swing:** {swing_line}",
                replay.map_display_name, replay.mode, winner, total_frames,
            );
            let embed = serenity::CreateEmbed::new()
                .color(GENERIC_CMD_RGB)
                .title("Match Analysis (Riskgine Beta)")
                .description(desc)
                .footer(serenity::CreateEmbedFooter::new(format!(
                    "Replay ID: {} · Use /replay view:Turn snapshot turn:<n> to inspect any board",
                    replay.id
                )));
            ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
                .await?;
        }
        ReplayViewChoice::Turn => {
            let max_turn = replay.frames.len();
            let idx = turn.unwrap_or(max_turn).min(max_turn);
            let game = reconstruct_game_at(&replay, idx)?;
            let png = ctx.data().service.render_game(game).await?;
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
                    if let Some(nid) = before
                        .nation_by_leader(&frame.actor_id)
                        .map(|n| n.identifier.id.clone())
                    {
                        let analysis = analyze_transition(
                            &before,
                            &after,
                            &bundle.adjacency,
                            &nid,
                            &frame.actor_name,
                        );
                        desc.push_str(&format!(
                            "\n\n**Riskgine (Beta):** {}",
                            format_eval_badge(&analysis)
                        ));
                    }
                }
            }
            let embed = serenity::CreateEmbed::new()
                .color(GENERIC_CMD_RGB)
                .title(format!("Replay: {}", replay.map_display_name))
                .description(desc)
                .image(format!("attachment://{filename}"))
                .footer(serenity::CreateEmbedFooter::new(format!(
                    "Replay ID: {} · Riskgine (Beta, Experimental)",
                    replay.id
                )));
            ctx.send(
                poise::CreateReply::default()
                    .embed(embed)
                    .attachment(serenity::CreateAttachment::bytes((*png).clone(), filename))
                    .ephemeral(true),
            )
            .await?;
        }
    }
    Ok(())
}
