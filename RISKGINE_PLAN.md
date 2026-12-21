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
- **Rendering:** Zero saved PNGs. Replay renders frames on demand through `risk-render` and the existing LRU cache.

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
