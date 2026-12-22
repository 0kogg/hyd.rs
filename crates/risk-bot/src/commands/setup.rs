use poise::serenity_prelude as serenity;
use rand::rngs::OsRng;
use risk_core::{Game, GameConstants, GameMode, TurnOrder};
use risk_render::{encode_png, render_palette_display, TypographyEngine};
use risk_service::{
    build_turn_embed, parse_color, resolve_features, DEFAULT_BORDER_RGB, MAX_PALETTE_BYTES,
};

use rand::seq::SliceRandom;

use crate::state::{guild_and_channel, make_error_embed, BotError, Context};
use crate::util::{
    annotate_turn_spec_handles, download_trusted_attachment, format_player_bold_direct,
    parse_rkp_or_preset, send_public_followup, turn_mention_for, turn_spec_to_embed,
};

pub const PALETTE_PRESETS: &[&str] = &["default", "original", "desatur", "pollen", "gothic"];

#[derive(poise::ChoiceParameter)]
pub enum PaletteChoice {
    #[name = "Default-16"]
    Default,
    #[name = "Original-16"]
    Original,
    #[name = "Desatur-8"]
    Desatur,
    #[name = "Pollen-8"]
    Pollen,
    #[name = "Gothic-6"]
    Gothic,
    #[name = "Random"]
    Random,
}

impl PaletteChoice {
    pub fn as_str(&self) -> Option<&'static str> {
        match self {
            Self::Default => Some("default"),
            Self::Original => Some("original"),
            Self::Desatur => Some("desatur"),
            Self::Pollen => Some("pollen"),
            Self::Gothic => Some("gothic"),
            Self::Random => None,
        }
    }
}

#[derive(poise::ChoiceParameter)]
pub enum CreateModeChoice {
    #[name = "Conquest"]
    Conquest,
    #[name = "Regicide"]
    Regicide,
    #[name = "Brawl"]
    Brawl,
    #[name = "Blitzkrieg"]
    Blitzkrieg,
    #[name = "Random"]
    Random,
}

#[derive(poise::ChoiceParameter)]
pub enum TurnOrderChoice {
    #[name = "Colors"]
    Colors,
    #[name = "Random"]
    Random,
}

fn feature_autocomplete_choices(partial: &str) -> Vec<(String, String)> {
    const BASE: &[(&str, &str)] = &[
        ("Alliances", "alliances"),
        ("Campaign", "campaign"),
        ("Analysis (Beta, Experimental)", "analysis"),
        ("All", "all"),
        ("Random", "random"),
    ];
    let (prefix_tokens, current_raw) = match partial.rfind(',') {
        Some(idx) => {
            let before = partial[..idx]
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            (before, partial[idx + 1..].trim())
        }
        None => (Vec::new(), partial.trim()),
    };

    // If `all` or `random` was already chosen, don't suggest extra conflicting items.
    if prefix_tokens.iter().any(|t| t == "all" || t == "random") {
        return Vec::new();
    }

    let token = current_raw.to_ascii_lowercase();
    let prefix_str = if prefix_tokens.is_empty() {
        String::new()
    } else {
        format!("{}, ", prefix_tokens.join(", "))
    };

    BASE.iter()
        .copied()
        .filter(|(_, val)| {
            // Hide `all`/`random` once a specific feature is already listed, and skip duplicates.
            if !prefix_tokens.is_empty() && (*val == "all" || *val == "random") {
                return false;
            }
            !prefix_tokens.iter().any(|t| t == val)
        })
        .filter(|(label, val)| {
            token.is_empty() || label.to_ascii_lowercase().contains(&token) || val.contains(&token)
        })
        .map(|(label, val)| {
            let display = if prefix_str.is_empty() {
                label.to_owned()
            } else {
                format!("{prefix_str}{label}")
            };
            (display, format!("{prefix_str}{val}"))
        })
        .collect()
}

