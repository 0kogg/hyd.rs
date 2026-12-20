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
        .author(serenity::CreateEmbedAuthor::new(&spec.author))
        .title(&spec.title)
        .description(&spec.description)
        .footer(serenity::CreateEmbedFooter::new(&spec.footer));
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
