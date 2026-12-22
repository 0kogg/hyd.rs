# Riskgine AI — Complete Technical Reference

Riskgine is the analysis and AI engine of `hyd.rs`, implemented in the standalone library crate `crates/risk-ai`. It has **zero Discord dependencies** and reuses `risk-core` and `risk-map` directly. It powers post-game move grading, interactive replays, optional realtime commentary, AI bot opponents, and continuous training from consented data. It is explicitly **not hidden live-match assistance**.

| Constant | Value | Meaning |
|----------|-------|---------|
| `RISKGINE_VERSION` | `"v7.1"` | Engine version shown in embeds and CLI output |
| `EVALUATOR_VERSION` | `71` | Bumped whenever evaluation logic/weights change, so cached `EvalKey`s cannot go stale |
| `WEIGHTS_SCHEMA_VERSION` | `3` | v1 = 10 weights, v2 = +5 state features, v3 = optional NNUE payload |
| `NNUE_SCHEMA_VERSION` | `1` | Versioned weights-only network payload |
| `CALIBRATION_SCHEMA_VERSION` | `1` | Local-only hardware profile schema |
| `RISKGINE_FINEPRINT` | `"Please don't rage, it might be inaccurate"` | Small print on analysis embeds |

The source is organized as `board`, `dice_lut`, `eval`, `nnue`, `search`, `mcts`, `calibration`, and `train` modules, plus a `train/dataset` submodule and a `risk-ai` binary (`src/main.rs`) exposing benchmark/analysis commands.

---

## 1. Position representation (`board.rs`)

### `FastTopology` — immutable shared map graph

`FastTopology` is built once per map and shared via `Arc`:

- `ids: Vec<String>` — sorted territory IDs.
- `id_to_idx: HashMap<String, usize>` — string-ID → dense index lookup.
- `adj: Vec<Vec<usize>>` — sorted, deduplicated neighbor index lists.
- `map_hash: u64` — FNV-1a over IDs mixed with `(i << 32) ^ j` edge pairs, seeded with `0xcbf29ce484222325`.

`map_hash` is part of every cache key so scores can never leak between maps.

### `FastBoard` — mutable, integer-indexed position

```text
FastBoard {
  topology: Arc<FastTopology>,   // shared, zero-copy
  owner: Vec<Option<usize>>,     // nation index or None
  is_capital: Vec<bool>,
  nation_ids: Vec<String>,
  alliances: Vec<Vec<bool>>,     // symmetric mutual-alliance matrix
  mode: GameMode,
  constants: GameConstants,
  campaign_enabled: bool,
  alliances_enabled: bool,
  rules_hash: u64,
  hash: u64,                     // Zobrist
  eval_state: EvalState,
}
```

`from_game_with_arc` converts a `risk_core::Game` into a `FastBoard` with no topology cloning. Mutual alliances are read from `game.alliance_status(...) == Complete`; campaigns and alliances are feature flags folded into `rules_hash` (mode tag 1–4, `initial_claim_amount`, `claim_increase_threshold`, `capital_attack_bonus`, `capital_defense_bonus`, feature bits, and each allied pair mixed with `0xA11E`).

`copy_from` reuses existing `Vec` capacities — hot loops (MCTS workspace, beam scratch) allocate nothing after warm-up.

### Zobrist hashing and incremental `EvalState`

`zobrist_entry(ti, owner, is_cap)` is `splitmix64(ti * 0x9e3779b97f4a7c15 ^ tag)`, where `tag = ((owner+1) << 1) | is_cap` (or `0` for unclaimed). `compute_zobrist` XORs these over all tiles.

`EvalState` holds exact per-nation counters maintained in **O(degree)** on each ownership change:

| Counter | Meaning |
|---------|---------|
| `territory_count` | Owned tile count |
| `interior_count` | Owned tiles with no non-allied enemy neighbor |
| `frontier_count` | Owned tiles with ≥1 enemy neighbor |
| `exposed_cap_edges` | Enemy-neighbor edges touching owned capitals (O(1) capital-threat read) |
| `unclaimed_count` | Free tiles; drives `phase_progress()` |

`apply_claim(ti, new_owner, new_is_cap)` subtracts local stats for `ti` and all neighbors, updates the Zobrist hash in O(1), then adds new stats. `apply_capture_with_rules` additionally handles Regicide elimination (all defender tiles revert to neutral on capital loss) and capital relocation elsewhere, pushing every mutation to an undo stack; `rollback_to` restores exact owner/capital/hash/eval state in reverse order. A randomized 80-step fuzz test asserts `hash == compute_zobrist()` and `eval_state == EvalState::recompute()` at every step.

### `Bitset` — stack-first set

