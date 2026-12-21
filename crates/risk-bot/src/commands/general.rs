use poise::serenity_prelude as serenity;
use risk_map::RkmMetadata;
use risk_service::{DEFAULT_BORDER_RGB, GENERIC_CMD_RGB, SUCCESS_EMBED_RGB};
use risk_storage::read_json;

use crate::state::{make_error_embed, BotError, Context};

const BOT_INVITE: &str = "https://discord.com/oauth2/authorize?client_id=1573355910762598500";
const SOURCE_URL: &str = "https://github.com/0kogg/hyd.rs";
const ISSUES_URL: &str = "https://github.com/0kogg/hyd.rs/issues";

#[derive(poise::ChoiceParameter)]
pub enum ModeChoice {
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
pub enum FlavorDisplayChoice {
    #[name = "Official"]
    Official,
    #[name = "Community"]
    Community,
}

/// Check whether the bot is online and responsive.
#[poise::command(slash_command, aliases("pong"))]
pub async fn ping(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let t0 = std::time::Instant::now();
    let gw_ms = ctx.ping().await.as_millis();
    let rest_ms = t0.elapsed().as_millis();
    let uptime_s = ctx.data().start_time.elapsed().as_secs();
    let p95 = ctx.data().service.metrics.render_p95_ms();

    let embed = serenity::CreateEmbed::new()
        .color(SUCCESS_EMBED_RGB)
        .title("Status")
        .description("Online and responding. ✅")
        .field("Gateway", format!("{gw_ms} ms"), true)
        .field("REST", format!("{rest_ms} ms"), true)
        .field("Uptime", format!("{uptime_s} s"), true)
        .field(
            "Render p95",
            if p95 < 0.0 {
                "n/a".to_owned()
            } else {
                format!("{p95:.1} ms")
            },
            true,
        )
        .footer(serenity::CreateEmbedFooter::new(&ctx.data().version));

    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

/// Learn how to use the bot.
#[poise::command(slash_command, guild_only)]
pub async fn help(
    ctx: Context<'_>,
    #[description = "Game mode to explain"] mode: Option<ModeChoice>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let avatar_url = ctx.cache().current_user().face();

    let mut embed = serenity::CreateEmbed::new()
        .color(GENERIC_CMD_RGB)
        .author(
            serenity::CreateEmbedAuthor::new("heydan.risk (hyd.rs, BETA)")
                .url(SOURCE_URL)
                .icon_url(&avatar_url),
        )
        .title("Getting Started")
        .description(
            "Turn-based territory strategy on real maps. Pick a board, claim land, and outlast your rivals.",
        )
        .thumbnail(&avatar_url)
        .field(
            "01 · Setup",
            "`/create` new game · `/join` pick a color\n`/map` choose a board · `/start` begin",
            false,
        )
        .field(
            "02 · Play",
            "`/claim` take your turn · `/turn` view the map\n`/skip` pass · `/stats` standings · `/alliances` diplomacy",
            false,
        )
        .field(
            "03 · Configure",
            "`/services` turn reminders · `/config` server settings\n`/help mode:[name]` game-mode rules",
            false,
        )
        .field(
            "04 · Campaign (Beta, unfinished)",
            "Enable with `/create features:campaign`\n`/campaign` status/guide/tech · `/build` towns, buildings, repair, demolish, rails · `/research` tech · `/spy` intel/sabotage · `/strike` bombing · `/nuke` nuclear/stealth strikes\nStack enemy attacks in `/claim` (e.g. `B2, B2, B2`). Terrain defense: forest +1 · urban +1 · hills +2 · mountain +3 (cap d10)",
            false,
        );

    if let Some(m) = mode {
        let details = match m {
            ModeChoice::Conquest => {
                "**Conquest**: claim a capital, then expand and fight until one player or alliance remains."
            }
            ModeChoice::Regicide => {
                "**Regicide**: expand and attack like Conquest, but losing your capital eliminates you."
            }
            ModeChoice::Brawl => {
                "**Brawl**: players claim one territory per turn until the board is full, then fight for control."
            }
            ModeChoice::Blitzkrieg => {
                "**Blitzkrieg**: every attack captures immediately and you can snake chains of tiles in a single `/claim`. Losing your capital relocates it. Cut-off pockets are annexed after 1 turn by the faction surrounding them most (ties turn neutral)."
            }
            ModeChoice::Random => {
                "**Random**: Pick a random mode."
            }
        };
        embed = embed.field("Game mode", details, false);
    }

    embed = embed
        .field(
            "Behavior",
            "Allies cannot attack each other. Games save automatically and are backed up daily.",
            false,
        )
        .footer(serenity::CreateEmbedFooter::new(&ctx.data().version));

    let mut buttons = vec![
        serenity::CreateButton::new_link(BOT_INVITE).label("Invite"),
        serenity::CreateButton::new_link(SOURCE_URL).label("Source"),
        serenity::CreateButton::new_link(ISSUES_URL).label("Report bug"),
    ];
    let invite = ctx
        .data()
        .upstream_invite_for(ctx.guild_id().map(|g| g.get()));
    if !invite.is_empty() {
        buttons.push(serenity::CreateButton::new_link(invite).label("Community"));
    }

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .components(vec![serenity::CreateActionRow::Buttons(buttons)])
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Display a list of playable maps.
#[poise::command(slash_command, guild_only)]
pub async fn maps(
    ctx: Context<'_>,
    #[description = "Filter by map flavor"] flavor: Option<FlavorDisplayChoice>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let filter = flavor.as_ref().map(|f| match f {
        FlavorDisplayChoice::Official => "OFFICIAL",
        FlavorDisplayChoice::Community => "COMMUNITY",
    });

    let paths = &ctx.data().service.paths;
    let Ok(entries) = std::fs::read_dir(paths.map_metadata_dir()) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("maps", "Map metadata directory missing."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let mut available = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(codename) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(meta) = read_json::<RkmMetadata>(&path) else {
            continue;
        };
        if meta.availability != "AVAILABLE" {
            continue;
        }
        if let Some(f) = filter {
            if !meta.flavor.eq_ignore_ascii_case(f) {
                continue;
            }
        }
        let map_bytes = std::fs::read(paths.find_map_file(codename)).ok();
        let display = map_bytes
            .as_deref()
            .and_then(|b| risk_map::read_any_display_name(b).ok().flatten())
            .unwrap_or_else(|| codename.to_owned());
        available.push((display, codename.to_owned()));
    }
    available.sort_by(|a, b| a.0.cmp(&b.0));

    let title = match filter {
        Some("COMMUNITY") => "Community Maps",
        Some("OFFICIAL") => "Official Maps",
        _ => "Playable Maps",
    };

    let mut embed = serenity::CreateEmbed::new()
        .color(DEFAULT_BORDER_RGB)
        .title(title)
        .footer(serenity::CreateEmbedFooter::new(format!(
            "{} {} available",
            available.len(),
            if available.len() == 1 { "map" } else { "maps" }
        )));

    if available.is_empty() {
        embed = embed.field(
            "No Maps Available",
            "No matching playable maps found.",
            false,
        );
    } else {
        let lines: Vec<String> = available
            .iter()
            .map(|(name, code)| format!("• **{name}** (`{code}`)"))
            .collect();
        let mut chunk = String::new();
        let mut first = true;
        for line in lines {
            if chunk.len() + line.len() + 1 > 1000 {
                embed = embed.field(if first { "Available" } else { "(cont.)" }, &chunk, false);
                chunk.clear();
                first = false;
            }
            if !chunk.is_empty() {
                chunk.push('\n');
            }
            chunk.push_str(&line);
        }
        if !chunk.is_empty() {
            embed = embed.field(if first { "Available" } else { "(cont.)" }, &chunk, false);
        }
    }

    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}
