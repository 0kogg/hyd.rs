mod commands;
mod services;
mod state;
mod util;

use std::path::Path;
use std::sync::Arc;

use poise::serenity_prelude as serenity;
use risk_map::{decode_any_map, encode_rsm, rsm_from_rkm, AnyMap, RkmMetadata, RsmMap};
use risk_render::TypographyEngine;
use risk_service::GameService;
use risk_storage::{
    load_dotenv, migrate_from_java, read_json, write_json_atomic, AuthConfig, BotConfig, DataPaths,
    LocalizationBundles, MigrateOptions,
};
use tracing::{info, warn};

use crate::state::{BotError, BotState};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Load .env if present (does not override already-set env vars).
    let _ = load_dotenv(Path::new(".env"));

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = DataPaths::from_env();

    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            print_help();
            return Ok(());
        }
        Some("--init") => {
            return run_init(&paths);
        }
        Some("--check") => {
            return run_check(&paths);
        }
        Some("--migrate") => {
            return run_migrate(&args[1..], &paths);
        }
        Some("--convert-map") => {
            return run_convert_map(&args[1..]);
        }
        Some("--unpack-map") => {
            return run_unpack_map(&args[1..]);
        }
        Some("--pack-map") => {
            return run_pack_map(&args[1..]);
        }
        _ => {}
    }

    let auth_path = paths.auth_file();
    let auth = AuthConfig::from_env_or_file(&auth_path).map_err(|e| {
        format!(
            "No Discord credentials found ({e}).\n\
             Quick setup:\n\
               1) Run `risk-bot --init` to create res/auth/auth.json and directories, OR\n\
               2) Set DISCORD_TOKEN in your environment or .env file.\n\
             Looked for auth file at: {}",
            auth_path.display()
        )
    })?;
    let bot_cfg: BotConfig = read_json(&paths.bot_config_file()).unwrap_or_default();

    let service = Arc::new(GameService::new(paths));
    let _ = service.capital_mask();
    let state = Arc::new(BotState::new(service, auth));
    info!(
        data_root = %state.service.paths.root().display(),
        locales = state.locales.locale_count(),
        "Loaded runtime paths and command localization bundles"
    );

    let framework_state = Arc::clone(&state);
    let register_on_startup = bot_cfg.register_commands_on_startup;

    let mut commands = vec![
        commands::general::ping(),
        commands::general::help(),
        commands::general::maps(),
        commands::setup::create(),
        commands::setup::join(),
        commands::setup::map_select(),
        commands::setup::start(),
        commands::game::claim(),
        commands::game::skip(),
        commands::game::turn(),
        commands::game::palette(),
        commands::game::stats(),
        commands::game::leave(),
        commands::alliances::ally(),
        commands::alliances::unally(),
        commands::alliances::alliances(),
        commands::alliances::give(),
        commands::admin::kick(),
        commands::admin::end(),
        commands::admin::analysis(),
        commands::admin::services(),
        commands::admin::config(),
        commands::admin::addmap(),
        commands::admin::adjustmap(),
        commands::admin::namestyle(),
        commands::admin::train(),
        commands::expert::expertrec(),
        commands::expert::expertconsent(),
        commands::expert::annotate(),
        commands::admin::calibrate(),
        commands::campaign::campaign(),
        commands::campaign::build(),
        commands::campaign::research(),
        commands::campaign::strike(),
        commands::campaign::nuke(),
        commands::campaign::spy(),
        commands::replays::replays(),
        commands::replays::replay(),
        commands::bot_ai::addbot(),
    ];
    apply_command_localizations(&mut commands, &state.locales);

    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands,
            event_handler: |ctx, event, _framework, data| {
                Box::pin(async move {
                    if let serenity::FullEvent::InteractionCreate {
                        interaction: serenity::Interaction::Component(comp),
                    } = event
                    {
                        let interaction_id = comp.id.get();
                        if let Err(error) =
                            commands::replays::handle_replay_component(ctx, data, comp).await
                        {
                            warn!(
                                interaction_id,
                                error = %error,
                                "Replay component handler failed"
                            );
                        }
                    }
                    Ok(())
                })
            },
            on_error: |error| {
                Box::pin(async move {
                    match error {
                        poise::FrameworkError::Command { error, ctx, .. } => {
                            let cmd = ctx.command().name.clone();
                            warn!(command = %cmd, error = %error, "Slash command failed");
                            let _ = ctx
                                .send(
                                    poise::CreateReply::default()
                                        .embed(state::make_error_embed(&cmd, &error.to_string()))
                                        .ephemeral(true),
                                )
                                .await;
                        }
                        other => {
                            let _ = poise::builtins::on_error(other).await;
                        }
                    }
                })
            },
            ..Default::default()
        })
        .setup(move |ctx, ready, framework| {
            let state = Arc::clone(&framework_state);
            Box::pin(async move {
                info!(bot = %ready.user.name, "Connected to Discord");
                if state.is_owner_empty() {
                    if let Ok(app) = ctx.http.get_current_application_info().await {
                        if let Some(owner) = app.owner {
                            state.add_owner(owner.id.get());
                            info!(owner_id = owner.id.get(), "Resolved bot owner from Discord");
                        }
                    }
                }
                if register_on_startup {
                    poise::builtins::register_globally(ctx, &framework.options().commands).await?;
                    info!(
                        count = framework.options().commands.len(),
                        "Registered global slash commands"
                    );
                }
                services::spawn_background_services(
                    Arc::clone(&state),
                    Arc::clone(&ctx.http),
                    Arc::clone(&ctx.cache),
                );
                Ok(state)
            })
        })
        .build();

    let intents = serenity::GatewayIntents::GUILDS;
    let mut client = serenity::ClientBuilder::new(&state.auth.token, intents)
        .framework(framework)
        .await?;

    let shard_manager = Arc::clone(&client.shard_manager);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            info!("Shutting down gracefully...");
            shard_manager.shutdown_all().await;
        }
    });

    if let Err(err) = client.start().await {
        warn!(error = %err, "Discord client exited with error");
        return Err(err.into());
    }
    Ok(())
}

