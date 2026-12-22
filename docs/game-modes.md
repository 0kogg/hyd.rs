# Game Modes

`hyd.rs` implements four real game modes plus a "Random" selector that picks one of them at `/create` time. Modes are chosen at `/create mode:<name>`. The Campaign and Analysis features are **orthogonal opt-in flags** that layer on top of any mode (`/create ... features:campaign,analysis`).

## Quick reference

| Mode | Capital | Elimination | Special rule |
|------|---------|-------------|--------------|
| **Conquest** | Claim any capital | Last nation/alliance standing | Standard territory combat |
| **Regicide** | Claim any capital | Losing your capital eliminates you | Capital safety is paramount |
| **Brawl** | Claim any capital | Last nation/alliance standing | Fill the board one tile per turn, then fight |
| **Blitzkrieg** | Capital relocates when lost | Last nation/alliance standing | Instant captures, snake chains, pocket annexation |
| **Random** | — | — | Picks one of the four above at create time |

Common rules across all modes:

- Players join a channel round with `/join <color>` and pick a map with `/map <title>`.
- The game starts with `/start` (turn order by color or random, optionally reversed or with a randomized first player).
- Each turn a player `/claim`s territories (free unclaimed grabs or attacks on enemies) or `/skip`s.
- Allies cannot attack each other. Games auto-save, are backed up daily, and can be reviewed via `/replay` within 7 days.

## Conquest

The default, classic Risk-style experience. Claim a capital during setup, expand into neutral and enemy territory, and fight until a single player or alliance controls the board. Combat uses the standard dice exchange; interior and border efficiency matter for long-term survival.

## Regicide

Expansion and combat work like Conquest, but **losing your capital eliminates you**. This shifts strategy toward defending the capital (and threatening opponents' capitals), making chokepoints and interior lines especially valuable. The Riskgine evaluator adds an explicit capital-safety term for this mode.

## Brawl

Players claim **one territory per turn** until the board is full, then switch to fighting for control. The last player or alliance standing wins. The early phase is about maximizing favorable border length and position before combat begins.

## Blitzkrieg

A fast, aggressive variant with several distinct rules:

- **Instant captures**: every attack captures the target immediately (no sequential dice reduction).
- **Snake chains**: a single `/claim` can chain multiple tiles in sequence, allowing long armored pushes.
- **Capital relocation**: losing your capital relocates it rather than eliminating you immediately.
- **Pocket annexation**: after 1 turn, cut-off pockets are annexed by the faction surrounding them the most; ties turn the pocket neutral.
- The Riskgine evaluator adds a "snake reach" term and its move generator injects long-corridor templates for this mode.

## Random

`Random` is a selector, not a separate ruleset — `/create mode:Random` chooses uniformly among Conquest, Regicide, Brawl, and Blitzkrieg. A similar `Random` option exists for palette, features, and turn order, allowing fully randomized setups.

## Feature flags

Features are passed as a comma-separated list to `/create features:...` with autocomplete. Recognized values:

| Value | Effect |
|-------|--------|
| `alliances` | Enable ally/unally give/request mechanics and alliance graphs |
| `campaign` | Enable the Campaign expansion (see [Campaign Mode](campaign.md)) |
| `analysis` | Enable opt-in realtime Riskgine commentary (Beta/Experimental) |
| `all` | Enable every feature |
| `random` | Randomize the feature set |

`all`/`random` conflict with specific flags; autocomplete hides conflicting choices. Campaign and Analysis work both in standalone modes and together.

### Analysis (Beta, Experimental)

When `Feature::Analysis` is on, Riskgine evaluates each move **after** the normal turn embed is posted with zero delay, then edits that *same* message to add a short playful line such as `"Brilliant move from Nick (@user)!"` — no message spam. In Campaign, public realtime analysis only evaluates public board state (territories, supply lines, visible buildings/settlements, economy estimates) and never leaks hidden spies or private intel.

## Turn flow

1. `/create` creates a round in the channel and posts a palette preview.
2. Players `/join <color>` (optionally with a custom display name).
3. A player `/map <title>` selects a board.
4. `/start` begins the game and posts the first turn embed.
5. Players take turns with `/claim`, `/skip`, `/turn`, `/stats`, `/alliances`, plus Campaign commands when enabled.
6. On victory, the bot attaches **Analysis** and **Replay** buttons; `/replays` and `/replay` provide access for 7 days.

Idle setup rounds auto-expire: a round with no players after 2 hours reports *"Round ended because no one joined it in 2 hours."*; a round with players that is not started after 2 hours of inactivity reports *"Round ended because it was not started after 2 hours."*
