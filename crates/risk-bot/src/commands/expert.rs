use poise::serenity_prelude as serenity;
use risk_core::LegacyInstant;
use risk_storage::expert::{Annotation, Channel, Preference, Session};

use crate::state::{guild_and_channel, BotError, Context};

#[poise::command(
    slash_command,
    guild_only,
    subcommands(
        "start", "add", "remove", "status", "stop", "list", "inspect", "notes", "export", "cancel",
        "delete"
    ),
    subcommand_required
)]
pub async fn expertrec(_ctx: Context<'_>) -> Result<(), BotError> {
    Ok(())
}

async fn private(ctx: Context<'_>, message: impl Into<String>) -> Result<(), BotError> {
    ctx.send(
        poise::CreateReply::default()
            .content(message)
            .ephemeral(true)
            .allowed_mentions(serenity::CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

fn require_owner(ctx: Context<'_>) -> Result<(), BotError> {
    if ctx.data().is_owner(ctx.author().id.get()) {
        Ok(())
    } else {
        Err("Owner only.".into())
    }
}

fn active(store: &Channel) -> Result<Session, BotError> {
    store
        .active()?
        .ok_or_else(|| "No active expert recording in this channel.".into())
}

/// Run management and annotation writes on the same per-channel lock as game commits.
async fn with_store<T: Send + 'static>(
    ctx: Context<'_>,
    task: impl FnOnce(Channel, &risk_service::GameService, &str, &str) -> Result<T, BotError>
        + Send
        + 'static,
) -> Result<T, BotError> {
    let (guild, channel) = guild_and_channel(ctx)?;
    let service = ctx.data().service.clone();
    let guard = service.game_lock(&guild, &channel).lock_owned().await;
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        task(
            Channel::new(&service.paths, &guild, &channel)?,
            &service,
            &guild,
            &channel,
        )
    })
    .await?
}

/// Start a private research recording for this channel's game.
#[poise::command(slash_command)]
pub async fn start(ctx: Context<'_>) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    let (guild, channel) = guild_and_channel(ctx)?;
    let service = &ctx.data().service;
    let store = Channel::new(&service.paths, &guild, &channel)?;
    let lock = service.game_lock(&guild, &channel);
    let guard = lock.lock().await;
    let game = service
        .load_game(&guild, &channel)?
        .ok_or("No game in this channel.")?;
    if !store.allowed()
        || store
            .active()?
            .is_some_and(|s| s.initial.creation_time == game.creation_time)
    {
        return Err(
            "Recording is already active or server training permission is disabled.".into(),
        );
    }
    let map = service.load_map(&game.map_codename).await?;
    ctx.channel_id().say(ctx.http(), "This game is entering Riskgine research recording. Game states and actions may be retained beyond normal replay expiry. Designated experts can opt in with /expertconsent and submit reasoning privately with /annotate.").await?;
    let session = tokio::task::spawn_blocking(move || {
        let mut topology = risk_storage::expert::Topology::capture(&map.adjacency);
        topology.biomes = map
            .biomes
            .iter()
            .map(|(id, biome)| (id.clone(), *biome))
            .collect();
        topology.version = map.rkm.checksum.iter().any(|&byte| byte != 0).then(|| {
            map.rkm
                .checksum
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        });
        let weights = risk_ai::embedded_weights_artifact();
        store.start(
            &game,
            topology,
            risk_ai::RISKGINE_VERSION,
            serde_json::json!({
                "evaluator_version": weights.evaluator_version,
                "weights_trained_at": weights.trained_at,
                "weights_schema_version": weights.schema_version,
                "weights": weights.weights,
            }),
        )
    })
    .await??;
    drop(guard);
    private(ctx, format!("Started session `{}`.", session.id)).await
}

async fn designate(ctx: Context<'_>, expert: serenity::User, added: bool) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    if expert.bot {
        return Err("Select a human participant.".into());
    }
    let player = expert.id.get().to_string();
    with_store(ctx, move |store, service, guild, channel| {
        let mut session = active(&store)?;
        let game = service
            .load_game(guild, channel)?
            .ok_or("No game in this channel.")?;
        store.designate(&mut session, &game, &player, added)?;
        Ok(())
    })
    .await?;
    private(
        ctx,
        if added {
            "Expert designated. They can grant consent with /expertconsent."
        } else {
            "Expert designation removed for future decisions."
        },
    )
    .await
}

