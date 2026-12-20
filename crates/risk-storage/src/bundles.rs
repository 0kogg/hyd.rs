use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Mirrors `com.riskrieg.bot.util.lang.BundleUtil`:
/// loads UTF-8 Java `.properties` files from `res/lang/command/<cmd>/<cmd>_<locale>.properties`.
#[derive(Clone, Debug, Default)]
pub struct LocalizationBundles {
    entries: HashMap<String, HashMap<String, String>>,
}

impl LocalizationBundles {
    pub fn load_from_dir(lang_command_dir: &Path) -> Self {
        let mut entries: HashMap<String, HashMap<String, String>> = HashMap::new();
        let Ok(cmd_dirs) = fs::read_dir(lang_command_dir) else {
            return Self { entries };
        };
        for cmd_entry in cmd_dirs.flatten() {
            let cmd_path = cmd_entry.path();
            if !cmd_path.is_dir() {
                continue;
            }
            let Ok(files) = fs::read_dir(&cmd_path) else {
                continue;
            };
            for file_entry in files.flatten() {
                let path = file_entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("properties") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Some((_cmd, locale)) = stem.split_once('_') else {
                    continue;
                };
                let Ok(content) = fs::read_to_string(&path) else {
                    continue;
                };
                let map = entries.entry(locale.to_owned()).or_default();
                for line in content.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                        continue;
                    }
                    if let Some((k, v)) = trimmed.split_once('=') {
                        map.insert(k.trim().to_owned(), v.trim().to_owned());
                    }
                }
            }
        }
        Self { entries }
    }

    pub fn get(&self, locale: &str, key: &str) -> Option<&str> {
        self.entries
            .get(locale)
            .and_then(|m| m.get(key))
            .map(String::as_str)
    }

    pub fn locale_count(&self) -> usize {
        self.entries.len()
    }

    pub fn locales(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }
}