fn print_help() {
    println!(
        "heydan.risk (hyd.rs, BETA) v{}\n\n\
         USAGE:\n\
           risk-bot                              Start the Discord bot (reads .env, DISCORD_TOKEN, or res/auth/auth.json)\n\
           risk-bot --init                       Create required data directories and template config files\n\
           risk-bot --check                      Verify credentials, maps (SHA-512), fonts, and assets without connecting\n\
           risk-bot --migrate <from> [OPTIONS]   Copy and validate saves, configs, maps, and assets from Java heydan.risk\n\
           risk-bot --convert-map <in.rkm> [--out <out.rsm>]   Convert classic .rkm (+ metadata JSON) to .rsm\n\
           risk-bot --unpack-map <in> [--out <dir>]            Unpack .rkm or .rsm into editable map.json + PNGs\n\
           risk-bot --pack-map <dir> [--out <out.rsm>]         Pack edited folder back into validated .rsm\n\
           risk-bot --help                       Show this help message\n\n\
         MIGRATE OPTIONS:\n\
           --to <dir>        Destination root directory (defaults to RISKRIEG_HOME / current root)\n\
           --dry-run         Validate and preview migration without writing any files\n\
           --overwrite       Replace files that already exist in the destination\n\
           --write-env       Generate <dest>/.env from source res/auth/auth.json instead of copying auth.json\n\
           --skip-auth       Do not copy auth.json or generate .env\n\n\
         ENV VARS:\n\
           RISKRIEG_HOME             Override data root directory (auto-detects ./res or ../res)\n\
           DISCORD_TOKEN             Bot token (overrides res/auth/auth.json)\n\
           DISCORD_OWNER_IDS         Comma-separated owner Discord user IDs\n\
           RISKRIEG_UPSTREAM_INVITE  Optional community server invite for /help\n\
           RISKRIEG_UPTIME_KUMA_URL  Optional Uptime Kuma push URL\n\
           RUST_LOG                  Log level filter (default: info)",
        env!("CARGO_PKG_VERSION")
    );
}

