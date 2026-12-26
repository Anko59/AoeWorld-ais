//! The land grab: the whole known map is surveyed for wood, gold and stone; several crews at once
//! found Town Centers on the best sites, each gets a Watch Tower and its camps.
use super::{Ai, Ask, Turn, gap, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, TileCoord, TileRect,
    Unit, UnitKind as U, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const CREW: usize = 6;
const MOST_TOWNS: usize = 16;

pub struct Trek {
    at: TileCoord,
    crew: BTreeSet<EntityId>,
    until: u64,
}

#[derive(Default)]
pub struct Land {
    /// Rich places, best first.
    sites: Vec<TileCoord>,
    treks: Vec<Trek>,
    barren: Vec<(TileCoord, u64)>,
    walks: BTreeMap<EntityId, u64>,
}

impl Ai {
    /// Every half minute: cells of twelve tiles, worth what lies in and around them.
    pub fn survey(&mut self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) {
        if !self.due("survey", turn.now, 30 * turn.hz) {
            return;
        }
        let world = turn.world;
        let (w, h) = world.map_size();
        let all = TileRect::new(TileCoord::new(0, 0), TileCoord::new(w, h));
        let mut cells: BTreeMap<(i32, i32), [u32; 3]> = BTreeMap::new();
        let mut spot: BTreeMap<(i32, i32), TileCoord> = BTreeMap::new();
        for (slot, kind) in [R::Wood, R::Gold, R::Stone].into_iter().enumerate() {
            for n in world.resources_in(Some(kind), all) {
                let cell = (n.tile.x.div_euclid(12), n.tile.y.div_euclid(12));
                cells.entry(cell).or_default()[slot] += u32::from(n.remaining);
                // Gold is the best anchor, then stone, then wood.
                if slot > 0 || !spot.contains_key(&cell) {
                    spot.insert(cell, n.tile);
                }
            }
        }
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let mut ranked: Vec<(i64, TileCoord)> = spot
            .iter()
            .filter_map(|(cell, at)| {
                let mut sum = [0_u32; 3];
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if let Some(c) = cells.get(&(cell.0 + dx, cell.1 + dy)) {
                            for i in 0..3 {
                                sum[i] += c[i];
                            }
                        }
                    }
                }
                let worth = (sum[0] / 150).min(60) + (sum[1] / 80).min(45) + (sum[2] / 120).min(20);
                if worth < 18 || towns.iter().any(|t| near(*t, *at, 22)) {
                    return None;
                }
                let walk = towns
                    .iter()
                    .map(|t| gap(*t, *at) as i64)
                    .min()
                    .unwrap_or_else(|| gap(home, *at) as i64);
                let foe = self
                    .known
                    .values()
                    .map(|k| gap(k.center(), *at) as i64)
                    .min()
                    .unwrap_or(90)
                    .min(90);
                if foe < 34 {
                    return None;
                }
                Some((walk + gap(home, *at) as i64 / 2 - i64::from(worth) - foe / 3, *at))
            })
            .collect();
        ranked.sort_unstable();
        // One site per neighbourhood.
        let mut sites: Vec<TileCoord> = Vec::new();
        for (_, at) in ranked {
            if !sites.iter().any(|s| near(*s, at, 24)) {
                sites.push(at);
                if sites.len() >= 24 {
                    break;
                }
            }
        }
        self.land.sites = sites;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn grab(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        soldiers: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        let cost = turn.building_cost(B::TownCenter);
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter).collect();
        self.land.barren.retain(|(_, until)| *until > turn.now);
        let mut treks = std::mem::take(&mut self.land.treks);
        treks.retain_mut(|trek| {
            let crew: Vec<Unit> =
                villagers.iter().filter(|v| trek.crew.contains(&v.id())).copied().collect();
            trek.crew = crew.iter().map(Unit::id).collect();
            if let Some(town) = towns.iter().find(|t| near(t.center(), trek.at, 20)) {
                if town.complete() || crew.is_empty() || turn.now > trek.until {
                    return false;
                }
                busy.extend(trek.crew.iter().copied());
                let idle: Vec<EntityId> = crew
                    .iter()
                    .filter(|v| v.state.task != UnitTask::Building)
                    .map(Unit::id)
                    .collect();
                if !idle.is_empty() && self.due("found", turn.now, 5 * turn.hz) {
                    let order = Order::Construct { builders: idle, building: town.id() };
                    self.send(turn, order, Ask::Other);
                }
                return true;
            }
            if crew.len() < 2 || turn.now > trek.until {
                eprintln!("{}s site {:?} given up", world.seconds(), trek.at);
                self.land.barren.push((trek.at, turn.now + 700 * turn.hz));
                return false;
            }
            busy.extend(trek.crew.iter().copied());
            let here: Vec<Unit> =
                crew.iter().filter(|v| near(v.tile(), trek.at, 14)).copied().collect();
            if here.len() * 2 >= crew.len() {
                let mut hired = BTreeSet::new();
                self.no_site.remove(&B::TownCenter);
                self.build(turn, B::TownCenter, trek.at, 14, CREW, &here, &mut hired);
            } else {
                turn.save(cost);
            }
            let to = self.standable(world, trek.at);
            for v in &crew {
                let next = self.land.walks.get(&v.id()).copied().unwrap_or(0);
                if v.idle() && !near(v.tile(), trek.at, 10) && turn.now >= next {
                    self.land.walks.insert(v.id(), turn.now + 8 * turn.hz);
                    self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
                }
            }
            true
        });
        self.land.treks = treks;

        // --- A new crew: more of them the richer the town.
        let want_towns = (1 + count.saturating_sub(20) / 18).min(MOST_TOWNS);
        let crews = if count >= 120 { 3 } else if count >= 60 { 2 } else { 1 };
        let stock = eco.stockpile();
        if towns.len() + self.land.treks.len() >= want_towns
            || self.land.treks.len() >= crews
            || (towns.len() >= 2 && soldiers < 8)
        {
            return;
        }
        // Stone for the next Town Center is mined or bought; wood is kept from now on.
        if stock.stone < cost.stone {
            return;
        }
        turn.save(cost);
        if stock.wood < cost.wood || !self.due("trek", turn.now, 8 * turn.hz) {
            return;
        }
        let free = |at: TileCoord| {
            !towns.iter().any(|t| near(t.center(), at, 22))
                && !self.land.treks.iter().any(|t| near(t.at, at, 24))
                && !self.land.barren.iter().any(|(b, _)| near(*b, at, 16))
                && !self.known.values().any(|k| near(k.center(), at, 34))
        };
        let reachable = |at: TileCoord| {
            let to = self.standable(world, at);
            !world.land_known(home) || world.land_reachable(home, to)
        };
        let Some(at) = self.land.sites.iter().copied().find(|at| free(*at) && reachable(*at)) else {
            return;
        };
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
            })
            .collect();
        hands.sort_by_key(|v| {
            let farmer = if v.state.task == UnitTask::Farming { 30 } else { 0 };
            (gap(v.tile(), at) as i64 + farmer, v.id())
        });
        let crew: BTreeSet<EntityId> = hands.iter().take(CREW).map(|v| v.id()).collect();
        if crew.len() < 3 {
            return;
        }
        let far = hands.first().map_or(0.0, |v| gap(v.tile(), at));
        busy.extend(crew.iter().copied());
        eprintln!("{}s town {} to {at:?}, {far:.0} tiles", world.seconds(), towns.len() + 1);
        let to = self.standable(world, at);
        for id in &crew {
            self.send(turn, Order::Move { unit: *id, to }, Ask::Goal(to));
        }
        let until = turn.now + (200 + far as u64 * 3) * turn.hz;
        self.land.treks.push(Trek { at, crew, until });
    }

    /// One Watch Tower beside every Town Center, on the side of the enemy.
    pub fn towers(
        &mut self,
        turn: &mut Turn<'_>,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("towers", turn.now, 4 * turn.hz) {
            return;
        }
        let towers: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::WatchTower).collect();
        if towers.iter().any(|t| !t.complete()) || count < 30 {
            return;
        }
        let bare = buildings.iter().find(|b| {
            b.kind() == B::TownCenter
                && b.complete()
                && !towers.iter().any(|t| near(t.center(), b.center(), 11))
        });
        let Some(town) = bare else { return };
        // The stone of the second Town Center comes before the first Tower.
        let towns = buildings.iter().filter(|b| b.kind() == B::TownCenter).count();
        let kept = if towns < 2 { turn.building_cost(B::TownCenter).stone } else { 0 };
        if turn.bank.stone < turn.building_cost(B::WatchTower).stone + kept {
            return;
        }
        let at = town.center();
        let foe = self
            .known
            .values()
            .map(super::Known::center)
            .min_by_key(|k| (distance_squared(*k, at), *k));
        let spot = foe.map_or(at, |f| toward(at, f, 6));
        let hands: Vec<Unit> =
            villagers.iter().filter(|v| near(v.tile(), at, 25)).copied().collect();
        if !hands.is_empty() {
            self.build(turn, B::WatchTower, spot, 7, 3, &hands, busy);
        }
    }

    /// Camps where each town has wood, gold or stone and no camp by it.
    #[allow(clippy::too_many_arguments)]
    pub fn camps(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if count < 6 || !self.due("camps", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let depots = |camp: B| -> Vec<TileCoord> {
            buildings
                .iter()
                .filter(|b| b.kind() == camp || b.kind() == B::TownCenter)
                .map(Building::center)
                .collect()
        };
        let mut towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if towns.is_empty() {
            towns.push(home);
        }
        let stock = eco.stockpile();
        let castle = eco.age() >= aoe_sdk::Age::Castle;
        let lumber = buildings.iter().filter(|b| b.kind() == B::LumberCamp).count();
        let mines = buildings.iter().filter(|b| b.kind() == B::MiningCamp).count();
        let open = |camp: B| buildings.iter().any(|b| b.kind() == camp && !b.complete());
        // The first Lumber Camp comes whatever stands round the Town Center: without it the
        // town had under 100 wood from minute 8 to 30.
        if lumber == 0 && count >= 7 {
            let tree = world
                .resources_in(Some(R::Wood), super::around(home, 40))
                .into_iter()
                .filter(|n| !self.bad_nodes.contains_key(&n.id))
                .filter(|n| !self.bad_sites.keys().any(|s| near(*s, n.tile, 3)))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(tree) = tree {
                self.build(turn, B::LumberCamp, tree.tile, 6, 2, villagers, busy);
                return;
            }
        }
        let want = [
            (R::Wood, B::LumberCamp, lumber < 1 + count / 14 && (count >= 7)),
            (R::Gold, B::MiningCamp, (mines == 0 && count >= 17) || castle && mines < count / 18),
            (R::Stone, B::MiningCamp, count >= 32 && stock.stone < 600),
        ];
        for (kind, camp, wanted) in want {
            if !wanted || open(camp) {
                continue;
            }
            let near_depots = depots(camp);
            let workers = |at: TileCoord| {
                villagers
                    .iter()
                    .filter(|v| v.state.gathering == Some(kind) && near(v.tile(), at, 9))
                    .count()
            };
            // Enough places already stand beside what we have.
            let served: usize = near_depots
                .iter()
                .map(|d| {
                    let nodes = world
                        .resources_in(Some(kind), super::around(*d, 7))
                        .iter()
                        .filter(|n| !self.bad_nodes.contains_key(&n.id))
                        .count();
                    let room = if kind == R::Wood { nodes.min(14) } else { (nodes * 4).min(16) };
                    room.saturating_sub(workers(*d))
                })
                .sum();
            let need = match kind {
                R::Wood => 4 + count / 16,
                R::Gold => 3 + count / 25,
                _ => 3,
            };
            if served >= need {
                continue;
            }
            let mut best: Option<(i64, TileCoord)> = None;
            for town in towns.iter().take(14) {
                let mut nodes = world.resources_in(Some(kind), super::around(*town, 40));
                nodes.retain(|n| {
                    !self.bad_nodes.contains_key(&n.id)
                        && !near_depots.iter().any(|d| near(*d, n.tile, 8))
                        && !self.bad_sites.keys().any(|s| near(*s, n.tile, 3))
                        && !self.known.values().any(|k| near(k.center(), n.tile, 24))
                });
                nodes.sort_by_key(|n| (distance_squared(*town, n.tile), n.id));
                if let Some(n) = nodes.into_iter().take(12).find(|n| self.approach(turn, home, n.tile)) {
                    let d = distance_squared(*town, n.tile);
                    if best.is_none_or(|b| (d, n.tile) < b) {
                        best = Some((d, n.tile));
                    }
                }
            }
            if let Some((_, at)) = best {
                self.build(turn, camp, at, 6, 2, villagers, busy);
                return;
            }
        }
    }

    pub fn approach(&self, turn: &Turn<'_>, home: TileCoord, at: TileCoord) -> bool {
        const SIDES: [(i32, i32); 8] =
            [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)];
        !turn.world.land_known(home)
            || (1..=3).any(|d| {
                SIDES.iter().any(|(x, y)| {
                    turn.world.land_reachable(home, TileCoord::new(at.x + x * d, at.y + y * d))
                })
            })
    }

    /// Somebody who can walk there, idle or a woodcutter, near and not building.
    fn free_hand<'a>(
        villagers: &'a [Unit],
        at: TileCoord,
        busy: &BTreeSet<EntityId>,
    ) -> Option<&'a Unit> {
        villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && v.kind() == U::Villager
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
            })
            .min_by_key(|v| {
                let extra = if v.idle() {
                    0
                } else if v.state.task == UnitTask::Farming {
                    600
                } else {
                    100
                };
                (distance_squared(v.tile(), at) + extra, v.id())
            })
    }

    /// Places a building near a tile, or saves for it.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        let world = turn.world;
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || world.civilisation().is_some_and(|c| !c.building_available(kind))
        {
            return false;
        }
        let cost = turn.building_cost(kind);
        if !turn.pay(cost) {
            turn.save(cost);
            return false;
        }
        let Some(first) = Self::free_hand(villagers, at, busy) else { return false };
        let walker = first.tile();
        // The verdict and the foundation arrive a decision later.
        let again = if kind == B::Farm { 0 } else { 3 * turn.hz };
        self.no_site.insert(kind, turn.now + again);
        let layers = match kind {
            B::LumberCamp | B::MiningCamp => [(radius, 0), (radius + 2, 0), (radius + 5, 0)],
            B::Farm => [(radius, 0), (radius + 2, 0), (radius + 5, 0)],
            _ => [(radius, 1), (radius + 10, 0), (50, 0)],
        };
        let mut avoid: Vec<TileCoord> = self.bad_sites.keys().copied().collect();
        let sides = |site: TileCoord| {
            [
                TileCoord::new(site.x - 1, site.y),
                TileCoord::new(site.x + kind.side(), site.y),
                TileCoord::new(site.x, site.y - 1),
                TileCoord::new(site.x, site.y + kind.depth()),
            ]
        };
        let mut found = None;
        'search: for (reach, space) in layers {
            for _ in 0..5 {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                if !world.land_known(walker)
                    || sides(site).iter().any(|t| world.land_reachable(walker, *t))
                {
                    found = Some(site);
                    break 'search;
                }
                avoid.push(site);
                self.bad_sites.insert(site, turn.now + 120 * turn.hz);
            }
        }
        let Some(origin) = found else {
            self.no_site.insert(kind, turn.now + 8 * turn.hz);
            return false;
        };
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = Self::free_hand(villagers, origin, busy) {
                busy.insert(v.id());
                builders.push(v.id());
            }
        }
        if builders.is_empty() {
            return false;
        }
        self.send(turn, Order::Build { builders, kind, origin }, Ask::Site(kind, origin));
        true
    }
}
