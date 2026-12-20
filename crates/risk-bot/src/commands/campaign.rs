use poise::serenity_prelude as serenity;
use rand::rngs::OsRng;
use risk_core::{
    compute_supply_status_with_campaign, execute_bombing_strike, BuildingKind, BuildingState,
    CampaignState, Feature, GamePhase, SettlementState, SettlementTier, StrikeOutcome,
    BOMBER_FUNDS_COST, BOMBER_MANPOWER_COST, RAIL_FUNDS_COST, RAIL_MANPOWER_COST,
    SUPPLY_COLLAPSE_TURNS, TOWN_FUNDS_COST,
};
use risk_service::DEFAULT_BORDER_RGB;

use crate::state::{guild_and_channel, make_error_embed, make_success_embed, BotError, Context};

#[derive(poise::ChoiceParameter)]
pub enum BuildChoice {
    #[name = "Town (6 funds)"]
    Town,
    #[name = "Upgrade Settlement (City 10 / Metropolis 16 funds)"]
    UpgradeSettlement,
    #[name = "Factory (12 funds, 10 mp, +5 income)"]
    Factory,
    #[name = "Fort / Defense Post (10 funds, 15 mp)"]
    Fort,
    #[name = "Airport (16 funds, 10 mp, enclave supply)"]
    Airport,
    #[name = "Anti-Air (12 funds, 10 mp, shields bombing)"]
    AntiAir,
    #[name = "Repair Building (50% cost)"]
    Repair,
    #[name = "Rail Link (8 funds, 5 mp, needs to_territory)"]
    Rail,
}

