use std::sync::Arc;
use std::time::Duration;

use chrono::Datelike;
use poise::serenity_prelude as serenity;
use risk_core::{Game, GamePhase, LegacyInstant, LegacyNation};
use risk_service::DEFAULT_BORDER_RGB;
use risk_storage::{
    create_saves_backup, read_json, write_json_atomic, AutomaticPingConfig, NameStyleConfig,
    DEFAULT_RETENTION,
};
use tracing::{info, warn};

use crate::state::BotState;

#[derive(Clone, Copy, Debug, Default)]
pub struct NameStyleRollout {
    pub updated: usize,
    pub missing_permission: usize,
    pub unavailable: usize,
    pub failed: usize,
}

impl NameStyleRollout {
    pub fn complete(self) -> bool {
        self.missing_permission == 0 && self.unavailable == 0 && self.failed == 0
    }
}

/// Applies `NameStyleConfig` to a single guild using Discord's `PATCH /guilds/{id}/members/@me`.
pub async fn apply_name_style_to_guild(
    state: &BotState,
    guild_id: u64,
    style: &NameStyleConfig,
) -> Result<(), String> {
    let url = format!("https://discord.com/api/v10/guilds/{guild_id}/members/@me");
    let body = serde_json::json!({
        "display_name_font_id": style.font,
        "display_name_effect_id": style.effect,
        "display_name_colors": style.colors,
    });
    let resp = state
        .http_client
        .patch(&url)
        .header("Authorization", format!("Bot {}", state.auth.token))
        .json(&body)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("HTTP {}", resp.status()))
    }
}

