//! Private, versioned research recordings. Callers serialize writes per game channel.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use risk_core::{Game, GamePhase, LegacyInstant, LegacySave};
use risk_map::{AdjacencyTable, Border, RkmMap, Territory};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    read_json, rounds_allowed_for_training, write_json_atomic, DataPaths, MatchReplay, StorageError,
};

/// Serializes research metadata mutations with the final training eligibility check.
pub static ELIGIBILITY: RwLock<()> = RwLock::new(());

pub const SCHEMA_VERSION: u32 = 1;
const MAX_EVENTS: u32 = 20_000;
const MAX_NOTES: usize = 1_000;

fn invalid(message: &str) -> StorageError {
    StorageError::InvalidConfig(message.to_owned())
}

fn missing(error: &StorageError) -> bool {
    matches!(error, StorageError::Io(e) if e.kind() == std::io::ErrorKind::NotFound)
}

fn dirs(path: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.path())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Topology {
    pub codename: String,
    pub territories: Vec<String>,
    pub borders: Vec<(String, String)>,
    #[serde(default)]
    pub biomes: BTreeMap<String, risk_map::Biome>,
    #[serde(default)]
    pub version: Option<String>,
}

impl Topology {
    pub fn capture(adjacency: &AdjacencyTable) -> Self {
        Self {
            codename: adjacency.codename.clone(),
            biomes: BTreeMap::new(),
            version: None,
            territories: adjacency.territory_ids().map(str::to_owned).collect(),
            borders: adjacency
                .territory_ids()
                .flat_map(|a| {
                    adjacency
                        .neighbors(a)
                        .into_iter()
                        .flatten()
                        .filter(move |b| a < b.as_str())
                        .map(move |b| (a.to_owned(), b.clone()))
                })
                .collect(),
        }
    }

