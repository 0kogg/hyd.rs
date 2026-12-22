pub mod cache;
pub mod messages;
pub mod metrics;
pub mod parse;
pub mod service;

pub use cache::{RenderCache, RenderCacheKey, MAX_RENDER_CACHE_BYTES, MAX_RENDER_CACHE_ENTRIES};
pub use messages::{
    build_turn_embed, format_claim_summary, format_kick_summary, format_leave_summary,
    format_skip_summary, format_start_summary, sanitize_error_message, TurnEmbedSpec,
    DEFAULT_BORDER_RGB, ERROR_EMBED_RGB, GENERIC_CMD_RGB, MOD_CMD_RGB, SUCCESS_EMBED_RGB,
};
pub use metrics::Metrics;
pub use parse::{
    is_trusted_attachment_url, levenshtein, parse_color, parse_enable, parse_feature_selection,
    parse_features, parse_game_mode, parse_hex_color, parse_territories, resolve_features,
    to_title_case, FeatureSelection, MAX_MAP_BYTES, MAX_PALETTE_BYTES, MAX_PARSED_TERRITORIES,
};
pub use service::{GameService, MapBundle};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_territory_ranges_and_rejects_overflow() {
        assert_eq!(
            parse_territories("1a..3a, 10b").unwrap(),
            vec!["1A", "2A", "3A", "10B"]
        );
        assert!(parse_territories("1A..1005A").is_err());
        assert!(parse_territories("1A..3B").is_err());
    }

    #[test]
    fn trusted_attachment_urls_only() {
        assert!(is_trusted_attachment_url(
            "https://cdn.discordapp.com/attachments/1/2/map.rkm"
        ));
        assert!(is_trusted_attachment_url(
            "https://media.discordapp.net/attachments/1/2/map.rkm"
        ));
        assert!(!is_trusted_attachment_url(
            "http://cdn.discordapp.com/a.rkm"
        ));
        assert!(!is_trusted_attachment_url("https://evil.example/map.rkm"));
    }

    #[test]
    fn sanitizes_unknown_errors() {
        assert_eq!(
            sanitize_error_message("It is not that player's turn"),
            "It is not that player's turn"
        );
        assert_eq!(
            sanitize_error_message("SQL password leaked"),
            "Something went wrong while running that command. Try again in a moment."
        );
        assert_eq!(
            sanitize_error_message(
                "The following territories are not neighboring your nation (or connected allies): 4A"
            ),
            "The following territories are not neighboring your nation (or connected allies): 4A"
        );
        assert_eq!(
            sanitize_error_message("You cannot give away your capital (`1A`)."),
            "You cannot give away your capital (`1A`)."
        );
    }

    #[test]
    fn parses_alliances_and_campaign_features() {
        let both = parse_features("alliances, campaign");
        assert!(both
            .iter()
            .any(|f| f.feature == risk_core::Feature::Alliances && f.enabled));
        assert!(both
            .iter()
            .any(|f| f.feature == risk_core::Feature::Campaign && f.enabled));

        let only_camp = parse_features("campaign");
        assert_eq!(only_camp.len(), 1);
        assert_eq!(only_camp[0].feature, risk_core::Feature::Campaign);
    }

    #[test]
    fn resolves_all_and_random_features() {
        use rand::rngs::StdRng;
        use rand::SeedableRng;

        let sel = parse_feature_selection("alliances, random, unknown");
        assert_eq!(
            sel,
            FeatureSelection {
                alliances: true,
                campaign: false,
                analysis: false,
                all: false,
                random: true,
            }
        );

        let mut rng = StdRng::seed_from_u64(7);

        // "all" always enables every feature and reports was_random = false.
        let (all_flags, was_random) = resolve_features("all, random", &mut rng);
        assert!(!was_random);
        assert_eq!(all_flags.len(), 3);

        // All explicitly selected + random reports was_random = false.
        let (both_flags, was_random) =
            resolve_features("alliances, campaign, analysis, random", &mut rng);
        assert!(!was_random);
        assert_eq!(both_flags.len(), 3);

        // Pure random always returns at least 1 feature and reports was_random = true.
        let (rand_flags, was_random) = resolve_features("random", &mut rng);
        assert!(was_random);
        assert!(!rand_flags.is_empty());

        // Partial selection + random always keeps explicit feature.
        let (partial_flags, was_random) = resolve_features("alliances, random", &mut rng);
        assert!(was_random);
        assert!(partial_flags
            .iter()
            .any(|f| f.feature == risk_core::Feature::Alliances && f.enabled));

        // Unknown token yields no features.
        let (none_flags, was_random) = resolve_features("unknown", &mut rng);
        assert!(!was_random);
        assert!(none_flags.is_empty());
    }

    #[tokio::test]
    async fn render_cache_coalesces_and_respects_invalidation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let metrics = Arc::new(Metrics::new());
        let cache = Arc::new(RenderCache::new(Arc::clone(&metrics)));
        let calls = Arc::new(AtomicUsize::new(0));
        let key = RenderCacheKey {
            game_id: "g1".to_owned(),
            updated_time: risk_core::LegacyInstant {
                seconds: 1,
                nanos: 0,
            },
            palette_fingerprint: 99,
            map_generation: 0,
            state_hash: 42,
        };

        let c1 = Arc::clone(&cache);
        let c2 = Arc::clone(&cache);
        let k1 = key.clone();
        let k2 = key.clone();
        let calls1 = Arc::clone(&calls);
        let calls2 = Arc::clone(&calls);
        let (r1, r2) = tokio::join!(
            c1.get_or_render(k1, move || {
                std::thread::sleep(std::time::Duration::from_millis(25));
                calls1.fetch_add(1, Ordering::SeqCst);
                Ok(vec![1, 2, 3])
            }),
            c2.get_or_render(k2, move || {
                calls2.fetch_add(1, Ordering::SeqCst);
                Ok(vec![4, 5, 6])
            }),
        );
        assert_eq!(r1.unwrap(), r2.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Invalidate and ensure miss triggers fresh render.
        cache.invalidate_game("g1");
        let calls3 = Arc::clone(&calls);
        let r3 = cache
            .get_or_render(key, move || {
                calls3.fetch_add(1, Ordering::SeqCst);
                Ok(vec![9, 9, 9])
            })
            .await
            .unwrap();
        assert_eq!(*r3, vec![9, 9, 9]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
