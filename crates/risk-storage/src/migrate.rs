use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use risk_core::LegacySave;
use risk_map::decode_rkm;

use crate::atomic::{read_json, write_bytes_atomic, StorageError};
use crate::configs::{
    AuthConfig, AutomaticPingConfig, BotConfig, NameStyleConfig, PlayersColorFile, ServerConfig,
};

/// Options controlling a migration from a `heydan.risk` (Java) installation into `hyd.rs`.
#[derive(Clone, Debug, Default)]
pub struct MigrateOptions {
    /// Preview all actions and validate source files without writing anything.
    pub dry_run: bool,
    /// Replace destination files that already exist instead of skipping them.
    pub overwrite: bool,
    /// Do not copy `res/auth/auth.json` into the destination.
    pub skip_auth: bool,
    /// Write `DISCORD_TOKEN` / `DISCORD_OWNER_IDS` / `DISCORD_CLIENT_ID` into `<dest>/.env`
    /// from the source `res/auth/auth.json` (never prints secret values).
    pub write_env: bool,
}

/// Summary of a completed (or dry-run) migration.
#[derive(Clone, Debug, Default)]
pub struct MigrateReport {
    pub source_res: PathBuf,
    pub dest_root: PathBuf,
    pub same_location: bool,
    pub dry_run: bool,
    pub copied: usize,
    pub skipped_existing: usize,
    pub validated_saves: usize,
    pub validated_maps: usize,
    pub copied_auth: bool,
    pub wrote_env: bool,
    pub by_category: BTreeMap<String, usize>,
    pub warnings: Vec<String>,
}

const RUNTIME_SUBDIRS: &[(&str, &str)] = &[
    ("saves", "saves"),
    ("config/bot", "config/bot"),
    ("config/server", "config/server"),
    ("config/service/automatic-ping", "auto-ping"),
    ("maps", "maps"),
    ("backups", "backups"),
    ("colors", "colors"),
    ("images", "images"),
    ("font", "fonts"),
    ("lang", "lang"),
];

/// Resolves a user-supplied source path to its `res/` directory.
/// Accepts either the `heydan.risk` project root (`<dir>/res`) or the `res/` directory itself.
pub fn resolve_source_res_dir(from: &Path) -> Result<PathBuf, StorageError> {
    let nested = from.join("res");
    if nested.is_dir() {
        return Ok(nested);
    }
    let looks_like_res = ["saves", "maps", "config", "auth"]
        .iter()
        .any(|name| from.join(name).is_dir());
    if from.is_dir() && looks_like_res {
        return Ok(from.to_path_buf());
    }
    Err(StorageError::InvalidConfig(format!(
        "Could not find a heydan.risk `res/` directory inside '{}'. \
         Pass the path to your Java heydan.risk folder or its `res` directory.",
        from.display()
    )))
}

/// Copies and validates runtime data from a Java `heydan.risk` checkout into `dest_root`.
///
/// The source directory is never modified or deleted. Interrupted writes cannot corrupt
/// destination files because every copy uses atomic sibling temp-file replacement.
pub fn migrate_from_java(
    from: &Path,
    dest_root: &Path,
    opts: &MigrateOptions,
) -> Result<MigrateReport, StorageError> {
    let source_res = resolve_source_res_dir(from)?;
    let dest_res = dest_root.join("res");

    let mut report = MigrateReport {
        source_res: source_res.clone(),
        dest_root: dest_root.to_path_buf(),
        dry_run: opts.dry_run,
        ..Default::default()
    };

    if let Ok(src_canon) = fs::canonicalize(&source_res) {
        if let Ok(dst_canon) = fs::canonicalize(&dest_res) {
            if src_canon == dst_canon {
                report.same_location = true;
                if opts.write_env && !opts.skip_auth {
                    maybe_write_env(&source_res, dest_root, opts, &mut report)?;
                }
                return Ok(report);
            }
        }
    }

    // Migrate auth.json (and optionally generate .env from it).
    let src_auth = source_res.join("auth/auth.json");
    if !opts.skip_auth && src_auth.is_file() {
        match read_json::<AuthConfig>(&src_auth).and_then(AuthConfig::normalized) {
            Ok(auth) => {
                if auth.token == "PUT_YOUR_DISCORD_BOT_TOKEN_HERE" {
                    report
                        .warnings
                        .push("source res/auth/auth.json still has the placeholder token".into());
                }
                if opts.write_env {
                    write_env_from_auth(&auth, dest_root, opts, &mut report)?;
                } else {
                    let dst_auth = dest_res.join("auth/auth.json");
                    if dst_auth.exists() && !opts.overwrite {
                        report.skipped_existing += 1;
                    } else if opts.dry_run {
                        report.copied += 1;
                        report.copied_auth = true;
                        *report.by_category.entry("auth".into()).or_default() += 1;
                    } else {
                        let bytes = fs::read(&src_auth)?;
                        write_bytes_atomic(&dst_auth, &bytes)?;
                        restrict_secret_permissions(&dst_auth);
                        report.copied += 1;
                        report.copied_auth = true;
                        *report.by_category.entry("auth".into()).or_default() += 1;
                    }
                }
            }
            Err(e) => {
                report
                    .warnings
                    .push(format!("Skipped invalid res/auth/auth.json: {e}"));
            }
        }
    } else if !opts.skip_auth && opts.write_env {
        report
            .warnings
            .push("res/auth/auth.json not found in source; skipped --write-env".into());
    }

    // Copy each runtime subdirectory recursively, skipping transient temp files.
    for (subdir, category) in RUNTIME_SUBDIRS {
        let src_dir = source_res.join(subdir);
        if !src_dir.is_dir() {
            continue;
        }
        let dst_dir = dest_res.join(subdir);
        copy_tree_recursive(&src_dir, &dst_dir, &source_res, category, opts, &mut report)?;
    }

    Ok(report)
}