/// Rolls out `NameStyleConfig` across all cached guilds, matching `NameStyleService.rollout`.
pub async fn rollout_name_style(
    state: &BotState,
    cache: &serenity::Cache,
    style: &NameStyleConfig,
) -> NameStyleRollout {
    let guild_targets: Vec<(u64, bool)> = {
        let mut out = Vec::new();
        for gid in cache.guilds() {
            let can_nick = cache
                .guild(gid)
                .map(|g| {
                    let me_id = cache.current_user().id;
                    g.members
                        .get(&me_id)
                        .and_then(|m| m.permissions)
                        .map(|p| p.change_nickname())
                        .unwrap_or(true)
                })
                .unwrap_or(true);
            out.push((gid.get(), can_nick));
        }
        out
    };

    let mut result = NameStyleRollout::default();
    for (gid, can_nick) in guild_targets {
        if !can_nick {
            result.missing_permission += 1;
            continue;
        }
        match apply_name_style_to_guild(state, gid, style).await {
            Ok(()) => result.updated += 1,
            Err(e) => {
                warn!(guild = gid, error = %e, "Could not change bot name style");
                result.failed += 1;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    if style.is_reset() && result.complete() {
        let _ = std::fs::remove_file(state.service.paths.name_style_file());
        if let Ok(mut saved) = state.saved_name_style.write() {
            *saved = None;
        }
    }

    result
}

/// True on Mondays until the weekly auto-train has recorded today's local date.
pub fn should_run_monday_auto_train(today: chrono::NaiveDate, last_run_date: Option<&str>) -> bool {
    if today.weekday() != chrono::Weekday::Mon {
        return false;
    }
    let today_str = today.format("%Y-%m-%d").to_string();
    last_run_date.map(str::trim) != Some(today_str.as_str())
}

/// Spawns periodic background tasks matching Java's StartableService implementations.
pub fn spawn_background_services(
    state: Arc<BotState>,
    http: Arc<serenity::Http>,
    cache: Arc<serenity::Cache>,
) {
    // 0. Initial NameStyle rollout if configured on disk
    if let Some(style) = state.saved_name_style.read().ok().and_then(|g| g.clone()) {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let res = rollout_name_style(&state, &cache, &style).await;
            info!(?res, "Completed startup name style rollout");
        });
    }

    // 1. SaveBackupService (1h initial delay, 24h period, retention 7)
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(24 * 3600));
            loop {
                ticker.tick().await;
                let saves = state.service.paths.saves_dir();
                let backups = state.service.paths.backups_dir();
                match tokio::task::spawn_blocking(move || {
                    create_saves_backup(&saves, &backups, DEFAULT_RETENTION)
                })
                .await
                {
                    Ok(Ok(Some(path))) => info!(backup = %path.display(), "Created saves backup"),
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => warn!(error = %e, "Backup failed"),
                    Err(e) => warn!(error = %e, "Backup task panicked"),
                }
            }
        });
    }

    // 2. UptimeKumaService (60s heartbeat if RISKRIEG_UPTIME_KUMA_URL set)
    if let Some(base_url) = state.uptime_kuma_url.clone() {
        let client = state.http_client.clone();
        let clean_base = base_url.split('?').next().unwrap_or(&base_url).to_owned();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticker.tick().await;
                let url = format!("{clean_base}?status=up&msg=OK&ping=0");
                let _ = client.get(&url).send().await;
            }
        });
    }

    // 3. AutomaticPingService + 2-hour idle setup round expiry + 7-day replay pruning (60s poll)
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            let mut ticks = 0u64;
            loop {
                ticker.tick().await;
                sweep_expired_setup_rounds(&state, &http).await;
                if ticks.is_multiple_of(60) {
                    recover_expert_sessions(&state).await;
                    let now_s = LegacyInstant::now().seconds;
                    let removed = risk_storage::prune_expired_replays(&state.service.paths, now_s);
                    if removed > 0 {
                        info!(removed, "Pruned expired 7-day match replays");
                    }
                }
                ticks = ticks.wrapping_add(1);
                if state.ping_paused.load(std::sync::atomic::Ordering::Relaxed) {
                    continue;
                }
                scan_due_pings(&state, &http).await;
            }
        });
    }

    // 5. Riskgine auto-trainer: every Monday (local date), eligible research and replay data, weights-only output.
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(3600));
            loop {
                ticker.tick().await;
                let today = chrono::Local::now().date_naive();
                let marker = state.service.paths.riskgine_auto_train_marker_file();
                let last = std::fs::read_to_string(&marker).ok();
                if !should_run_monday_auto_train(today, last.as_deref()) {
                    continue;
                }
                let paths = state.service.paths.clone();
                let result = tokio::task::spawn_blocking(move || {
                    risk_ai::train::train_from_paths(&paths, true)
                })
                .await;
                match result {
                    Ok(Ok(outcome)) => info!(
                        replays = outcome.replays_used,
                        positions = outcome.positions,
                        move_samples = outcome.move_samples,
                        training_sources = %outcome.sources,
                        held_out_sources = %outcome.held_out_sources,
                        independent_validation = outcome.independent_validation,
                        held_out_preferences = ?outcome.held_out_preference_loss,
                        validation_before = outcome.validation_loss_before,
                        validation_after = outcome.validation_loss_after,
                        improved = outcome.improved,
                        applied = outcome.applied,
                        "Weekly Monday Riskgine auto-train finished"
                    ),
                    Ok(Err(e)) => {
                        warn!(error = %e, "Weekly Monday Riskgine auto-train skipped")
                    }
                    Err(e) => warn!(error = %e, "Weekly Monday Riskgine auto-train panicked"),
                }
                if let Some(parent) = marker.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&marker, format!("{}\n", today.format("%Y-%m-%d")));
            }
        });
    }

    // 4. Metrics logger (every 60s)
    {
        let metrics = Arc::clone(&state.service.metrics);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticker.tick().await;
                info!(
                    render_hits = metrics
                        .render_hits
                        .load(std::sync::atomic::Ordering::Relaxed),
                    render_misses = metrics
                        .render_misses
                        .load(std::sync::atomic::Ordering::Relaxed),
                    render_evictions = metrics
                        .render_evictions
                        .load(std::sync::atomic::Ordering::Relaxed),
                    render_p95_ms = metrics.render_p95_ms(),
                    lock_acquisitions = metrics
                        .lock_acquisitions
                        .load(std::sync::atomic::Ordering::Relaxed),
                    "metrics"
                );
            }
        });
    }
}

