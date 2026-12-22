# Riskgine & Match Replay Plan

Unified post-game analysis, compact 7-day match replays, and an offline-capable Rust engine (`crates/risk-ai`) for `hyd.rs`.

## 1. Post-Game UX (Discord)
When a match finishes, attach two buttons directly under the Victory / Game Ended embed:
- **`Analysis`**: Chess-style post-game summary (Accuracy % per player, move counts for `Brilliant`, `Best`, `Inaccuracy`, `Blunder`, biggest swing turn, and key turning point).
- **`Replay`**: Opens an interactive turn-by-turn scrubber (`Start`, `Prev`, `Next`, `End`) that renders the board on demand from the saved replay log, paired with the Riskgine eval bar, move tag, and suggested best move for each turn.

Slash commands for returning later (within 7 days):
- `/replays`: lists recent finished matches in the server (map, mode, winner, turns, date).
- `/replay [match]`: opens the interactive replay + analysis viewer for a past match.

### Opt-In Realtime Analysis (`Feature::Analysis`)
Enableable in `/create features:` (off by default, works in both standalone modes and `Campaign`):
- **Game comes first:** Every move commits, saves, and posts the normal turn embed immediately with zero delay.
- **In-place embed edit (no spam):** After the turn message is sent, Riskgine evaluates the before/after state in the background and **edits that same turn message** to add a short playful line using `Nickname (@username)` (e.g. `"Oh, that's a blunder from Nick (@user)!"`, `"Brilliant move from Nick (@user)!"`, `"Inaccuracy from Nick (@user)."`).
- **Fairness in Campaign:** Public realtime analysis only evaluates public board state (territories, supply lines, visible buildings/settlements, economy estimates) and never leaks hidden spy operations or private intel.

## 2. Compact 7-Day Match Replays
Store action deltas instead of full board snapshots per turn:
- **Header (~300-600 bytes):** map codename, game mode, feature flags, constants, player IDs/names, palette preset, initial turn order.
- **Per-turn event (~15-40 bytes):** nation index, action (`claim`, `skip`, `leave`, `kick`, `ally`, `unally`, Campaign actions), target tile indices, exact `won` outcome bitmask (so dice rolls replay 100% deterministically), and any relocated capital ID.
- **Size estimate:** ~1.5-3 KB raw per 50-turn match (`<1 KB` compressed). 1,000 matches in a week fit in ~1 MB.
- **Storage path:** `res/replays/<guild_id>/<ended_unix>-<channel_id>.json` (or deflate-compressed).
- **Cleanup:** Piggyback on the existing background sweep in `crates/risk-bot/src/services.rs` to delete replays older than `7 * 86400` seconds.
- **Rendering and analysis:** Finalized rounds queue background analysis and save a versioned sidecar with the summary graph, turn badges, and a state checkpoint every 32 turns. The sidecar expires with the replay. Older rounds queue analysis on first open and show a board while it runs. Board PNGs render on demand through the existing LRU cache.

## 3. Riskgine Engine (`crates/risk-ai`)
Pure Rust library crate inside the `hyd.rs` workspace (zero Discord dependencies, reuses `risk-core` and `risk-map` directly).

- **Dense `FastBoard`:** Territory string IDs mapped once to `u16` indices (`0..N`), flat `Vec<u8>` ownership, and Zobrist hashing for transposition lookups.
- **Exact dice win-probability LUT:** Precomputed $P(\text{win} \mid \text{atk\_dice}, \text{atk\_sides}, \text{def\_dice}, \text{def\_sides})$ table so search evaluates expected values cleanly without noisy rollouts.
- **Beam-pruned move generator:** Avoids combinatorial $\binom{F}{k}$ blowup by scoring frontier tiles and building top-K candidate turn plans, always injecting high-value templates:
  - Cut/bridge vertices (articulation points that isolate pockets)
  - Encirclement swings
  - Capital snipes (`Regicide`) and long snake corridors (`Blitzkrieg`)
  - Free unclaimed grabs in early expansion
- **Search:** Time-budgeted multi-player MCTS / Expectimax with iterative deepening, transposition table, and per-nation win-probability vector `[p_1, ..., p_n]`.
- **Evaluation (v1 -> v2):**
  - v1 classical eval: territory share, distance to `claim_increase_threshold`, interior/border efficiency, choke points, pocket fragility, plus mode terms (`Regicide` capital safety, `Blitzkrieg` snake reach, `Campaign` supply risk + economy/funds).
  - v2 optional tuning: headless self-play arena (`risk-ai` vs `risk-ai` across all 17 `.rsm` maps) with Texel-style logistic weight tuning on CPU.
