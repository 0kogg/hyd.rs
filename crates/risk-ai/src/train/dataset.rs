use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use rand::rngs::StdRng;
use rand::SeedableRng;
use risk_core::{
    BlitzAttack, ClaimOverride, Feature, Game, GameMode, GamePhase, LegacyInstant, LegacySave,
    StandardAttack,
};
use risk_storage::expert::{self, Event, Recording, Topology};
use risk_storage::{diff_claims, DataPaths, MatchReplay};
use serde::{Deserialize, Serialize};

use super::{evaluate_fast_board_linear, EvalWeights, FastBoard, ReplaySample, ReplayTrainingData};

const MAX_PREFERENCES_PER_GAME: usize = 16;
const PREFERENCE_ROLLOUTS: usize = 12;
const PREFERENCE_SEED: u64 = 0x5269_736b_6769_6e65;

#[derive(Clone, Copy, Debug)]
pub enum Source {
    Human,
    MixedBot,
    SelfPlay,
    Expert,
    ExpertAnnotated,
}

#[derive(Clone, Debug, Default)]
pub struct SourceStats {
    pub positions: [usize; 5],
    pub effective_weight: [f64; 5],
    pub preferences: usize,
    pub invalid_preferences: usize,
}

impl std::fmt::Display for SourceStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, name) in [
            "human",
            "mixed bot",
            "self-play",
            "expert",
            "annotated expert",
        ]
        .iter()
        .enumerate()
        {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(
                f,
                "{name} {} ({:.1} weight)",
                self.positions[i], self.effective_weight[i]
            )?;
        }
        write!(
            f,
            ", {} preferences ({} invalid)",
            self.preferences, self.invalid_preferences
        )
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct Priorities {
    human: f32,
    mixed_bot: f32,
    self_play: f32,
    expert: f32,
    expert_annotated: f32,
    per_expert: BTreeMap<String, f32>,
    expert_mass_cap: f32,
    expert_mass_floor: f32,
    self_play_mass_cap: f32,
}

impl Default for Priorities {
    fn default() -> Self {
        Self {
            human: 1.0,
            mixed_bot: 1.0,
            self_play: 1.0,
            expert: 5.0,
            expert_annotated: 10.0,
            per_expert: BTreeMap::new(),
            expert_mass_cap: 0.8,
            expert_mass_floor: 0.1,
            self_play_mass_cap: 0.5,
        }
    }
}

impl Priorities {
    fn load(paths: &DataPaths) -> Result<Self, String> {
        let path = paths.root().join("res/config/riskgine/training.json");
        let config: Self = match risk_storage::read_json(&path) {
            Ok(config) => config,
            Err(risk_storage::StorageError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                Self::default()
            }
            Err(e) => return Err(format!("Could not read training configuration: {e}")),
        };
        if ![
            config.human,
            config.mixed_bot,
            config.self_play,
            config.expert,
            config.expert_annotated,
        ]
        .into_iter()
        .chain(config.per_expert.values().copied())
        .all(|v| v.is_finite() && (0.01..=100.0).contains(&v))
            || !(0.05..=0.95).contains(&config.expert_mass_cap)
            || !(0.0..=config.expert_mass_cap).contains(&config.expert_mass_floor)
            || !(0.05..=0.95).contains(&config.self_play_mass_cap)
        {
            return Err("Training weights must be 0.01–100, mass caps must be 0.05–0.95, and the expert mass floor must be between zero and its cap.".to_owned());
        }
        Ok(config)
    }

