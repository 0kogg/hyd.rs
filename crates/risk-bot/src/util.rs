use poise::serenity_prelude as serenity;
use risk_core::{decode_any_palette_bytes, palette_preset, LegacyPalette};
use risk_service::{is_trusted_attachment_url, TurnEmbedSpec};
use risk_storage::{read_json, DataPaths, ServerConfig};

use crate::state::BotState;

#[allow(dead_code)]
pub fn build_palette_preset(_paths: &DataPaths, preset: Option<&str>) -> LegacyPalette {
    palette_preset(preset)
}

pub fn turn_spec_to_embed(spec: &TurnEmbedSpec) -> serenity::CreateEmbed {
    let mut embed = serenity::CreateEmbed::new()
        .color(spec.color_rgb)
        .title(&spec.title)
        .description(&spec.description)
        .footer(serenity::CreateEmbedFooter::new(&spec.footer));
    if !spec.author.is_empty() {
        embed = embed.author(serenity::CreateEmbedAuthor::new(&spec.author));
    }
    if let Some(ref img) = spec.image_filename {
        embed = embed.image(format!("attachment://{img}"));
    }
    embed
}

pub fn should_mention_on_turn(state: &BotState, guild_id: u64) -> bool {
    read_json::<ServerConfig>(&state.service.paths.server_config_file(guild_id))
        .map(|cfg| cfg.mention_on_turn)
        .unwrap_or(false)
}

pub async fn download_trusted_attachment(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if !is_trusted_attachment_url(url) {
        return Err("Untrusted attachment URL.".to_owned());
    }
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Download returned HTTP {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(format!(
                "Attachment exceeds size limit ({max_bytes} bytes)."
            ));
        }
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Read failed: {e}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "Attachment exceeds size limit ({max_bytes} bytes)."
        ));
    }
    Ok(bytes.to_vec())
}

pub fn parse_rkp_or_preset(
    _paths: &DataPaths,
    preset: Option<&str>,
    bytes: Option<&[u8]>,
) -> Result<LegacyPalette, String> {
    if let Some(raw) = bytes {
        return decode_any_palette_bytes(raw);
    }
    Ok(palette_preset(preset))
}

/// Escapes Discord markdown characters and bounds user-supplied names to 180 chars.
pub fn escape_discord_md(value: &str) -> String {
    let bounded = if value.chars().count() > 180 {
        let prefix: String = value.chars().take(180).collect();
        format!("{prefix}...")
    } else {
        value.to_owned()
    };
    let mut out = String::with_capacity(bounded.len());
    for ch in bounded.chars() {
        if matches!(ch, '\\' | '*' | '_' | '`' | '~' | '|') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Returns `discord_username` if `player_name` is a custom nickname differing from it.
pub fn custom_handle_if_diff<'a>(player_name: &str, discord_username: &'a str) -> Option<&'a str> {
    let u = discord_username.trim();
    if u.is_empty() || player_name.trim().is_empty() {
        return None;
    }
    if player_name.trim().eq_ignore_ascii_case(u) {
        None
    } else {
        Some(u)
    }
}

/// Resolves a player's Discord `@username` from saved game handles first, then the Serenity cache.
pub fn lookup_player_handle(
    game: &risk_core::Game,
    cache: &serenity::Cache,
    player_id: &str,
) -> Option<String> {
    if let Some(h) = game.player_handle(player_id) {
        return Some(h.to_owned());
    }
    let uid = player_id.parse::<u64>().ok()?;
    cache
        .user(serenity::UserId::new(uid))
        .map(|u| u.name.clone())
}

/// Formats `Nickname (@username)` or `username`.
pub fn format_player_name(
    game: &risk_core::Game,
    cache: &serenity::Cache,
    player_id: &str,
    player_name: &str,
) -> String {
    if player_name.trim().is_empty() {
        return "Someone".to_owned();
    }
    let safe_name = escape_discord_md(player_name);
    match lookup_player_handle(game, cache, player_id)
        .as_deref()
        .and_then(|u| custom_handle_if_diff(player_name, u))
    {
        Some(handle) => format!("{safe_name} (@{})", escape_discord_md(handle)),
        None => safe_name,
    }
}

/// Formats `**Nickname** (@username)` or `**username**`.
pub fn format_player_bold(
    game: &risk_core::Game,
    cache: &serenity::Cache,
    player_id: &str,
    player_name: &str,
) -> String {
    if player_name.trim().is_empty() {
        return "**Someone**".to_owned();
    }
    let safe_name = escape_discord_md(player_name);
    match lookup_player_handle(game, cache, player_id)
        .as_deref()
        .and_then(|u| custom_handle_if_diff(player_name, u))
    {
        Some(handle) => format!("**{safe_name}** (@{})", escape_discord_md(handle)),
        None => format!("**{safe_name}**"),
    }
}