`Bitset` is `[u64; 5]` inline (320 bits) with a heap fallback above 320 — enough for all 17 bundled maps including `europe` (303 tiles) with **zero heap allocations**. It supports `set`, `clear`, `contains`, `count_ones`, `or_assign`, and `and_not_assign`, and is used for deduplicated expansion reach, enemy-border marks, visited sets, and campaign flag masks.

### `EvalKey` — collision-safe cache key

```text
EvalKey { position_hash, map_hash, rules_hash, perspective, evaluator_version }
```

Including map, rules, perspective, and evaluator version prevents reusing a transposition-table score across different maps, rulesets, alliances, player perspectives, or evaluation generations.

### `CampaignCache` — integer-indexed public campaign state

Built once per search root. It avoids string lookups inside rollouts and exposes only **public** state:

- `tile_bonus` / `tile_income` per tile: settlements contribute Town `(1.0, 2.0)`, City `(2.2, 4.0)`, Metropolis `(3.6, 7.0)`; buildings contribute `base × (1 + 0.25×(level−1))` with `base = 1.4` undamaged or `0.4` damaged; undamaged factories add `5 × level` income.
- `tile_is_ammo_camp`, `tile_is_silo`, `tile_unsupplied` bitsets.
- `nation_misc_bonus` per nation: `−1.2` if ammo is zero, plus `0.55 × sum(tech levels)`.

Hidden spy operations and private intel are never read by Riskgine.

### Graph algorithms used by search

| Function | Algorithm | Use |
|----------|-----------|-----|
| `connected_components` | BFS over owned tiles, O(V+E) | Fragmentation penalty |
| `articulation_points` | Tarjan's algorithm, O(V+E) | Choke/cut vertices for beam priors |
| `supply_cut_count` | BFS from defender capital excluding a tile | How much land a capture disconnects |
| `blitzkrieg_pocket_gain` | BFS + majority-border count | 1-turn pocket annexation bonus |
| `friendly_reach_bitset` | BFS through owned/allied tiles | Allied Right of Passage, legal frontier |
| `counter_threat_penalty` | O(edges) max enemy capture prob per owned tile | Best-response risk term |

`phase_progress()` is `claimed / total` in `[0,1]`: `0` = opening, `1` = endgame. `claim_allowance` mirrors core rules, including the Brawl 1-claim cap during expansion.

---

## 2. Dice probability engine (`dice_lut.rs`)

Riskgine never uses noisy rollouts where an exact probability suffices.

- A static `OnceLock<Vec<f64>>` table is lazily initialized over `0..=12` dice and `0..=12` sides: `13 × 13 × 13 × 13 = 28,561` entries indexed `[atk_dice][def_dice][atk_sides][def_sides]`.
- `win_probability(...)` is O(1) for all in-range values and falls back to the analytic `compute_win_probability` outside those bounds.
- The analytic formula computes `P(max(A d a) > max(D d d))` by summing, over attacker faces `f`, `P(max attack = f) × P(max defender < f)` with ties going to the defender.

Sanity checks: `win_probability(1,6,1,6) = 15/36 ≈ 0.4167`; `3d8 vs 1d6 ≈ 0.83`; zero attacker dice → `0.0`, zero defender dice → `1.0`.

### Capture probability for search (`FastBoard::attack_win_prob*`)

For a target tile:

- Unclaimed → `1.0`; owned by self or ally → `0.0`; Blitzkrieg → `1.0` (instant capture).
- Attacker dice: `1`, plus `1` per adjacent own tile (a capital contributes `1 + capital_attack_bonus`); attacker sides start at `8`.
- Defender dice: `1`, plus `1` per adjacent defender tile; defense sides start at `6`, and a defended capital adds `1 + capital_defense_bonus` per adjacent defender tile.

Campaign-aware variant (public state only):

- Unsupplied defender tile: `def_sides − 1`, floored at `4`.
- Settlement defense: Town `+0`, City `+1`, Metropolis `+2`.
- Undamaged Fort on tile `+2`; each adjacent undamaged Fort `+1`.
- Any unsupplied adjacent attacker tile: `atk_sides − 1`, floored at `4`.
- Undamaged adjacent Command Post: `atk_sides + 1`.
- Final sides capped at `MAX_DEFENSE_SIDES` / `MAX_ATTACK_SIDES` before the LUT lookup.

---

## 3. Evaluation system (`eval.rs`)

### `EvalWeights` — 15 tuned linear features

