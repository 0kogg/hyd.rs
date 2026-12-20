use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const SAMPLE_CAP: usize = 1024;

/// Lock-free metrics matching `com.riskrieg.bot.util.Metrics`.
pub struct Metrics {
    pub render_hits: AtomicU64,
    pub render_misses: AtomicU64,
    pub render_evictions: AtomicU64,
    pub lock_acquisitions: AtomicU64,
    pub max_lock_wait_us: AtomicU64,
    render_samples_us: Mutex<(Vec<u64>, usize)>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            render_hits: AtomicU64::new(0),
            render_misses: AtomicU64::new(0),
            render_evictions: AtomicU64::new(0),
            lock_acquisitions: AtomicU64::new(0),
            max_lock_wait_us: AtomicU64::new(0),
            render_samples_us: Mutex::new((Vec::with_capacity(SAMPLE_CAP), 0)),
        }
    }

    pub fn record_render_hit(&self) {
        self.render_hits.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_render_miss(&self) {
        self.render_misses.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_render_eviction(&self) {
        self.render_evictions.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_render_duration_us(&self, us: u64) {
        if let Ok(mut guard) = self.render_samples_us.lock() {
            let (samples, cursor) = &mut *guard;
            if samples.len() < SAMPLE_CAP {
                samples.push(us);
            } else {
                let idx = *cursor % SAMPLE_CAP;
                samples[idx] = us;
                *cursor = cursor.wrapping_add(1);
            }
        }
    }

    pub fn record_lock_wait_us(&self, us: u64) {
        self.lock_acquisitions.fetch_add(1, Ordering::Relaxed);
        self.max_lock_wait_us.fetch_max(us, Ordering::Relaxed);
    }

    pub fn render_p95_ms(&self) -> f64 {
        let Ok(guard) = self.render_samples_us.lock() else {
            return -1.0;
        };
        if guard.0.is_empty() {
            return -1.0;
        }
        let mut sorted = guard.0.clone();
        sorted.sort_unstable();
        let idx = (((sorted.len() as f64) * 0.95).ceil() as usize).saturating_sub(1);
        sorted[idx.min(sorted.len() - 1)] as f64 / 1000.0
    }
}