    fn weight(&self, source: Source, actor: &str) -> f32 {
        match source {
            Source::Human => self.human,
            Source::MixedBot => self.mixed_bot,
            Source::SelfPlay => self.self_play,
            Source::Expert => self.expert * self.per_expert.get(actor).copied().unwrap_or(1.0),
            Source::ExpertAnnotated => {
                self.expert_annotated * self.per_expert.get(actor).copied().unwrap_or(1.0)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Pair {
    preferred: Vec<FastBoard>,
    rejected: Vec<FastBoard>,
    actor: usize,
    weight: f32,
}

impl Pair {
    pub(super) fn loss(&self, weights: &EvalWeights) -> f64 {
        let expected = |boards: &[FastBoard]| {
            boards
                .iter()
                .map(|board| evaluate_fast_board_linear(board, weights, self.actor) as f64)
                .sum::<f64>()
                / boards.len() as f64
        };
        let negative_margin = (expected(&self.rejected) - expected(&self.preferred)) / 4.0;
        self.weight as f64 * (negative_margin.max(0.0) + (-negative_margin.abs()).exp().ln_1p())
    }

    pub(super) fn weight(&self) -> f64 {
        self.weight as f64
    }
}

#[derive(Default)]
pub(super) struct Batch {
    pub data: ReplayTrainingData,
    pub pairs: Vec<Pair>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.data.positions.is_empty() && self.data.moves.is_empty() && self.pairs.is_empty()
    }

    pub fn append(&mut self, other: Self) {
        self.data.positions.extend(other.data.positions);
        self.data.moves.extend(other.data.moves);
        self.pairs.extend(other.pairs);
    }

    pub fn statistics(&self) -> SourceStats {
        let mut stats = SourceStats {
            preferences: self.pairs.len(),
            ..SourceStats::default()
        };
        for p in &self.data.positions {
            let i = p.source as usize;
            stats.positions[i] += 1;
            stats.effective_weight[i] += p.importance as f64;
        }
        stats
    }

    fn balance(&mut self, config: &Priorities) {
        let stats = self.statistics();
        let human: f64 = stats.effective_weight[..2].iter().sum();
        let selfplay = stats.effective_weight[Source::SelfPlay as usize];
        let experts: f64 = stats.effective_weight[3..].iter().sum();
        let self_play_cap = config.self_play_mass_cap as f64;
        let self_scale = if human > 0.0 && selfplay > 0.0 {
            ((human * self_play_cap / (1.0 - self_play_cap)) / selfplay).min(1.0)
        } else {
            1.0
        };
        let ordinary = human + selfplay * self_scale;
        let expert_cap = config.expert_mass_cap as f64;
        let expert_floor = config.expert_mass_floor as f64;
        let expert_scale = if ordinary > 0.0 && experts > 0.0 {
            1.0f64.clamp(
                (ordinary * expert_floor / (1.0 - expert_floor)) / experts,
                (ordinary * expert_cap / (1.0 - expert_cap)) / experts,
            )
        } else {
            1.0
        };
        for p in &mut self.data.positions {
            p.importance *= match p.source {
                Source::SelfPlay => self_scale as f32,
                Source::Expert | Source::ExpertAnnotated => expert_scale as f32,
                _ => 1.0,
            };
        }
    }

    pub fn unweighted_validation(&mut self) {
        for p in &mut self.data.positions {
            p.importance = 1.0;
        }
    }
}

#[derive(Default)]
struct MatchInputs {
    ordinary: Option<MatchReplay>,
    expert: Vec<(LegacyInstant, String)>,
    selfplay: Option<SelfPlayGame>,
}

type MatchKey = (String, String, LegacyInstant);

pub(super) struct Dataset {
    pub train: Batch,
    pub validation: Batch,
    pub matches: usize,
    pub skipped: usize,
    pub invalid_preferences: usize,
    // Recheck the metadata snapshots before promotion. Edits/deletion during fitting
    // invalidate the candidate. Keep paths and serialized manifests out of artifacts.
    research_inputs: Vec<(String, String, String, Vec<u8>)>,
    guilds: BTreeSet<String>,
}

impl Dataset {
    pub fn still_eligible(&self, paths: &DataPaths) -> bool {
        self.guilds
            .iter()
            .all(|guild| risk_storage::rounds_allowed_for_training(paths, guild))
            && self
                .research_inputs
                .iter()
                .all(|(guild, channel, id, metadata)| {
                    expert::Channel::new(paths, guild, channel)
                        .and_then(|store| store.load(id))
                        .ok()
                        .and_then(|session| serde_json::to_vec(&session).ok())
                        .as_ref()
                        == Some(metadata)
                })
    }
}

pub(super) fn prepare(paths: &DataPaths) -> Result<Dataset, String> {
    let config = Priorities::load(paths)?;
    let mut inputs = BTreeMap::<MatchKey, MatchInputs>::new();
    let mut skipped = 0;
    for replay in risk_storage::load_training_replays(paths) {
        let key = (
            replay.guild_id.clone(),
            replay.channel_id.clone(),
            replay.initial_state.creation_time,
        );
        let stored = &mut inputs.entry(key).or_default().ordinary;
        if stored.is_none() {
            *stored = Some(replay);
        } else {
            skipped += 1;
        }
    }
    let mut research_inputs = Vec::new();
    for (guild, channel, store) in expert::channels(paths) {
        if !store.allowed() {
            continue;
        }
        for id in store.ids() {
            let Ok(meta) = store.load(&id) else {
                skipped += 1;
                continue;
            };
            if meta.stopped.is_none() || meta.result.is_none() || !meta.training_allowed {
                continue;
            }
            inputs
                .entry((guild.clone(), channel.clone(), meta.initial.creation_time))
                .or_default()
                .expert
                .push((meta.started, id));
        }
    }
    for entry in std::fs::read_dir(self_play_dir(paths))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
    {
        if entry.path().extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Ok(game) = risk_storage::read_json::<SelfPlayGame>(&entry.path()) else {
            skipped += 1;
            continue;
        };
        if entry.file_name().to_str() != Some(&format!("{}.json", game.id())) {
            skipped += 1;
            continue;
        }
        let key = (
            String::new(),
            game.id(),
            LegacyInstant {
                seconds: 0,
                nanos: 0,
            },
        );
        inputs.entry(key).or_default().selfplay = Some(game);
    }

    let mut groups = Vec::new();
    let mut adjacency_cache = HashMap::new();
    let mut invalid_preferences = 0;
    for (key, mut input) in inputs {
        let mut batch = Batch::default();
        let mut overlap = BTreeSet::new();
        input.expert.sort_unstable();
        if !input.expert.is_empty() {
            let store = expert::Channel::new(paths, &key.0, &key.1).map_err(|e| e.to_string())?;
            for (_, id) in input.expert {
                let Ok(meta) = store.load(&id) else {
                    skipped += 1;
                    continue;
                };
                let snapshot = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
                let Ok(recording) = store.recording(&id) else {
                    skipped += 1;
                    continue;
                };
                if !meta.training_allowed
                    || !store.allowed()
                    || meta.result.is_none()
                    || store
                        .load(&id)
                        .ok()
                        .and_then(|s| serde_json::to_vec(&s).ok())
                        .as_ref()
                        != Some(&snapshot)
                {
                    skipped += 1;
                    continue;
                }
                research_inputs.push((key.0.clone(), key.1.clone(), id, snapshot));
                collect_recording(
                    &mut batch,
                    &mut overlap,
                    &mut invalid_preferences,
                    recording,
                    input.ordinary.as_ref(),
                    &config,
                );
            }
        }
        if let Some(replay) = input.ordinary {
            let adj = adjacency_cache
                .entry(replay.map_codename.clone())
                .or_insert_with(|| super::load_adjacency(paths, &replay.map_codename));
            if let Some(adj) = adj {
                let mut data = super::extract_replay(&replay, adj, &overlap);
                for p in &mut data.positions {
                    p.importance = config.weight(p.source, "");
                }
                batch.append(Batch {
                    data,
                    pairs: Vec::new(),
                });
            } else {
                skipped += 1;
            }
        }
        if let Some(game) = input.selfplay {
            collect_selfplay(&mut batch, game, &config);
        }
        if batch.is_empty() {
            skipped += 1;
        } else {
            groups.push((key, batch));
        }
    }

    let matches = groups.len();
    let mut train = Batch::default();
    let mut validation = Batch::default();
    let mut guilds = BTreeSet::new();
    let mut held_out: BTreeSet<_> = (0..matches)
        .filter(|&index| {
            (matches >= 5 && index % 5 == 4) || ((2..5).contains(&matches) && index + 1 == matches)
        })
        .collect();
    let has_expert = |batch: &Batch| {
        !batch.pairs.is_empty()
            || batch
                .data
                .positions
                .iter()
                .any(|p| matches!(p.source, Source::Expert | Source::ExpertAnnotated))
    };
    if !groups
        .iter()
        .enumerate()
        .any(|(i, (_, batch))| !held_out.contains(&i) && has_expert(batch))
    {
        if let Some(&research) = held_out.iter().find(|&&i| has_expert(&groups[i].1)) {
            if let Some(replacement) = (0..matches).find(|i| {
                !held_out.contains(i)
                    && (!groups[*i].1.data.positions.is_empty()
                        || !groups[*i].1.data.moves.is_empty())
            }) {
                held_out.remove(&research);
                held_out.insert(replacement);
            }
        }
    }
    for (index, ((guild, _, _), batch)) in groups.into_iter().enumerate() {
        if !guild.is_empty() {
            guilds.insert(guild);
        }
        if held_out.contains(&index) {
            validation.append(batch);
        } else {
            train.append(batch);
        }
    }
    train.balance(&config);
    validation.unweighted_validation();
    Ok(Dataset {
        train,
        validation,
        matches,
        skipped,
        invalid_preferences,
        research_inputs,
        guilds,
    })
}

fn collect_recording(
    batch: &mut Batch,
    overlap: &mut BTreeSet<u32>,
    invalid_preferences: &mut usize,
    recording: Recording,
    ordinary: Option<&MatchReplay>,
    priorities: &Priorities,
) {
    let session = recording.session;
    let adjacency = session.topology.adjacency();
    let topology = Arc::new(crate::FastTopology::from_adjacency(&adjacency));
    let winner = session
        .result
        .as_ref()
        .and_then(|r| r.winner_nation.as_deref());
    let mut initial = session.initial.clone();
    let mut notes = BTreeMap::<u32, Vec<_>>::new();
    let corrected: BTreeSet<_> = session
        .annotations
        .iter()
        .filter_map(|a| a.corrects.as_deref())
        .collect();
    for annotation in &session.annotations {
        if !corrected.contains(annotation.id.as_str())
            && session.consent.contains_key(&annotation.author)
            && expert::designated(&session, &annotation.author, annotation.event)
        {
            notes.entry(annotation.event).or_default().push(annotation);
        }
    }
    for event in recording.events {
        let before = event.before.as_ref().unwrap_or(&initial);
        let Ok(game) = Game::from_legacy_save(before.clone()) else {
            initial = event.after;
            continue;
        };
        if game.phase == GamePhase::Active
            && !game.is_feature_enabled(Feature::Campaign)
            && matches!(event.action.kind.as_str(), "claim" | "bot_claim" | "skip")
            && game
                .current_player()
                .is_some_and(|p| p.identifier.id == event.action.actor)
        {
            let link = event
                .action
                .replay_turn
                .filter(|&turn| replay_link(ordinary, turn, &event, before));
            if link.is_some_and(|turn| overlap.contains(&turn)) {
                initial = event.after;
                continue;
            }
            let board = FastBoard::from_game_with_arc(&game, Arc::clone(&topology));
            let actor = &event.action.actor;
            let annotations = notes.get(&event.id).map(Vec::as_slice).unwrap_or_default();
            let consent = session
                .consent
                .get(actor)
                .is_some_and(|grant| *grant <= event.at);
            let source = if actor.starts_with("riskgine:") {
                Source::MixedBot
            } else if event.expert_at_capture
                && consent
                && expert::designated(&session, actor, event.id)
            {
                if annotations.iter().any(|note| note.author == *actor) {
                    Source::ExpertAnnotated
                } else {
                    Source::Expert
                }
            } else {
                Source::Human
            };
            if let Some(winner) = winner {
                if let Some(sample) = labeled(
                    board.clone(),
                    winner,
                    source,
                    priorities.weight(source, actor),
                ) {
                    // Use a single sample for the same decision and keep ordinary samples for uncovered turns.
                    batch.data.positions.push(sample);
                    if let Some(turn) = link {
                        overlap.insert(turn);
                    }
                }
            }

            // Keep conflicting authors independent. The latest explicit claim preference per
            // author is used numerically, and the complete history remains in the session.
            if event.action.kind == "claim"
                && game
                    .current_player()
                    .is_some_and(|p| p.identifier.id == *actor)
            {
                let mut seen = BTreeSet::new();
                for note in annotations
                    .iter()
                    .rev()
                    .filter(|note| note.preference.is_some())
                {
                    if batch.pairs.len() >= MAX_PREFERENCES_PER_GAME {
                        break;
                    }
                    if !seen.insert(&note.author) {
                        continue;
                    }
                    let preference = note.preference.as_ref().expect("filtered preferences");
                    let Some((nation, index)) = game.nation_by_leader(actor).and_then(|n| {
                        board
                            .nation_index(&n.identifier.id)
                            .map(|i| (&n.identifier.id, i))
                    }) else {
                        continue;
                    };
                    let outcome = |targets: &[String]| {
                        plan_outcomes(&game, &adjacency, &topology, nation, targets)
                    };
                    if let (Some(preferred), Some(rejected)) = (
                        outcome(&preference.preferred),
                        outcome(&preference.rejected),
                    ) {
                        let confidence =
                            preference.confidence.unwrap_or(100).clamp(1, 100) as f32 / 100.0;
                        batch.pairs.push(Pair {
                            preferred,
                            rejected,
                            actor: index,
                            weight: priorities.weight(Source::ExpertAnnotated, &note.author)
                                * confidence,
                        });
                    } else {
                        *invalid_preferences += 1;
                    }
                }
            }
        }
        initial = event.after;
    }
}

fn replay_link(
    replay: Option<&MatchReplay>,
    turn: u32,
    event: &Event,
    before: &LegacySave,
) -> bool {
    let Some(frame) = turn
        .checked_sub(1)
        .and_then(|i| replay?.frames.get(i as usize))
    else {
        return false;
    };
    frame.turn == turn
        && frame.actor_id == event.action.actor
        && frame.deltas == diff_claims(&before.claims, &event.after.claims)
}

fn labeled(
    board: FastBoard,
    winner: &str,
    source: Source,
    importance: f32,
) -> Option<ReplaySample> {
    let winner_idx = board.nation_index(winner)?;
    if board.territory_count(winner_idx) == 0
        || (0..board.nation_ids.len())
            .filter(|&i| board.territory_count(i) > 0)
            .take(2)
            .count()
            < 2
    {
        return None;
    }
    Some(ReplaySample {
        board,
        winner_idx,
        source,
        importance,
    })
}

fn plan_outcomes(
    game: &Game,
    adjacency: &risk_map::AdjacencyTable,
    topology: &Arc<crate::FastTopology>,
    nation: &str,
    targets: &[String],
) -> Option<Vec<FastBoard>> {
    if targets.is_empty()
        || targets.len() > 32
        || targets.iter().collect::<BTreeSet<_>>().len() != targets.len()
    {
        return None;
    }
    let deterministic = game.mode == GameMode::Blitzkrieg
        || targets.iter().all(|t| game.claim_by_territory(t).is_none());
    let mut rng = StdRng::seed_from_u64(PREFERENCE_SEED);
    let mut outcomes = Vec::new();
    for _ in 0..if deterministic {
        1
    } else {
        PREFERENCE_ROLLOUTS
    } {
        let mut candidate = game.clone();
        if game.mode == GameMode::Blitzkrieg {
            candidate
                .claim(
                    nation,
                    targets,
                    ClaimOverride::Exact,
                    adjacency,
                    &BlitzAttack,
                    &mut rng,
                )
                .ok()?;
            candidate.resolve_blitzkrieg_pockets(nation, adjacency);
        } else {
            candidate
                .claim(
                    nation,
                    targets,
                    ClaimOverride::Exact,
                    adjacency,
                    &StandardAttack,
                    &mut rng,
                )
                .ok()?;
        }
        // Score immediately after the independently simulated plan. Removal of the
        // perspective nation during game finalization would change board indices.
        outcomes.push(FastBoard::from_game_with_arc(
            &candidate,
            Arc::clone(topology),
        ));
    }
    Some(outcomes)
}

fn self_play_dir(paths: &DataPaths) -> PathBuf {
    paths.root().join("res/training/selfplay")
}

/// Completed headless self-play match generated by the existing self-play command.
#[derive(Serialize, Deserialize)]
pub struct SelfPlayGame {
    pub schema_version: u32,
    pub engine_version: String,
    pub seed: u64,
    pub game_number: usize,
    pub players: usize,
    pub topology: Topology,
    pub positions: Vec<LegacySave>,
    pub final_state: LegacySave,
    pub winner_nation: String,
}

impl SelfPlayGame {
    fn id(&self) -> String {
        let map = self
            .topology
            .codename
            .bytes()
            .fold(0u64, |hash, byte| crate::splitmix64(hash ^ u64::from(byte)));
        format!(
            "{map:016x}-{}-{}-{}-v{}",
            self.seed,
            self.players,
            self.game_number,
            crate::EVALUATOR_VERSION
        )
    }

    pub fn save(&self, paths: &DataPaths) -> Result<(), risk_storage::StorageError> {
        risk_storage::write_json_atomic(
            &self_play_dir(paths).join(format!("{}.json", self.id())),
            self,
        )
    }
}

fn collect_selfplay(batch: &mut Batch, game: SelfPlayGame, config: &Priorities) {
    if game.schema_version != expert::SCHEMA_VERSION
        || game.final_state.phase != GamePhase::Ended
        || game.final_state.nations.len() != 1
        || game.final_state.nations[0].identifier.id != game.winner_nation
        || game.positions.len() > 1_000
    {
        return;
    }
    let adjacency = game.topology.adjacency();
    let topology = Arc::new(crate::FastTopology::from_adjacency(&adjacency));
    for save in game.positions {
        if save.phase != GamePhase::Active
            || save.creation_time != game.final_state.creation_time
            || save.map_codename != game.topology.codename
        {
            continue;
        }
        if let Ok(position) = Game::from_legacy_save(save) {
            let board = FastBoard::from_game_with_arc(&position, Arc::clone(&topology));
            batch.data.positions.extend(labeled(
                board,
                &game.winner_nation,
                Source::SelfPlay,
                config.self_play,
            ));
        }
    }
}