| Feature | Default | Role |
|---------|--------:|------|
| `territory` | 1.00 | Raw owned-tile count |
| `claims_per_turn` | 0.75 | Current claim allowance |
| `claim_breakpoint` | 2.00 | Progress toward the next +1 claim |
| `interior` | 0.45 | Safe interior tiles |
| `frontier` | 0.12 | Exposed border tiles |
| `growth_reach` | 0.25 | Deduplicated free-neighbor expansion |
| `component_penalty` | 0.65 | Fragmented territories |
| `supply_penalty` | 1.50 | Unsupplied tiles (campaign) |
| `counter_threat` | 0.35 | Expected enemy capture value |
| `campaign_income` | 0.22 | Visible economy |
| `capital_defense` | 1.00 | Exposed capital edges |
| `chokepoint` | 0.08 | Owned articulation points |
| `contested_reach` | 0.05 | Tiles claimed from by ≥2 enemies |
| `border_pressure` | 0.04 | Enemy-border edges |
| `weak_enemy_bonus` | 0.08 | Enemies at least 25% smaller |

Newer fields have serde defaults so a v7 10-field artifact migrates transparently to schema 3.

**Mode tuning** (`EvalWeights::for_mode`) derives from the active trained baseline:

| Mode | Multipliers |
|------|-------------|
| Blitzkrieg | supply ×1.9, growth ×1.35, weak-enemy ×1.4, interior ×0.55, frontier ×0.55, capital-defense ×0.45 |
| Regicide | capital-defense ×2.6, counter-threat ×1.5, chokepoint ×1.35 |
| Brawl | interior ×1.25, component-penalty ×1.25 |
| Conquest | none |
| Campaign on | campaign-income ×1.45, supply-penalty ×1.35 |

Per-mode artifact files (`weights-conquest.json`, `weights-regicide.json`, `weights-blitzkrieg.json`, `weights-brawl.json`) can be loaded via `load_for_mode`, falling back to `for_mode` when absent or invalid.

### Phase multipliers

`phase_multipliers(progress)` interpolates two regimes:

| Term | Opening (p=0) | Mid (p=0.5) | Endgame (p=1) |
|------|--------------:|------------:|--------------:|
| expansion | 1.60 | 1.00 | 0.35 |
| claims | 1.20 | 1.15 | 0.85 |
| capital security | 0.85 | 1.10 | 1.65 |
| border efficiency | 0.70 | 1.05 | 1.35 |
| elimination | 0.70 | 1.15 | 1.80 |

### The per-nation score

`nation_terms` scans owned tiles once, building stack `Bitset`s for unique free reach, enemy-border sightings, and contested tiles, then computes:

```text
score = territory
      + claim_allowance × claims_per_turn × phase.claims
      + (owned / threshold fraction) × claim_breakpoint × 0.35 × phase.claims
      + interior×w_interior − frontier×w_frontier        (border efficiency)
      + min(free_reach × w_growth, 3.5) × phase.expansion
      + rival_bonus
      + campaign_bonus
      + chokepoints × w_choke × phase.border
      + contested × w_contested × phase.expansion
      + weak_enemies × w_weak × phase.elimination
      − fragmentation_penalty (min 3.5)
      − exposed_cap_edges × w_capital × phase.capital × (Regicide base 6.5, else 1.0)
      − unsupplied × w_supply (×1.75 in Blitzkrieg)
      − counter_threat × w_counter × min(phase.capital, 1.3)
      − enemy_edges × w_border × phase.border
      − multi-front dogpile penalty
```

`rival_bonus` is `+15 × phase.elimination` if no enemies remain, otherwise `(owned − largest_enemy) / tiles × 3`. The dogpile penalty applies in 3+ player games when a leader borders ≥2 enemies: `(bordering_enemies − 1) × (0.35 + lead_fraction × 3)`.

`counter_threat_penalty` weights each owned tile by the strongest adjacent enemy's exact capture probability and tile value: base `0.55`, `+10` for a Regicide capital (else `+2`), `+0.6/+1.3/+2.2` for Town/City/Metropolis, and `+3.0` silo / `+1.6` airport / `+1.1` factory / `+0.7` other building.

Eliminated nations score `−100.0`; `evaluate_board_with_weights` treats scores `> −50` as alive and computes a **map-scale softmax estimated win chance** with temperature `clamp(tiles/6, 12, 32)` so `win_probs` sum to 1.0. These are estimates, not calibrated match odds.

### Evaluation entry points

| Function | Purpose |
|----------|---------|
| `evaluate_board` / `evaluate_board_with_weights` | Full evaluation with `Game` context (campaign, supply, counter-threat) |
| `evaluate_fast_board` | Clone-free rollout evaluation from `FastBoard` only |
| `evaluate_fast_board_linear` | Deterministic linear-only score (training, TT baselines, calibration) |
| `evaluate_fast_board_with_campaign` | Fast evaluation with integer `CampaignCache` |
| `score_nation_with_cache` / `score_nation_linear_with_cache` | Per-nation scorers; former applies the optional NNUE residual |
| `extract_nnue_features[_with_campaign]` | Normalized 16-element feature vector |

The fast and full evaluators agree exactly on non-campaign boards (asserted in tests).

---

## 4. The 16 NNUE-style features