/// Builds the exact Discord reminder message matching `AutomaticPingService.reminder(...)`.
pub fn build_reminder_message(game: &Game) -> Option<serenity::CreateMessage> {
    if !matches!(game.phase, GamePhase::Setup | GamePhase::Active) {
        return None;
    }
    let map_val = if game.map_codename.trim().is_empty() {
        "Not selected".to_owned()
    } else {
        format!("`{}`", game.map_codename.trim())
    };
    let staleness = format!("\nLast activity: <t:{}:R>", game.updated_time.seconds);

    if game.phase == GamePhase::Active {
        let player = game.current_player()?;
        let nation = game.nation_by_leader(&player.identifier.id);
        let held = nation
            .map(|n| {
                game.claims
                    .iter()
                    .filter(|c| c.identifier.id == n.identifier.id)
                    .count()
            })
            .unwrap_or(0);
        let color = nation
            .and_then(|n| game.palette.color_by_id(n.color_id))
            .map(|c| c.argb() & 0x00FF_FFFF)
            .unwrap_or(DEFAULT_BORDER_RGB);
        let color_name = nation
            .and_then(|n| game.palette.color_by_id(n.color_id))
            .map(|c| c.name.as_str())
            .unwrap_or("");
        let player_lbl = crate::util::format_player_bold_direct(
            &player.name,
            game.player_handle(&player.identifier.id).unwrap_or(""),
        );
        let desc = if color_name.is_empty() {
            format!("{player_lbl}: it is your turn.{staleness}")
        } else {
            format!("{player_lbl} ({color_name}): it is your turn.{staleness}")
        };
        let embed = serenity::CreateEmbed::new()
            .color(color)
            .title("Turn Reminder")
            .description(desc)
            .field("Map", map_val, true)
            .field(
                "Territories",
                format!(
                    "{held} {}",
                    if held == 1 {
                        "territory"
                    } else {
                        "territories"
                    }
                ),
                true,
            )
            .field("Next", "`/claim` or `/skip`", true);
        return Some(
            serenity::CreateMessage::new()
                .content(format!("<@{}>", player.identifier.id))
                .allowed_mentions(serenity::CreateAllowedMentions::new().all_users(true))
                .embed(embed),
        );
    }

    if game.nations.is_empty() {
        return None;
    }
    let mut pending: Vec<&LegacyNation> = game
        .nations
        .iter()
        .filter(|n| {
            !game
                .claims
                .iter()
                .any(|c| c.identifier.id == n.identifier.id)
        })
        .collect();
    pending.sort_by(|a, b| {
        a.color_id
            .cmp(&b.color_id)
            .then_with(|| a.leader_identifier.id.cmp(&b.leader_identifier.id))
    });
    let territories_val = format!("{} / {} held", game.claims.len(), game.nations.len());

    if !pending.is_empty() {
        let mut mentions = Vec::new();
        for n in &pending {
            let m = format!("<@{}>", n.leader_identifier.id);
            if !mentions.contains(&m) {
                mentions.push(m);
            }
        }
        let mention_text = mentions.join(", ");
        let color = if pending.len() == 1 {
            game.palette
                .color_by_id(pending[0].color_id)
                .map(|c| c.argb() & 0x00FF_FFFF)
                .unwrap_or(DEFAULT_BORDER_RGB)
        } else {
            DEFAULT_BORDER_RGB
        };
        let next = if game.map_codename.is_empty() {
            "`/map` · `/claim`"
        } else {
            "`/claim`"
        };
        let embed = serenity::CreateEmbed::new()
            .color(color)
            .title("Setup Reminder")
            .description(format!(
                "Waiting on {mention_text} to claim a capital.{staleness}"
            ))
            .field("Map", map_val, true)
            .field("Territories", territories_val, true)
            .field("Next", next, true);
        return Some(
            serenity::CreateMessage::new()
                .content(mention_text)
                .allowed_mentions(serenity::CreateAllowedMentions::new().all_users(true))
                .embed(embed),
        );
    }

    let mut all_nations: Vec<&LegacyNation> = game.nations.iter().collect();
    all_nations.sort_by(|a, b| {
        a.color_id
            .cmp(&b.color_id)
            .then_with(|| a.leader_identifier.id.cmp(&b.leader_identifier.id))
    });
    let mut mentions = Vec::new();
    for n in &all_nations {
        let m = format!("<@{}>", n.leader_identifier.id);
        if !mentions.contains(&m) {
            mentions.push(m);
        }
    }
    let mention_text = mentions.join(", ");
    let color = if all_nations.len() == 1 {
        game.palette
            .color_by_id(all_nations[0].color_id)
            .map(|c| c.argb() & 0x00FF_FFFF)
            .unwrap_or(DEFAULT_BORDER_RGB)
    } else {
        DEFAULT_BORDER_RGB
    };
    let embed = serenity::CreateEmbed::new()
        .color(color)
        .title("Setup Reminder")
        .description(format!("All capitals claimed. Run /start!{staleness}"))
        .field("Map", map_val, true)
        .field("Territories", territories_val, true)
        .field("Next", "`/start`", true);
    Some(
        serenity::CreateMessage::new()
            .content(mention_text)
            .allowed_mentions(serenity::CreateAllowedMentions::new().all_users(true))
            .embed(embed),
    )
}

