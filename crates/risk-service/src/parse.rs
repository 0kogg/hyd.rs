use risk_core::{Feature, GameMode, LegacyColor, LegacyFeatureFlag, LegacyPalette};

pub const MAX_PARSED_TERRITORIES: usize = 1000;
pub const MAX_PALETTE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_MAP_BYTES: usize = 25 * 1024 * 1024;
pub const TRUSTED_ATTACHMENT_HOSTS: &[&str] = &["cdn.discordapp.com", "media.discordapp.net"];

pub fn is_trusted_attachment_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    TRUSTED_ATTACHMENT_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

pub fn parse_enable(input: &str) -> Option<bool> {
    match input.trim().to_ascii_lowercase().as_str() {
        "false" | "disabled" | "disable" | "d" | "no" | "n" => Some(false),
        "true" | "enabled" | "enable" | "e" | "yes" | "y" => Some(true),
        _ => None,
    }
}

pub fn parse_game_mode(input: &str) -> Option<GameMode> {
    GameMode::from_type_name(input.trim())
}

/// Holds what the user asked for before any randomness runs.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct FeatureSelection {
    pub alliances: bool,
    pub campaign: bool,
    pub analysis: bool,
    pub all: bool,
    pub random: bool,
}

/// Pure, deterministic feature parser.
pub fn parse_feature_selection(input: &str) -> FeatureSelection {
    let mut selected_features = FeatureSelection::default();
    for token in input.split(|c: char| c.is_whitespace() || matches!(c, ',' | '|' | '/' | '\\')) {
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        // Skip levenshtein for short keywords so "all" does not fuzzy-match unrelated words.
        if lower == "all" {
            selected_features.all = true;
        } else if lower == "random" {
            selected_features.random = true;
        } else if lower == "analysis" || lower == "riskgine" || levenshtein(&lower, "analysis") < 3
        {
            selected_features.analysis = true;
        } else if levenshtein(&lower, "alliances") < 3 {
            selected_features.alliances = true;
        } else if levenshtein(&lower, "campaign") < 3 {
            selected_features.campaign = true;
        }
    }
    selected_features
}

/// Turns a FeatureSelection into concrete flags + whether randomness actually applied.
pub fn resolve_features(input: &str, rng: &mut impl rand::Rng) -> (Vec<LegacyFeatureFlag>, bool) {
    const ALL_FEATURES: &[Feature] = &[Feature::Alliances, Feature::Campaign, Feature::Analysis];
    let selection = parse_feature_selection(input);
    let mut flags: Vec<LegacyFeatureFlag> = Vec::new();
    if selection.all {
        for &feature in ALL_FEATURES {
            flags.push(LegacyFeatureFlag {
                feature,
                enabled: true,
            });
        }
        return (flags, false);
    }
    let mut enabled: Vec<Feature> = Vec::new();
    if selection.alliances {
        enabled.push(Feature::Alliances);
    }
    if selection.campaign {
        enabled.push(Feature::Campaign);
    }
    if selection.analysis {
        enabled.push(Feature::Analysis);
    }
    if !selection.random || ALL_FEATURES.iter().all(|f| enabled.contains(f)) {
        for feature in enabled {
            flags.push(LegacyFeatureFlag {
                feature,
                enabled: true,
            });
        }
        return (flags, false);
    }
    if enabled.is_empty() {
        // Pick uniformly among all non-empty subsets so combinations are not skewed toward "all".
        let total_subsets = (1usize << ALL_FEATURES.len()) - 1;
        let mask = rng.gen_range(1..=total_subsets);
        for (idx, &feature) in ALL_FEATURES.iter().enumerate() {
            if (mask & (1 << idx)) != 0 {
                enabled.push(feature);
            }
        }
    } else {
        for &feature in ALL_FEATURES {
            if !enabled.contains(&feature) && rng.gen_bool(0.5) {
                enabled.push(feature);
            }
        }
    }
    for feature in enabled {
        flags.push(LegacyFeatureFlag {
            feature,
            enabled: true,
        });
    }
    (flags, true)
}

