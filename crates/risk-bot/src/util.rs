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
        .unwrap_or(true)
}

/// Returns the `<@id> it is your turn.` ping text when `mentionOnTurn` is enabled for the guild
/// and the game is still active with a current player.
pub fn turn_mention_for(
    state: &BotState,
    guild_id: &str,
    spec: &TurnEmbedSpec,
    ended: bool,
) -> Option<String> {
    if ended {
        return None;
    }
    let active_id = spec.active_player_id.as_deref()?;
    let gid_num = guild_id.parse::<u64>().ok()?;
    if should_mention_on_turn(state, gid_num) {
        Some(format!("<@{active_id}> it is your turn."))
    } else {
        None
    }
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

/// Sends an ephemeral green ACK embed first, then posts the public result embed as an
/// interaction followup replying to that ACK (matching the Java bot exactly).
///
/// The runner sees the public map embed replying to their ephemeral ACK. Because the ACK is
/// ephemeral, everyone else (and the runner after dismissing it) sees Discord's
/// `Original message was deleted` indicator right above the public embed.
/// Falls back to a standalone channel message if the followup fails or for prefix commands.
pub async fn send_public_followup(
    ctx: crate::state::Context<'_>,
    ack_text: Option<&str>,
    content: Option<String>,
    embed: serenity::CreateEmbed,
    file: Option<serenity::CreateAttachment>,
) -> Result<(), crate::state::BotError> {
    let _ = send_public_followup_returning(ctx, ack_text, content, embed, file).await?;
    Ok(())
}

/// Same as `send_public_followup`, returning the sent Discord message so opt-in realtime
/// Riskgine analysis can edit that same embed in place after the move is already posted.
pub async fn send_public_followup_returning(
    ctx: crate::state::Context<'_>,
    ack_text: Option<&str>,
    content: Option<String>,
    embed: serenity::CreateEmbed,
    file: Option<serenity::CreateAttachment>,
) -> Result<Option<serenity::Message>, crate::state::BotError> {
    send_public_followup_with_components(ctx, ack_text, content, embed, file, Vec::new()).await
}

/// Same as `send_public_followup_returning`, with optional interactive Discord button rows.
pub async fn send_public_followup_with_components(
    ctx: crate::state::Context<'_>,
    ack_text: Option<&str>,
    content: Option<String>,
    embed: serenity::CreateEmbed,
    file: Option<serenity::CreateAttachment>,
    components: Vec<serenity::CreateActionRow>,
) -> Result<Option<serenity::Message>, crate::state::BotError> {
    if let poise::Context::Application(app_ctx) = ctx {
        if let Some(ack) = ack_text {
            let ack_embed = crate::state::make_success_embed(&ctx.command().name, ack);
            let _ = app_ctx
                .interaction
                .edit_response(
                    ctx.http(),
                    serenity::EditInteractionResponse::new().embed(ack_embed),
                )
                .await;
        }
        let mut followup = serenity::CreateInteractionResponseFollowup::new()
            .ephemeral(false)
            .embed(embed.clone());
        if !components.is_empty() {
            followup = followup.components(components.clone());
        }
        if let Some(ref text) = content {
            followup = followup
                .content(text)
                .allowed_mentions(serenity::CreateAllowedMentions::new().all_users(true));
        }
        if let Some(ref att) = file {
            followup = followup.add_file(att.clone());
        }
        match app_ctx
            .interaction
            .create_followup(ctx.http(), followup)
            .await
        {
            Ok(msg) => {
                return Ok(Some(msg));
            }
            Err(err) => {
                tracing::warn!(
                    "Public interaction followup failed; falling back to channel message: {err}"
                );
            }
        }
    }

    let mut msg = serenity::CreateMessage::new().embed(embed);
    if !components.is_empty() {
        msg = msg.components(components);
    }
    if let Some(text) = content {
        msg = msg
            .content(text)
            .allowed_mentions(serenity::CreateAllowedMentions::new().all_users(true));
    }
    if let Some(att) = file {
        msg = msg.add_file(att);
    }
    let sent = ctx.channel_id().send_message(ctx.http(), msg).await?;
    Ok(Some(sent))
}

/// Builds the dedicated color-coded Riskgine evaluation card embed.
pub fn build_riskgine_embed(analysis: &risk_ai::MoveAnalysis) -> serenity::CreateEmbed {
    let color = match analysis.grade {
        risk_ai::MoveGrade::Brilliant => 0x26C6DA,
        risk_ai::MoveGrade::Best => 0x43A047,
        risk_ai::MoveGrade::Good => 0x78909C,
        risk_ai::MoveGrade::Inaccuracy => 0xFBC02D,
        risk_ai::MoveGrade::Blunder => 0xE53935,
    };
    let pct = (analysis.after_win_prob * 100.0).round().clamp(0.0, 100.0) as i32;
    let shown_ev = if analysis.has_luck {
        analysis.decision_ev
    } else {
        analysis.eval_delta
    };
    let title = format!(
        "{} · {:+.1} EV · {}% est. win",
        analysis.grade.label(),
        shown_ev,
        pct
    );
    let mut desc = analysis.commentary.clone();
    if analysis.has_luck {
        let mut metrics = format!("Accuracy: {:.0}%", analysis.accuracy_pct);
        if analysis.luck.abs() >= 0.4 {
            metrics.push_str(&format!(" · Luck: {:+.1}", analysis.luck));
        }
        desc.push_str(&format!("\n{metrics}"));
    }
    if !analysis.tags.is_empty() {
        desc.push_str(&format!("\n*{}*", analysis.tags.join(" · ")));
    }
    serenity::CreateEmbed::new()
        .color(color)
        .title(title)
        .description(desc)
        .footer(serenity::CreateEmbedFooter::new(format!(
            "Riskgine {} (Beta, Experimental)\n{}",
            risk_ai::RISKGINE_VERSION,
            risk_ai::RISKGINE_FINEPRINT
        )))
}

/// Runs Riskgine evaluation in the background for `/claim` turns (with exact attempted targets
/// so decision EV and dice luck are separated cleanly), throttled via `AnalysisQueue`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_riskgine_card_edit(
    http: std::sync::Arc<serenity::Http>,
    queue: std::sync::Arc<crate::state::AnalysisQueue>,
    mut msg: serenity::Message,
    base_embed: serenity::CreateEmbed,
    before_game: risk_core::Game,
    after_game: risk_core::Game,
    topo: std::sync::Arc<risk_ai::FastTopology>,
    adj: risk_map::AdjacencyTable,
    nation_id: String,
    actor_label: String,
    attempted_targets: Option<Vec<String>>,
) {
    let Some(ticket) = queue.try_reserve() else {
        tracing::debug!("Skipping realtime Riskgine edit: analysis queue saturated");
        return;
    };
    tokio::spawn(async move {
        let Some(permit) = ticket.acquire().await else {
            return;
        };
        let res = tokio::task::spawn_blocking(move || {
            risk_ai::analyze_transition_with_arc(
                &before_game,
                &after_game,
                topo,
                &adj,
                &nation_id,
                &actor_label,
                attempted_targets.as_deref(),
            )
        })
        .await;
        // Release CPU permit before the Discord REST edit.
        drop(permit);
        let Ok(analysis) = res else {
            return;
        };
        let riskgine_embed = build_riskgine_embed(&analysis);
        if let Err(e) = msg
            .edit(
                &http,
                serenity::EditMessage::new().embeds(vec![base_embed, riskgine_embed]),
            )
            .await
        {
            tracing::warn!("Failed to edit embed with Riskgine analysis: {e}");
        }
    });
}

