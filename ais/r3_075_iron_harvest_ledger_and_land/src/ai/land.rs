//! The land office (Land Grabber's idea, r3_058, on Iron Harvest's books). A gold tile never runs
//! out but feeds only five miners, and a forest is gone after half an hour: a realm earns what the
//! ground it holds can give, whatever its number of Villagers. So free veins and woods are claimed
//! with Town Centers from every town we have, and each far town keeps its own few soldiers.
use super::{Ai, Ask, Known, Turn, around, dangerous, gap, near};
use super::realm::approach;
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord, Unit, UnitTask,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// Whether this Villager works this field, or brings its harvest home.
pub fn tends(v: &Unit, field: TileCoord) -> bool {
    (v.state.task == UnitTask::Farming && near(v.tile(), field, 2))
        || (v.state.gathering == Some(R::Food)
            && v.state.hunt_target.is_none()
            && v.state.task != UnitTask::Gathering
            && near(v.tile(), field, 7))
}

/// What shoots, or sends soldiers at whoever settles beside it.
pub fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep | B::WatchTower)
}

/// The Town Centers that stand, or home.
pub fn towns_of(buildings: &[Building], home: TileCoord) -> Vec<TileCoord> {
    let mut towns: Vec<TileCoord> = buildings
        .iter()
        .filter(|b| b.kind() == B::TownCenter && b.complete())
        .map(Building::center)
        .collect();
    if towns.is_empty() {
        towns.push(home);
    }
    towns
}

impl Ai {
    /// Whether an enemy would notice somebody who works here. A lone House or camp of his
    /// harms nobody; the old rule gave up every vein within 22 tiles of one.
    pub fn hostile(&self, at: TileCoord, reach: i32) -> bool {
        self.known.values().any(|k: &Known| {
            let far = match k.kind {
                kind if fort(kind) => reach,
                B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => reach * 2 / 3,
                B::Farm | B::Road | B::Bridge | B::FishTrap => return false,
                _ => 8,
            };
            near(k.center(), at, far)
        }) || self.graves.iter().filter(|(g, _)| near(*g, at, 18)).count() >= 4
    }