- **Scope:** Built for post-game analysis, replay review, offline sandbox testing, and optional AI bot opponents (not hidden live-match assistance).

## 4. Build Order
1. **7-day replays + `/replays` + `/replay` viewer** (compact log, TTL cleanup, interactive scrubber).
2. **`crates/risk-ai` Phase 1:** `FastBoard`, Zobrist hash, exact dice LUT, classical eval, beam move gen, and CLI benchmark (`Conquest`).
3. **`crates/risk-ai` Phase 2:** Time-budgeted MCTS/Expectimax, transposition table, Campaign heuristics (supply lines, settlements, buildings, economy), and headless self-play arena.
4. **Discord integration:**
   - Attach `Analysis` and `Replay` buttons to finished-game embeds (eval bar, accuracy %, move tags).
   - Add opt-in `Feature::Analysis` realtime commentary (posts after the move embed, non-blocking, `Nickname (@username)`).
   - Add `Regicide` / `Blitzkrieg` / `Campaign` move-tag tuning.

## 5. Future Roadmap (Post-v6)
- **NNUE-inspired evaluator:** optional lightweight incrementally-updated neural evaluation trained on real self-play + human replay datasets once `risk-ai selfplay` calibration baselines are established.
- **Full Campaign simulation in rollout plies:** dynamically tick supply collapse timers, settlements, and economy inside multi-ply MCTS rollouts.

## 6. Expert recording and continuous training

### Record and annotate a match

Use these commands in the game channel. The existing bot owner list controls every
`/expertrec` operation. Starting a session requires a live game with a selected
map and server permission under `/config server`. The bot announces research
recording in the channel.

| Command | Effect |
| --- | --- |
| `/expertrec start` | Start a session with a stable UUID. One session can record a channel at a time. |
| `/expertrec add expert:@player` | Designate a human participant from the next decision onward. Repeat for each expert. |
| `/expertrec remove expert:@player` | End that player's designation for future decisions. |
| `/expertrec status` | Show the current session, designations, consent and note counts privately. |
| `/expertrec list` | List the most recent 20 sessions in the channel. |
| `/expertrec inspect session:<uuid>` | Show session metadata and recent decision IDs privately. |
| `/expertrec stop` | Retain the session and let the game continue. The session receives the outcome when the game ends. |
| `/expertrec export session:<uuid>` | Download a private JSON attachment after the game ends, up to 8 MiB. Larger sessions remain accessible on the host. |
| `/expertrec cancel` or `/expertrec delete session:<uuid>` | Permanently discard the running or specified recording. |

Each expert uses `/expertconsent allow:true` to opt in. Expert classification
starts on decisions made after both designation and consent. A player can review
a decision made while they held a designation, including another player's
decision, once they have consented. `/expertconsent allow:false session:<uuid>`
deletes that expert's notes from the session and removes their expert priority
from future training. Their gameplay remains subject to the ordinary server
consent policy. Previously exported copies and trained weights are outside the
scope of withdrawal. Retrain or roll back weights if a withdrawal requires
removing influence from an already-generated artifact.

`/annotate reasoning:<text>` defaults to the expert's latest recorded claim or
skip. `turn:<decision ID>` selects a specific event. Use `session:<uuid>` for an
older session. Notes can be added after the game. Each submission keeps the
original text and formatting, author, time, exact decision ID and optional
attachment URL. Discord attachment references can expire. `corrects:<note ID>`
links a correction to the author's earlier note on the same event. Add
`preferred:<territory IDs>` and `rejected:<territory IDs>` to supply opposing
claim plans, optionally with `confidence:1–100`. Each expert's submission is
preserved independently. Annotation acknowledgements and research data are
private, and live AI search receives game state only.

### Recording and retention

Schema 1 lives under
`res/training/expert/<guild>/<channel>/<session-uuid>/`. The manifest records
server eligibility, expert designations and consent, verbatim annotations, game
identity and initial state, topology and biomes, engine and evaluator version,
timestamps, termination and winner when decisive. Each numbered event records
the actor, action kind, post-state and a link to its implicit pre-state. The
session's initial state or previous event's post-state provides the pre-state.
After an interruption, a diverging pre-state is included explicitly and the
recording is marked incomplete. Files are written atomically. A periodic check
seals orphaned sessions, and active sessions resume against the same saved game.