/// Designate a human participant as an expert for future decisions.
#[poise::command(slash_command)]
pub async fn add(ctx: Context<'_>, expert: serenity::User) -> Result<(), BotError> {
    designate(ctx, expert, true).await
}

/// Remove an expert designation for future decisions.
#[poise::command(slash_command)]
pub async fn remove(ctx: Context<'_>, expert: serenity::User) -> Result<(), BotError> {
    designate(ctx, expert, false).await
}

fn summary(session: &Session, count: usize) -> String {
    let mut msg = format!(
        "`{}` · {} · {} · {} decisions · {} annotations{}",
        session.id,
        session.topology.codename,
        session.stop_reason.as_deref().unwrap_or("recording"),
        count,
        session.annotations.len(),
        if session.incomplete {
            " · gaps detected"
        } else {
            ""
        }
    );
    let mut players = std::collections::BTreeMap::new();
    for d in &session.designations {
        players.insert(&d.player, d.added);
    }
    for (id, added) in players.into_iter().take(15) {
        let notes = session
            .annotations
            .iter()
            .filter(|a| &a.author == id)
            .count();
        msg.push_str(&format!(
            "\n`{id}` · {} · {} · {notes} notes",
            if added { "designated" } else { "removed" },
            if session.consent.contains_key(id) {
                "consented"
            } else {
                "no consent"
            },
        ));
    }
    msg
}

/// Show recording, consent and contribution status in this channel.
#[poise::command(slash_command)]
pub async fn status(ctx: Context<'_>) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    let msg = with_store(ctx, |store, _, _, _| {
        let Some(session) = store.active()? else {
            return Ok("No active research recording.".to_owned());
        };
        Ok(summary(
            &session,
            store.last_event_id(&session.id)? as usize,
        ))
    })
    .await?;
    private(ctx, msg).await
}

/// Stop recording and retain the data. The game continues.
#[poise::command(slash_command)]
pub async fn stop(ctx: Context<'_>) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    let id = with_store(ctx, |store, _, _, _| {
        let mut session = active(&store)?;
        store.stop(&mut session, "owner_stopped")?;
        Ok(session.id)
    })
    .await?;
    private(ctx, format!("Finalized `{id}`.")).await
}

/// List recent research session IDs in this channel.
#[poise::command(slash_command)]
pub async fn list(ctx: Context<'_>) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    let text = with_store(ctx, |store, _, _, _| {
        let mut sessions: Vec<_> = store
            .ids()
            .into_iter()
            .filter_map(|id| store.load(&id).ok())
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.started));
        let entries = sessions
            .into_iter()
            .take(20)
            .map(|s| {
                format!(
                    "`{}` · {} · {}",
                    s.id,
                    s.topology.codename,
                    s.stop_reason.as_deref().unwrap_or("recording")
                )
            })
            .collect::<Vec<_>>();
        Ok(if entries.is_empty() {
            "No research sessions.".to_owned()
        } else {
            entries.join("\n")
        })
    })
    .await?;
    private(ctx, text).await
}

/// Inspect session metadata and recent decision IDs.
#[poise::command(slash_command)]
pub async fn inspect(ctx: Context<'_>, session: String) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    let msg = with_store(ctx, move |store, _, _, _| {
        let data = store.load(&session)?;
        let mut msg = summary(&data, store.last_event_id(&session)? as usize);
        for event in store.recent_events(&session, 10)? {
            msg.push_str(&format!(
                "\nDecision `{}` · {} · `{}`",
                event.id, event.action.kind, event.action.actor
            ));
        }
        Ok(msg)
    })
    .await?;
    private(ctx, msg).await
}

