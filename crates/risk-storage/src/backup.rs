use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::atomic::StorageError;

pub const DEFAULT_RETENTION: usize = 7;

/// Creates a verified ZIP backup of `saves_dir` inside `backups_dir` and rotates old archives.
pub fn create_saves_backup(
    saves_dir: &Path,
    backups_dir: &Path,
    retention: usize,
) -> Result<Option<PathBuf>, StorageError> {
    if !saves_dir.is_dir() {
        return Ok(None);
    }
    fs::create_dir_all(backups_dir)?;

    let mut files = Vec::new();
    collect_files(saves_dir, saves_dir, &mut files)?;
    if files.is_empty() {
        return Ok(None);
    }

    let stamp = Utc::now()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        .replace(':', "-");
    let final_path = backups_dir.join(format!("saves-backup-{stamp}.zip"));
    let tmp_path = backups_dir.join(format!(".riskrieg-backup-{}.tmp", Uuid::new_v4()));

    let write_res = (|| -> Result<(), StorageError> {
        let tmp_file = File::create(&tmp_path)?;
        let mut zip = ZipWriter::new(tmp_file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut buf = Vec::new();

        for (rel_path, full_path) in files {
            match File::open(&full_path) {
                Ok(mut src) => {
                    buf.clear();
                    if src.read_to_end(&mut buf).is_err() {
                        continue;
                    }
                    zip.start_file(rel_path, options)?;
                    zip.write_all(&buf)?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            }
        }
        let finished = zip.finish()?;
        finished.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    rotate_backups(backups_dir, retention.max(1))?;
    Ok(Some(final_path))
}

fn collect_files(
    root: &Path,
    current: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), StorageError> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".riskrieg-") && name.ends_with(".tmp") {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

fn rotate_backups(backups_dir: &Path, retention: usize) -> Result<(), StorageError> {
    let mut archives: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(backups_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("saves-backup-") && name.ends_with(".zip") {
            archives.push((name, entry.path()));
        }
    }
    archives.sort_by(|a, b| a.0.cmp(&b.0));
    if archives.len() > retention {
        let remove_count = archives.len() - retention;
        for (_, path) in archives.into_iter().take(remove_count) {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}