fn maybe_write_env(
    source_res: &Path,
    dest_root: &Path,
    opts: &MigrateOptions,
    report: &mut MigrateReport,
) -> Result<(), StorageError> {
    let src_auth = source_res.join("auth/auth.json");
    if !src_auth.is_file() {
        report
            .warnings
            .push("res/auth/auth.json not found in source; skipped --write-env".into());
        return Ok(());
    }
    let auth = read_json::<AuthConfig>(&src_auth).and_then(AuthConfig::normalized)?;
    write_env_from_auth(&auth, dest_root, opts, report)
}

fn write_env_from_auth(
    auth: &AuthConfig,
    dest_root: &Path,
    opts: &MigrateOptions,
    report: &mut MigrateReport,
) -> Result<(), StorageError> {
    let env_path = dest_root.join(".env");
    if env_path.exists() && !opts.overwrite {
        report.skipped_existing += 1;
        report.warnings.push(format!(
            "{} already exists; skipped --write-env (pass --overwrite to replace)",
            env_path.display()
        ));
        return Ok(());
    }
    if opts.dry_run {
        report.wrote_env = true;
        report.copied += 1;
        *report.by_category.entry("env".into()).or_default() += 1;
        return Ok(());
    }
    let mut content = format!(
        "# Generated from heydan.risk res/auth/auth.json by `risk-bot --migrate`\n\
         DISCORD_TOKEN={}\n",
        env_quote(&auth.token)
    );
    if !auth.owner_ids.is_empty() {
        content.push_str(&format!("DISCORD_OWNER_IDS={}\n", auth.owner_ids.join(",")));
    }
    if !auth.client_id.is_empty() {
        content.push_str(&format!("DISCORD_CLIENT_ID={}\n", auth.client_id));
    }
    write_bytes_atomic(&env_path, content.as_bytes())?;
    restrict_secret_permissions(&env_path);
    report.wrote_env = true;
    report.copied += 1;
    *report.by_category.entry("env".into()).or_default() += 1;
    Ok(())
}

fn env_quote(val: &str) -> String {
    if val.contains([' ', '#', '"', '\'', '\n', '\r']) {
        format!("\"{}\"", val.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        val.to_owned()
    }
}

fn copy_tree_recursive(
    src_dir: &Path,
    dst_dir: &Path,
    source_res: &Path,
    category: &str,
    opts: &MigrateOptions,
    report: &mut MigrateReport,
) -> Result<(), StorageError> {
    let mut entries: Vec<_> = fs::read_dir(src_dir)?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let src_path = entry.path();
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();

        // Skip transient atomic-write temp files left behind by Java.
        if name_str.starts_with(".riskrieg-") && name_str.ends_with(".tmp") {
            continue;
        }
        if name_str == ".DS_Store" || name_str == "Thumbs.db" {
            continue;
        }

        let dst_path = dst_dir.join(&file_name);
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_tree_recursive(&src_path, &dst_path, source_res, category, opts, report)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }

        let rel = src_path
            .strip_prefix(source_res)
            .unwrap_or(&src_path)
            .to_string_lossy()
            .replace('\\', "/");

        let bytes = fs::read(&src_path)?;
        validate_migrated_file(&rel, &bytes, report);

        if dst_path.exists() && !opts.overwrite {
            report.skipped_existing += 1;
            continue;
        }

        if !opts.dry_run {
            write_bytes_atomic(&dst_path, &bytes)?;
        }
        report.copied += 1;
        *report.by_category.entry(category.to_owned()).or_default() += 1;
    }

    Ok(())
}

fn validate_migrated_file(rel: &str, bytes: &[u8], report: &mut MigrateReport) {
    if rel.starts_with("saves/") && rel.ends_with(".json") {
        match serde_json::from_slice::<LegacySave>(bytes) {
            Ok(_) => report.validated_saves += 1,
            Err(e) => report
                .warnings
                .push(format!("Save may need attention ({rel}): {e}")),
        }
    } else if rel.starts_with("maps/") && rel.ends_with(".rkm") {
        match decode_rkm(bytes) {
            Ok(_) => report.validated_maps += 1,
            Err(e) => report
                .warnings
                .push(format!("Map failed SHA-512 check ({rel}): {e}")),
        }
    } else if rel == "config/bot/config.json" {
        if let Err(e) = serde_json::from_slice::<BotConfig>(bytes) {
            report
                .warnings
                .push(format!("Bot config warning ({rel}): {e}"));
        }
    } else if rel == "config/bot/name-style.json" {
        if let Err(e) = serde_json::from_slice::<NameStyleConfig>(bytes) {
            report
                .warnings
                .push(format!("Name style warning ({rel}): {e}"));
        }
    } else if rel.starts_with("config/server/") && rel.ends_with(".json") {
        if let Err(e) = serde_json::from_slice::<ServerConfig>(bytes) {
            report
                .warnings
                .push(format!("Server config warning ({rel}): {e}"));
        }
    } else if rel.starts_with("config/service/automatic-ping/") && rel.ends_with(".json") {
        if let Err(e) = serde_json::from_slice::<AutomaticPingConfig>(bytes) {
            report
                .warnings
                .push(format!("Auto-ping config warning ({rel}): {e}"));
        }
    } else if rel == "colors/players.json" {
        if let Err(e) = serde_json::from_slice::<PlayersColorFile>(bytes) {
            report
                .warnings
                .push(format!("Players palette warning ({rel}): {e}"));
        }
    }
}

#[cfg(unix)]
fn restrict_secret_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_secret_permissions(_path: &Path) {}