`extract_nnue_features` returns normalized `[f32; 16]`, each clamped to `[0,1]`:

| # | Feature | Normalization |
|---|---------|---------------|
| 0 | Territory share | `owned / tiles` |
| 1 | Claim allowance | `claims / 12` |
| 2 | Claim breakpoint progress | `fract(owned / threshold)` |
| 3 | Interior ratio | `interior / owned` |
| 4 | Frontier ratio | `frontier / owned` |
| 5 | Free reach | `free_tiles / tiles` |
| 6 | Fragmentation | `(components−1) / 4` |
| 7 | Unsupplied ratio | `unsupplied / owned` |
| 8 | Counter-threat | `counter_threat / owned / 5` |
| 9 | Campaign bonus | `camp_bonus / owned / 10` |
| 10 | Exposed capital edges | `edges / owned / 4` |
| 11 | Chokepoints | `chokepoints / owned` |
| 12 | Contested tiles | `contested / tiles` |
| 13 | Enemy border pressure | `enemy_edges / owned / 4` |
| 14 | Weak enemies | `weak_enemies / alive_enemies` |
| 15 | Phase progress | `phase_progress()` |

### The optional nonlinear network (`nnue.rs`)

`NnueNetwork` is a tiny deterministic 1-hidden-layer tanh MLP whose output is a **residual added to the linear score**:

```text
hidden_j = tanh(b1[j] + Σ_i x_i · w1[i·hidden + j])
residual = b2 + Σ_j w2[j] · hidden_j
score    = linear_score_nation(...) + residual
```

- `NNUE_FEATURE_COUNT = 16`, `NNUE_DEFAULT_HIDDEN = 8` (clamped 1–32 at init, 1–64 at validation).
- Parameters are plain finite `f32` weights serialized as camelCase JSON — no external ML runtime.
- Initialization is `splitmix64`-seeded (constant seed `0x4e4e554556310001` XOR given seed), so training is byte-for-byte reproducible.
- Validation checks shape, finite values, and schema; any mismatch disables the network and falls back to linear evaluation.
- **Activation gate**: the `nnue` Cargo feature must be enabled *and* the embedded artifact must contain an `enabled`, valid, matching network whose weights equal the active weights. Otherwise `active_nnue()` returns `None`.

Training (`train_nnue_network`) is deterministic: fixed seed `0x76314e4e5545`, fixed sample order, no clock/random state. Epochs are `80` for ≤32 positions, `30` for ≤256, else `12`; base LR `0.06` decays to a `0.15` floor; gradients are clamped to ±4 and weights to ±8. It uses a winner-vs-field logistic squared loss with the same `/4` temperature as the linear trainer. The network is `enabled` only if held-out outcome loss improves over the linear baseline; the trainer will not promote weights otherwise.

---

## 5. Move generation (`search.rs`)

### `tile_ev` — cheap frontier prior

Each frontier tile is scored `value × p_win` where:

- Free tile `1.35`; enemy tile `1.65`.
- Capital `+12` in Regicide, `+2.6` otherwise.
- `+0.22` per adjacent friendly tile.
- `+0.45` if the target is unsupplied in campaign.
- Chokepoint bonus: `min(supply_cut_count × weight, 4.5)` with weight `0.28` standard, `0.50` campaign, `0.90` Blitzkrieg.
- Blitzkrieg pocket bonus: `min(annexed_tiles × 1.45, 12.0)`.
- Finishing blow: `+2.2` if the defender has one tile left, `+0.9` if two.

Enemy articulation points are precomputed once per living enemy in O(V+E).

### Adaptive beam search

`adaptive_beam_width`: `6` for ≤4 frontier or `limit ≤ 1`, `12` for ≤12 frontier, `18` for ≤24, else `24`.

The beam algorithm:

1. Rank the legal frontier (respecting Allied Right of Passage) by `tile_ev`; keep a pool of `min(max(limit,6)+10, frontier_len)` tiles.
2. Expand each beam plan by one tile at a time, adding `+0.14 × adjacent-prior-tiles` synergy.
3. **Deduplicate equivalent action sets before sorting** using a sorted key for deterministic sets; orders containing uncertain enemy captures stay order-sensitive because sequential probabilities and capital rules depend on order.
4. Re-evaluate top candidates on the resulting board with probability-weighted Expectimax (16 samples), falling back to the cheap additive prior if the deadline expires.
5. Keep the top `beam_width`, repeat `limit` times, return up to `max_plans` distinct plans.

**Blitzkrieg** uses a specialized progressive beam: each step expands the current *passable* frontier (snake chains), tracks a growing passable bitset, and keeps diverse snakes. MCTS and the recommender both use it, so multi-tile armor pushes are never truncated to the initial frontier.

### Exact and sampled Expectimax

`exact_expected_delta_for_targets` computes the expected eval change of an ordered plan:

