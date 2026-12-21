use std::collections::HashSet;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use poise::serenity_prelude as serenity;
use risk_service::GameService;
use risk_storage::{AuthConfig, LocalizationBundles, NameStyleConfig};
use tokio::sync::Mutex as AsyncMutex;

pub struct BotState {
    pub service: Arc<GameService>,
    pub auth: AuthConfig,
    pub owner_ids: RwLock<HashSet<u64>>,
    pub start_time: Instant,
    pub http_client: reqwest::Client,
    pub name_style_lock: AsyncMutex<()>,
    pub saved_name_style: RwLock<Option<NameStyleConfig>>,
    pub ping_paused: std::sync::atomic::AtomicBool,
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