fn run_migrate(
    args: &[String],
    default_paths: &DataPaths,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut from: Option<std::path::PathBuf> = None;
    let mut to: Option<std::path::PathBuf> = None;
    let mut opts = MigrateOptions::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => opts.dry_run = true,
            "--overwrite" => opts.overwrite = true,
            "--write-env" => opts.write_env = true,
            "--skip-auth" => opts.skip_auth = true,
            "--to" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err("Missing directory path after --to.".into());
                };
                to = Some(std::path::PathBuf::from(val));
            }
            "--help" | "-h" => {
                print_help();
                return Ok(());
            }
            other if other.starts_with('-') => {
                return Err(format!("Unknown --migrate option: {other}").into());
            }
            other => {
                if from.is_some() {
                    return Err(format!(
                        "Unexpected extra argument '{other}'. Usage: risk-bot --migrate <from> [OPTIONS]"
                    )
                    .into());
                }
                from = Some(std::path::PathBuf::from(other));
            }
        }
        i += 1;
    }

    let Some(from_dir) = from else {
        return Err(
            "Missing source path. Usage: risk-bot --migrate <heydan.risk-dir> [--to <dest>] [--dry-run] [--overwrite] [--write-env] [--skip-auth]"
                .into(),
        );
    };
    let dest_root = to.unwrap_or_else(|| default_paths.root().to_path_buf());

    let report = migrate_from_java(&from_dir, &dest_root, &opts)?;
    let mode_label = if report.dry_run { " (DRY RUN)" } else { "" };
    println!("=== heydan.risk -> hyd.rs migration{mode_label} ===");
    println!("Source:      {}", report.source_res.display());
    println!("Destination: {}", report.dest_root.display());

    if report.same_location {
        println!(
            "Source and destination point to the same res/ directory; hyd.rs reads Java saves and configs in place with no copy needed."
        );
        if report.wrote_env {
            println!("Generated .env from res/auth/auth.json (secret values not printed).");
        }
        return Ok(());
    }

    println!(
        "{}: {} file(s) | Skipped existing: {} | Validated saves: {} | Validated maps: {}",
        if report.dry_run {
            "Would copy"
        } else {
            "Copied"
        },
        report.copied,
        report.skipped_existing,
        report.validated_saves,
        report.validated_maps
    );
    if !report.by_category.is_empty() {
        let breakdown: Vec<String> = report
            .by_category
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect();
        println!("Breakdown:   {}", breakdown.join(", "));
    }
    if report.wrote_env {
        println!(
            "{} .env from res/auth/auth.json (secret values not printed).",
            if report.dry_run {
                "Would generate"
            } else {
                "Generated"
            }
        );
    } else if report.copied_auth {
        println!(
            "{} res/auth/auth.json (secret values not printed). Pass --write-env to convert it to .env instead.",
            if report.dry_run {
                "Would copy"
            } else {
                "Copied"
            }
        );
    }
    for warn in &report.warnings {
        println!("[WARN] {warn}");
    }
    println!();
    if report.dry_run {
        println!("Dry run complete. Re-run without --dry-run to apply.");
    } else {
        println!(
            "Migration complete! Next: stop the Java heydan.risk bot, then run `risk-bot --check`."
        );
    }
    Ok(())
}

fn run_init(paths: &DataPaths) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let dirs = [
        paths.root().join("res/auth"),
        paths.root().join("res/config/bot"),
        paths.root().join("res/config/server"),
        paths.auto_ping_dir(),
        paths.saves_dir(),
        paths.backups_dir(),
        paths.maps_dir(),
        paths.map_metadata_dir(),
    ];
    for dir in &dirs {
        std::fs::create_dir_all(dir)?;
    }

    let bot_cfg_path = paths.bot_config_file();
    if !bot_cfg_path.exists() {
        write_json_atomic(&bot_cfg_path, &BotConfig::default())?;
        println!("Created {}", bot_cfg_path.display());
    }

    let auth_path = paths.auth_file();
    if !auth_path.exists() {
        let template = serde_json::json!({
            "token": "PUT_YOUR_DISCORD_BOT_TOKEN_HERE",
            "ownerIds": []
        });
        write_json_atomic(&auth_path, &template)?;
        println!("Created {}", auth_path.display());
    }

    println!("Initialized data root at {}", paths.root().display());
    println!(
        "Next step: set DISCORD_TOKEN in .env or edit {} then run `risk-bot --check`.",
        auth_path.display()
    );
    Ok(())
}

