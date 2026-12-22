use poise::serenity_prelude as serenity;
use rand::rngs::OsRng;
use risk_core::{
    compute_supply_status_with_campaign, demolish_building, effective_building_cost,
    effective_nuke_cost, effective_rail_cost, effective_strike_cost, execute_bombing_strike,
    execute_nuclear_strike, execute_spy_op, max_spy_center_level, repair_all_buildings,
    research_tech, upgrade_building, BuildingKind, BuildingState, CampaignState, Feature,
    GamePhase, NukeOutcome, NukeTier, SettlementState, SettlementTier, SpyAction, SpyOutcome,
    StrikeOutcome, TechBranch, BOMBER_MANPOWER_COST, MAX_AMMO, RAIL_MANPOWER_COST,
    SILO_UPKEEP_PER_TURN, SPY_COUNTER_INTEL_FUNDS_COST, SPY_COUNTER_INTEL_MANPOWER_COST,
    SPY_INTEL_FUNDS_COST, SPY_INTEL_MANPOWER_COST, SPY_SABOTAGE_RESEARCH_FUNDS_COST,
    SPY_SABOTAGE_RESEARCH_MANPOWER_COST, SPY_SABOTAGE_TILE_FUNDS_COST,
    SPY_SABOTAGE_TILE_MANPOWER_COST, STRIKE_AMMO_COST, SUPPLY_COLLAPSE_TURNS, TOWN_FUNDS_COST,
};
use risk_service::{build_turn_embed, DEFAULT_BORDER_RGB};

use crate::state::{guild_and_channel, make_error_embed, BotError, Context};
use crate::util::{
    annotate_turn_spec_handles, format_player_bold, send_public_followup,
    send_public_followup_returning, spawn_riskgine_campaign_card_edit, turn_spec_to_embed,
};

#[derive(Debug, poise::ChoiceParameter)]
pub enum BuildChoice {
    #[name = "Town (6 funds)"]
    Town,
    #[name = "Upgrade Settlement (City 10 / Metropolis 16 funds)"]
    UpgradeSettlement,
    #[name = "Factory (12 funds, 10 mp, +5 income, +4 ammo)"]
    Factory,
    #[name = "Fort / Defense Post (10 funds, 15 mp)"]
    Fort,
    #[name = "Airport (16 funds, 10 mp, enclave supply)"]
    Airport,
    #[name = "Anti-Air (12 funds, 10 mp, shields bombing)"]
    AntiAir,
    #[name = "Command Post (8 funds, 8 mp, +1 atk nearby)"]
    CommandPost,
    #[name = "Repair Depot (10 funds, 8 mp, auto-repairs)"]
    RepairDepot,
    #[name = "Research Center (14 funds, 12 mp, tech/nukes)"]
    ResearchCenter,
    #[name = "Ammo Camp (8 funds, 6 mp, +8 ammo/turn)"]
    AmmoCamp,
    #[name = "Spy Center (12 funds, 8 mp, unlocks /spy)"]
    SpyCenter,
    #[name = "Upgrade Building (Research Lv2/Silo Lv3 or Spy Lv2/Lv3)"]
    UpgradeBuilding,
    #[name = "Repair Building (50% cost)"]
    Repair,
    #[name = "Repair All Damaged Buildings"]
    RepairAll,
    #[name = "Demolish / Salvage Building (50% refund)"]
    Demolish,
    #[name = "Rail Link (8 funds, 5 mp, needs to_territory)"]
    Rail,
}

#[derive(poise::ChoiceParameter)]
pub enum TechChoice {
    #[name = "Military (cheaper strike/nukes, +1 atk cap)"]
    Military,
    #[name = "Industry (+income, cheaper econ/rails, fast cities)"]
    Industry,
    #[name = "Defense (cheaper forts/AA, AA 20%, 4-turn collapse)"]
    Defense,
}

#[derive(poise::ChoiceParameter)]
pub enum NukeTierChoice {
    #[name = "Nuclear Bomber (22f/15mp/8a, needs RC Lv2+ or Airport)"]
    Bomber,
    #[name = "Nuclear Missile (34f/20mp/12a, needs Lv3 Silo)"]
    Missile,
    #[name = "Stealth Missile (48f/25mp/16a, bypasses AA, needs Mil Lv3+Silo)"]
    StealthMissile,
}

#[derive(poise::ChoiceParameter)]
pub enum SpyActionChoice {
    #[name = "View Public Info (free, hides sensitive intel)"]
    View,
    #[name = "Intel (5f/3mp, private full report on player)"]
    Intel,
    #[name = "Sabotage Tile (12f/8mp, disable building or raid ammo)"]
    SabotageTile,
    #[name = "Sabotage Research (14f/10mp, Spy Lv2+, drops tech level)"]
    SabotageResearch,
    #[name = "Counter-Intel (8f/6mp, 3 turns defense vs spies)"]
    CounterIntel,
}

#[derive(poise::ChoiceParameter)]
pub enum CampaignViewChoice {
    #[name = "Status (funds, ammo, civilians, buildings, supply)"]
    Status,
    #[name = "Guide (all rules, buildings, strikes, nukes)"]
    Guide,
    #[name = "Tech (3-branch research tree and costs)"]
    Tech,
}