- Deterministic claims (`p = 0` or `1`) resolve once.
- Up to `MAX_EXACT_UNCERTAIN = 6` uncertain claims are enumerated exactly over `2^k ≤ 64` branches, recomputing each probability from the simulated state so retries/capital rules are correct.
- More than 6 uncertain branches switch to `EXACT_ADAPTIVE_SAMPLES = 64` deterministic seeded samples (beam re-ranking uses `BEAM_STATE_SAMPLES = 16`).
- Every branch uses shared `apply`/`undo` buffers and the transposition table; the seed is derived from board hash, nation index, and target indices so repeated calls are identical.

---

## 6. Multiplayer MCTS (`mcts.rs`)

### Configuration

```text
MctsConfig {
  budget_ms: 96,
  max_iterations: 320,
  rollout_plies: 4,
  exploration: 1.15,   // UCB1 constant
  tt_entries: 4096,
}
```

The transposition table is clamped to `256..16_384` entries with deterministic clear-and-reuse replacement.

### Tree structure

`TreeNode` is a Maxⁿ decision node with:

- `moves: Vec<Vec<tile_idx>>` — candidate plans (generated lazily).
- `outcomes: Vec<Vec<OutcomeEdge>>` — per-move **state-keyed chance children**, so different dice results never share statistics.
- `prior_ev` / `prior_visits` — exact analytical root priors (virtual visit = 1) so strong plans are explored immediately.
- `visits`, `value_sum: Vec<f32>` — one accumulator per nation; each actor maximizes its own slot.

Limits: `MAX_TREE_DEPTH = 5`, `MAX_TREE_NODES = 2048`.

### One iteration

1. **Selection + progressive widening** from the root: legal moves per node are limited to `max(1, floor(2√visits))` (the root sees all moves). UCB1 uses priors plus aggregated child outcome values: `mean + exploration × √(ln(parent_visits)/v)`; unexplored arms get `+∞`.
2. **Resolve the selected plan** on the mutable work board using `attack_win_prob_with_game` with a SplitMix64 RNG; capture on success, apply Blitzkrieg 1-turn pocket annexation in place.
3. **Chance layer**: find or create a child keyed by the exact resulting board hash; pass control to the next living actor.
4. **Rollout** for remaining plies with a ranked policy: **70%** pick the top `tile_ev` tile, **20%** the second, **10%** the third/fourth. Dynamic world rules apply: Blitzkrieg pocket annexation and, from ply ≥2, Campaign supply collapse of disconnected tiles.
5. **Backup**: compute per-nation score deltas against base scores via the TT, then increment `visits` and add deltas along the entire path.

A single absolute deadline is enforced throughout selection, resolution, and rollout. On tactical positions (`is_tactical_position`: exposed capitals or a level-3+ Nuclear Silo), the search doubles budget/iterations and adds 2 rollout plies (`extended_quiescence = true`).

### Exact small-endgame shortcut

When the frontier has ≤6 legal tiles (and mode is not Blitzkrieg), `solve_endgame_if_small` enumerates every subset of size `min(limit, f)` and every `2^k` dice outcome branch with exact probabilities, returning a zero-noise best plan.

### Robust root selection

Rather than blindly taking the highest-mean arm, the search starts with Beam's #1 plan and switches only when MCTS has **enough evidence**:

- `visits ≥ 4` and `mean > best_mean + 0.15`, or
- the Beam arm has `< 2` visits and another arm's mean is higher.

`MctsResult` reports `best_targets`, `expected_score`, `iterations`, `tt_hits`, and `extended_quiescence`. `MctsWorkspace` reuses board/undo/path/frontier/ranked/TT/arena buffers across calls; a test asserts identical results between workspace-reusing and fresh searches.

---

## 7. Move grading and analysis (`search.rs`)

### `MoveGrade` and commentary

| Grade | Label | Commentary pool (examples) |
|-------|-------|----------------------------|
| Brilliant | `Brilliant!!` | "Brilliant move from {name}!", "Absolute masterclass from {name}!" |
| Best | `Best` | "Best move from {name}.", "{name} found the top line." |
| Good | `Good` | "Solid move from {name}.", "Decent pickup by {name}." |
| Inaccuracy | `Inaccuracy` | "Inaccuracy from {name}.", "{name} left some value on the table." |
| Blunder | `Blunder` | "Oh, that's a blunder from {name}!", "Riskgine just winced at {name}'s move." |

A deterministic per-grade pool is selected by a seed derived from `before.hash ^ after.hash.rotate_left(17)`, and `{name}` is replaced with `Nickname (@username)`.

### `MoveAnalysis` fields