pub fn parse_features(input: &str) -> Vec<LegacyFeatureFlag> {
    let selection = parse_feature_selection(input);
    let mut out = Vec::new();
    if selection.alliances {
        out.push(LegacyFeatureFlag {
            feature: Feature::Alliances,
            enabled: true,
        });
    }
    if selection.campaign {
        out.push(LegacyFeatureFlag {
            feature: Feature::Campaign,
            enabled: true,
        });
    }
    if selection.analysis {
        out.push(LegacyFeatureFlag {
            feature: Feature::Analysis,
            enabled: true,
        });
    }
    out
}

pub fn parse_color<'a>(input: &str, palette: &'a LegacyPalette) -> Option<&'a LegacyColor> {
    let needle = input.trim().to_ascii_lowercase();
    let mut best: Option<(usize, &'a LegacyColor)> = None;
    for color in &palette.sorted_color_set {
        let d = levenshtein(&needle, &color.name.to_ascii_lowercase());
        if d < 5 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, color));
        }
    }
    best.map(|(_, c)| c)
        .or_else(|| palette.sorted_color_set.last())
}

/// Parses territory list supporting whitespace/comma delimiters and numeric ranges (`1A..5A`).
pub fn parse_territories(input: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for raw_token in input.split(|c: char| c.is_whitespace() || matches!(c, ',' | '|' | '/' | '\\'))
    {
        let token = raw_token.trim().to_ascii_uppercase();
        if token.is_empty() {
            continue;
        }
        if let Some((start_s, end_s)) = token.split_once("..") {
            expand_range(start_s, end_s, &mut out)?;
        } else {
            out.push(token);
            if out.len() > MAX_PARSED_TERRITORIES {
                return Err(format!(
                    "Too many territories specified (maximum {MAX_PARSED_TERRITORIES})."
                ));
            }
        }
    }
    Ok(out)
}

fn expand_range(start_s: &str, end_s: &str, out: &mut Vec<String>) -> Result<(), String> {
    let (s_num, s_suf) = split_num_suffix(start_s)
        .ok_or_else(|| format!("Invalid territory range: {start_s}..{end_s}"))?;
    let (e_num, e_suf) = split_num_suffix(end_s)
        .ok_or_else(|| format!("Invalid territory range: {start_s}..{end_s}"))?;
    if s_suf != e_suf {
        return Err(format!(
            "Territory range suffixes must match: {start_s}..{end_s}"
        ));
    }
    let (lo, hi) = if s_num <= e_num {
        (s_num, e_num)
    } else {
        (e_num, s_num)
    };
    let span = hi.saturating_sub(lo).saturating_add(1) as usize;
    if out.len().saturating_add(span) > MAX_PARSED_TERRITORIES {
        return Err(format!(
            "Too many territories specified (maximum {MAX_PARSED_TERRITORIES})."
        ));
    }
    for n in lo..=hi {
        out.push(format!("{n}{s_suf}"));
    }
    Ok(())
}

fn split_num_suffix(s: &str) -> Option<(u32, &str)> {
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    if split == 0 {
        return None;
    }
    let num: u32 = s[..split].parse().ok()?;
    Some((num, &s[split..]))
}

pub fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

pub fn to_title_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut new_word = true;
    for ch in input.chars() {
        if ch.is_whitespace() || ch == '_' || ch == '-' {
            out.push(if ch == '_' { ' ' } else { ch });
            new_word = true;
        } else if new_word {
            for upper in ch.to_uppercase() {
                out.push(upper);
            }
            new_word = false;
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

pub fn parse_hex_color(input: &str) -> Result<u32, String> {
    let s = input.trim().strip_prefix('#').unwrap_or(input.trim());
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "Invalid hex color '{input}'. Expected RRGGBB or #RRGGBB."
        ));
    }
    u32::from_str_radix(s, 16).map_err(|e| e.to_string())
}