/// Show Campaign status, full rules guide, or the 3-branch tech tree.
#[poise::command(slash_command, guild_only)]
pub async fn campaign(
    ctx: Context<'_>,
    #[description = "What to view (defaults to Status)"] view: Option<CampaignViewChoice>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let chosen_view = view.unwrap_or(CampaignViewChoice::Status);

    if matches!(chosen_view, CampaignViewChoice::Guide) {
        let embed = serenity::CreateEmbed::new()
            .color(risk_service::GENERIC_CMD_RGB)
            .title("Campaign (Beta, unfinished) · Guide")
            .description("Opt in with `/create features:campaign`. Classic Riskrieg stays unchanged.")
            .field(
                "Supply & Combat",
                "• **Supply BFS:** spreads from your capital + undamaged `Airport` + `rails`.\n• **Unsupplied:** `-2` atk sides (floor `d6`), `-1` def side (floor `d4`), collapses in `3` turns (`4` w/ Def Lv3).\n• **Terrain def (cap d10):** plains `+0`, desert `+0`, forest `+1`, urban `+1`, hills `+2`, mountain `+3`.\n• **Concentrated attacks:** repeat enemy tiles in `/claim` (e.g. `B2, B2, B2`). Stops early on capture.",
                false,
            )
            .field(
                "Economy, Civilians & Ammo",
                "• **Funds:** `max(2, tiles/2) + settlements + factories + pop/20 (cap +6) + Ind Lv1 (+2)`.\n• **Civilians:** `10 + tiles/3 + Town(+8)/City(+16)/Metro(+26)`. Raises manpower cap.\n• **Ammo (non-blocking):** start `12`, `+6` base + `Factory(+4)` + `AmmoCamp(+8)` (cap `60`). Free claims = `0` ammo; enemy attack = `1` ammo; `0` ammo = only `-1` atk side.",
                false,
            )
            .field(
                "Buildings (1 slot/tile, 50% repair & demolish)",
                "`Factory` 12f/10mp (+5f, +4a, +1d) · `Fort` 10f/15mp (+1d self+adj)\n`Airport` 16f/10mp (enclave supply) · `Anti-Air` 12f/10mp (80%->35% hit)\n`Command Post` 8f/8mp (+1a self+adj) · `Repair Depot` 10f/8mp (auto-repair 1/turn)\n`Ammo Camp` 8f/6mp (+8a/turn) · `Spy Center` 12f/8mp (Lv2 12f, Lv3 16f)\n`Research Center` 14f/12mp (Lv2 14f, Silo Lv3 18f, -3f upkeep)",
                false,
            )
            .field(
                "Strikes, Nukes & Espionage",
                "`/strike` 14f/10mp/4a · `/nuke Bomber` 22f/15mp/8a · `/nuke Missile` 34f/20mp/12a\n`/nuke Stealth` 48f/25mp/16a (Mil Lv3+Silo, bypasses AA; missiles on labs drop tech)\n`/spy` View (free) · Intel 5f/3mp · SabotageTile 12f/8mp · SabotageResearch 14f/10mp (Lv2+) · CounterIntel 8f/6mp",
                false,
            )
            .footer(serenity::CreateEmbedFooter::new(
                "Use /campaign view:Tech to see the full research tree.",
            ));
        ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
            .await?;
        return Ok(());
    }

    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "campaign",
                    "No game exists in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if !game.is_feature_enabled(Feature::Campaign) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "campaign",
                    "Campaign is not enabled for this game. Enable it with `/create features:campaign`.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if matches!(chosen_view, CampaignViewChoice::Tech) {
        let tech = game
            .nation_by_leader(&uid)
            .map(|n| game.campaign.tech_of(&n.identifier.id))
            .unwrap_or_default();
        let embed = serenity::CreateEmbed::new()
            .color(risk_service::GENERIC_CMD_RGB)
            .title("Campaign (Beta, unfinished) · Tech Tree")
            .description(
                "Unlock with `/research <branch>`. Costs: `Lv1 = 10f`, `Lv2 = 14f`, `Lv3 = 18f`.\nRequires an undamaged `Research Center` of at least the target level.",
            )
            .field(
                format!("Military (Your Lv{})", tech.military),
                "**Lv1:** `-2f` Command Post, Ammo Camp, `/strike`\n**Lv2:** `-4f` Nuclear Bomber & Missile\n**Lv3:** Attack die side cap `d9 -> d10`",
                false,
            )
            .field(
                format!("Industry (Your Lv{})", tech.industry),
                "**Lv1:** `+2` passive funds/turn\n**Lv2:** `-2f` Factory, Repair Depot, Rail\n**Lv3:** Settlements auto-upgrade in `3` turns instead of `4`",
                false,
            )
            .field(
                format!("Defense (Your Lv{})", tech.defense),
                "**Lv1:** `-2f` Fort & Anti-Air\n**Lv2:** AA/Silo cuts Bomber & Nuke Bomber hit chance `35% -> 20%`\n**Lv3:** Unsupplied collapse timer `3 -> 4` turns",
                false,
            )
            .footer(serenity::CreateEmbedFooter::new(
                "Upgrade your Research Center via /build item:Upgrade Building.",
            ));
        ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
            .await?;
        return Ok(());
    }
    if game.phase != GamePhase::Active {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "campaign",
                    "The game must be in the active phase to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(nation) = game.nation_by_leader(&uid) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "campaign",
                    "You are not in the current game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let nid = nation.identifier.id.clone();
    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let supply = compute_supply_status_with_campaign(
        &nid,
        &game.claims,
        &bundle.adjacency,
        Some(&game.campaign),
    );
    let income = game.campaign.calc_income(&nid, &game.claims);
    let manpower = game.campaign.calc_manpower(&nid, &game.claims);
    let population = game.campaign.calc_population(&nid, &game.claims);
    let ammo_income = game.campaign.calc_ammo_income(&nid, &game.claims);
    let tech = game.campaign.tech_of(&nid);
    let econ = game.campaign.economy.get(&nid);
    let funds = econ.map(|e| e.funds).unwrap_or(0);
    let mp_now = econ.map(|e| e.manpower).unwrap_or(manpower);
    let ammo_now = econ.map(|e| e.ammo).unwrap_or(risk_core::STARTING_AMMO);
    let bomb_turns = econ.map(|e| e.bombing_penalty_turns).unwrap_or(0);

    let owned: Vec<&str> = game
        .claims
        .iter()
        .filter(|c| c.identifier.id == nid)
        .map(|c| c.territory.identity.raw_value.as_str())
        .collect();

    let mut settlements = Vec::new();
    let mut buildings = Vec::new();
    let mut silos = 0u32;
    for tid in &owned {
        if let Some(s) = game.campaign.settlements.get(*tid) {
            settlements.push(format!("`{tid}` {}", s.tier.as_str()));
        }
        if let Some(b) = game.campaign.buildings.get(*tid) {
            if !b.damaged && b.kind == BuildingKind::ResearchCenter && b.level >= 3 {
                silos += 1;
            }
            let dmg = if b.damaged { " (damaged)" } else { "" };
            buildings.push(format!(
                "`{tid}` {}{dmg}",
                b.kind.display_with_level(b.level)
            ));
        }
    }
    settlements.sort();
    buildings.sort();

    let mut unsupplied_lines: Vec<String> = supply
        .unsupplied
        .iter()
        .map(|tid| {
            let t = game
                .campaign
                .disconnected_turns
                .get(tid)
                .copied()
                .unwrap_or(0);
            format!("`{tid}` ({t}/{SUPPLY_COLLAPSE_TURNS} turns)")
        })
        .collect();
    unsupplied_lines.sort();

    let rails_count = game
        .campaign
        .rails
        .iter()
        .filter(|(a, b)| owned.contains(&a.as_str()) && owned.contains(&b.as_str()))
        .count();

    let color = game
        .palette
        .color_by_id(nation.color_id)
        .map(|c| c.argb() & 0x00FF_FFFF)
        .unwrap_or(DEFAULT_BORDER_RGB);

    let mut embed = serenity::CreateEmbed::new()
        .color(color)
        .title(format!(
            "{} · Campaign (Beta, unfinished)",
            bundle.rkm.display_name
        ))
        .field("Funds", format!("{funds} (+{income}/turn)"), true)
        .field("Manpower", format!("{mp_now} (pool {manpower})"), true)
        .field(
            "Ammo",
            format!("{ammo_now}/{MAX_AMMO} (+{ammo_income}/turn)"),
            true,
        )
        .field("Civilians", population.to_string(), true)
        .field("Rails", rails_count.to_string(), true)
        .field(
            "Tech",
            format!(
                "Mil Lv{} · Ind Lv{} · Def Lv{}",
                tech.military, tech.industry, tech.defense
            ),
            true,
        )
        .field(
            "Settlements",
            if settlements.is_empty() {
                "None".to_owned()
            } else {
                settlements.join(", ")
            },
            false,
        )
        .field(
            "Buildings",
            if buildings.is_empty() {
                "None".to_owned()
            } else {
                buildings.join(", ")
            },
            false,
        )
        .field(
            "Unsupplied",
            if unsupplied_lines.is_empty() {
                "All connected".to_owned()
            } else {
                unsupplied_lines.join(", ")
            },
            false,
        );
    if bomb_turns > 0 {
        embed = embed.field(
            "Air Raid Penalty",
            format!("-1 claim allowance for {bomb_turns} more turn(s)"),
            false,
        );
    }
    if silos > 0 {
        embed = embed.field(
            "Nuclear Silo Upkeep",
            format!(
                "{silos} active silo(s): -{} funds/turn",
                silos * SILO_UPKEEP_PER_TURN
            ),
            false,
        );
    }
    let strike_f = effective_strike_cost(&game.campaign, &nid);
    embed = embed.footer(serenity::CreateEmbedFooter::new(format!(
        "/build · /research · /strike ({strike_f}f, {BOMBER_MANPOWER_COST}mp, {STRIKE_AMMO_COST}a) · /nuke"
    )));
    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

/// Build, upgrade, repair, demolish buildings, or lay a rail link (Campaign Beta).
#[poise::command(slash_command, guild_only)]
pub async fn build(
    ctx: Context<'_>,
    #[description = "What to build, upgrade, repair, or demolish"] item: BuildChoice,
    #[description = "Target territory ID you own (optional for Repair All)"] territory: Option<
        String,
    >,
    #[description = "Adjacent owned territory ID (only for Rail)"] to_territory: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let tid = territory
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("build", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if !game.is_feature_enabled(Feature::Campaign) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "build",
                    "Campaign is not enabled for this game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if game.phase != GamePhase::Active {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "build",
                    "The game must be in the active phase to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let before_game = game.clone();
    let Some(nid) = game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "build",
                    "You are not in the current game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let needs_tid = !matches!(item, BuildChoice::RepairAll);
    if needs_tid {
        if tid.is_empty() {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "build",
                        "Provide `territory` for this build action.",
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        let owns_tid = game
            .claims
            .iter()
            .any(|c| c.identifier.id == nid && c.territory.identity.raw_value == tid);
        if !owns_tid {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed(
                        "build",
                        &format!("You do not own territory `{tid}`."),
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    }

    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let res: Result<String, String> = (|| match item {
        BuildChoice::Town => {
            if game.campaign.settlements.contains_key(&tid) {
                return Err(format!(
                    "`{tid}` already has a settlement. Use Upgrade Settlement."
                ));
            }
            let econ = game.campaign.economy_mut(&nid);
            if econ.funds < TOWN_FUNDS_COST {
                return Err(format!(
                    "Need {TOWN_FUNDS_COST} funds (you have {}).",
                    econ.funds
                ));
            }
            econ.funds -= TOWN_FUNDS_COST;
            game.campaign.settlements.insert(
                tid.clone(),
                SettlementState {
                    tier: SettlementTier::Town,
                    turns_held: 0,
                },
            );
            Ok(format!(
                "Founded a **Town** at `{tid}` (-{TOWN_FUNDS_COST} funds)."
            ))
        }
        BuildChoice::UpgradeSettlement => {
            let Some(cur) = game.campaign.settlements.get(&tid).cloned() else {
                return Err(format!(
                    "`{tid}` has no settlement yet. Build a Town first."
                ));
            };
            let (Some(next), Some(cost)) = (cur.tier.upgrade(), cur.tier.upgrade_funds_cost())
            else {
                return Err(format!("`{tid}` is already a Metropolis."));
            };
            let econ = game.campaign.economy_mut(&nid);
            if econ.funds < cost {
                return Err(format!("Need {cost} funds (you have {}).", econ.funds));
            }
            econ.funds -= cost;
            game.campaign.settlements.insert(
                tid.clone(),
                SettlementState {
                    tier: next,
                    turns_held: 0,
                },
            );
            Ok(format!(
                "Upgraded `{tid}` to **{}** (-{cost} funds).",
                next.as_str()
            ))
        }
        BuildChoice::Factory
        | BuildChoice::Fort
        | BuildChoice::Airport
        | BuildChoice::AntiAir
        | BuildChoice::CommandPost
        | BuildChoice::RepairDepot
        | BuildChoice::ResearchCenter
        | BuildChoice::AmmoCamp
        | BuildChoice::SpyCenter => {
            let kind = match item {
                BuildChoice::Factory => BuildingKind::Factory,
                BuildChoice::Fort => BuildingKind::Fort,
                BuildChoice::Airport => BuildingKind::Airport,
                BuildChoice::AntiAir => BuildingKind::AntiAir,
                BuildChoice::CommandPost => BuildingKind::CommandPost,
                BuildChoice::RepairDepot => BuildingKind::RepairDepot,
                BuildChoice::ResearchCenter => BuildingKind::ResearchCenter,
                BuildChoice::AmmoCamp => BuildingKind::AmmoCamp,
                BuildChoice::SpyCenter => BuildingKind::SpyCenter,
                _ => unreachable!(),
            };
            if game.campaign.buildings.contains_key(&tid) {
                return Err(format!("`{tid}` already has a building (1 slot per tile)."));
            }
            let f_cost = effective_building_cost(&game.campaign, &nid, kind);
            let m_cost = kind.manpower_cost();
            let econ = game.campaign.economy_mut(&nid);
            if econ.funds < f_cost {
                return Err(format!("Need {f_cost} funds (you have {}).", econ.funds));
            }
            if econ.manpower < m_cost {
                return Err(format!(
                    "Need {m_cost} manpower (you have {}).",
                    econ.manpower
                ));
            }
            econ.funds -= f_cost;
            econ.manpower -= m_cost;
            game.campaign.buildings.insert(
                tid.clone(),
                BuildingState {
                    kind,
                    level: 1,
                    damaged: false,
                },
            );
            Ok(format!(
                "Built **{}** at `{tid}` (-{f_cost} funds, -{m_cost} manpower).",
                kind.as_str()
            ))
        }
        BuildChoice::UpgradeBuilding => {
            let (kind, level, cost) =
                upgrade_building(&mut game.campaign, &nid, &tid, &game.claims)?;
            Ok(format!(
                "Upgraded `{tid}` to **{}** (-{cost} funds).",
                kind.display_with_level(level)
            ))
        }
        BuildChoice::RepairAll => {
            let (count, spent) = repair_all_buildings(&mut game.campaign, &nid, &game.claims)?;
            Ok(format!(
                "Repaired **{count}** damaged building(s) (-{spent} funds)."
            ))
        }
        BuildChoice::Demolish => {
            let (kind, refund) = demolish_building(&mut game.campaign, &nid, &tid, &game.claims)?;
            Ok(format!(
                "Demolished **{}** at `{tid}` (+{refund} funds refunded).",
                kind.as_str()
            ))
        }
        BuildChoice::Repair => {
            let Some(existing) = game.campaign.buildings.get(&tid).cloned() else {
                return Err(format!("`{tid}` has no building to repair."));
            };
            if !existing.damaged {
                return Err(format!(
                    "The {} at `{tid}` is not damaged.",
                    existing.kind.as_str()
                ));
            }
            let cost = existing.kind.repair_cost();
            let econ = game.campaign.economy_mut(&nid);
            if econ.funds < cost {
                return Err(format!(
                    "Need {cost} funds to repair (you have {}).",
                    econ.funds
                ));
            }
            econ.funds -= cost;
            if let Some(b) = game.campaign.buildings.get_mut(&tid) {
                b.damaged = false;
            }
            Ok(format!(
                "Repaired **{}** at `{tid}` (-{cost} funds).",
                existing.kind.as_str()
            ))
        }
        BuildChoice::Rail => {
            let Some(raw_to) = to_territory.as_deref() else {
                return Err("Provide `to_territory` for a rail link.".to_owned());
            };
            let to_id = raw_to.trim().to_ascii_uppercase();
            let owns_to = game
                .claims
                .iter()
                .any(|c| c.identifier.id == nid && c.territory.identity.raw_value == to_id);
            if !owns_to {
                return Err(format!("You do not own territory `{to_id}`."));
            }
            let is_adj = bundle
                .adjacency
                .neighbors(&tid)
                .is_some_and(|n| n.contains(&to_id));
            if !is_adj {
                return Err(format!("`{tid}` and `{to_id}` are not adjacent."));
            }
            let key = CampaignState::normalize_rail(&tid, &to_id);
            if game.campaign.rails.contains(&key) {
                return Err(format!("Rail already connects `{tid}` and `{to_id}`."));
            }
            let r_cost = effective_rail_cost(&game.campaign, &nid);
            let econ = game.campaign.economy_mut(&nid);
            if econ.funds < r_cost {
                return Err(format!("Need {r_cost} funds (you have {}).", econ.funds));
            }
            if econ.manpower < RAIL_MANPOWER_COST {
                return Err(format!(
                    "Need {RAIL_MANPOWER_COST} manpower (you have {}).",
                    econ.manpower
                ));
            }
            econ.funds -= r_cost;
            econ.manpower -= RAIL_MANPOWER_COST;
            game.campaign.rails.insert(key);
            Ok(format!(
                "Built **rail line** `{tid}` - `{to_id}` (-{r_cost} funds, -{RAIL_MANPOWER_COST} manpower)."
            ))
        }
    })();

    let msg = match res {
        Ok(m) => m,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("build", &e))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "build").with_detail(serde_json::json!({"item": format!("{item:?}"), "territory": tid, "to_territory": to_territory})),
            None,
        )
        .await?;
    let actor = format_player_bold(
        &game,
        ctx.cache(),
        &uid,
        game.player(&uid)
            .map(|p| p.name.as_str())
            .unwrap_or("Player"),
    );
    let summary = format!("{actor}: {msg}");
    let mut spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        None,
        &summary,
        Some(&bundle.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());
    let analysis_on = game.is_feature_enabled(Feature::Analysis);
    let base_embed = turn_spec_to_embed(&spec);
    let png = ctx.data().service.render_game(game.clone()).await?;
    let filename = spec
        .image_filename
        .clone()
        .unwrap_or_else(|| "map.png".to_owned());
    let sent_msg = send_public_followup_returning(
        ctx,
        Some("Build successfully processed."),
        None,
        base_embed.clone(),
        Some(serenity::CreateAttachment::bytes((*png).clone(), filename)),
    )
    .await?;
    if analysis_on {
        if let Some(msg) = sent_msg {
            spawn_riskgine_campaign_card_edit(
                std::sync::Arc::clone(&ctx.serenity_context().http),
                std::sync::Arc::clone(&ctx.data().analysis_queue),
                msg,
                base_embed,
                before_game,
                game,
                std::sync::Arc::clone(&bundle.topology),
                bundle.adjacency.clone(),
                nid,
                actor,
            );
        }
    }
    Ok(())
}

/// Launch a bombing strike against an enemy territory (Campaign feature).
#[poise::command(slash_command, guild_only)]
pub async fn strike(
    ctx: Context<'_>,
    #[description = "Enemy territory ID to bomb"] target: String,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let tid = target.trim().to_ascii_uppercase();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "strike",
                    "No game exists in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if !game.is_feature_enabled(Feature::Campaign) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "strike",
                    "Campaign is not enabled for this game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if game.phase != GamePhase::Active {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "strike",
                    "The game must be in the active phase to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let before_game = game.clone();
    let Some(attacker_nid) = game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "strike",
                    "You are not in the current game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let Some(defender_nid) = game
        .claim_by_territory(&tid)
        .map(|c| c.identifier.id.clone())
    else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "strike",
                    &format!("Territory `{tid}` is not owned by any player."),
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let mut rng = OsRng;
    let f_cost = effective_strike_cost(&game.campaign, &attacker_nid);
    let outcome = match execute_bombing_strike(
        &attacker_nid,
        &defender_nid,
        &tid,
        &game.claims,
        &mut game.campaign,
        &bundle.adjacency,
        &mut rng,
    ) {
        Ok(o) => o,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("strike", &e))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "strike")
                .with_detail(serde_json::json!({"territory": tid, "outcome": outcome})),
            None,
        )
        .await?;
    let actor = format_player_bold(
        &game,
        ctx.cache(),
        &uid,
        game.player(&uid)
            .map(|p| p.name.as_str())
            .unwrap_or("Player"),
    );
    let desc = match outcome {
        StrikeOutcome::Intercepted => format!(
            "Bomber run on `{tid}` was intercepted! (-{f_cost} funds, -{BOMBER_MANPOWER_COST} mp, -{STRIKE_AMMO_COST} ammo)"
        ),
        StrikeOutcome::Hit { target, effect, .. } => format!(
            "Direct hit on `{target}`: {effect}. (-{f_cost} funds, -{BOMBER_MANPOWER_COST} mp, -{STRIKE_AMMO_COST} ammo)"
        ),
    };
    let summary = format!("{actor}: {desc}");
    let mut spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        None,
        &summary,
        Some(&bundle.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());
    let analysis_on = game.is_feature_enabled(Feature::Analysis);
    let base_embed = turn_spec_to_embed(&spec);
    let png = ctx.data().service.render_game(game.clone()).await?;
    let filename = spec
        .image_filename
        .clone()
        .unwrap_or_else(|| "map.png".to_owned());
    let sent_msg = send_public_followup_returning(
        ctx,
        Some("Strike successfully processed."),
        None,
        base_embed.clone(),
        Some(serenity::CreateAttachment::bytes((*png).clone(), filename)),
    )
    .await?;
    if analysis_on {
        if let Some(msg) = sent_msg {
            spawn_riskgine_campaign_card_edit(
                std::sync::Arc::clone(&ctx.serenity_context().http),
                std::sync::Arc::clone(&ctx.data().analysis_queue),
                msg,
                base_embed,
                before_game,
                game,
                std::sync::Arc::clone(&bundle.topology),
                bundle.adjacency.clone(),
                attacker_nid,
                actor,
            );
        }
    }
    Ok(())
}

/// Research the next level of a technology branch (Campaign Beta).
#[poise::command(slash_command, guild_only)]
pub async fn research(
    ctx: Context<'_>,
    #[description = "Technology branch to advance (Lv1-Lv3)"] branch: TechChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "research",
                    "No game exists in this channel.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if !game.is_feature_enabled(Feature::Campaign) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "research",
                    "Campaign is not enabled for this game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if game.phase != GamePhase::Active {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "research",
                    "The game must be in the active phase to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let before_game = game.clone();
    let Some(nid) = game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "research",
                    "You are not in the current game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let tb = match branch {
        TechChoice::Military => TechBranch::Military,
        TechChoice::Industry => TechBranch::Industry,
        TechChoice::Defense => TechBranch::Defense,
    };
    let (br, lv, cost) = match research_tech(&mut game.campaign, &nid, tb, &game.claims) {
        Ok(res) => res,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("research", &e))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "research")
                .with_detail(serde_json::json!({"branch": tb})),
            None,
        )
        .await?;
    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let actor = format_player_bold(
        &game,
        ctx.cache(),
        &uid,
        game.player(&uid)
            .map(|p| p.name.as_str())
            .unwrap_or("Player"),
    );
    let summary = format!(
        "{actor} researched **{} Lv{lv}** (-{cost} funds).",
        br.as_str()
    );
    let mut spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        None,
        &summary,
        Some(&bundle.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());
    let analysis_on = game.is_feature_enabled(Feature::Analysis);
    let base_embed = turn_spec_to_embed(&spec);
    let png = ctx.data().service.render_game(game.clone()).await?;
    let filename = spec
        .image_filename
        .clone()
        .unwrap_or_else(|| "map.png".to_owned());
    let sent_msg = send_public_followup_returning(
        ctx,
        Some("Research successfully processed."),
        None,
        base_embed.clone(),
        Some(serenity::CreateAttachment::bytes((*png).clone(), filename)),
    )
    .await?;
    if analysis_on {
        if let Some(msg) = sent_msg {
            spawn_riskgine_campaign_card_edit(
                std::sync::Arc::clone(&ctx.serenity_context().http),
                std::sync::Arc::clone(&ctx.data().analysis_queue),
                msg,
                base_embed,
                before_game,
                game,
                std::sync::Arc::clone(&bundle.topology),
                bundle.adjacency.clone(),
                nid,
                actor,
            );
        }
    }
    Ok(())
}