    pub fn adjacency(&self) -> AdjacencyTable {
        AdjacencyTable::from_map(&RkmMap {
            codename: self.codename.clone(),
            display_name: self.codename.clone(),
            author: String::new(),
            vertices: self
                .territories
                .iter()
                .map(|id| Territory {
                    id: id.clone(),
                    nuclei: Vec::new(),
                })
                .collect(),
            edges: self
                .borders
                .iter()
                .map(|(a, b)| Border {
                    from: a.clone(),
                    to: b.clone(),
                })
                .collect(),
            base_layer_png: Vec::new(),
            text_layer_png: None,
            checksum: [0; 64],
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub schema_version: u32,
    pub id: String,
    pub started: LegacyInstant,
    pub stopped: Option<LegacyInstant>,
    pub stop_reason: Option<String>,
    pub engine_version: String,
    #[serde(default)]
    pub evaluator: serde_json::Value,
    pub build: Option<String>,
    pub topology: Topology,
    pub initial: LegacySave,
    /// Earlier, reconstructed replay context. Direct event IDs begin at 1.
    pub reconstructed_prefix: Option<MatchReplay>,
    pub designations: Vec<Designation>,
    pub consent: BTreeMap<String, LegacyInstant>,
    pub annotations: Vec<Annotation>,
    pub result: Option<GameResult>,
    pub incomplete: bool,
    pub training_allowed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GameResult {
    pub at: LegacyInstant,
    pub reason: String,
    pub winner_nation: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Designation {
    pub player: String,
    pub added: bool,
    pub at: LegacyInstant,
    pub from_event: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preference {
    pub preferred: Vec<String>,
    pub rejected: Vec<String>,
    pub confidence: Option<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Annotation {
    pub id: String,
    pub event: u32,
    pub author: String,
    pub at: LegacyInstant,
    pub reasoning: String,
    pub attachment: Option<String>,
    pub corrects: Option<String>,
    pub provenance: String,
    pub preference: Option<Preference>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Action {
    pub actor: String,
    pub kind: String,
    pub detail: serde_json::Value,
    pub replay_turn: Option<u32>,
}

impl Action {
    pub fn new(actor: impl Into<String>, kind: &str) -> Self {
        Self {
            actor: actor.into(),
            kind: kind.to_owned(),
            detail: serde_json::Value::Null,
            replay_turn: None,
        }
    }
    pub fn with_detail(mut self, detail: serde_json::Value) -> Self {
        self.detail = detail;
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub id: u32,
    pub at: LegacyInstant,
    pub action: Action,
    /// Omitted when the preceding post-state (or initial state) is identical.
    pub before: Option<LegacySave>,
    pub after: LegacySave,
    pub expert_at_capture: bool,
}

#[derive(Serialize)]
pub struct Recording {
    pub session: Session,
    pub events: Vec<Event>,
}

pub struct Channel {
    dir: PathBuf,
    guild: String,
    channel: String,
    paths: DataPaths,
}

impl Channel {
    pub fn new(paths: &DataPaths, guild: &str, channel: &str) -> Result<Self, StorageError> {
        if guild.parse::<u64>().is_err() || channel.parse::<u64>().is_err() {
            return Err(invalid("Invalid research channel."));
        }
        Ok(Self {
            dir: paths
                .root()
                .join("res/training/expert")
                .join(guild)
                .join(channel),
            guild: guild.to_owned(),
            channel: channel.to_owned(),
            paths: paths.clone(),
        })
    }

    fn session_dir(&self, id: &str) -> Result<PathBuf, StorageError> {
        let uuid = Uuid::parse_str(id).map_err(|_| invalid("Invalid session ID."))?;
        Ok(self.dir.join(uuid.to_string()))
    }

    fn manifest_path(&self, id: &str) -> Result<PathBuf, StorageError> {
        Ok(self.session_dir(id)?.join("session.json"))
    }

    pub fn load(&self, id: &str) -> Result<Session, StorageError> {
        let session: Session = read_json(&self.manifest_path(id)?)?;
        if session.schema_version != SCHEMA_VERSION
            || session.id != id
            || session.initial.identifier.id != self.channel
            || session.topology.codename != session.initial.map_codename
        {
            return Err(invalid("Incompatible or invalid research session."));
        }
        Ok(session)
    }

    pub fn has_active(&self) -> bool {
        self.dir.join("active.json").is_file()
    }

    pub fn active(&self) -> Result<Option<Session>, StorageError> {
        let id: String = match read_json(&self.dir.join("active.json")) {
            Ok(id) => id,
            Err(e) if missing(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        match self.load(&id) {
            Ok(session) => Ok(session.stopped.is_none().then_some(session)),
            Err(e) if missing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn allowed(&self) -> bool {
        rounds_allowed_for_training(&self.paths, &self.guild)
    }

    pub fn start(
        &self,
        game: &Game,
        topology: Topology,
        engine_version: &str,
        evaluator: serde_json::Value,
    ) -> Result<Session, StorageError> {
        if !self.allowed()
            || game.phase == GamePhase::Ended
            || topology.codename != game.map_codename
        {
            return Err(invalid(
                "Recording requires a live mapped game and server training permission.",
            ));
        }
        if let Some(mut prior) = self.active()? {
            if prior.initial.creation_time == game.creation_time {
                return Err(invalid("A recording is already active in this game."));
            }
            prior.incomplete = true;
            self.stop(&mut prior, "interrupted")?;
        }
        let prefix =
            read_json::<MatchReplay>(&self.paths.active_replay_file(&self.guild, &self.channel))
                .ok()
                .filter(|r| {
                    r.allow_training_data && r.initial_state.creation_time == game.creation_time
                });
        let session = Session {
            schema_version: SCHEMA_VERSION,
            id: Uuid::new_v4().to_string(),
            started: LegacyInstant::now(),
            stopped: None,
            stop_reason: None,
            engine_version: engine_version.to_owned(),
            evaluator,
            build: option_env!("GIT_COMMIT").map(str::to_owned),
            topology,
            initial: game.to_legacy_save(),
            reconstructed_prefix: prefix,
            designations: Vec::new(),
            consent: BTreeMap::new(),
            annotations: Vec::new(),
            result: None,
            incomplete: false,
            training_allowed: true,
        };
        self.save(&session)?;
        write_json_atomic(&self.dir.join("active.json"), &session.id)?;
        Ok(session)
    }

    fn save(&self, session: &Session) -> Result<(), StorageError> {
        let _eligibility = ELIGIBILITY
            .write()
            .map_err(|_| invalid("Research eligibility lock failed."))?;
        write_json_atomic(&self.manifest_path(&session.id)?, session)
    }

    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = dirs(&self.dir)
            .filter_map(|p| p.file_name()?.to_str().map(str::to_owned))
            .filter(|s| Uuid::parse_str(s).is_ok())
            .collect();
        ids.sort_unstable();
        ids
    }

    pub fn stop(&self, session: &mut Session, reason: &str) -> Result<(), StorageError> {
        session.stopped = Some(LegacyInstant::now());
        session.stop_reason = Some(reason.to_owned());
        session.training_allowed &= self.allowed();
        self.save(session)?;
        if read_json::<String>(&self.dir.join("active.json"))
            .ok()
            .as_deref()
            == Some(session.id.as_str())
        {
            fs::remove_file(self.dir.join("active.json"))?;
        }
        Ok(())
    }

    pub fn delete(&self, id: &str) -> Result<(), StorageError> {
        let _eligibility = ELIGIBILITY
            .write()
            .map_err(|_| invalid("Research eligibility lock failed."))?;
        fs::remove_dir_all(self.session_dir(id)?)?;
        if read_json::<String>(&self.dir.join("active.json"))
            .ok()
            .as_deref()
            == Some(id)
        {
            fs::remove_file(self.dir.join("active.json"))?;
        }
        Ok(())
    }

    fn event_dir(&self, id: &str) -> Result<PathBuf, StorageError> {
        Ok(self.session_dir(id)?.join("events"))
    }

    fn event_path(&self, id: &str, event: u32) -> Result<PathBuf, StorageError> {
        Ok(self.event_dir(id)?.join(format!("{event:08}.json")))
    }

    fn event_ids(&self, id: &str) -> Result<Vec<u32>, StorageError> {
        let entries = match fs::read_dir(self.event_dir(id)?) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            if let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| s.parse().ok())
            {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    pub fn designate(
        &self,
        session: &mut Session,
        game: &Game,
        player: &str,
        added: bool,
    ) -> Result<(), StorageError> {
        if session.stopped.is_some()
            || session.initial.creation_time != game.creation_time
            || (added && (player.parse::<u64>().is_err() || game.player(player).is_none()))
        {
            return Err(invalid(
                "Expert designations require an active recording and a human participant.",
            ));
        }
        let from_event = self.event_ids(&session.id)?.last().copied().unwrap_or(0) + 1;
        if designated(session, player, from_event) != added {
            session.designations.push(Designation {
                player: player.to_owned(),
                at: LegacyInstant::now(),
                from_event,
                added,
            });
            self.save(session)?;
        }
        Ok(())
    }

    pub fn consent(
        &self,
        session: &mut Session,
        player: &str,
        granted: bool,
    ) -> Result<(), StorageError> {
        if !session
            .designations
            .iter()
            .any(|d| d.added && d.player == player)
        {
            return Err(invalid(
                "This player has no expert designation for the session.",
            ));
        }
        if granted {
            if !self.allowed() || !session.training_allowed {
                return Err(invalid(
                    "This session does not allow your expert contribution.",
                ));
            }
            session
                .consent
                .entry(player.to_owned())
                .or_insert_with(LegacyInstant::now);
        } else {
            session.consent.remove(player);
            session.annotations.retain(|a| a.author != player);
        }
        self.save(session)
    }

    pub fn annotate(
        &self,
        session: &mut Session,
        turn: Option<u32>,
        mut note: Annotation,
    ) -> Result<Annotation, StorageError> {
        if !self.allowed()
            || !session.training_allowed
            || !session.consent.contains_key(&note.author)
            || note.reasoning.trim().is_empty()
            || note.reasoning.len() > 16_000
            || session.annotations.len() >= MAX_NOTES
        {
            return Err(invalid("Annotation requires expert consent, nonempty reasoning and available session capacity."));
        }
        let ids = self.event_ids(&session.id)?;
        let event = match turn {
            Some(id) if ids.binary_search(&id).is_ok() => {
                read_json(&self.event_path(&session.id, id)?)?
            }
            Some(_) => return Err(invalid("Decision ID is outside this session.")),
            None => {
                let mut own = None;
                for id in ids.into_iter().rev() {
                    let event: Event = read_json(&self.event_path(&session.id, id)?)?;
                    if event.action.actor == note.author
                        && matches!(event.action.kind.as_str(), "claim" | "skip")
                        && designated(session, &note.author, id)
                    {
                        own = Some(event);
                        break;
                    }
                }
                own.ok_or_else(|| {
                    invalid("No completed decision by this expert. Select a decision explicitly.")
                })?
            }
        };
        if !designated(session, &note.author, event.id) {
            return Err(invalid(
                "You were not designated when this decision was recorded.",
            ));
        }
        if let Some(ref prior) = note.corrects {
            if !session
                .annotations
                .iter()
                .any(|a| a.id == *prior && a.author == note.author && a.event == event.id)
            {
                return Err(invalid(
                    "Correction must reference your annotation of this decision.",
                ));
            }
        }
        note.id = Uuid::new_v4().to_string();
        note.event = event.id;
        note.at = LegacyInstant::now();
        note.provenance = if note.corrects.is_some() {
            "correction"
        } else if note.preference.is_some() {
            "explicit_preference"
        } else if note.author == event.action.actor {
            "retrospective_own_decision"
        } else {
            "opponent_decision_review"
        }
        .to_owned();
        session.annotations.push(note.clone());
        self.save(session)?;
        Ok(note)
    }

    pub fn append(
        &self,
        before: &LegacySave,
        after: LegacySave,
        action: Action,
    ) -> Result<(), StorageError> {
        let Some(mut session) = self.active()? else {
            return Ok(());
        };
        if session.initial.creation_time != before.creation_time
            || before.creation_time != after.creation_time
        {
            session.incomplete = true;
            return self.stop(&mut session, "interrupted");
        }
        if !self.allowed() || before.map_codename != after.map_codename {
            session.incomplete = true;
            return self.stop(&mut session, "configuration_changed");
        }
        let latest = self.last_event_id(&session.id)?;
        let previous = (latest > 0).then_some(latest);
        let id = previous.unwrap_or(0) + 1;
        if id > MAX_EVENTS {
            session.incomplete = true;
            return self.stop(&mut session, "capacity_reached");
        }
        let prior = match previous {
            Some(n) => read_json::<Event>(&self.event_path(&session.id, n)?)
                .ok()
                .map(|e| e.after),
            None => Some(session.initial.clone()),
        };
        let before = (prior.as_ref() != Some(before)).then(|| before.clone());
        let at = LegacyInstant::now();
        let expert_at_capture = designated(&session, &action.actor, id)
            && session
                .consent
                .get(&action.actor)
                .is_some_and(|consent| *consent <= at);
        let result = write_json_atomic(
            &self.event_path(&session.id, id)?,
            &Event {
                id,
                at,
                action,
                before,
                after,
                expert_at_capture,
            },
        );
        if result.is_err() {
            session.incomplete = true;
            let _ = self.save(&session);
        }
        result
    }

    pub fn finish(
        &self,
        game: &Game,
        reason: &str,
        winner_nation: Option<String>,
    ) -> Result<(), StorageError> {
        if !self.dir.is_dir() {
            return Ok(());
        }
        let mut error = None;
        for id in self.ids() {
            let result = self.load(&id).and_then(|mut session| {
                if session.initial.creation_time != game.creation_time || session.result.is_some() {
                    return Ok(());
                }
                session.result = Some(GameResult {
                    at: LegacyInstant::now(),
                    reason: reason.to_owned(),
                    winner_nation: winner_nation.clone(),
                });
                session.training_allowed &= self.allowed();
                if session.stopped.is_none() {
                    self.stop(&mut session, reason)
                } else {
                    self.save(&session)
                }
            });
            if let Err(e) = result {
                error = Some(e);
            }
        }
        error.map_or(Ok(()), Err)
    }

    pub fn last_event_id(&self, id: &str) -> Result<u32, StorageError> {
        let directory = self.event_dir(id)?;
        let mut low = 0;
        let mut high = MAX_EVENTS + 1;
        while high - low > 1 {
            let middle = (high + low) / 2;
            match directory.join(format!("{middle:08}.json")).try_exists() {
                Ok(true) => low = middle,
                Ok(false) => high = middle,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(low)
    }

    pub fn recent_events(&self, id: &str, limit: u32) -> Result<Vec<Event>, StorageError> {
        let last = self.last_event_id(id)?;
        (last.saturating_sub(limit) + 1..=last)
            .rev()
            .map(|index| read_json(&self.event_path(id, index)?))
            .collect()
    }

    /// Seal an orphaned recording left behind by an interrupted game deletion.
    pub fn recover(&self, game: Option<&Game>) -> Result<(), StorageError> {
        for id in self.ids() {
            let Ok(mut session) = self.load(&id) else {
                continue;
            };
            if session.result.is_some()
                || game.is_some_and(|g| g.creation_time == session.initial.creation_time)
            {
                continue;
            }
            let last = self.recent_events(&id, 1)?.pop();
            let completed = last
                .as_ref()
                .filter(|event| event.after.phase == GamePhase::Ended);
            let winner_nation = completed.and_then(|event| {
                (event.after.nations.len() == 1)
                    .then(|| event.after.nations[0].identifier.id.clone())
            });
            let reason = if completed.is_some() {
                "recovered_end"
            } else {
                "interrupted"
            };
            session.incomplete |= completed.is_none();
            session.result = Some(GameResult {
                at: completed.map_or_else(LegacyInstant::now, |event| event.at),
                reason: reason.to_owned(),
                winner_nation,
            });
            if session.stopped.is_some() {
                self.save(&session)?;
            } else {
                self.stop(&mut session, reason)?;
            }
        }
        Ok(())
    }

    pub fn recording(&self, id: &str) -> Result<Recording, StorageError> {
        let mut session = self.load(id)?;
        let ids = self.event_ids(id)?;
        if ids.len() > MAX_EVENTS as usize {
            return Err(invalid("Research event limit exceeded."));
        }
        let mut events = Vec::with_capacity(ids.len());
        for index in ids {
            let event: Event = read_json(&self.event_path(id, index)?)?;
            if index != events.len() as u32 + 1
                || event.id != index
                || event.after.creation_time != session.initial.creation_time
                || event.after.identifier != session.initial.identifier
                || event.after.map_codename != session.topology.codename
                || event.before.as_ref().is_some_and(|b| {
                    b.creation_time != session.initial.creation_time
                        || b.identifier != session.initial.identifier
                        || b.map_codename != session.topology.codename
                })
            {
                return Err(invalid("Invalid research event sequence."));
            }
            session.incomplete |= event.before.is_some();
            events.push(event);
        }
        Ok(Recording { session, events })
    }

    pub fn next_replay_turn(&self, game: &Game) -> Option<u32> {
        let replay =
            read_json::<MatchReplay>(&self.paths.active_replay_file(&self.guild, &self.channel))
                .ok();
        match replay {
            Some(r) if r.initial_state.creation_time == game.creation_time => {
                u32::try_from(r.frames.len()).ok()?.checked_add(1)
            }
            _ => Some(1),
        }
    }
}

pub fn designated(session: &Session, player: &str, event: u32) -> bool {
    session
        .designations
        .iter()
        .rev()
        .find(|d| d.player == player && d.from_event <= event)
        .is_some_and(|d| d.added)
}

pub fn channels(paths: &DataPaths) -> impl Iterator<Item = (String, String, Channel)> + '_ {
    dirs(&paths.root().join("res/training/expert")).flat_map(move |guild| {
        dirs(&guild).filter_map(move |channel| {
            let g = guild.file_name()?.to_str()?.to_owned();
            let c = channel.file_name()?.to_str()?.to_owned();
            let store = Channel::new(paths, &g, &c).ok()?;
            Some((g, c, store))
        })
    })
}