async fn autocomplete_features<'a>(
    _ctx: Context<'a>,
    partial: &'a str,
) -> Vec<serenity::AutocompleteChoice> {
    feature_autocomplete_choices(partial)
        .into_iter()
        .map(|(label, val)| serenity::AutocompleteChoice::new(label, val))
        .collect()
}

async fn autocomplete_maps<'a>(
    ctx: Context<'a>,
    partial: &'a str,
) -> Vec<serenity::AutocompleteChoice> {
    let p = partial.to_ascii_lowercase();
    ctx.data()
        .service
        .list_available_map_codenames()
        .into_iter()
        .filter(|(code, name)| {
            p.is_empty()
                || code.to_ascii_lowercase().contains(&p)
                || name.to_ascii_lowercase().contains(&p)
        })
        .take(25)
        .map(|(code, name)| serenity::AutocompleteChoice::new(format!("{name} ({code})"), code))
        .collect()
}

/// Creates a new game.
#[poise::command(slash_command, guild_only)]
pub async fn create(
    ctx: Context<'_>,
    #[description = "Game mode"] mode: CreateModeChoice,
    #[description = "Color palette preset"] palette: Option<PaletteChoice>,
    #[description = "Custom palette JSON file"] file: Option<serenity::Attachment>,
    #[description = "Comma-separated features (e.g. alliances, campaign, analysis)"]
    #[autocomplete = "autocomplete_features"]
    features: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let mut rng = OsRng;
    const ALL_MODES: &[GameMode] = &[
        GameMode::Conquest,
        GameMode::Regicide,
        GameMode::Brawl,
        GameMode::Blitzkrieg,
    ];
    let (game_mode, mode_random) = match mode {
        CreateModeChoice::Conquest => (GameMode::Conquest, false),
        CreateModeChoice::Regicide => (GameMode::Regicide, false),
        CreateModeChoice::Brawl => (GameMode::Brawl, false),
        CreateModeChoice::Blitzkrieg => (GameMode::Blitzkrieg, false),
        CreateModeChoice::Random => (
            *ALL_MODES.choose(&mut rng).unwrap_or(&GameMode::Conquest),
            true,
        ),
    };

    if matches!(palette, Some(PaletteChoice::Random)) && file.is_some() {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "create",
                    "Do not use both random and a custom file at once.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let attachment_bytes = if let Some(att) = file {
        Some(
            download_trusted_attachment(&ctx.data().http_client, &att.url, MAX_PALETTE_BYTES)
                .await?,
        )
    } else {
        None
    };

    let (resolved_palette, palette_random) = match palette.as_ref() {
        Some(PaletteChoice::Random) => (PALETTE_PRESETS.choose(&mut rng).copied(), true),
        Some(other) => (other.as_str(), false),
        None => (None, false),
    };

    let pal = match parse_rkp_or_preset(
        &ctx.data().service.paths,
        resolved_palette,
        attachment_bytes.as_deref(),
    ) {
        Ok(p) => p,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("create", &e))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    let (flags, features_random) = match features.as_deref() {
        Some(text) => resolve_features(text, &mut rng),
        None => (Vec::new(), false),
    };
    let constants = GameConstants {
        maximum_players: pal.sorted_color_set.len() as u32,
        ..Default::default()
    };

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    if let Some(existing) = ctx.data().service.load_game(&gid, &cid)? {
        let now_s = risk_core::LegacyInstant::now().seconds;
        if let Some(expired_msg) = existing.setup_expiry_message(now_s) {
            ctx.data().service.delete_game(&gid, &cid).await?;
            let _ = std::fs::remove_file(ctx.data().service.paths.auto_ping_file(&gid, &cid));
            let _ = ctx.channel_id().say(ctx.http(), expired_msg).await;
        } else {
            let msg = match existing.phase {
                risk_core::GamePhase::Setup if existing.players.is_empty() => {
                    "There's already a round waiting for players in this channel. Join with `/join`, or run `/end` to start a new one."
                }
                risk_core::GamePhase::Setup => {
                    "There's already a round being set up in this channel. Join with `/join`, start with `/start`, or run `/end` to cancel it."
                }
                risk_core::GamePhase::Active => {
                    "A round is already running in this channel. Finish it first, or ask a moderator to run `/end`."
                }
                risk_core::GamePhase::Ended => {
                    "The previous round just ended. Wait a moment or run `/end`, then try `/create` again."
                }
            };
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("create", msg))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    }
    let game = Game::new(&cid, game_mode, constants, pal.clone(), flags)?;
    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "create"),
            None,
        )
        .await?;

    let fonts_dir = ctx.data().service.paths.fonts_dir();
    let pal_clone = pal.clone();
    let png = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        let mut typo = TypographyEngine::new(&fonts_dir);
        let (w, h, rgba) = render_palette_display(&pal_clone, &mut typo);
        encode_png(w, h, &rgba).map_err(|e| e.to_string())
    })
    .await??;

    let feature_desc = if game.feature_flags.is_empty() {
        "None".to_owned()
    } else {
        game.feature_flags
            .iter()
            .map(|f| format!("{:?}", f.feature))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let embed = serenity::CreateEmbed::new()
        .color(DEFAULT_BORDER_RGB)
        .title("Join Game")
        .description(format!(
            "**Creator:** <@{}>\n**Mode:** {}{}\n**Palette:** {}{}\n**Features:** {}{}",
            ctx.author().id.get(),
            game_mode.display_name(),
            if mode_random { " (random)" } else { "" },
            pal.name,
            if palette_random { " (random)" } else { "" },
            feature_desc,
            if features_random { " (random)" } else { "" },
        ))
        .image("attachment://palette-display.png")
        .footer(serenity::CreateEmbedFooter::new(
            "Use /join <color> to join and /map <title> to pick a map.",
        ));

    send_public_followup(
        ctx,
        Some("A new game was created."),
        None,
        embed,
        Some(serenity::CreateAttachment::bytes(
            png,
            "palette-display.png",
        )),
    )
    .await?;
    Ok(())
}

