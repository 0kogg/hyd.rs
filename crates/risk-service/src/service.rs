use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use lru::LruCache;
use risk_core::{compute_all_unsupplied_with_campaign, Feature, Game, LegacySave};
use risk_map::{
    decode_any_map, read_any_display_name, AdjacencyTable, AnyMap, Biome, RkmMap, RkmMetadata,
};
use risk_render::{
    render_game_png_with_campaign, CapitalMask, MapRenderTemplate, TypographyEngine,
};
use risk_storage::{read_json, write_json_atomic, DataPaths, StorageError};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use crate::cache::{RenderCache, RenderCacheKey};
use crate::metrics::Metrics;

const MAX_LOADED_TEMPLATES: usize = 6;
const MAX_CONCURRENT_DECODES: usize = 4;

pub struct MapBundle {
    pub rkm: RkmMap,
    pub adjacency: AdjacencyTable,
    pub topology: Arc<risk_ai::FastTopology>,
    pub metadata: RkmMetadata,
    pub biomes: HashMap<String, Biome>,
    pub template: Arc<MapRenderTemplate>,
}

/// Centralized game/map/render application service.
///
/// Serializes mutations per `(group_id, channel_id)`, bounds concurrent `.rkm` decodes,
/// shares immutable templates across games, and owns the single-flight `RenderCache`.
pub struct GameService {
    pub paths: DataPaths,
    pub metrics: Arc<Metrics>,
    pub render_cache: Arc<RenderCache>,
    locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    decode_permits: Semaphore,
    map_cache: Mutex<LruCache<String, Arc<MapBundle>>>,
    capital_mask: Mutex<Option<Arc<CapitalMask>>>,
    typography: Arc<Mutex<TypographyEngine>>,
}

impl GameService {
    pub fn new(paths: DataPaths) -> Self {
        let metrics = Arc::new(Metrics::new());
        let render_cache = Arc::new(RenderCache::new(Arc::clone(&metrics)));
        let typography = Arc::new(Mutex::new(TypographyEngine::new(&paths.fonts_dir())));
        Self {
            paths,
            metrics,
            render_cache,
            locks: Mutex::new(HashMap::new()),
            decode_permits: Semaphore::new(MAX_CONCURRENT_DECODES),
            map_cache: Mutex::new(LruCache::new(
                NonZeroUsize::new(MAX_LOADED_TEMPLATES).unwrap(),
            )),
            capital_mask: Mutex::new(None),
            typography,
        }
    }