/// Privately view the latest annotations recorded in a research session.
#[poise::command(slash_command)]
pub async fn notes(ctx: Context<'_>, session: Option<String>) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    let (title, body, footer) = with_store(ctx, move |store, _, _, _| {
        let s = if let Some(id) = session.as_deref() {
            store.load(id)?
        } else {
            active(&store)?
        };
        if s.annotations.is_empty() {
            return Ok((
                format!("Annotations · {}", s.id),
                "No annotations yet.".to_owned(),
                "0 total".to_owned(),
            ));
        }
        let total = s.annotations.len();
        let mut shown = Vec::new();
        let mut used = 0usize;
        for a in s.annotations.iter().rev() {
            let preview: String = a.reasoning.chars().take(240).collect();
            let mut extra = String::new();
            if let Some(ref p) = a.preference {
                extra.push_str(&format!(
                    " | pref: `{}` vs `{}`",
                    p.preferred.join(", "),
                    p.rejected.join(", ")
                ));
                if let Some(c) = p.confidence {
                    extra.push_str(&format!(" ({c}%)"));
                }
            }
            let line = format!(
                "• **Decision `{}`** (<@{}>): {preview}{extra}",
                a.event, a.author
            );
            let add_len = line.chars().count() + 1;
            if !shown.is_empty() && used + add_len > 3800 {
                break;
            }
            used += add_len;
            shown.push(line);
            if shown.len() >= 15 {
                break;
            }
        }
        shown.reverse();
        let skipped = total.saturating_sub(shown.len());
        let footer = if skipped > 0 {
            format!(
                "Showing latest {} of {total} (+{skipped} earlier)",
                shown.len()
            )
        } else {
            format!("Showing all {total}")
        };
        Ok((format!("Annotations · {}", s.id), shown.join("\n"), footer))
    })
    .await?;
    let embed = serenity::CreateEmbed::new()
        .color(0xF5B041)
        .title(title)
        .description(body)
        .footer(serenity::CreateEmbedFooter::new(footer));
    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(serenity::CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Privately export a research session after the game ends.
#[poise::command(slash_command)]
pub async fn export(ctx: Context<'_>, session: String) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    let (filename, bytes) = with_store(ctx, move |store, _, _, _| {
        let data = store.recording(&session)?;
        if !store.allowed() || !data.session.training_allowed || data.session.result.is_none() {
            return Err("Export requires a finished game and server training permission.".into());
        }
        let bytes = serde_json::to_vec(&data)?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(
                "Session exceeds the Discord export limit. Use the local research directory."
                    .into(),
            );
        }
        Ok((format!("expert-{}.json", data.session.id), bytes))
    })
    .await?;
    ctx.send(
        poise::CreateReply::default()
            .ephemeral(true)
            .attachment(serenity::CreateAttachment::bytes(bytes, filename)),
    )
    .await?;
    Ok(())
}

/// Discard the active recording. This permanently deletes its research data.
#[poise::command(slash_command)]
pub async fn cancel(ctx: Context<'_>) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    with_store(ctx, |store, _, _, _| Ok(store.delete(&active(&store)?.id)?)).await?;
    private(ctx, "Active recording deleted.").await
}

/// Permanently delete a research session in this channel.
#[poise::command(slash_command)]
pub async fn delete(ctx: Context<'_>, session: String) -> Result<(), BotError> {
    require_owner(ctx)?;
    ctx.defer_ephemeral().await?;
    with_store(ctx, move |store, _, _, _| Ok(store.delete(&session)?)).await?;
    private(ctx, "Research session deleted.").await
}

fn select(store: &Channel, id: Option<&str>, author: &str) -> Result<Session, BotError> {
    if let Some(id) = id {
        return Ok(store.load(id)?);
    }
    store
        .ids()
        .into_iter()
        .filter_map(|id| store.load(&id).ok())
        .filter(|s| s.designations.iter().any(|d| d.added && d.player == author))
        .max_by_key(|s| s.started)
        .ok_or_else(|| "No expert session found for you in this channel.".into())
}