/// Join a game.
#[poise::command(slash_command, guild_only)]
pub async fn join(
    ctx: Context<'_>,
    #[description = "Color name from the palette"] color: String,
    #[description = "Custom nation/player display name"] player_name: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let display_name = match player_name.filter(|s| !s.trim().is_empty()) {
        Some(n) => n,
        None => ctx.author().name.clone(),
    };

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("join", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let Some(chosen) = parse_color(&color, &game.palette).cloned() else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("join", "Palette has no colors."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let uid = ctx.author().id.get().to_string();
    let discord_username = ctx.author().name.clone();
    if let Err(e) = game.add_player(&uid, &display_name) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("join", &e.to_string()))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    game.set_player_handle(&uid, &discord_username);
    if let Err(e) = game.create_nation(&chosen, &uid) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("join", &e.to_string()))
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
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "join"),
            None,
        )
        .await?;

    let embed = serenity::CreateEmbed::new()
        .color(chosen.argb() & 0x00FF_FFFF)
        .title("Join")
        .description(format!(
            "{} has joined the game as **{}**.",
            format_player_bold_direct(&display_name, &discord_username),
            chosen.name
        ))
        .footer(serenity::CreateEmbedFooter::new(&ctx.data().version));
    send_public_followup(
        ctx,
        Some("You have been added to the game."),
        None,
        embed,
        None,
    )
    .await?;
    Ok(())
}