/// Show Campaign economy, settlements, buildings, rails, and unsupplied tile warnings.
#[poise::command(slash_command, guild_only)]
pub async fn campaign(ctx: Context<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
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
    let econ = game.campaign.economy.get(&nid);
    let funds = econ.map(|e| e.funds).unwrap_or(0);
    let mp_now = econ.map(|e| e.manpower).unwrap_or(manpower);
    let bomb_turns = econ.map(|e| e.bombing_penalty_turns).unwrap_or(0);

    let owned: Vec<&str> = game
        .claims
        .iter()
        .filter(|c| c.identifier.id == nid)
        .map(|c| c.territory.identity.raw_value.as_str())
        .collect();

    let mut settlements = Vec::new();
    let mut buildings = Vec::new();
    for tid in &owned {
        if let Some(s) = game.campaign.settlements.get(*tid) {
            settlements.push(format!("`{tid}` {}", s.tier.as_str()));
        }
        if let Some(b) = game.campaign.buildings.get(*tid) {
            let dmg = if b.damaged { " (damaged)" } else { "" };
            buildings.push(format!("`{tid}` {}{dmg}", b.kind.as_str()));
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
        .title(format!("{} · Campaign Status", bundle.rkm.display_name))
        .field("Funds", format!("{funds} (+{income}/turn)"), true)
        .field("Manpower", format!("{mp_now} (pool {manpower})"), true)
        .field("Rails", rails_count.to_string(), true)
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
    embed = embed.footer(serenity::CreateEmbedFooter::new(format!(
        "Use /build or /strike ({BOMBER_FUNDS_COST} funds, {BOMBER_MANPOWER_COST} mp)"
    )));
    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

/// Build, upgrade, repair settlements/buildings, or lay a rail link (Campaign feature).
#[poise::command(slash_command, guild_only)]
pub async fn build(
    ctx: Context<'_>,
    #[description = "Target territory ID you own"] territory: String,
    #[description = "What to build or upgrade"] item: BuildChoice,
    #[description = "Adjacent owned territory ID (only for Rail)"] to_territory: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let (gid, cid) = guild_and_channel(ctx)?;
    let uid = ctx.author().id.get().to_string();
    let tid = territory.trim().to_ascii_uppercase();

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
        BuildChoice::Factory | BuildChoice::Fort | BuildChoice::Airport | BuildChoice::AntiAir => {
            let kind = match item {
                BuildChoice::Factory => BuildingKind::Factory,
                BuildChoice::Fort => BuildingKind::Fort,
                BuildChoice::Airport => BuildingKind::Airport,
                BuildChoice::AntiAir => BuildingKind::AntiAir,
                _ => unreachable!(),
            };
            if game.campaign.buildings.contains_key(&tid) {
                return Err(format!("`{tid}` already has a building (1 slot per tile)."));
            }
            let f_cost = kind.funds_cost();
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
            let Some(raw_to) = to_territory else {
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
            let econ = game.campaign.economy_mut(&nid);
            if econ.funds < RAIL_FUNDS_COST {
                return Err(format!(
                    "Need {RAIL_FUNDS_COST} funds (you have {}).",
                    econ.funds
                ));
            }
            if econ.manpower < RAIL_MANPOWER_COST {
                return Err(format!(
                    "Need {RAIL_MANPOWER_COST} manpower (you have {}).",
                    econ.manpower
                ));
            }
            econ.funds -= RAIL_FUNDS_COST;
            econ.manpower -= RAIL_MANPOWER_COST;
            game.campaign.rails.insert(key);
            Ok(format!(
                    "Built **rail line** `{tid}` - `{to_id}` (-{RAIL_FUNDS_COST} funds, -{RAIL_MANPOWER_COST} manpower)."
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

    ctx.data().service.save_game(&gid, &game)?;
    let embed_color = game
        .nation_by_leader(&uid)
        .and_then(|n| game.palette.color_by_id(n.color_id))
        .map(|c| c.argb() & 0x00FF_FFFF)
        .unwrap_or(DEFAULT_BORDER_RGB);
    let actor = crate::util::format_player_bold(
        &game,
        ctx.cache(),
        &uid,
        game.player(&uid)
            .map(|p| p.name.as_str())
            .unwrap_or("Player"),
    );
    let map_name = bundle.rkm.display_name.clone();
    let png = ctx.data().service.render_game(game).await?;
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("build", &msg))
            .ephemeral(true),
    )
    .await?;
    let embed = serenity::CreateEmbed::new()
        .color(embed_color)
        .title(format!("{map_name} · Campaign Construction"))
        .description(format!("{actor}: {msg}"))
        .image("attachment://map.png")
        .footer(serenity::CreateEmbedFooter::new(&ctx.data().version));
    ctx.channel_id()
        .send_message(
            ctx.http(),
            serenity::CreateMessage::new()
                .embed(embed)
                .add_file(serenity::CreateAttachment::bytes((*png).clone(), "map.png")),
        )
        .await?;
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

    ctx.data().service.save_game(&gid, &game)?;
    let embed_color = game
        .nation_by_leader(&uid)
        .and_then(|n| game.palette.color_by_id(n.color_id))
        .map(|c| c.argb() & 0x00FF_FFFF)
        .unwrap_or(DEFAULT_BORDER_RGB);
    let actor = crate::util::format_player_bold(
        &game,
        ctx.cache(),
        &uid,
        game.player(&uid)
            .map(|p| p.name.as_str())
            .unwrap_or("Player"),
    );
    let map_name = bundle.rkm.display_name.clone();
    let desc = match outcome {
        StrikeOutcome::Intercepted => format!(
            "Bomber run on `{tid}` was intercepted! (-{BOMBER_FUNDS_COST} funds, -{BOMBER_MANPOWER_COST} mp)"
        ),
        StrikeOutcome::Hit { target, effect, .. } => format!(
            "Direct hit on `{target}`: {effect}. (-{BOMBER_FUNDS_COST} funds, -{BOMBER_MANPOWER_COST} mp)"
        ),
    };
    let png = ctx.data().service.render_game(game).await?;
    ctx.send(
        poise::CreateReply::default()
            .embed(make_success_embed("strike", &desc))
            .ephemeral(true),
    )
    .await?;
    let embed = serenity::CreateEmbed::new()
        .color(embed_color)
        .title(format!("{map_name} · Air Strike"))
        .description(format!("{actor}: {desc}"))
        .image("attachment://map.png")
        .footer(serenity::CreateEmbedFooter::new(&ctx.data().version));
    ctx.channel_id()
        .send_message(
            ctx.http(),
            serenity::CreateMessage::new()
                .embed(embed)
                .add_file(serenity::CreateAttachment::bytes((*png).clone(), "map.png")),
        )
        .await?;
    Ok(())
}