    pub fn game_lock(&self, group_id: &str, game_id: &str) -> Arc<AsyncMutex<()>> {
        let key = format!("{group_id}/{game_id}");
        let mut guard = self.locks.lock().expect("locks mutex poisoned");
        Arc::clone(
            guard
                .entry(key)
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    pub fn invalidate_map_catalog(&self) {
        self.render_cache.bump_map_generation();
        if let Ok(mut guard) = self.map_cache.lock() {
            guard.clear();
        }
    }

    pub fn load_game(&self, group_id: &str, game_id: &str) -> Result<Option<Game>, StorageError> {
        let path = self.paths.save_file(group_id, game_id);
        if !path.is_file() {
            return Ok(None);
        }
        let save: LegacySave = read_json(&path)?;
        let game =
            Game::from_legacy_save(save).map_err(|e| StorageError::InvalidConfig(e.to_string()))?;
        Ok(Some(game))
    }

    pub fn save_game(&self, group_id: &str, game: &Game) -> Result<(), StorageError> {
        let path = self.paths.save_file(group_id, &game.identifier.id);
        write_json_atomic(&path, &game.to_legacy_save())?;
        self.render_cache.invalidate_game(&game.identifier.id);
        Ok(())
    }

    pub fn delete_game(&self, group_id: &str, game_id: &str) -> Result<bool, StorageError> {
        let path = self.paths.save_file(group_id, game_id);
        let existed = path.is_file();
        if existed {
            std::fs::remove_file(path)?;
        }
        self.render_cache.invalidate_game(game_id);
        Ok(existed)
    }

    pub async fn load_map(&self, codename: &str) -> Result<Arc<MapBundle>, String> {
        if let Ok(mut guard) = self.map_cache.lock() {
            if let Some(hit) = guard.get(codename) {
                return Ok(Arc::clone(hit));
            }
        }
        let _permit = self
            .decode_permits
            .acquire()
            .await
            .map_err(|_| "decode semaphore closed".to_owned())?;

        let codename_owned = codename.to_owned();
        let map_path = self.paths.find_map_file(codename);
        let meta_path = self.paths.map_metadata_file(codename);
        let bundle = tokio::task::spawn_blocking(move || -> Result<MapBundle, String> {
            let bytes = std::fs::read(&map_path).map_err(|e| e.to_string())?;
            let decoded = decode_any_map(&bytes).map_err(|e| e.to_string())?;
            let embedded_meta = decoded.metadata();
            let biomes: HashMap<String, Biome> = match &decoded {
                AnyMap::Rsm(m) => m
                    .manifest
                    .nodes
                    .iter()
                    .map(|n| (n.id.clone(), n.biome))
                    .collect(),
                AnyMap::Rkm(_) => HashMap::new(),
            };
            let rkm = decoded.to_rkm_map();
            let adjacency = AdjacencyTable::from_map(&rkm);
            let topology = Arc::new(risk_ai::FastTopology::from_adjacency(&adjacency));
            let metadata: RkmMetadata = read_json(&meta_path)
                .ok()
                .or(embedded_meta)
                .ok_or_else(|| format!("missing metadata for map {codename_owned}"))?;
            let template = Arc::new(MapRenderTemplate::build(&rkm).map_err(|e| e.to_string())?);
            Ok(MapBundle {
                rkm,
                adjacency,
                topology,
                metadata,
                biomes,
                template,
            })
        })
        .await
        .map_err(|e| format!("map loader panicked: {e}"))??;

        let arc = Arc::new(bundle);
        if let Ok(mut guard) = self.map_cache.lock() {
            guard.put(codename.to_owned(), Arc::clone(&arc));
        }
        Ok(arc)
    }

    pub fn capital_mask(&self) -> Option<Arc<CapitalMask>> {
        let mut guard = self.capital_mask.lock().ok()?;
        if guard.is_none() {
            let bytes = std::fs::read(self.paths.capital_mask_file()).ok()?;
            let mask = CapitalMask::from_png_bytes(&bytes).ok()?;
            *guard = Some(Arc::new(mask));
        }
        guard.clone()
    }

    pub async fn render_game(&self, game: Game) -> Result<Arc<Vec<u8>>, String> {
        let bundle = self.load_map(&game.map_codename).await?;
        let key = RenderCacheKey {
            game_id: game.identifier.id.clone(),
            updated_time: game.updated_time,
            palette_fingerprint: game.palette.fingerprint(),
            map_generation: self.render_cache.map_generation(),
            state_hash: game.state_hash(),
        };
        let mask = self.capital_mask();
        let typo = Arc::clone(&self.typography);
        self.render_cache
            .get_or_render(key, move || {
                let mut typo_guard = typo
                    .lock()
                    .map_err(|_| "typography mutex poisoned".to_owned())?;
                let (unsupplied, biomes) = if game.is_feature_enabled(Feature::Campaign) {
                    (
                        Some(compute_all_unsupplied_with_campaign(
                            &game.claims,
                            &bundle.adjacency,
                            Some(&game.campaign),
                        )),
                        Some(&bundle.biomes),
                    )
                } else {
                    (None, None)
                };
                render_game_png_with_campaign(
                    &game,
                    &bundle.rkm.display_name,
                    &bundle.template,
                    &bundle.metadata,
                    mask.as_deref(),
                    &mut typo_guard,
                    unsupplied.as_ref(),
                    biomes,
                )
                .map_err(|e| e.to_string())
            })
            .await
    }

    pub fn list_available_map_codenames(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(self.paths.map_metadata_dir()) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(codename) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(meta) = read_json::<RkmMetadata>(&path) else {
                continue;
            };
            if meta.availability != "AVAILABLE" {
                continue;
            }
            let rkm_path = self.paths.find_map_file(codename);
            let display = std::fs::read(&rkm_path)
                .ok()
                .and_then(|b| read_any_display_name(&b).ok().flatten())
                .unwrap_or_else(|| codename.to_owned());
            out.push((codename.to_owned(), display));
        }
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }
}