fn run_check(paths: &DataPaths) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut ok = true;
    println!("=== heydan.risk (hyd.rs, BETA) preflight check ===");
    println!("data_root: {}", paths.root().display());

    // 1. Auth
    match AuthConfig::from_env_or_file(&paths.auth_file()) {
        Ok(auth) if auth.token != "PUT_YOUR_DISCORD_BOT_TOKEN_HERE" => {
            println!(
                "[OK]   Credentials loaded (owners configured: {})",
                auth.owner_ids.len()
            );
        }
        Ok(_) => {
            println!("[WARN] auth.json still has the placeholder token");
            ok = false;
        }
        Err(e) => {
            println!("[WARN] Credentials missing: {e}");
            ok = false;
        }
    }

    // 2. Maps (.rkm and .rsm)
    let mut map_count = 0usize;
    let mut rsm_count = 0usize;
    let mut map_errs = 0usize;
    if let Ok(entries) = std::fs::read_dir(paths.maps_dir()) {
        for entry in entries.flatten() {
            let p = entry.path();
            let ext = p.extension().and_then(|s| s.to_str());
            if ext != Some("rkm") && ext != Some("rsm") {
                continue;
            }
            match std::fs::read(&p)
                .map_err(|e| e.to_string())
                .and_then(|b| decode_any_map(&b).map_err(|e| e.to_string()))
            {
                Ok(AnyMap::Rsm(_)) => {
                    map_count += 1;
                    rsm_count += 1;
                }
                Ok(AnyMap::Rkm(_)) => map_count += 1,
                Err(e) => {
                    println!("[FAIL] Invalid map {}: {e}", p.display());
                    map_errs += 1;
                    ok = false;
                }
            }
        }
    }
    if map_count > 0 && map_errs == 0 {
        println!(
            "[OK]   Maps verified: {map_count} ({rsm_count} .rsm, {} .rkm)",
            map_count - rsm_count
        );
    } else if map_count == 0 {
        println!(
            "[WARN] No .rkm maps found in {}",
            paths.maps_dir().display()
        );
        ok = false;
    }

    // 3. Capital mask
    if paths.capital_mask_file().is_file() {
        println!(
            "[OK]   Capital mask found: {}",
            paths.capital_mask_file().display()
        );
    } else {
        println!(
            "[WARN] Capital mask missing: {}",
            paths.capital_mask_file().display()
        );
        ok = false;
    }

    // 4. Fonts
    let typo = TypographyEngine::new(&paths.fonts_dir());
    println!(
        "[OK]   Bundled fonts loaded: {}/12",
        typo.loaded_font_files()
    );
    if typo.loaded_font_files() == 0 {
        ok = false;
    }

    // 5. Localization bundles
    let locales = risk_storage::LocalizationBundles::load_from_dir(&paths.lang_command_dir());
    println!(
        "[OK]   Localization locales loaded: {}",
        locales.locale_count()
    );

    if ok {
        println!("Preflight PASSED.");
        Ok(())
    } else {
        Err("Preflight completed with warnings/errors.".into())
    }
}

fn parse_in_out(
    args: &[String],
    usage: &str,
) -> Result<
    (std::path::PathBuf, Option<std::path::PathBuf>),
    Box<dyn std::error::Error + Send + Sync>,
> {
    let mut input: Option<std::path::PathBuf> = None;
    let mut output: Option<std::path::PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" | "-o" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err(format!("Missing path after --out. Usage: {usage}").into());
                };
                output = Some(std::path::PathBuf::from(val));
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other if other.starts_with('-') => {
                return Err(format!("Unknown option '{other}'. Usage: {usage}").into());
            }
            other => {
                if input.is_some() {
                    return Err(format!("Unexpected argument '{other}'. Usage: {usage}").into());
                }
                input = Some(std::path::PathBuf::from(other));
            }
        }
        i += 1;
    }
    let Some(inp) = input else {
        return Err(format!("Missing input path. Usage: {usage}").into());
    };
    Ok((inp, output))
}

fn load_as_rsm(input: &Path) -> Result<RsmMap, Box<dyn std::error::Error + Send + Sync>> {
    let bytes = std::fs::read(input)?;
    match decode_any_map(&bytes)? {
        AnyMap::Rsm(m) => Ok(m),
        AnyMap::Rkm(rkm) => {
            let meta_path = input
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("metadata")
                .join(format!("{}.json", rkm.codename));
            let meta: Option<RkmMetadata> = read_json(&meta_path).ok();
            if meta.is_some() {
                println!("Loaded sidecar metadata from {}", meta_path.display());
            }
            Ok(rsm_from_rkm(&rkm, meta.as_ref()))
        }
    }
}

