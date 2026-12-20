use risk_core::{EndReason, Game, GameMode, GamePhase, UpdateEvent};
use risk_map::AdjacencyTable;

use crate::parse::to_title_case;

pub const ERROR_EMBED_RGB: u32 = (218 << 16) | (55 << 8) | 60;
pub const SUCCESS_EMBED_RGB: u32 = (36 << 16) | (128 << 8) | 70;
pub const MOD_CMD_RGB: u32 = (235 << 16) | (125 << 8) | 50;
pub const GENERIC_CMD_RGB: u32 = (114 << 16) | (137 << 8) | 218;
pub const DEFAULT_BORDER_RGB: u32 = (116 << 16) | (79 << 8) | 40;

const SAFE_EXACT_MESSAGES: &[&str] = &[
    "A new game must be created in order to do that",
    "The map can only be set during the setup phase",
    "Players can only be added during the setup phase",
    "A player with that identifier is already in the game",
    "The player could not be added because the game is full",
    "That player cannot be removed because they are not in the game",
    "Nations can only be created in the setup phase",
    "A player must join the game before creating a nation",
    "The nation could not be formed because the maximum number of nations has already been reached",
    "That player is already in another nation",
    "A nation with that color is already in the game",
    "A valid map must be selected before claiming territories",
    "That nation does not exist",
    "That player does not exist",
    "It is not that player's turn",
    "Exactly one territory must be claimed during the setup phase.",
    "That territory does not exist on the current map",
    "That territory is already claimed by someone else",
    "Alliances are not enabled in this game",
    "Alliances can only be made after the game has started",
    "Alliances can only be broken after the game has started",
    "One of the players provided is not in the game.",
    "You cannot enter an alliance with yourself.",
    "You cannot break an alliance with yourself.",
    "You have already sent an alliance request to that person.",
];

const SAFE_PREFIXES: &[&str] = &[
    "The following territories do not exist or are otherwise invalid: ",
    "The following territories are already claimed by you: ",
    "The following territories are not neighboring your nation: ",
    "The following territories belong to allies: ",
    "The following territories are not claimed by you: ",
    "Trying to claim ",
    "Auto: Trying to claim ",
];

/// Filters core error strings against the exact allowlist in `MessageUtil.java`,
/// with plain-English wording for unknown failures.
pub fn sanitize_error_message(msg: &str) -> String {
    if SAFE_EXACT_MESSAGES.contains(&msg) || SAFE_PREFIXES.iter().any(|p| msg.starts_with(p)) {
        msg.to_owned()
    } else {
        "Something went wrong while running that command. Try again in a moment.".to_owned()
    }
}

/// Framework-independent embed layout matching `TurnEmbedUtil.applyAll`.
#[derive(Clone, Debug)]
pub struct TurnEmbedSpec {
    pub color_rgb: u32,
    pub author: String,
    pub title: String,
    pub description: String,
    pub footer: String,
    pub image_filename: Option<String>,
    pub active_player_id: Option<String>,
}