Claim telemetry includes submitted and resolved steps in order, skipped
attempts on already captured stacks, free grabs, captures, defenses, capital
relocation and individual combat dice with side counts. Human claims also retain
the initial legal frontier, allowance and turn-resolution effects. Full
Blitzkrieg plan legality depends on the sequence and can be reconstructed with
the stored rules and topology. Bot claims preserve the production recommendation
and report available MCTS budget, score, iteration and cache data. The complete
pre- and post-command saves include turn order, nation state and Campaign data.
The compact replay prefix, when available, is explicitly reconstructed context.
It can reproduce ownership deltas before recording starts. Intermediate
per-action resource changes, rejected command invocations, and detailed search
candidate traces are available only where the captured event fields contain
them. Campaign internal state is restricted to post-game owner export. The
research trainer excludes Campaign snapshots to keep hidden information out of
expert features.

Expert sessions persist until an owner deletes them. Ordinary replay cleanup
still removes ordinary replays after seven days. Resuming an expert session
does not require the ordinary replay. Gameplay commits and research writes
are ordered per game, with blocking disk I/O off the async executor. Event
writes store one post-state per command, plus an explicit pre-state only at
a gap. A session caps at 20,000 events and 1,000 notes. Disk failures are logged
and research failures do not roll back gameplay. A process crash between the
game save and event write can lose the last event. The next capture detects a
state gap when the resulting state differs.

### Dataset and training

`/train [apply:true]`, the existing host-local Monday job, and
`risk-ai train` share `train_from_paths`. The trainer discovers eligible
ordinary replays, finalized expert sessions with a finished game, and self-play
files automatically. It verifies session versions, event identity and ordering,
game identity and consent. Ordinary and exact samples from the same game share
one split. When a directly captured event matches an ordinary replay frame by
turn, actor and ownership delta, it replaces that training item. Earlier and
later ordinary frames retain their existing eligibility. Unsupported, malformed
or ineligible records are excluded, and reports include training and held-out
source counts, effective loss weights and rejected preference counts.

Run `risk-ai selfplay --record --map malta --games 24 --players 4 --seed 42`
to generate training games. Recording mode plays legal turns through the core
state machine and writes decisive games with map, seed, engine version and
winner under `res/training/selfplay/`. Stalemates and capped runs do not
receive a fabricated winner. Running self-play without `--record` retains
the existing calibration benchmark.

Source weighting applies to the pre-decision outcome loss and its optional
NNUE residual. The existing ordinary replay move-quality objective remains
available on uncovered frames. Explicit preferences add a pairwise ranking loss
to the existing coordinate-descent objective. The trainer validates both
plans with core claim rules and simulates contested attacks from the original
position using a fixed seed and the same seed for each plan. It averages up to
12 outcomes per plan, then computes logistic loss on the expected score
difference. The realized dice in the historical game are diagnostic data.
The latest uncorrected compatible preference per author per decision contributes
to training, with a limit of 16 preferences per game. Opposing judgments from
different experts are kept. Raw reasoning remains available for future research
and affects source classification through annotation presence. The trainer
does not infer numerical targets or preferences from prose.

Optional local configuration in `res/config/riskgine/training.json` has these
defaults. Per-expert keys are stable Discord user IDs.

```json
{
  "human": 1.0,
  "mixed_bot": 1.0,
  "self_play": 1.0,
  "expert": 5.0,
  "expert_annotated": 10.0,
  "per_expert": {},
  "expert_mass_floor": 0.1,
  "expert_mass_cap": 0.8,
  "self_play_mass_cap": 0.5
}
```

The cap and floor adjust aggregate outcome weight when ordinary and expert
positions both exist. Self-play weight is capped relative to ordinary gameplay
when both sources exist. These are starting values for experiments. Held-out
outcome loss uses unit weights and whole games. With too few independent games,
training can preview the objective but cannot promote weights. Held-out
preference loss, when present, must stay within tolerance, and held-out outcome
loss must improve against the baseline. The optional NNUE residual is enabled
only if it also improves independently held-out outcome positions. Dataset
eligibility is checked again before writing. Manual and Monday runs serialize
within the bot process.

Preview remains the default. `apply:true` and Monday use the same promotion
gate and atomically write a compatible weights-only artifact to
`res/config/riskgine/weights.json`. The prior local artifact is saved as
`previous-weights.json` before promotion. To roll back, restore that file as
`weights.json` and rebuild and deploy the evaluator. An existing binary
continues using the artifact embedded at build time.

### Further research

Game-level holdout loss measures outcome fit and preference ranking. A
playing-strength claim needs separate seeded head-to-head evaluation with
balanced seats and wider coverage of maps, modes and opponents. A frozen
benchmark and held-out-expert reports remain future work. Complete legality
and search statistics could be generated offline for more positions, and
derived strategic labels can be added alongside the original text. The
versioned game states and independent preference records support future
candidate rankers and neural evaluators without requiring a format tied to
the current handcrafted weights.