| Field | Meaning |
|-------|---------|
| `grade` | Chess-style classification |
| `eval_delta` | Actual score change including observed dice |
| `decision_ev` | Expected value of the **chosen** decision, independent of dice luck |
| `best_ev` | Expected value of Riskgine's best candidate line |
| `ev_loss` | `max(0, best_ev − decision_ev)` |
| `luck` | `actual_delta − decision_ev` when exact attempts are known; else `0` |
| `accuracy_pct` | `100 × exp(−0.18 × ev_loss)`, clamped to `[0,100]` |
| `before_win_prob` / `after_win_prob` | Estimated win chances |
| `suggested_targets` | Best line (used on mistakes) |
| `tags` | Factual reason tags |
| `commentary` | Short playful line |
| `has_luck` | Whether attempted targets were supplied |

### Grading algorithm

`analyze_transition_with_arc` runs within `ANALYSIS_BUDGET_MS = 80`:

1. Build before/after `FastBoard`s and evaluations; seed the TT with both scores.
2. Recommend a best line from the **before** state.
3. Compute `enemy_best_response_loss`: for every living non-ally enemy, inspect its top 2 candidate plans, find tiles that hit the actor, and run a joint `2^m` (m ≤ 4) Expectimax measuring the actor's expected score drop. The actual delta subtracts `0.16 × reply_drop`.
4. Compute `best_ev` from the suggested line and `decision_ev` from the exact attempted targets when supplied (otherwise the actual delta).
5. Grade strictly on `ev_loss` — **never** on lucky dice:

| Condition | Grade |
|-----------|-------|
| `ev_loss ≤ 0.10`, `decision_ev ≥ best_ev + 1.0`, `decision_ev ≥ 2.2`, and not already dominating (win prob < 0.85) unless tactically brilliant | Brilliant |
| `ev_loss ≤ 0.55`, `decision_ev ≥ −0.2` | Best |
| `ev_loss ≤ 1.75`, `decision_ev ≥ −0.6` | Good |
| `ev_loss ≤ 3.5`, `decision_ev ≥ −1.8` | Inaccuracy |
| otherwise | Blunder |

"Tactically brilliant" means the move cut an enemy supply line or crossed a claim breakpoint with `decision_ev > best_ev + 0.6`. Dominating players cannot get Brilliant for routine moves.

6. Add tags such as `Crossed +1 claim`, `Exposed capital` / `Secured capital`, `Cut supply line`, `Self-cutoff`, `Took settlement`, `Took building`, and for mistakes `Missed high-odds capture` (a suggested capture with ≥80% odds that was not attempted). Mistakes append `` Best line: `...`.``

`analyze_campaign_action_with_arc` grades `/build`, `/research`, `/strike`, and `/nuke` separately: `delta ≥ 2.5 → Best`, `≥ −0.25 → Good`, else `Inaccuracy`. It deliberately emits no claim suggestions, no luck, and no "Missed high-odds capture" tag.

`format_eval_badge` renders `**{grade}** ({+EV:.1} EV · {win}% est. win)`; `format_win_bar` renders a 10-cell 🟩/⬜ bar.

### Opt-in realtime analysis (`Feature::Analysis`)

Off by default, enabled via `/create features:analysis`. The game move commits, saves, and posts the normal turn embed immediately; Riskgine then evaluates before/after in the background through the bounded `AnalysisQueue` and **edits that same message** with the commentary line. In Campaign, only public board state is used — never hidden spies or private intel. A small-print disclaimer reads *"Please don't rage, it might be inaccurate"*.

---

## 8. Runtime Adaptive Calibration (`calibration.rs`)

RAC scales search budgets to the host without storing or uploading any hardware identifiers.

### Benchmark

A deterministic 6×6 synthetic grid ("rac-grid") with two nations is built, and `evaluate_fast_board_linear` is called for each nation for ~12 ms (bounded at 8M iterations). `evals_per_sec` is measured with `evals_per_sec > 0` guaranteed.

### Scaling

```text
raw_speed      = evals_per_sec / 250_000        // REFERENCE_EVALS_PER_SEC
speed_factor   = clamp(raw_speed, 0.25, 4.0)
iteration_scale= clamp(sqrt(speed_factor), 0.5, 2.0)
budget_scale   = clamp(1/sqrt(speed_factor), 0.75, 1.5)
tt_entries     = clamp(round(2048 × iteration_scale), 512, 8192)
```

`adjust_mcts_config` multiplies `budget_ms` by `budget_scale` (clamped 10–5000 ms) and `max_iterations` by `iteration_scale` (clamped 1–100,000), while leaving rollout plies/exploration untouched and replacing `tt_entries`.

`CalibrationProfile` persists `schemaVersion`, `engineVersion`, `evaluatorVersion`, `measuredAt`, `benchmarkMs`, `iterations`, `evalsPerSec`, and the four derived scales. A cached profile is used only if it validates and matches the current engine/evaluator generation; otherwise a fresh benchmark runs and is cached in `res/config/riskgine/calibration.json`. Cache write failures are non-fatal. Bot startup calls `load_or_calibrate`; owner-only `/calibrate` and `risk-ai calibrate` force a fresh measurement.