/// Grant or withdraw permission to retain and train on your expert contribution.
#[poise::command(slash_command, guild_only)]
pub async fn expertconsent(
    ctx: Context<'_>,
    #[description = "False withdraws consent and deletes your notes for this session"] allow: bool,
    session: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let author = ctx.author().id.get().to_string();
    let id = with_store(ctx, move |store, _, _, _| {
        let mut session = select(&store, session.as_deref(), &author)?;
        store.consent(&mut session, &author, allow)?;
        Ok(session.id)
    })
    .await?;
    private(
        ctx,
        format!(
            "Consent {} for `{id}`.",
            if allow { "granted" } else { "withdrawn" }
        ),
    )
    .await
}

/// Annotate a recorded decision with your reasoning (private unless `public:true`).
#[poise::command(slash_command, guild_only)]
#[allow(clippy::too_many_arguments)]
pub async fn annotate(
    ctx: Context<'_>,
    #[description = "Your original strategic reasoning"] reasoning: String,
    #[description = "Decision ID. Defaults to your latest completed decision"] turn: Option<u32>,
    session: Option<String>,
    #[description = "Preferred claim plan using territory IDs"] preferred: Option<String>,
    #[description = "Rejected claim plan using territory IDs"] rejected: Option<String>,
    #[min = 1]
    #[max = 100]
    confidence: Option<u8>,
    #[description = "ID of one of your annotations on this decision"] corrects: Option<String>,
    attachment: Option<serenity::Attachment>,
    #[description = "Post a separate public EXPERT annotation embed in the channel (default: false)"]
    public: Option<bool>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let is_public = public.unwrap_or(false);
    let preference = match (preferred, rejected) {
        (Some(preferred), Some(rejected)) => {
            let preferred = risk_service::parse_territories(&preferred)?;
            let rejected = risk_service::parse_territories(&rejected)?;
            if preferred.is_empty()
                || rejected.is_empty()
                || preferred == rejected
                || preferred.len().max(rejected.len()) > 32
            {
                return Err(
                    "Supply two distinct claim plans with no more than 32 targets each.".into(),
                );
            }
            Some(Preference {
                preferred,
                rejected,
                confidence,
            })
        }
        (None, None) if confidence.is_none() => None,
        _ => return Err("Supply both plans to record a preference.".into()),
    };
    let author = ctx.author().id.get().to_string();
    let annotation = with_store(ctx, move |store, _, _, _| {
        let mut session = select(&store, session.as_deref(), &author)?;
        Ok(store.annotate(
            &mut session,
            turn,
            Annotation {
                id: String::new(),
                at: LegacyInstant::now(),
                event: 0,
                author,
                reasoning,
                attachment: attachment.map(|a| a.url),
                corrects,
                provenance: String::new(),
                preference,
            },
        )?)
    })
    .await?;
    if is_public {
        let member_nick = ctx.author_member().await.and_then(|m| m.nick.clone());
        let handle = &ctx.author().name;
        let display = member_nick
            .or_else(|| ctx.author().global_name.clone())
            .unwrap_or_else(|| handle.clone());
        let label = if display.eq_ignore_ascii_case(handle) {
            format!("@{handle}")
        } else {
            format!("{display} (@{handle})")
        };
        let mut embed = serenity::CreateEmbed::new()
            .color(0xF5B041)
            .title(format!("{label} (EXPERT) annotated:"))
            .description(annotation.reasoning.chars().take(3800).collect::<String>())
            .footer(serenity::CreateEmbedFooter::new(format!(
                "Decision {} · Annotation {}",
                annotation.event, annotation.id
            )));
        if let Some(ref pref) = annotation.preference {
            embed = embed.field(
                "Preferred",
                format!("`{}`", pref.preferred.join(", ")),
                true,
            );
            embed = embed.field("Rejected", format!("`{}`", pref.rejected.join(", ")), true);
            if let Some(conf) = pref.confidence {
                embed = embed.field("Confidence", format!("{conf}%"), true);
            }
        }
        let _ = ctx
            .channel_id()
            .send_message(
                ctx.http(),
                serenity::CreateMessage::new()
                    .embed(embed)
                    .allowed_mentions(serenity::CreateAllowedMentions::new()),
            )
            .await;
    }
    private(
        ctx,
        format!(
            "Saved annotation `{}` for decision `{}`{}.",
            annotation.id,
            annotation.event,
            if is_public { " (posted publicly)" } else { "" }
        ),
    )
    .await
}