async fn sweep_expired_setup_rounds(state: &BotState, http: &serenity::Http) {
    let saves_dir = state.service.paths.saves_dir();
    let Ok(groups) = std::fs::read_dir(&saves_dir) else {
        return;
    };
    let now_s = LegacyInstant::now().seconds;

    for group_entry in groups.flatten() {
        let group_path = group_entry.path();
        if !group_path.is_dir() {
            continue;
        }
        let Some(gid) = group_path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(files) = std::fs::read_dir(&group_path) else {
            continue;
        };
        for file_entry in files.flatten() {
            let path = file_entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(cid) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let lock = state.service.game_lock(gid, cid);
            let _guard = lock.lock().await;
            let Ok(Some(game)) = state.service.load_game(gid, cid) else {
                continue;
            };
            let Some(msg) = game.setup_expiry_message(now_s) else {
                continue;
            };
            let _ = state.service.delete_game(gid, cid).await;
            let _ = std::fs::remove_file(state.service.paths.auto_ping_file(gid, cid));
            if let Ok(channel_id) = cid.parse::<u64>() {
                if let Err(e) = serenity::ChannelId::new(channel_id).say(http, msg).await {
                    warn!(channel = channel_id, error = %e, "Failed to announce expired round");
                }
            }
        }
    }
}

async fn recover_expert_sessions(state: &Arc<BotState>) {
    let paths = state.service.paths.clone();
    let Ok(channels) = tokio::task::spawn_blocking(move || {
        risk_storage::expert::channels(&paths).collect::<Vec<_>>()
    })
    .await
    else {
        return;
    };
    for (guild, channel, store) in channels {
        let service = state.service.clone();
        let guard = service.game_lock(&guild, &channel).lock_owned().await;
        let result = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let game = service.load_game(&guild, &channel)?;
            store.recover(game.as_ref())
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(%error, "Could not recover expert recording"),
            Err(error) => warn!(%error, "Expert recording recovery task failed"),
        }
    }
}

async fn scan_due_pings(state: &BotState, http: &serenity::Http) {
    let root = state.service.paths.auto_ping_dir();
    let Ok(groups) = std::fs::read_dir(&root) else {
        return;
    };
    let now_s = LegacyInstant::now().seconds;

    for group_entry in groups.flatten() {
        let group_path = group_entry.path();
        if !group_path.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&group_path) else {
            continue;
        };
        for file_entry in files.flatten() {
            let path = file_entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let mut cfg = match read_json::<AutomaticPingConfig>(&path) {
                Ok(c) => c,
                Err(e) => {
                    warn!(path = %path.display(), error = %e, "Failed to read automatic ping config");
                    continue;
                }
            };
            if !cfg.enabled {
                continue;
            }
            let interval_s = (cfg.interval.as_minutes() * 60) as i64;
            let last_s = cfg.last_ping.map(|i| i.seconds).unwrap_or(0);
            if now_s < last_s + interval_s {
                continue;
            }
            let Ok(Some(game)) = state.service.load_game(&cfg.group_id, &cfg.identifier.id) else {
                cfg.enabled = false;
                let _ = write_json_atomic(&path, &cfg);
                continue;
            };
            if now_s < game.updated_time.seconds + interval_s {
                continue;
            }
            let Ok(channel_id) = cfg.identifier.id.parse::<u64>() else {
                continue;
            };
            if let Some(msg) = build_reminder_message(&game) {
                match serenity::ChannelId::new(channel_id)
                    .send_message(http, msg)
                    .await
                {
                    Ok(_) => {
                        cfg.last_ping = Some(LegacyInstant::now());
                        let _ = write_json_atomic(&path, &cfg);
                    }
                    Err(e) => {
                        // Auto-disable on Discord Unknown Channel (10003) matching Java.
                        if matches!(
                            &e,
                            serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r))
                                if r.error.code == 10003
                        ) {
                            cfg.enabled = false;
                            let _ = write_json_atomic(&path, &cfg);
                        } else {
                            warn!(channel = channel_id, error = %e, "Failed to send reminder");
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monday_auto_train_runs_once_per_monday() {
        use chrono::NaiveDate;
        let monday = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let tuesday = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        assert!(should_run_monday_auto_train(monday, None));
        assert!(should_run_monday_auto_train(monday, Some("2026-12-14")));
        assert!(!should_run_monday_auto_train(monday, Some("2026-12-21\n")));
        assert!(!should_run_monday_auto_train(tuesday, None));
        assert!(!should_run_monday_auto_train(tuesday, Some("2026-12-21")));
    }
}