/// Formats `**Nickname** (@username)` directly when the Discord username is already in hand.
pub fn format_player_bold_direct(player_name: &str, discord_username: &str) -> String {
    if player_name.trim().is_empty() {
        return "**Someone**".to_owned();
    }
    let safe_name = escape_discord_md(player_name);
    match custom_handle_if_diff(player_name, discord_username) {
        Some(handle) => format!("**{safe_name}** (@{})", escape_discord_md(handle)),
        None => format!("**{safe_name}**"),
    }
}

/// Rewrites `**Name**`, titles, and turn footers in a `TurnEmbedSpec` to include `(@username)`.
pub fn annotate_turn_spec_handles(
    spec: &mut TurnEmbedSpec,
    game: &risk_core::Game,
    cache: &serenity::Cache,
) {
    for p in &game.players {
        let Some(handle) = lookup_player_handle(game, cache, &p.identifier.id) else {
            continue;
        };
        let Some(custom) = custom_handle_if_diff(&p.name, &handle) else {
            continue;
        };
        let safe_handle = escape_discord_md(custom);
        let safe_name = escape_discord_md(&p.name);

        let bold_plain = format!("**{}**", p.name);
        let bold_with = format!("**{safe_name}** (@{safe_handle})");
        if spec.description.contains(&bold_plain) && !spec.description.contains(&bold_with) {
            spec.description = spec.description.replace(&bold_plain, &bold_with);
        }

        let footer_plain = format!("It is {}'s turn.", p.name);
        let footer_with = format!("It is {safe_name}'s turn (@{safe_handle}).");
        if spec.footer.contains(&footer_plain) && !spec.footer.contains(&footer_with) {
            spec.footer = spec.footer.replace(&footer_plain, &footer_with);
        }

        let turn_plain = format!("Turn: {}", p.name);
        let turn_with = format!("Turn: {safe_name} (@{safe_handle})");
        if spec.title.starts_with(&turn_plain) && !spec.title.starts_with(&turn_with) {
            spec.title = spec.title.replacen(&turn_plain, &turn_with, 1);
        }

        let vic_plain = format!("Victory: {}", p.name);
        let vic_with = format!("Victory: {safe_name} (@{safe_handle})");
        if spec.title == vic_plain {
            spec.title = vic_with;
        }
    }
}

/// Deletes the deferred ephemeral slash-command ack so no lingering confirmation box stays on screen
/// after a public embed is posted (matching the Java bot's clean channel behavior).
pub async fn delete_ephemeral_ack(ctx: crate::state::Context<'_>) {
    if let poise::Context::Application(app_ctx) = ctx {
        let _ = app_ctx.interaction.delete_response(ctx.http()).await;
    }
}

/// Sends a public interaction followup linked to the deferred ephemeral command response,
/// then deletes the ephemeral `@original` ack so no lingering confirmation box remains.
///
/// Because Discord treats the first webhook POST after a defer as the initial response edit
/// (inheriting the ephemeral flag), callers that have not yet sent an ephemeral ack pass
/// `ack_text: Some(...)` so `@original` is resolved first. Deleting `@original` afterward
/// makes Discord render `Original message was deleted` right above the public embed,
/// matching the Java bot's `hook.setEphemeral(false).sendMessage(...)` behavior.
/// Falls back to a standalone channel message if the followup fails or for prefix commands.
pub async fn send_public_followup(
    ctx: crate::state::Context<'_>,
    ack_text: Option<&str>,
    content: Option<String>,
    embed: serenity::CreateEmbed,
    file: Option<serenity::CreateAttachment>,
) -> Result<(), crate::state::BotError> {
    if let poise::Context::Application(app_ctx) = ctx {
        if let Some(ack) = ack_text {
            let _ = app_ctx
                .interaction
                .edit_response(
                    ctx.http(),
                    serenity::EditInteractionResponse::new().content(ack),
                )
                .await;
        }
        let mut followup = serenity::CreateInteractionResponseFollowup::new()
            .ephemeral(false)
            .embed(embed.clone());
        if let Some(ref text) = content {
            followup = followup.content(text);
        }
        if let Some(ref att) = file {
            followup = followup.add_file(att.clone());
        }
        match app_ctx
            .interaction
            .create_followup(ctx.http(), followup)
            .await
        {
            Ok(_) => {
                let _ = app_ctx.interaction.delete_response(ctx.http()).await;
                return Ok(());
            }
            Err(err) => {
                tracing::warn!(
                    "Public interaction followup failed; falling back to channel message: {err}"
                );
            }
        }
    }

    let mut msg = serenity::CreateMessage::new().embed(embed);
    if let Some(text) = content {
        msg = msg.content(text);
    }
    if let Some(att) = file {
        msg = msg.add_file(att);
    }
    ctx.channel_id().send_message(ctx.http(), msg).await?;
    delete_ephemeral_ack(ctx).await;
    Ok(())
}