    /// The best free ground for a town: veins first, forest when the sawyers go hungry, not far
    /// from a town that can send help, and out of the enemy's sight.
    pub fn claim(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        buildings: &[Building],
        apart: i32,
        reach: i32,
        thirst: bool,
    ) -> Option<TileCoord> {
        const CELL: i32 = 9;
        let world = turn.world;
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let mines: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::MiningCamp | B::TownCenter))
            .map(Building::center)
            .collect();
        let mut seen = BTreeSet::new();
        // For each cell: wood left, free gold tiles, a tile to stand for it, whether that is gold.
        let mut cells: BTreeMap<(i32, i32), (u32, u32, TileCoord, bool)> = BTreeMap::new();
        for town in towns.iter().rev().take(8) {
            for kind in [R::Gold, R::Wood] {
                for n in world.resources_in(Some(kind), around(*town, reach)) {
                    if !seen.insert(n.id) {
                        continue;
                    }
                    let cell = (n.tile.x.div_euclid(CELL), n.tile.y.div_euclid(CELL));
                    let entry = cells.entry(cell).or_insert((0, 0, n.tile, false));
                    if kind == R::Wood {
                        entry.0 += u32::from(n.remaining);
                    } else if !mines.iter().any(|m| near(*m, n.tile, 9)) {
                        entry.1 += 1;
                        if !entry.3 {
                            (entry.2, entry.3) = (n.tile, true);
                        }
                    }
                }
            }
        }
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        for ((cx, cy), (wood, gold, at, _)) in &cells {
            let (mut logs, mut veins) = (*wood, *gold * 2);
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)] {
                if let Some((w, g, _, _)) = cells.get(&(cx + dx, cy + dy)) {
                    logs += w / 2;
                    veins += g;
                }
            }
            let away = towns.iter().map(|t| distance_squared(*t, *at)).min().unwrap_or(0);
            if away < i64::from(apart * apart)
                || away > i64::from(reach * reach)
                || (veins < 2 && logs < 1500)
                || self.barren.iter().any(|(b, _)| near(*b, *at, 16))
                || self.hostile(*at, 36)
            {
                continue;
            }
            let danger = self
                .known
                .values()
                .filter(|k| fort(k.kind))
                .map(|k| gap(k.center(), *at) as i64)
                .min()
                .unwrap_or(100)
                .min(100);
            let worth = i64::from(veins.min(8)) * 11
                + i64::from(logs.min(6000)) / if thirst { 70 } else { 200 };
            let road = (away as f64).sqrt() as i64;
            spots.push((road * 3 / 2 - worth - danger / 3, *at));
        }
        spots.sort_unstable();
        spots.into_iter().take(12).map(|(_, at)| at).find(|at| approach(turn, home, *at))
    }

    /// Eight hands break stone until a Castle can be paid; the Steward's two in a hundred brought
    /// 344 stone in an hour. Without a quarry in reach a Mining Camp goes up beside one.
    pub fn quarry(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("quarry", turn.now, 6 * turn.hz) {
            return;
        }
        let world = turn.world;
        let at_work = villagers.iter().filter(|v| v.state.gathering == Some(R::Stone)).count();
        if at_work >= 8 {
            return;
        }
        let towns = towns_of(buildings, home);
        let camps: Vec<&Building> = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::MiningCamp | B::TownCenter))
            .collect();
        let mut nodes: BTreeMap<u64, (i64, TileCoord)> = BTreeMap::new();
        for town in &towns {
            for n in world.resources_in(Some(R::Stone), around(*town, 45)) {
                let away = distance_squared(*town, n.tile);
                let entry = nodes.entry(n.id).or_insert((away, n.tile));
                entry.0 = entry.0.min(away);
            }
        }
        let mut near_by: Vec<(i64, u64, TileCoord)> = nodes
            .into_iter()
            .filter(|(id, (_, at))| !self.bad_nodes.contains_key(id) && !self.hostile(*at, 20))
            .map(|(id, (away, at))| (away, id, at))
            .collect();
        near_by.sort_unstable();
        near_by.truncate(60);
        let served = near_by
            .iter()
            .find(|(_, _, at)| {
                camps.iter().any(|c| c.complete() && near(c.center(), *at, 8))
                    && approach(turn, home, *at)
            })
            .copied();
        if let Some((_, id, at)) = served {
            let mut hands: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && v.state.carried.is_none_or(|c| c.amount <= 3)
                        && (v.idle()
                            || (matches!(v.state.gathering, Some(R::Wood | R::Food))
                                && !matches!(
                                    v.state.task,
                                    UnitTask::Farming | UnitTask::Building | UnitTask::Seeding
                                )))
                        && near(v.tile(), at, 45)
                })
                .collect();
            hands.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            let chosen: Vec<EntityId> =
                hands.into_iter().take((8 - at_work).min(4)).map(Unit::id).collect();
            for unit in chosen {
                busy.insert(unit);
                self.send(turn, Order::Gather { unit, resource: id }, Ask::Node(id));
            }
        } else if !camps.iter().any(|c| c.kind() == B::MiningCamp && !c.complete())
            && let Some((_, _, at)) =
                near_by.into_iter().find(|(_, _, at)| approach(turn, home, *at))
        {
            self.build(turn, B::MiningCamp, at, 4, 4, villagers, busy);
        }
    }

    /// Nobody works beyond the land we hold. The Steward sends gatherers to the next bush of the
    /// whole valley: in one lost game 33 of 54 Villagers were on the road at minute 30, beside
    /// 15 fields with 4 farmers. Who walks far from every town and camp gets an empty field, or a
    /// tree or vein beside a camp.
    pub fn leash(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if villagers.len() < 9 || !self.due("leash", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let done = || buildings.iter().filter(|b| b.complete());
        let towns = towns_of(buildings, home);
        let posts: Vec<TileCoord> = done()
            .filter(|b| matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::Mill))
            .map(Building::center)
            // A camp a day's march away is no place of ours either.
            .filter(|c| towns.iter().any(|t| near(*t, *c, 52)))
            .collect();
        let mut strays: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                let at = v.tile();
                !busy.contains(&v.id())
                    && matches!(v.state.task, UnitTask::Moving | UnitTask::Gathering)
                    && v.state.gathering.is_some()
                    && v.state.hunt_target.is_none()
                    && v.state.carried.is_none_or(|c| c.amount <= 4)
                    && !towns.iter().any(|t| near(*t, at, 22))
                    && !posts.iter().any(|p| near(*p, at, 11))
                    // On the road between a town and one of our camps he is no stray.
                    && !(v.state.task == UnitTask::Moving
                        && towns.iter().any(|t| {
                            posts.iter().any(|p| gap(*t, at) + gap(at, *p) < gap(*t, *p) + 5.0)
                        }))
            })
            .collect();
        if strays.is_empty() {
            return;
        }
        strays.sort_by_key(|v| {
            let away = towns.iter().map(|t| distance_squared(*t, v.tile())).min().unwrap_or(0);
            (std::cmp::Reverse(away), v.id())
        });
        let mut fields: Vec<(EntityId, TileCoord)> = done()
            .filter(|b| b.kind() == B::Farm && !self.bad_target(b.id()))
            .map(|b| (b.id(), b.center()))
            .filter(|(_, at)| !villagers.iter().any(|v| tends(v, *at)))
            .collect();
        // Trees and veins beside our camps with a free place.
        let mut spots: Vec<(u64, TileCoord, R)> = Vec::new();
        for b in done().filter(|b| matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::TownCenter)) {
            let at = b.center();
            if b.kind() != B::TownCenter && !posts.contains(&at) {
                continue;
            }
            for (kind, room) in [(R::Wood, 2), (R::Gold, 5)] {
                let mut nodes = world.resources_in(Some(kind), around(at, 8));
                nodes.retain(|n| {
                    !self.bad_nodes.contains_key(&n.id)
                        && villagers
                            .iter()
                            .filter(|v| v.state.gathering == Some(kind) && near(v.tile(), n.tile, 2))
                            .count()
                            < room
                        && approach(turn, home, n.tile)
                });
                nodes.sort_by_key(|n| (distance_squared(n.tile, at), n.id));
                spots.extend(nodes.iter().take(4).map(|n| (n.id, n.tile, kind)));
            }
        }
        for v in strays.into_iter().take(6) {
            let from = v.tile();
            let field = fields
                .iter()
                .enumerate()
                .min_by_key(|(_, (id, at))| (distance_squared(*at, from), *id))
                .map(|(i, _)| i);
            if let Some(i) = field {
                let (farm, _) = fields.swap_remove(i);
                busy.insert(v.id());
                self.bad_targets.insert(farm, turn.now + 25 * turn.hz);
                self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Animal(farm));
                continue;
            }
            // A woodcutter stays one while planks are short; everybody else follows the shorter way.
            let spot = spots
                .iter()
                .enumerate()
                .filter(|(_, (_, _, kind))| *kind == R::Wood || turn.bank.gold < 900)
                .min_by_key(|(_, (id, at, kind))| {
                    let trade = if v.state.gathering == Some(*kind) { 0 } else { 300 };
                    (distance_squared(*at, from) + trade, *id)
                })
                .map(|(i, _)| i);
            if let Some(i) = spot {
                let (id, at, _) = spots.swap_remove(i);
                if distance_squared(at, from) < 9 {
                    continue;
                }
                busy.insert(v.id());
                self.send(turn, Order::Gather { unit: v.id(), resource: id }, Ask::Node(id));
            }
        }
    }

    /// Every town far from home keeps a few of the soldiers who stand there, and when it is raided
    /// the nearest of the reserve come, if they are enough to win. Returns who is on duty.
    pub fn outposts(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        reserve: &[Unit],
        enemies: &[Unit],
    ) -> BTreeSet<aoe_sdk::EntityId> {
        let mut duty = BTreeSet::new();
        let world = turn.world;
        let mine = world.my_buildings(None);
        let towns: Vec<TileCoord> = mine
            .iter()
            .filter(|b| b.kind() == B::TownCenter && !near(b.center(), home, 68))
            .map(Building::center)
            .collect();
        for town in towns {
            let local: Vec<TileCoord> =
                mine.iter().map(Building::center).filter(|b| near(*b, town, 32)).collect();
            let raiders: Vec<Unit> = enemies
                .iter()
                .filter(|e| local.iter().any(|b| near(e.tile(), *b, 11)))
                .take(80)
                .copied()
                .collect();
            let armed: Vec<Unit> =
                raiders.iter().filter(|e| dangerous(world, e)).copied().collect();
            let theirs = self.worth(&armed);
            let mut near_by: Vec<Unit> =
                reserve.iter().filter(|u| !duty.contains(&u.id())).copied().collect();
            near_by.sort_by_key(|u| (distance_squared(u.tile(), town), u.id()));
            let mut party: Vec<Unit> = Vec::new();
            let mut ours = 0.0;
            for u in &near_by {
                let here = near(u.tile(), town, 45);
                let enough = if theirs > 0.0 {
                    ours > theirs * 1.6 + 3.0
                } else {
                    party.len() >= 10
                };
                // Out of the home guard come at most two in three, and only for a real raid.
                if enough || (!here && (theirs <= 0.0 || party.len() * 3 > near_by.len() * 2)) {
                    break;
                }
                ours += self.worth(std::slice::from_ref(u));
                party.push(*u);
            }
            if theirs > 0.0 && ours < theirs * 0.9 {
                // Not enough to win: only those who are there stay, under the Town Center.
                party.retain(|u| near(u.tile(), town, 45));
                let close: Vec<Unit> =
                    raiders.iter().filter(|e| near(e.tile(), town, 10)).copied().collect();
                let engaged = self.fight(turn, &party, &close, 9);
                let rest: Vec<Unit> =
                    party.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
                let at = self.standable(world, TileCoord::new(town.x + 3, town.y + 3));
                self.march(turn, &rest, at, 4, false);
            } else {
                let engaged = self.fight(turn, &party, &raiders, 16);
                let rest: Vec<Unit> =
                    party.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
                let goal = armed.first().map_or(town, Unit::tile);
                let at = self.standable(world, goal);
                self.march(turn, &rest, at, 7, true);
            }
            duty.extend(party.iter().map(Unit::id));
        }
        duty
    }
}