/// Select a Riskrieg map.
#[poise::command(slash_command, guild_only, rename = "map")]
pub async fn map_select(
    ctx: Context<'_>,
    #[description = "Map codename or title"]
    #[autocomplete = "autocomplete_maps"]
    title: String,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("map", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if game.player(&uid).is_none() {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "map",
                    "You must be in the game to select a map.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let needle = title.trim().to_ascii_lowercase();
    let matched = ctx
        .data()
        .service
        .list_available_map_codenames()
        .into_iter()
        .find(|(code, name)| {
            code.eq_ignore_ascii_case(&needle) || name.eq_ignore_ascii_case(&needle)
        });
    let Some((codename, _display)) = matched else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("map", "Invalid or unavailable map name."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let bundle = ctx.data().service.load_map(&codename).await?;
    if let Err(e) = game.select_map(&codename) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("map", &e.to_string()))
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
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "map_select"),
            None,
        )
        .await?;
    let png = ctx.data().service.render_game(game).await?;

    let filename = format!("{codename}.png");
    let embed = serenity::CreateEmbed::new()
        .color(DEFAULT_BORDER_RGB)
        .author(serenity::CreateEmbedAuthor::new(format!(
            "Map created by {}",
            bundle.rkm.author
        )))
        .title(format!("Map Selected: {}", bundle.rkm.display_name))
        .description(format!("<@{uid}> has selected this map."))
        .image(format!("attachment://{filename}"))
        .footer(serenity::CreateEmbedFooter::new(
            "If you have not selected a territory, you may select one.",
        ));
    send_public_followup(
        ctx,
        Some("You have selected a map."),
        None,
        embed,
        Some(serenity::CreateAttachment::bytes((*png).clone(), filename)),
    )
    .await?;
    Ok(())
}

/// Start the game.
#[poise::command(slash_command, guild_only, aliases("begin", "play"))]
pub async fn start(
    ctx: Context<'_>,
    #[description = "Turn order"] order: Option<TurnOrderChoice>,
    #[description = "Reverse the turn order"] reverse: Option<bool>,
    #[description = "Randomize which player goes first"] randomize_first: Option<bool>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("start", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if game.player(&uid).is_none() {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "start",
                    "The game can only be started by players in the game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let turn_order = match order.unwrap_or(TurnOrderChoice::Colors) {
        TurnOrderChoice::Colors => TurnOrder::Standard,
        TurnOrderChoice::Random => TurnOrder::Random,
    };
    let mut rng = OsRng;
    if let Err(e) = game.start(
        turn_order,
        reverse.unwrap_or(false),
        randomize_first.unwrap_or(false),
        &mut rng,
    ) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("start", &e.to_string()))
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
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "start"),
            None,
        )
        .await?;
    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    if let Err(error) = risk_storage::begin_active_replay(
        &ctx.data().service.paths,
        &gid,
        &cid,
        &bundle.rkm.display_name,
        &game,
    ) {
        tracing::warn!(%error, "Failed to initialize active replay at game start");
    }
    let png = ctx.data().service.render_game(game.clone()).await?;
    let mut spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        None,
        &risk_service::format_start_summary(turn_order),
        Some(&bundle.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());

    let mention = turn_mention_for(ctx.data(), &gid, &spec, false);
    let filename = spec
        .image_filename
        .clone()
        .unwrap_or_else(|| "map.png".to_owned());
    send_public_followup(
        ctx,
        Some("The game has been started."),
        mention,
        turn_spec_to_embed(&spec),
        Some(serenity::CreateAttachment::bytes((*png).clone(), filename)),
    )
    .await?;
    drop(_guard);
    if game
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_autocomplete_supports_commas_and_dedups() {
        let base = feature_autocomplete_choices("");
        assert_eq!(base.len(), 5);
        assert!(base.iter().any(|(_, v)| v == "analysis"));

        let after_comma = feature_autocomplete_choices("Analysis, Alliance");
        assert_eq!(
            after_comma,
            vec![(
                "analysis, Alliances".to_owned(),
                "analysis, alliances".to_owned()
            )]
        );

        let next = feature_autocomplete_choices("analysis, ");
        assert_eq!(next.len(), 2);
        assert!(next.iter().any(|(_, v)| v == "analysis, alliances"));
        assert!(next.iter().any(|(_, v)| v == "analysis, campaign"));

        assert!(feature_autocomplete_choices("all, ").is_empty());
        assert!(feature_autocomplete_choices("random, ").is_empty());
    }
}