/// Launch a Tier 1 Nuclear Bomber or Tier 2 Nuclear Missile (Campaign Beta).
#[poise::command(slash_command, guild_only)]
pub async fn nuke(
    ctx: Context<'_>,
    #[description = "Enemy target territory ID"] target: String,
    #[description = "Delivery tier (Bomber or Missile)"] tier: NukeTierChoice,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let tid = target.trim().to_ascii_uppercase();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("nuke", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if !game.is_feature_enabled(Feature::Campaign) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "nuke",
                    "Campaign is not enabled for this game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if game.phase != GamePhase::Active {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "nuke",
                    "The game must be in the active phase to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let before_game = game.clone();
    let Some(attacker_nid) = game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("nuke", "You are not in the current game."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let Some(defender_nid) = game
        .claim_by_territory(&tid)
        .map(|c| c.identifier.id.clone())
    else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "nuke",
                    &format!("Territory `{tid}` is not owned by any player."),
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let nuke_tier = match tier {
        NukeTierChoice::Bomber => NukeTier::Bomber,
        NukeTierChoice::Missile => NukeTier::Missile,
        NukeTierChoice::StealthMissile => NukeTier::StealthMissile,
    };
    let f_cost = effective_nuke_cost(&game.campaign, &attacker_nid, nuke_tier);
    let m_cost = nuke_tier.manpower_cost();
    let a_cost = nuke_tier.ammo_cost();

    let bundle = ctx.data().service.load_map(&game.map_codename).await?;
    let mut rng = OsRng;
    let outcome = match execute_nuclear_strike(
        &attacker_nid,
        &defender_nid,
        &tid,
        nuke_tier,
        &game.claims,
        &mut game.campaign,
        &bundle.adjacency,
        &mut rng,
    ) {
        Ok(o) => o,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("nuke", &e))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "nuke")
                .with_detail(
                    serde_json::json!({"territory": tid, "tier": format!("{nuke_tier:?}"), "outcome": outcome}),
                ),
            None,
        )
        .await?;
    let actor = format_player_bold(
        &game,
        ctx.cache(),
        &uid,
        game.player(&uid)
            .map(|p| p.name.as_str())
            .unwrap_or("Player"),
    );
    let desc = match outcome {
        NukeOutcome::Intercepted => format!(
            "{} targeting `{tid}` was intercepted! (-{f_cost}f, -{m_cost}mp, -{a_cost}a)",
            nuke_tier.as_str()
        ),
        NukeOutcome::Detonated {
            target,
            affected,
            effects,
            claim_penalty,
        } => {
            let detail = if effects.is_empty() {
                format!("blast hit {} tile(s)", affected.len())
            } else {
                effects.join("; ")
            };
            format!(
                "**{}** detonated on `{target}`: {detail} (-{claim_penalty} claim penalty; -{f_cost}f, -{m_cost}mp, -{a_cost}a).",
                nuke_tier.as_str()
            )
        }
    };
    let summary = format!("{actor}: {desc}");
    let mut spec = build_turn_embed(
        &game,
        &bundle.rkm.display_name,
        None,
        &summary,
        Some(&bundle.adjacency),
    );
    annotate_turn_spec_handles(&mut spec, &game, ctx.cache());
    let analysis_on = game.is_feature_enabled(Feature::Analysis);
    let base_embed = turn_spec_to_embed(&spec);
    let png = ctx.data().service.render_game(game.clone()).await?;
    let filename = spec
        .image_filename
        .clone()
        .unwrap_or_else(|| "map.png".to_owned());
    let sent_msg = send_public_followup_returning(
        ctx,
        Some("Nuclear strike successfully processed."),
        None,
        base_embed.clone(),
        Some(serenity::CreateAttachment::bytes((*png).clone(), filename)),
    )
    .await?;
    if analysis_on {
        if let Some(msg) = sent_msg {
            spawn_riskgine_campaign_card_edit(
                std::sync::Arc::clone(&ctx.serenity_context().http),
                std::sync::Arc::clone(&ctx.data().analysis_queue),
                msg,
                base_embed,
                before_game,
                game,
                std::sync::Arc::clone(&bundle.topology),
                bundle.adjacency.clone(),
                attacker_nid,
                actor,
            );
        }
    }
    Ok(())
}

