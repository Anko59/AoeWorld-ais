use std::collections::BTreeMap;

use aoe_ai::{
    Candidate, Reference,
    candidate::Decision,
    context::Context,
    geometry::{centroid, dist2, nearest},
    play::combat::CombatManager,
    view::{Building, Tile, Unit},
};
use aoe_sdk::{BuildingKind, DiplomaticStance, EntityId, Event, Order, PlayerId, UnitKind, rules};

use super::opening;

#[derive(Debug)]
pub struct Assault;

impl Candidate for Assault {
    fn name(&self) -> &'static str {
        "cut-the-lifeline"
    }

    fn economy(&self, ctx: &mut Context<'_>) -> Decision {
        opening::keep_recruiting(ctx)?;
        opening::keep_farmland(ctx)?;
        Reference.economy(ctx)
    }

    fn commit_army(&self, ctx: &mut Context<'_>, army: &[Unit]) -> Decision {
        let counter = (ctx.board.counter_until > ctx.tick as i64)
            .then_some(ctx.board.counter_owner)
            .flatten()
            .filter(|&owner| {
                ctx.world.diplomacy().is_none_or(|view| {
                    view.stance(PlayerId(owner)) == DiplomaticStance::Enemy
                })
            });
        let origin = if ctx.board.attacking {
            front(ctx, army)
        } else if counter.is_none() && army.len() >= ctx.config.attack_army_size as usize {
            let muster = CombatManager::default().assembled(ctx, army);
            (muster.len() >= ctx.config.attack_army_size as usize)
                .then(|| front(ctx, &muster))
                .flatten()
        } else {
            None
        };
        if let Some((origin, strength)) = origin
            && (!ctx.board.attacking
                || strength as f64
                    >= ctx.config.retreat_fraction * f64::from(ctx.board.attack_launch_size))
            && let Some(target) = objective(ctx, origin, counter)
        {
            if ctx.board.attack_target != Some(target.id) {
                ctx.board.bump("assault_objectives");
                ctx.board.attack_target = Some(target.id);
            }
            if ctx.board.attacking && target.visible {
                strike(ctx, army, &target)?;
            }
        }
        Reference.commit_army(ctx, army)
    }
}

/// Use the committed force as the reference point. Troops still rallying at home
/// should have no say in which nearby building the field army attacks.
fn front(ctx: &Context<'_>, army: &[Unit]) -> Option<(Tile, usize)> {
    let members = &ctx.board.attack_members;
    let tiles: Vec<_> = army
        .iter()
        .filter(|u| members.is_empty() || members.contains(&u.id))
        .map(Unit::tile)
        .collect();
    let center = centroid(&tiles)?;
    Some((*nearest(&tiles, center, |tile| *tile)?, tiles.len()))
}

/// Villager production comes first. The ordinary assault can clear incidental
/// buildings when there is no reachable producer.
fn priority(kind: BuildingKind) -> i32 {
    match kind {
        BuildingKind::TownCenter => 3,
        BuildingKind::Castle
        | BuildingKind::Barracks
        | BuildingKind::ArcheryRange
        | BuildingKind::Stable
        | BuildingKind::SiegeWorkshop
        | BuildingKind::Dock
        | BuildingKind::Market
        | BuildingKind::Monastery => 2,
        _ => 0,
    }
}

fn objective(ctx: &mut Context<'_>, front: Tile, counter: Option<u16>) -> Option<Building> {
    let current = ctx.board.attack_target;
    let known = ctx.enemy_buildings();
    let previous = current.and_then(|id| known.iter().find(|building| building.id == id));
    if let Some(target) = previous
        && priority(target.kind) > 0
        && target.hp > 0
        && counter.is_none_or(|owner| target.owner == owner)
        && !ctx.board.cooling(&format!("target:{}", target.id), ctx.tick)
    {
        return Some(target.clone());
    }

    // When the target falls, prefer another producer belonging to the same
    // realm. The nearest reachable producer still wins at long distances.
    if ctx.board.cooling("assault-route", ctx.tick) {
        return None;
    }
    let owner = previous.map(|b| b.owner).or_else(|| {
        ctx.events.iter().find_map(|event| match event {
            Event::BuildingDestroyed {
                id,
                owner,
                mine: false,
                ..
            } if Some(id.0) == current => Some(owner.0),
            _ => None,
        })
    });
    let mut choices: Vec<_> = known
        .iter()
        .filter(|b| {
            b.hp > 0
                && priority(b.kind) > 0
                && counter.is_none_or(|owner| b.owner == owner)
                && !ctx.board.cooling(&format!("target:{}", b.id), ctx.tick)
        })
        .map(|b| {
            let distance = dist2(front, b.center());
            let cost = distance
                - i64::from(priority(b.kind)) * 144
                - if Some(b.owner) == owner { 576 } else { 0 };
            ((cost, b.id), b)
        })
        .collect();
    if choices.len() > 3 {
        choices.select_nth_unstable_by_key(3, |(score, _)| *score);
        choices.truncate(3);
    }
    choices.sort_unstable_by_key(|(score, _)| *score);
    let shortlist: Vec<_> = choices.into_iter().map(|(_, b)| b.clone()).collect();
    let found = shortlist
        .into_iter()
        .find(|building| ctx.land_reachable(front, building.center()));
    if found.is_none() {
        ctx.board.cool("assault-route", ctx.tick, 3 * ctx.hz());
    }
    found
}

/// Send nearby idle strike groups together, so a dozen soldiers can start
/// hitting the building on the same decision. While defenders are in contact,
/// keep ordinary troops available for the base AI's combat orders.
fn strike(ctx: &mut Context<'_>, army: &[Unit], target: &Building) -> Decision {
    let mut groups = BTreeMap::<Tile, Vec<EntityId>>::new();
    let at = target.center();
    for unit in army {
        if !unit.idle
            || unit.attack_target.is_some()
            || ctx.busy.contains(&unit.id)
            || dist2(unit.tile(), at) > 18 * 18
            || (!ctx.board.attack_members.is_empty() && !ctx.board.attack_members.contains(&unit.id))
            || ctx.board.cooling(&format!("attack:{}:{}", unit.id, target.id), ctx.tick)
        {
            continue;
        }
        let siege = rules::unit_building_bonus(unit.kind, target.kind) >= 30;
        if !siege
            && ctx.enemies.iter().any(|enemy| {
                enemy.kind != UnitKind::Villager && dist2(enemy.tile(), unit.tile()) <= 10 * 10
            })
        {
            continue;
        }
        let cell = (unit.x.div_euclid(8), unit.y.div_euclid(8));
        groups.entry(cell).or_default().push(EntityId(unit.id));
    }
    for (cell, units) in groups {
        if ctx.orders >= ctx.order_limit {
            break;
        }
        if units.len() < 3 {
            continue;
        }
        // The group order reports one verdict for the entire selection.
        let key = format!("assault:{}:{}:{}", target.id, cell.0, cell.1);
        if ctx.board.cooling(&key, ctx.tick) {
            continue;
        }
        for members in units.chunks(64) {
            ctx.order_or_stop(
                "assault_selection",
                Order::AttackSelection {
                    units: members.to_vec(),
                    target: EntityId(target.id),
                },
            )?;
            ctx.busy.extend(members.iter().map(|id| id.0));
        }
        ctx.board.cool(&key, ctx.tick, 5 * ctx.hz());
    }
    Ok(())
}
