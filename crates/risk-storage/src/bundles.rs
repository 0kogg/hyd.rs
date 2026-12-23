use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Mirrors `com.riskrieg.bot.util.lang.BundleUtil`:
/// loads UTF-8 Java `.properties` files from `res/lang/command/<cmd>/<cmd>_<locale>.properties`.
#[derive(Clone, Debug, Default)]
pub struct LocalizationBundles {
    entries: HashMap<String, HashMap<String, String>>,
}

/// owned maps ready to be assigned to poise commands
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandLocalizations {
    pub names: HashMap<String, String>,
    pub descriptions: HashMap<String, String>,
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

    pub fn command_localizations(&self, command: &str) -> CommandLocalizations {
        let mut names = HashMap::new();
        let mut descriptions = HashMap::new();
        let name_key = format!("{command}.name");
        let desc_key = format!("{command}.description");
        for (locale, entries) in &self.entries {
            if let Some(v) = entries.get(&name_key) {
                if (1..=32).contains(&v.chars().count()) {
                    names.insert(locale.clone(), v.clone());
                }
            }
            if let Some(v) = entries.get(&desc_key) {
                if (1..=100).contains(&v.chars().count()) {
                    descriptions.insert(locale.clone(), v.clone());
                }
            }
        }
        CommandLocalizations {
            names,
            descriptions,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_bundles(spec: &[(&str, &[(&str, &str)])]) -> LocalizationBundles {
        let entries = spec
            .iter()
            .map(|(locale, kvs)| {
                (
                    locale.to_string(),
                    kvs.iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                )
            })
            .collect();

        LocalizationBundles { entries }
    }

    /// Tests that command localization works with full mapping on a command with two languages.
    #[test]
    fn command_localizations_full_mapping() {
        let bundles = test_bundles(&[
            (
                "en-US",
                &[
                    ("create.name", "create"),
                    ("create.description", "Creates a new game."),
                ],
            ),
            (
                "id-ID",
                &[
                    ("create.name", "buat"),
                    ("create.description", "Buat permainan baru."),
                ],
            ),
        ]);
        let loc = bundles.command_localizations("create");
        assert_eq!(
            loc.names,
            HashMap::from([
                ("en-US".to_string(), "create".to_string()),
                ("id-ID".to_string(), "buat".to_string()),
            ])
        );
        assert_eq!(
            loc.descriptions,
            HashMap::from([
                ("en-US".to_string(), "Creates a new game.".to_string()),
                ("id-ID".to_string(), "Buat permainan baru.".to_string()),
            ])
        );
    }

    /// Test that a partially filled locale default to no key.
    #[test]
    fn command_localizations_partial_locale() {
        let bundles = test_bundles(&[
            (
                "en-US",
                &[
                    ("ping.name", "ping"),
                    (
                        "ping.description",
                        "Check whether the bot is online and functional",
                    ),
                ],
            ),
            ("id-ID", &[("ping.name", "ping")]),
        ]);
        let loc = bundles.command_localizations("ping");
        assert!(loc.names.contains_key("en-US"));
        assert!(loc.names.contains_key("id-ID"));
        assert!(loc.descriptions.contains_key("en-US"));
        assert!(!loc.descriptions.contains_key("id-ID"));
    }

    /// Test that command_localizations returns an empty CommandLocalizations if called with a key that doesn't exist.
    #[test]
    fn command_localizations_unknown_command() {
        let bundles = test_bundles(&[(
            "en-US",
            &[
                ("ping.name", "ping"),
                (
                    "ping.description",
                    "Check whether the bot is online and functional",
                ),
            ],
        )]);
        let empty_localization = CommandLocalizations {
            names: HashMap::new(),
            descriptions: HashMap::new(),
        };
        assert_eq!(
            bundles.command_localizations("campaign"),
            empty_localization
        );
    }

    /// Test that command_localizations doesn't accept:
    /// Names that are longer than discord limits (32)
    /// Descriptions that are longer than discord limits (100)
    /// Also if the name or desc are empty strings.
    #[test]
    fn command_localizations_filtering() {
        let long_name = "n".repeat(33);
        let long_desc = "x".repeat(101);
        let bundles = test_bundles(&[
            (
                "en-US",
                &[
                    ("create.name", "create"),
                    ("create.description", "create a game"),
                ],
            ),
            (
                "id-ID",
                &[
                    ("create.name", long_name.as_str()),
                    ("create.description", long_desc.as_str()),
                ],
            ),
            ("tr", &[("create.name", ""), ("create.description", "")]),
        ]);
        let loc = bundles.command_localizations("create");
        assert!(loc.names.contains_key("en-US"));
        assert!(loc.descriptions.contains_key("en-US"));
        assert!(!loc.names.contains_key("id-ID"));
        assert!(!loc.descriptions.contains_key("id-ID"));
        assert!(!loc.names.contains_key("tr"));
        assert!(!loc.descriptions.contains_key("tr"));
    }
}