---

## 9. Training pipeline (`train.rs` and `train/dataset.rs`)

### Data sources

`Source` enum: `Human`, `MixedBot`, `SelfPlay`, `Expert`, `ExpertAnnotated`.

`ReplaySample` = `(FastBoard, winner_idx, source, importance)`. `MoveSample` = `(before_board, after_board, before_actor, after_actor, won)`.

`extract_replay` reconstructs every frame from a compact replay, requiring a decisive winner and ≥2 living nations. Quality filters:

- Games ended by leave/kick with fewer than 6 claim frames are dropped.
- Clean wins with ≥8 claim frames get importance `1.25`; other human samples `1.0`.
- Bot samples (`actor_id` starts with `riskgine:`) get `0.8`.

### Losses and optimization

| Loss | Formula |
|------|---------|
| `replay_loss` | Winner-vs-field logistic squared error, temperature 4, importance-weighted |
| `move_quality_loss` | Winners' moves should increase eval, temperature 2 |
| `combined_loss` | `replay_loss + 0.35 × move_quality_loss` |
| `preference_loss` | Weighted softplus of `max(0, (rejected_ev − preferred_ev)/4)` |

The linear trainer is coordinate descent over all 15 weights with step sizes `[0.15, 0.05, 0.02]` in both directions, with per-feature clamps (e.g. territory `0.05–5.0`, breakpoint `0.05–10.0`, most others `0–4.0`). Accept only improvements greater than `1e-6`.

### Dataset preparation and source weighting

`training.json` defaults:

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

Weights must be `0.01–100`, mass caps `0.05–0.95`, and the expert floor between zero and its cap. Per-expert keys are stable Discord user IDs; `expert` = base × per-expert multiplier.

`balance()` caps self-play mass relative to ordinary gameplay and keeps expert mass between the configured floor and cap by rescaling `importance`. Held-out batches are unweighted.

Matches are grouped by `(guild, channel, creation_time)` so ordinary replays, expert sessions, and self-play files for the same game merge. Expert samples replace the matching ordinary frame by `(turn, actor, ownership delta)`, with earlier/later ordinary frames retained. Preference records survive ordinary replay expiry.

### Held-out validation and promotion gate

- With ≥5 matches, every 5th game is held out; with 2–4 matches, the last game is held out. The split is adjusted so expert games stay in training when possible.
- `MIN_TRAINING_POSITIONS = 4`. Promotion requires `independent_validation`, no increase in held-out preference loss, and `validation_loss_after + 1e-6 < validation_loss_before`.
- With too few independent games, training can preview the objective but **cannot** promote.
- Before writing, `still_eligible()` rechecks server `allowTrainingData` settings and expert session metadata snapshots; a change during fitting aborts promotion.
- On promotion, the previous artifact is copied to `previous-weights.json`, then the new artifact is written atomically to `res/config/riskgine/weights.json`.

`WeightsArtifact` contains schema/engine/evaluator versions, timestamp, match/position/move counts, train/validation losses, the 15 weights, and an optional NNUE network. It is validated for non-negative finite weights, positive territory/breakpoint, and a valid network. **Only this artifact is intended for source control** — no replay, player, or raw reasoning data.

### Expert preferences

Each expert annotation may carry `preferred` / `rejected` territory plans with `confidence:1–100`. For each decision, the latest uncorrected compatible preference per author contributes (max **16** per game). Both plans are validated with core claim rules and simulated from the original position through `risk-core` with a fixed seed (`0x5269736b67696e65`) and up to **12** outcome rollouts per plan; logistic loss is computed on the expected score difference. Opposing judgments from different experts are kept. Raw reasoning text is stored verbatim but never parsed into numeric targets.

### Training entry points

`/train [apply:true]`, the Monday background job, and `risk-ai train` all call `train_from_paths`, serialized by a process-wide `TRAINING_JOB` mutex. Preview is the default; `apply:true` is required to write weights.

---

## 10. Self-play, arenas, and benchmarks (`main.rs`)

The `risk-ai` binary defaults to `bench` when no mode is given.

| Mode | Command | Purpose |
|------|---------|---------|
| `bench` | `risk-ai` | 50 full move analyses on a 100-tile grid + one MCTS search; reports ms/move |
| `elo` | `risk-ai elo [pairs_per_map]` | MCTS vs Beam head-to-head on malta/ireland/antarctica/four-nations, swapped seats, reports Elo delta |
| `benchmark` | `risk-ai benchmark [games_per_map]` | Multi-map Blitzkrieg/Conquest games; reports Brier score and log loss of win probabilities |
| `train` | `risk-ai train [--dir <root>] [--apply]` | Local training with preview/promotion |
| `calibrate` | `risk-ai calibrate` | Fresh RAC profile |
| `selfplay` | `risk-ai selfplay [--games 24] [--players 4] [--map malta] [--seed 42] [--record]` | Calibration benchmark or recorded decisive games |
| `tune` | `risk-ai tune [games]` | Texel-style coordinate descent on a synthetic grid |
| `arena` | `risk-ai arena [games]` | MCTS vs Beam on a synthetic grid |