pub fn build_turn_embed(
    game: &Game,
    map_display_name: &str,
    update: Option<&UpdateEvent>,
    action_summary: &str,
    adjacency: Option<&AdjacencyTable>,
) -> TurnEmbedSpec {
    let end_reason = update.map(|u| u.end_reason).unwrap_or(EndReason::None);
    let mode_name = game.mode.display_name();
    let author = if map_display_name.is_empty() {
        mode_name.to_owned()
    } else {
        format!("{map_display_name} · {mode_name}")
    };

    let color_rgb = match game.phase {
        GamePhase::Active => game
            .current_nation()
            .and_then(|n| game.palette.color_by_id(n.color_id))
            .map(|c| c.argb() & 0x00FF_FFFF)
            .unwrap_or(DEFAULT_BORDER_RGB),
        GamePhase::Ended if end_reason == EndReason::Defeat => game
            .players
            .front()
            .and_then(|p| game.nation_by_leader(&p.identifier.id))
            .and_then(|n| game.palette.color_by_id(n.color_id))
            .map(|c| c.argb() & 0x00FF_FFFF)
            .unwrap_or(DEFAULT_BORDER_RGB),
        _ => DEFAULT_BORDER_RGB,
    };

    let title = match game.phase {
        GamePhase::Active => {
            if let Some(player) = game.current_player() {
                let color_name = game
                    .current_nation()
                    .and_then(|n| game.palette.color_by_id(n.color_id))
                    .map(|c| to_title_case(&c.name))
                    .unwrap_or_default();
                if color_name.is_empty() {
                    format!("Turn: {}", player.name)
                } else {
                    format!("Turn: {} ({color_name})", player.name)
                }
            } else {
                "Current Turn".to_owned()
            }
        }
        GamePhase::Setup => {
            let unclaimed_caps = game
                .nations
                .iter()
                .filter(|n| {
                    !game
                        .claims
                        .iter()
                        .any(|c| c.identifier.id == n.identifier.id)
                })
                .count();
            if unclaimed_caps > 0 {
                format!(
                    "Setup · {unclaimed_caps} {} left",
                    if unclaimed_caps == 1 {
                        "capital"
                    } else {
                        "capitals"
                    }
                )
            } else if !game.map_codename.is_empty()
                && game.players.len() >= game.constants.minimum_players as usize
                && game.nations.len() == game.players.len()
            {
                "Ready to /start".to_owned()
            } else if game.map_codename.is_empty() {
                "Setup · Select a map".to_owned()
            } else {
                "Setup · Waiting for players".to_owned()
            }
        }
        GamePhase::Ended => match end_reason {
            EndReason::Defeat => game
                .players
                .front()
                .map(|p| format!("Victory — {}", p.name))
                .unwrap_or_else(|| "Victory".to_owned()),
            EndReason::AlliedVictory => "Allied Victory".to_owned(),
            EndReason::Stalemate => "Stalemate".to_owned(),
            EndReason::NoPlayers | EndReason::None => "Game Ended".to_owned(),
        },
    };

    let trailing = match game.phase {
        GamePhase::Ended => match end_reason {
            EndReason::NoPlayers => "All players have left the game.".to_owned(),
            EndReason::Defeat => {
                let winner = game
                    .players
                    .front()
                    .map(|p| format!("**{}**", p.name))
                    .unwrap_or_else(|| "**The remaining player**".to_owned());
                format!("{winner} wins the game!")
            }
            EndReason::AlliedVictory => "The remaining players win by allied victory!".to_owned(),
            EndReason::Stalemate => "The game ended in a stalemate.".to_owned(),
            EndReason::None => String::new(),
        },
        GamePhase::Active => {
            if let (Some(nation), Some(adj)) = (game.current_nation(), adjacency) {
                let n = game.allowed_claim_amount(&nation.identifier.id, adj);
                format!(
                    "May claim {n} {} this turn.",
                    if n == 1 { "territory" } else { "territories" }
                )
            } else {
                String::new()
            }
        }
        GamePhase::Setup => String::new(),
    };

    let leading = action_summary.trim();
    let description = match (leading.is_empty(), trailing.is_empty()) {
        (true, true) => String::new(),
        (false, true) => leading.to_owned(),
        (true, false) => trailing,
        (false, false) => format!("{leading}\n\n{trailing}"),
    };

    let footer = match game.phase {
        GamePhase::Ended => "Thank you for playing!".to_owned(),
        GamePhase::Active => {
            let count = game.players.len();
            format!(
                "{count} {} · /claim",
                if count == 1 { "player" } else { "players" }
            )
        }
        GamePhase::Setup => {
            if game.map_codename.is_empty() {
                "Select a map with /map".to_owned()
            } else if game.players.len() < game.constants.minimum_players as usize {
                format!("Need {}+ players (/join)", game.constants.minimum_players)
            } else if game.nations.iter().any(|n| {
                !game
                    .claims
                    .iter()
                    .any(|c| c.identifier.id == n.identifier.id)
            }) {
                "Pick a capital with /claim".to_owned()
            } else {
                "Run /start to begin".to_owned()
            }
        }
    };

    let image_filename = if !game.map_codename.is_empty() {
        Some(format!("{}.png", game.map_codename))
    } else {
        None
    };

    let active_player_id = if game.phase == GamePhase::Active {
        game.current_player().map(|p| p.identifier.id.clone())
    } else {
        None
    };

    let _ = GameMode::Conquest;
    TurnEmbedSpec {
        color_rgb,
        author,
        title,
        description,
        footer,
        image_filename,
        active_player_id,
    }
}
