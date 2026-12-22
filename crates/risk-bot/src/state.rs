use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use poise::serenity_prelude as serenity;
use risk_service::GameService;
use risk_storage::{AuthConfig, LocalizationBundles, NameStyleConfig};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore};

/// Maximum total Riskgine CPU jobs (active + waiting) before shedding new requests.
const MAX_QUEUED_ANALYSIS_JOBS: usize = 16;

/// Bounded FIFO gate for heavy Riskgine CPU tasks (`/claim`, Campaign cards, `/replay` Summary,
/// and AI bot turns). Caps concurrent execution to protect dual-core hosts while keeping game
/// turns non-blocking and releasing permits strictly before Discord REST calls.
pub struct AnalysisQueue {
    semaphore: Arc<Semaphore>,
    in_flight: Arc<AtomicUsize>,
    max_queued: usize,
}

impl AnalysisQueue {
    pub fn auto() -> Self {
        let active = (std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            / 2)
        .clamp(1, 4);
        Self::new(active, MAX_QUEUED_ANALYSIS_JOBS)
    }

    pub fn new(active_limit: usize, max_queued: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(active_limit.max(1))),
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_queued: max_queued.max(active_limit.max(1)),
        }
    }

    /// Reserves a slot in the bounded queue without blocking. Returns `None` if saturated.
    pub fn try_reserve(&self) -> Option<AnalysisTicket> {
        let mut current = self.in_flight.load(Ordering::Relaxed);
        loop {
            if current >= self.max_queued {
                return None;
            }
            match self.in_flight.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    return Some(AnalysisTicket {
                        semaphore: Arc::clone(&self.semaphore),
                        in_flight: Arc::clone(&self.in_flight),
                    });
                }
                Err(next) => current = next,
            }
        }
    }
}

/// Reserved slot waiting for a CPU permit. Decrements `in_flight` on drop even if cancelled.
pub struct AnalysisTicket {
    semaphore: Arc<Semaphore>,
    in_flight: Arc<AtomicUsize>,
}

impl AnalysisTicket {
    /// Waits FIFO until an active CPU permit is available.
    pub async fn acquire(self) -> Option<AnalysisPermit> {
        let permit = Arc::clone(&self.semaphore).acquire_owned().await.ok()?;
        let in_flight = Arc::clone(&self.in_flight);
        // Transfer counter ownership to `AnalysisPermit` so `Drop` only runs once.
        std::mem::forget(self);
        Some(AnalysisPermit {
            _permit: permit,
            in_flight,
        })
    }
}

impl Drop for AnalysisTicket {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Held while running a single CPU-bound Riskgine job. Drop strictly before network `.await`.
pub struct AnalysisPermit {
    _permit: OwnedSemaphorePermit,
    in_flight: Arc<AtomicUsize>,
}

impl Drop for AnalysisPermit {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct BotState {
    pub service: Arc<GameService>,
    pub auth: AuthConfig,
    pub owner_ids: RwLock<HashSet<u64>>,
    pub start_time: Instant,
    pub http_client: reqwest::Client,
    pub name_style_lock: AsyncMutex<()>,
    pub saved_name_style: RwLock<Option<NameStyleConfig>>,
    pub ping_paused: std::sync::atomic::AtomicBool,
    /// Bounded FIFO queue throttling concurrent Riskgine CPU jobs.
    pub analysis_queue: Arc<AnalysisQueue>,
    /// Local-only RAC profile (cached under res/config/riskgine/calibration.json).
    pub calibration: RwLock<risk_ai::CalibrationProfile>,
    pub upstream_invite_default: String,
    pub uptime_kuma_url: Option<String>,
    pub locales: LocalizationBundles,
    pub version: String,
}

impl BotState {
    pub fn new(service: Arc<GameService>, auth: AuthConfig) -> Self {
        let mut owners = HashSet::new();
        for id_str in &auth.owner_ids {
            if let Ok(id) = id_str.parse::<u64>() {
                owners.insert(id);
            }
        }
        let upstream_invite_default = std::env::var("RISKRIEG_UPSTREAM_INVITE")
            .unwrap_or_default()
            .trim()
            .to_owned();
        let uptime_kuma_url = std::env::var("RISKRIEG_UPTIME_KUMA_URL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let http_client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("build reqwest client");
        let saved_name_style =
            risk_storage::read_json::<NameStyleConfig>(&service.paths.name_style_file()).ok();
        let locales = LocalizationBundles::load_from_dir(&service.paths.lang_command_dir());
        let calibration = risk_ai::load_or_calibrate(&service.paths);

        Self {
            service,
            auth,
            owner_ids: RwLock::new(owners),
            start_time: Instant::now(),
            http_client,
            name_style_lock: AsyncMutex::new(()),
            saved_name_style: RwLock::new(saved_name_style),
            ping_paused: std::sync::atomic::AtomicBool::new(false),
            analysis_queue: Arc::new(AnalysisQueue::auto()),
            calibration: RwLock::new(calibration),
            upstream_invite_default,
            uptime_kuma_url,
            locales,
            version: format!("heydan.risk (hyd.rs, BETA) v{}", env!("CARGO_PKG_VERSION")),
        }
    }

    pub fn is_owner(&self, user_id: u64) -> bool {
        self.owner_ids
            .read()
            .map(|guard| guard.contains(&user_id))
            .unwrap_or(false)
    }

    pub fn add_owner(&self, user_id: u64) {
        if let Ok(mut guard) = self.owner_ids.write() {
            guard.insert(user_id);
        }
    }

    pub fn is_owner_empty(&self) -> bool {
        self.owner_ids
            .read()
            .map(|guard| guard.is_empty())
            .unwrap_or(true)
    }

    pub fn upstream_invite(&self) -> String {
        if let Ok(cfg) = risk_storage::read_json::<risk_storage::BotConfig>(
            &self.service.paths.bot_config_file(),
        ) {
            let trimmed = cfg.upstream_invite.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        self.upstream_invite_default.clone()
    }
}

pub type BotError = Box<dyn std::error::Error + Send + Sync>;
pub type Context<'a> = poise::Context<'a, Arc<BotState>, BotError>;

pub fn guild_and_channel(ctx: Context<'_>) -> Result<(String, String), BotError> {
    let guild_id = ctx
        .guild_id()
        .ok_or("This command can only be used in a server.")?;
    Ok((
        guild_id.get().to_string(),
        ctx.channel_id().get().to_string(),
    ))
}

pub fn make_error_embed(cmd_name: &str, msg: &str) -> serenity::CreateEmbed {
    serenity::CreateEmbed::new()
        .color(risk_service::ERROR_EMBED_RGB)
        .title(format!("Couldn't run /{cmd_name}"))
        .description(msg)
}

pub fn make_success_embed(cmd_name: &str, msg: &str) -> serenity::CreateEmbed {
    serenity::CreateEmbed::new()
        .color(risk_service::SUCCESS_EMBED_RGB)
        .title(format!("/{cmd_name}"))
        .description(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn analysis_queue_caps_and_releases_cleanly() {
        let q = AnalysisQueue::new(1, 2);
        let t1 = q.try_reserve().expect("slot 1");
        let t2 = q.try_reserve().expect("slot 2");
        assert!(q.try_reserve().is_none(), "queue should cap at 2");
        let p1 = t1.acquire().await.expect("permit 1");
        drop(t2);
        // Dropping cancelled ticket restores 1 slot even while p1 runs.
        let t3 = q.try_reserve().expect("slot restored");
        drop(p1);
        let _p3 = t3.acquire().await.expect("permit 3");
    }
}