`--record` self-play plays legal Blitzkrieg turns through the real core state machine (with stable nation IDs and a per-game seed), and saves only decisive games — with map, seed, engine version, and winner — under `res/training/selfplay/<map-hash>-<seed>-<players>-<game>-v71.json`. Stalemates and capped runs get no fabricated winner. Without `--record`, self-play reports multiclass Brier/log-loss plus five probability bins comparing predicted vs actual outcomes.

Multi-map `benchmark` and `selfplay` record calibration snapshots for eval probabilities; these are the empirical basis for the softmax temperature and mode weights.

---

## 11. Bot integration

| Integration | How Riskgine is used |
|-------------|----------------------|
| `/claim` analysis | `analyze_transition_with_arc` grades the move; bounded `AnalysisQueue` (active = half the available parallelism clamped 1–4, max 16 queued) protects CPU |
| Campaign actions | `analyze_campaign_action_with_arc` grades `/build`, `/research`, `/strike`, `/nuke` without claim hints |
| Realtime `Feature::Analysis` | Edits the existing turn embed with commentary (public state only) |
| `Analysis` / `Replay` buttons | Attached to victory embeds; `/replay` scrubber renders frames on demand with eval bar, grade, and best line |
| `/addbot` | Riskgine plays legal turns via `recommend_move` / MCTS, auto-advancing up to 6 turns |
| Weekly auto-train | Mondays (local date), `train_from_paths(..., true)` |
| `/calibrate` | Refreshes the local RAC profile |

`BotState::analysis_queue` is a bounded FIFO gate: active permits are limited by hardware, total in-flight jobs capped at 16, and permits are released strictly before Discord REST calls so network awaits never hold CPU slots.

---

## 12. Configuration reference

| Path | Contents |
|------|----------|
| `res/config/riskgine/weights.json` | Weights-only artifact (the only file intended for source control) |
| `res/config/riskgine/previous-weights.json` | Prior artifact kept for rollback |
| `res/config/riskgine/training.json` | Optional source weights and caps |
| `res/config/riskgine/calibration.json` | Local-only RAC profile (never committed or uploaded) |
| `res/config/riskgine/last-auto-train.txt` | Last Monday auto-train date marker |
| `res/training/selfplay/` | Recorded decisive self-play games |
| `res/training/expert/<guild>/<channel>/<uuid>/` | Consented expert sessions (schema 1) |
| `res/replays/<guild>/` | Ordinary 7-day replays |

Server-level `allowTrainingData` is an **opt-out** defaulting to `true`; expert consent is separate and per-session. Withdrawing consent removes future weighting and notes, but previously exported copies and trained weights remain unless explicitly retrained or rolled back.

---

## 13. Determinism, correctness, and testing

Riskgine is designed for reproducible research:

- All PRNGs are `splitmix64`-based and seeded from board hashes or fixed constants — no OS randomness, clocks, or thread ordering in search.
- NNUE training uses fixed seeds and order; repeated runs produce byte-identical weights.
- Expectimax sampling seeds derive from board hash, nation index, and target indices.
- `EvalKey` includes evaluator version, so a logic change cannot silently reuse stale scores.
- Randomized 80-step fuzz tests verify exact `apply`/`undo` reversibility of owner, capital flags, Zobrist hash, and `EvalState`.
- Tests span versioned invariants: v5 (EvalKey isolation, allied Right of Passage, full/fast evaluator agreement), v6 (Bitset inline/heap, allied supply transit), v6.1 (adaptive Expectimax beyond six claims), v7 (version/fineprint), and v8 (mode weights, pocket annexation, enemy reply loss, Blitzkrieg MCTS snake).

---

## 14. Scope and limitations

- Riskgine evaluates **public** board state only in realtime/campaign contexts; hidden spy operations and private intel never enter features.
- Win probabilities are softmax **estimates**, not calibrated match odds; "playing strength" claims require separate seeded head-to-head evaluation with balanced seats.
- Move grading is explicitly dice-independent by design; luck is reported separately only when exact attempted targets are recorded.
- Analysis is labeled Beta/Experimental with fineprint *"Please don't rage, it might be inaccurate"*.
- Future work: fuller Campaign simulation inside multi-ply rollouts, frozen benchmark and held-out-expert reports, offline search statistics, and derived strategic labels alongside original expert text.