/// View public info on a rival or deploy covert spies from your Spy Center (Campaign Beta).
#[poise::command(slash_command, guild_only)]
pub async fn spy(
    ctx: Context<'_>,
    #[description = "Espionage action"] action: SpyActionChoice,
    #[description = "Target player (for View, Intel, SabotageResearch)"] player: Option<
        serenity::User,
    >,
    #[description = "Enemy territory ID (for SabotageTile)"] territory: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();

    let lock = ctx.data().service.game_lock(&gid, &cid);
    let _guard = lock.lock().await;
    let Some(mut game) = ctx.data().service.load_game(&gid, &cid)? else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("spy", "No game exists in this channel."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if !game.is_feature_enabled(Feature::Campaign) {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "spy",
                    "Campaign is not enabled for this game.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if game.phase != GamePhase::Active {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed(
                    "spy",
                    "The game must be in the active phase to use this command.",
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(attacker_nid) = game.nation_by_leader(&uid).map(|n| n.identifier.id.clone()) else {
        ctx.send(
            poise::CreateReply::default()
                .embed(make_error_embed("spy", "You are not in the current game."))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let bundle = ctx.data().service.load_map(&game.map_codename).await?;

    // Resolve target nation (player arg, or owner of territory arg, or self for CounterIntel).
    let tid_opt = territory
        .as_deref()
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty());
    let (target_nid, target_label) = match action {
        SpyActionChoice::CounterIntel => (attacker_nid.clone(), "Your nation".to_owned()),
        SpyActionChoice::SabotageTile => {
            let Some(ref tid) = tid_opt else {
                ctx.send(
                    poise::CreateReply::default()
                        .embed(make_error_embed(
                            "spy",
                            "Provide `territory` for Sabotage Tile.",
                        ))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            let Some(def_nid) = game
                .claim_by_territory(tid)
                .map(|c| c.identifier.id.clone())
            else {
                ctx.send(
                    poise::CreateReply::default()
                        .embed(make_error_embed(
                            "spy",
                            &format!("Territory `{tid}` is not owned by any player."),
                        ))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            let label = game
                .nation(&def_nid)
                .and_then(|n| game.player(&n.leader_identifier.id))
                .map(|p| format_player_bold(&game, ctx.cache(), &p.identifier.id, &p.name))
                .unwrap_or_else(|| "Enemy".to_owned());
            (def_nid, label)
        }
        SpyActionChoice::View | SpyActionChoice::Intel | SpyActionChoice::SabotageResearch => {
            let Some(ref target_user) = player else {
                ctx.send(
                    poise::CreateReply::default()
                        .embed(make_error_embed(
                            "spy",
                            "Provide `player` for this spy action.",
                        ))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            let t_uid = target_user.id.get().to_string();
            let Some(def_nid) = game
                .nation_by_leader(&t_uid)
                .map(|n| n.identifier.id.clone())
            else {
                ctx.send(
                    poise::CreateReply::default()
                        .embed(make_error_embed(
                            "spy",
                            "That player is not in the current game.",
                        ))
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            let label = game
                .player(&t_uid)
                .map(|p| format_player_bold(&game, ctx.cache(), &t_uid, &p.name))
                .unwrap_or_else(|| target_user.name.clone());
            (def_nid, label)
        }
    };

    // Free public dossier: sensitive info stays hidden until a spy succeeds.
    if matches!(action, SpyActionChoice::View) {
        let owned: Vec<&str> = game
            .claims
            .iter()
            .filter(|c| c.identifier.id == target_nid)
            .map(|c| c.territory.identity.raw_value.as_str())
            .collect();
        let settlement_cnt = owned
            .iter()
            .filter(|t| game.campaign.settlements.contains_key(**t))
            .count();
        let building_cnt = owned
            .iter()
            .filter(|t| game.campaign.buildings.contains_key(**t))
            .count();
        let embed = serenity::CreateEmbed::new()
            .color(risk_service::GENERIC_CMD_RGB)
            .title("Public Intelligence Dossier")
            .description(format!(
                "Target: {target_label}\n*Sensitive details are hidden. Deploy a spy with `/spy action:Intel` from a Spy Center.*"
            ))
            .field("Territories", owned.len().to_string(), true)
            .field("Settlements", settlement_cnt.to_string(), true)
            .field("Buildings", building_cnt.to_string(), true)
            .field(
                "Funds / Manpower / Ammo",
                "[REDACTED]",
                true,
            )
            .field("Research / Tech", "[REDACTED]", true)
            .field("Building Locations", "[REDACTED]", true);
        ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
            .await?;
        return Ok(());
    }

    let spy_action = match action {
        SpyActionChoice::Intel => SpyAction::Intel,
        SpyActionChoice::SabotageTile => SpyAction::SabotageTile,
        SpyActionChoice::SabotageResearch => SpyAction::SabotageResearch,
        SpyActionChoice::CounterIntel => SpyAction::CounterIntel,
        SpyActionChoice::View => unreachable!(),
    };

    let mut rng = OsRng;
    let outcome = match execute_spy_op(
        &attacker_nid,
        &target_nid,
        spy_action,
        tid_opt.as_deref(),
        &game.claims,
        &mut game.campaign,
        &mut rng,
    ) {
        Ok(o) => o,
        Err(e) => {
            ctx.send(
                poise::CreateReply::default()
                    .embed(make_error_embed("spy", &e))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.data()
        .service
        .commit_game(
            &gid,
            &game,
            risk_storage::expert::Action::new(ctx.author().id.get().to_string(), "spy").with_detail(serde_json::json!({"target_nation": target_nid, "target_territory": tid_opt, "action": format!("{spy_action:?}"), "outcome": outcome})),
            None,
        )
        .await?;
    let ops_used = game
        .campaign
        .economy
        .get(&attacker_nid)
        .map(|e| e.spy_ops_used)
        .unwrap_or(0);
    let spy_lv = max_spy_center_level(&game.campaign, &attacker_nid, &game.claims);

    match outcome {
        SpyOutcome::IntelSuccess => {
            let econ = game.campaign.economy.get(&target_nid);
            let funds = econ.map(|e| e.funds).unwrap_or(0);
            let mp = econ
                .map(|e| e.manpower)
                .unwrap_or_else(|| game.campaign.calc_manpower(&target_nid, &game.claims));
            let ammo = econ.map(|e| e.ammo).unwrap_or(risk_core::STARTING_AMMO);
            let pop = game.campaign.calc_population(&target_nid, &game.claims);
            let tech = game.campaign.tech_of(&target_nid);
            let supply = compute_supply_status_with_campaign(
                &target_nid,
                &game.claims,
                &bundle.adjacency,
                Some(&game.campaign),
            );
            let owned: Vec<&str> = game
                .claims
                .iter()
                .filter(|c| c.identifier.id == target_nid)
                .map(|c| c.territory.identity.raw_value.as_str())
                .collect();
            let mut b_lines = Vec::new();
            for t in &owned {
                if let Some(b) = game.campaign.buildings.get(*t) {
                    let dmg = if b.damaged { " (dmg)" } else { "" };
                    b_lines.push(format!("`{t}` {}{dmg}", b.kind.display_with_level(b.level)));
                }
            }
            b_lines.sort();
            let mut unsup: Vec<String> =
                supply.unsupplied.iter().map(|t| format!("`{t}`")).collect();
            unsup.sort();
            let embed = serenity::CreateEmbed::new()
                .color(risk_service::SUCCESS_EMBED_RGB)
                .title("Covert Intel Report (Private)")
                .description(format!(
                    "Spy infiltrated {target_label} undetected. (-{SPY_INTEL_FUNDS_COST}f, -{SPY_INTEL_MANPOWER_COST}mp)"
                ))
                .field("Funds", funds.to_string(), true)
                .field("Manpower", mp.to_string(), true)
                .field("Ammo", format!("{ammo}/{MAX_AMMO}"), true)
                .field("Civilians", pop.to_string(), true)
                .field(
                    "Tech",
                    format!(
                        "Mil Lv{} · Ind Lv{} · Def Lv{}",
                        tech.military, tech.industry, tech.defense
                    ),
                    true,
                )
                .field(
                    "Buildings",
                    if b_lines.is_empty() {
                        "None".to_owned()
                    } else {
                        b_lines.join(", ")
                    },
                    false,
                )
                .field(
                    "Unsupplied",
                    if unsup.is_empty() {
                        "All connected".to_owned()
                    } else {
                        unsup.join(", ")
                    },
                    false,
                )
                .footer(serenity::CreateEmbedFooter::new(format!(
                    "Only visible to you · Spy ops this turn: {ops_used}/{spy_lv}"
                )));
            ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
                .await?;
        }
        SpyOutcome::SabotageTileSuccess { target, note } => {
            let embed = serenity::CreateEmbed::new()
                .color(risk_service::SUCCESS_EMBED_RGB)
                .title("Covert Sabotage Succeeded (Private)")
                .description(format!(
                    "Agent struck `{target}` ({target_label}): **{note}**.\n(-{SPY_SABOTAGE_TILE_FUNDS_COST}f, -{SPY_SABOTAGE_TILE_MANPOWER_COST}mp)"
                ))
                .footer(serenity::CreateEmbedFooter::new(format!(
                    "Only visible to you · Spy ops this turn: {ops_used}/{spy_lv}"
                )));
            ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
                .await?;
        }
        SpyOutcome::SabotageResearchSuccess { branch, new_level } => {
            let embed = serenity::CreateEmbed::new()
                .color(risk_service::SUCCESS_EMBED_RGB)
                .title("Research Sabotaged (Private)")
                .description(format!(
                    "Stealth agent crippled {target_label}'s labs: **{} -> Lv{new_level}**.\n(-{SPY_SABOTAGE_RESEARCH_FUNDS_COST}f, -{SPY_SABOTAGE_RESEARCH_MANPOWER_COST}mp)",
                    branch.as_str()
                ))
                .footer(serenity::CreateEmbedFooter::new(format!(
                    "Only visible to you · Spy ops this turn: {ops_used}/{spy_lv}"
                )));
            ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
                .await?;
        }
        SpyOutcome::CounterIntelActive { turns } => {
            let embed = serenity::CreateEmbed::new()
                .color(risk_service::SUCCESS_EMBED_RGB)
                .title("Counter-Intelligence Active (Private)")
                .description(format!(
                    "Security sweep active for **{turns}** turn(s). Enemy spy success `-20%` and higher expose risk.\n(-{SPY_COUNTER_INTEL_FUNDS_COST}f, -{SPY_COUNTER_INTEL_MANPOWER_COST}mp)"
                ))
                .footer(serenity::CreateEmbedFooter::new(format!(
                    "Only visible to you · Spy ops this turn: {ops_used}/{spy_lv}"
                )));
            ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
                .await?;
        }
        SpyOutcome::Caught { exposed } => {
            let actor = format_player_bold(
                &game,
                ctx.cache(),
                &uid,
                game.player(&uid)
                    .map(|p| p.name.as_str())
                    .unwrap_or("Someone"),
            );
            let alert = if exposed {
                format!("Counter-intelligence alert: {target_label} caught a spy sent by {actor}!")
            } else {
                format!("Counter-intelligence alert: {target_label} intercepted an unidentified foreign spy!")
            };
            let embed = serenity::CreateEmbed::new()
                .color(risk_service::ERROR_EMBED_RGB)
                .title("Espionage Intercepted")
                .description(alert);
            send_public_followup(ctx, Some("Your spy was caught!"), None, embed, None).await?;
        }
    }
    Ok(())
}