fn run_convert_map(args: &[String]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (input, out_opt) = parse_in_out(args, "risk-bot --convert-map <in.rkm> [--out <out.rsm>]")?;
    let rsm = load_as_rsm(&input)?;
    let out_path = out_opt.unwrap_or_else(|| input.with_extension("rsm"));
    let encoded = encode_rsm(&rsm)?;
    risk_storage::write_bytes_atomic(&out_path, &encoded)?;
    println!(
        "Converted {} -> {} ({} nodes, {} edges, {} bytes)",
        input.display(),
        out_path.display(),
        rsm.manifest.nodes.len(),
        rsm.manifest.edges.len(),
        encoded.len()
    );
    Ok(())
}

fn run_unpack_map(args: &[String]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (input, out_opt) =
        parse_in_out(args, "risk-bot --unpack-map <in.rkm|in.rsm> [--out <dir>]")?;
    let rsm = load_as_rsm(&input)?;
    let out_dir = out_opt.unwrap_or_else(|| {
        let stem = input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unpacked-map");
        Path::new(stem).to_path_buf()
    });
    rsm.write_unpacked(&out_dir)?;
    println!(
        "Unpacked {} -> {} (map.json, base.png{})",
        input.display(),
        out_dir.display(),
        if rsm.text_layer_png.is_some() {
            ", text.png"
        } else {
            ""
        }
    );
    Ok(())
}

fn run_pack_map(args: &[String]) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (input_dir, out_opt) = parse_in_out(args, "risk-bot --pack-map <dir> [--out <out.rsm>]")?;
    let rsm = RsmMap::read_unpacked(&input_dir)?;
    let out_path = out_opt
        .unwrap_or_else(|| std::path::PathBuf::from(format!("{}.rsm", rsm.manifest.codename)));
    let encoded = encode_rsm(&rsm)?;
    risk_storage::write_bytes_atomic(&out_path, &encoded)?;
    println!(
        "Packed {} -> {} ({} nodes, {} edges, {} bytes)",
        input_dir.display(),
        out_path.display(),
        rsm.manifest.nodes.len(),
        rsm.manifest.edges.len(),
        encoded.len()
    );
    Ok(())
}

fn apply_command_localizations(
    commands: &mut [poise::Command<Arc<BotState>, BotError>],
    bundles: &LocalizationBundles,
) {
    for cmd in commands.iter_mut() {
        let loc = bundles.command_localizations(&cmd.name);
        cmd.name_localizations = loc.names;
        cmd.description_localizations = loc.descriptions;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    fn repo_root() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let root = dir
            .ancestors()
            .nth(2)
            .expect("crate risk-bot must be under workspace root.");
        root.to_path_buf()
    }

    #[test]
    fn apply_command_localizations_populates_ping_from_modules() {
        let bundles = LocalizationBundles::load_from_dir(&repo_root().join("res/lang/command"));
        let mut commands = vec![commands::general::ping()];
        apply_command_localizations(&mut commands, &bundles);
        assert_eq!(
            commands[0]
                .name_localizations
                .get("id-ID")
                .map(String::as_str),
            Some("ping")
        );
        assert_eq!(
            commands[0]
                .description_localizations
                .get("id-ID")
                .map(String::as_str),
            Some("Periksa apabila bot sedang online dan berfungsi dengan baik.")
        );
        assert_eq!(
            commands[0]
                .description_localizations
                .get("en-US")
                .map(String::as_str),
            Some("Check whether the bot is online and functional.")
        );
    }

    #[test]
    fn apply_command_localizations_leaves_unbundled_commands_untouched() {
        let bundles = LocalizationBundles::load_from_dir(&repo_root().join("res/lang/command"));
        let mut bot = vec![commands::bot_ai::addbot()];
        apply_command_localizations(&mut bot, &bundles);
        assert!(
            bot[0].name_localizations.is_empty() && bot[0].description_localizations.is_empty()
        );
    }
}