/// Runs Riskgine evaluation for non-`/claim` Campaign actions (`/build`, `/research`,
/// `/strike`, `/nuke`) without comparing them against `/claim` targets.
#[allow(clippy::too_many_arguments)]
pub fn spawn_riskgine_campaign_card_edit(
    http: std::sync::Arc<serenity::Http>,
    queue: std::sync::Arc<crate::state::AnalysisQueue>,
    mut msg: serenity::Message,
    base_embed: serenity::CreateEmbed,
    before_game: risk_core::Game,
    after_game: risk_core::Game,
    topo: std::sync::Arc<risk_ai::FastTopology>,
    adj: risk_map::AdjacencyTable,
    nation_id: String,
    actor_label: String,
) {
    let Some(ticket) = queue.try_reserve() else {
        tracing::debug!("Skipping Campaign Riskgine edit: analysis queue saturated");
        return;
    };
    tokio::spawn(async move {
        let Some(permit) = ticket.acquire().await else {
            return;
        };
        let res = tokio::task::spawn_blocking(move || {
            risk_ai::analyze_campaign_action_with_arc(
                &before_game,
                &after_game,
                topo,
                &adj,
                &nation_id,
                &actor_label,
            )
        })
        .await;
        // Release CPU permit before the Discord REST edit.
        drop(permit);
        let Ok(analysis) = res else {
            return;
        };
        let riskgine_embed = build_riskgine_embed(&analysis);
        if let Err(e) = msg
            .edit(
                &http,
                serenity::EditMessage::new().embeds(vec![base_embed, riskgine_embed]),
            )
            .await
        {
            tracing::warn!("Failed to edit embed with Riskgine Campaign analysis: {e}");
        }
    });
}
