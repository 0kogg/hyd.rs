use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use lru::LruCache;
use risk_core::LegacyInstant;
use tokio::sync::broadcast;

use crate::metrics::Metrics;

pub const MAX_RENDER_CACHE_ENTRIES: usize = 150;
pub const MAX_RENDER_CACHE_BYTES: usize = 80 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct RenderCacheKey {
    pub game_id: String,
    pub updated_time: LegacyInstant,
    pub palette_fingerprint: u64,
    pub map_generation: u64,
    pub state_hash: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct FlightKey {
    key: RenderCacheKey,
    invalidation: u64,
    generation: u64,
}

type RenderResult = Result<Arc<Vec<u8>>, String>;

struct CacheState {
    entries: LruCache<RenderCacheKey, Arc<Vec<u8>>>,
    bytes: usize,
    inflight: HashMap<FlightKey, broadcast::Sender<RenderResult>>,
}

/// Bounded, byte-accounted single-flight LRU cache matching `com.riskrieg.bot.util.RenderCache`.
pub struct RenderCache {
    state: Mutex<CacheState>,
    invalidation_epoch: AtomicU64,
    map_generation: AtomicU64,
    metrics: Arc<Metrics>,
}

impl RenderCache {
    pub fn new(metrics: Arc<Metrics>) -> Self {
        Self {
            state: Mutex::new(CacheState {
                entries: LruCache::new(NonZeroUsize::new(MAX_RENDER_CACHE_ENTRIES).unwrap()),
                bytes: 0,
                inflight: HashMap::new(),
            }),
            invalidation_epoch: AtomicU64::new(0),
            map_generation: AtomicU64::new(0),
            metrics,
        }
    }

    pub fn map_generation(&self) -> u64 {
        self.map_generation.load(Ordering::Acquire)
    }

    pub fn bump_map_generation(&self) -> u64 {
        let next = self.map_generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.clear();
        next
    }

    pub fn invalidate_game(&self, game_id: &str) {
        self.invalidation_epoch.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.state.lock() {
            let keys: Vec<RenderCacheKey> = guard
                .entries
                .iter()
                .filter(|(k, _)| k.game_id == game_id)
                .map(|(k, _)| k.clone())
                .collect();
            for key in keys {
                if let Some(removed) = guard.entries.pop(&key) {
                    guard.bytes = guard.bytes.saturating_sub(removed.len());
                    self.metrics.record_render_eviction();
                }
            }
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.entries.clear();
            guard.bytes = 0;
        }
    }

    pub async fn get_or_render<F>(
        &self,
        key: RenderCacheKey,
        render_fn: F,
    ) -> Result<Arc<Vec<u8>>, String>
    where
        F: FnOnce() -> Result<Vec<u8>, String> + Send + 'static,
    {
        let (maybe_rx, tx_opt, flight_key) = {
            let mut guard = self.state.lock().map_err(|_| "cache poisoned".to_owned())?;
            if let Some(hit) = guard.entries.get(&key).cloned() {
                self.metrics.record_render_hit();
                return Ok(hit);
            }
            let fk = FlightKey {
                key: key.clone(),
                invalidation: self.invalidation_epoch.load(Ordering::Acquire),
                generation: self.map_generation.load(Ordering::Acquire),
            };
            if let Some(tx) = guard.inflight.get(&fk) {
                (Some(tx.subscribe()), None, fk)
            } else {
                let (tx, _) = broadcast::channel(1);
                guard.inflight.insert(fk.clone(), tx.clone());
                self.metrics.record_render_miss();
                (None, Some(tx), fk)
            }
        };

        if let Some(mut rx) = maybe_rx {
            return rx
                .recv()
                .await
                .map_err(|_| "coalesced render cancelled".to_owned())?;
        }

        let tx = tx_opt.expect("owner holds tx");
        let start = std::time::Instant::now();
        let result = tokio::task::spawn_blocking(render_fn)
            .await
            .map_err(|e| format!("render worker panicked: {e}"))
            .and_then(|r| r)
            .map(Arc::new);

        if result.is_ok() {
            self.metrics
                .record_render_duration_us(start.elapsed().as_micros() as u64);
        }

        if let Ok(mut guard) = self.state.lock() {
            guard.inflight.remove(&flight_key);
            if let Ok(ref bytes) = result {
                if self.invalidation_epoch.load(Ordering::Acquire) == flight_key.invalidation
                    && self.map_generation.load(Ordering::Acquire) == flight_key.generation
                    && bytes.len() <= MAX_RENDER_CACHE_BYTES
                {
                    if let Some(prev) = guard.entries.put(key, Arc::clone(bytes)) {
                        guard.bytes = guard.bytes.saturating_sub(prev.len());
                    }
                    guard.bytes += bytes.len();
                    while guard.bytes > MAX_RENDER_CACHE_BYTES {
                        if let Some((_, evicted)) = guard.entries.pop_lru() {
                            guard.bytes = guard.bytes.saturating_sub(evicted.len());
                            self.metrics.record_render_eviction();
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        let _ = tx.send(result.clone());
        result
    }
}
