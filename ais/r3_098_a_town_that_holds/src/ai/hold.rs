//! What makes a town hard to take. Roofs: an empty Town Center shoots nothing, one with ten
//! Villagers inside eleven arrows, so whoever stands near goes in BEFORE the blades arrive. Walls:
//! 5 stone buys 1,800 hit points that Knights and swords hardly scratch, and an army that
//! attack-moves cuts through whatever stands in its way instead of walking round it, so already
//! one walled side stops it under the arrows. Towers behind the gates, repair, a stone crew.
use super::{Ai, Ask, Turn, around, dangerous, gap, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord, Unit,
    UnitKind as U, UnitTask, World, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// One side of the ring: its gates (top-left tiles of 4x1) and its wall tiles.
#[derive(Clone, Default)]
struct Side {
    out: (i32, i32),
    /// Gates that stand or have a place.
    doors: usize,
    gates: Vec<TileCoord>,
    walls: Vec<TileCoord>,
}

#[derive(Default)]
pub struct Hold {
    /// Half the width of the walled square round the first town, once it is chosen.
    pub ring: Option<(TileCoord, i32)>,
    sides: Vec<Side>,
    planned: u64,
    /// Tiles where the server refused a wall or gate, and until when.
    refused: BTreeMap<TileCoord, u64>,
    /// Villagers on their way to a roof: which one, and until when.
    pub walkers: BTreeMap<EntityId, (EntityId, u64)>,
    /// When a roof last had an armed enemy near.
    alert: BTreeMap<EntityId, u64>,
    mended: BTreeMap<EntityId, u64>,
    released: BTreeMap<EntityId, u64>,
    /// Where armed enemies were met near our towns lately.
    pub raids: Vec<(TileCoord, u64)>,
    /// Whether the side toward the enemy stands.
    pub front_done: bool,
    pub closed: bool,
    /// Far fewer soldiers than the town owes itself: they come before the next tower.
    pub naked: bool,
}

impl Hold {
    pub fn describe(&self) -> String {
        format!(
            "ring {:?} front {} closed {} raids {}",
            self.ring.map(|r| r.1),
            self.front_done,
            self.closed,
            self.raids.len()
        )
    }

    pub fn refuse(&mut self, tile: TileCoord, until: u64) {
        self.refused.insert(tile, until);
    }

    /// Whether a building here would stand on the line of the wall.
    pub fn on_line(&self, kind: B, origin: TileCoord) -> bool {
        let Some((c, r)) = self.ring else { return false };
        let (w, d) = (kind.side(), kind.depth());
        (origin.x..origin.x + w).any(|x| {
            (origin.y..origin.y + d).any(|y| (x - c.x).abs().max((y - c.y).abs()) == r)
        })
    }

    pub fn inside(&self, tile: TileCoord) -> bool {
        self.ring
            .is_some_and(|(c, r)| (tile.x - c.x).abs().max((tile.y - c.y).abs()) < r)
    }
}

pub fn is_roof(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

fn is_tower(kind: B) -> bool {
    matches!(kind, B::WatchTower | B::GuardTower | B::Keep)
}

fn barrier(kind: B) -> bool {
    kind.is_wall() || kind.is_gate()
}

/// What stands on the ground near the ring.
struct Ground {
    /// Tile to: false for what nobody walks through, true for a field.
    built: BTreeMap<TileCoord, bool>,
    trees: BTreeSet<TileCoord>,
}

impl Ground {
    fn new(world: &World, buildings: &[Building], c: TileCoord, reach: i32) -> Self {
        let mut built = BTreeMap::new();
        for b in buildings.iter().filter(|b| near(b.center(), c, reach * 3 / 2 + 6)) {
            let f = b.footprint();
            for y in f.min.y..f.max.y {
                for x in f.min.x..f.max.x {
                    built.insert(TileCoord::new(x, y), matches!(b.kind(), B::Farm | B::Road));
                }
            }
        }
        let trees = world.resources_in(None, around(c, reach)).iter().map(|n| n.tile).collect();
        Self { built, trees }
    }

    fn free(&self, world: &World, tile: TileCoord) -> bool {
        world.passable(tile) == Some(true)
            && !self.trees.contains(&tile)
            && !self.built.contains_key(&tile)
    }
}

impl Ai {
    /// Armed enemies in sight, as (tile, worth).
    pub fn blades(&mut self, world: &World) -> Vec<(TileCoord, f64)> {
        let seen: Vec<Unit> =
            world.visible_enemies().into_iter().filter(|e| dangerous(world, e)).take(250).collect();
        seen.iter().map(|e| (e.tile(), self.profile(e.kind()).worth)).collect()
    }

    /// Villagers fill the roof that is about to be attacked and come out when it is quiet.
    pub fn man_roofs(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("roofs", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        self.hold.walkers.retain(|id, (_, until)| {
            *until > now && villagers.iter().any(|v| v.id() == *id)
        });
        busy.extend(self.hold.walkers.keys().copied());
        let blades = self.blades(world);
        let mut guards: Vec<(TileCoord, f64)> = Vec::new();
        for u in world.my_units(None).iter().filter(|u| u.is_military()) {
            guards.push((u.tile(), self.profile(u.kind()).worth));
        }
        self.hold.raids.retain(|(_, at)| now < at + 900 * hz);
        for b in buildings.iter().filter(|b| b.complete() && is_roof(b.kind())) {
            let at = b.center();
            let tower = is_tower(b.kind());
            let reach = if tower { 12 } else { 15 };
            let close: Vec<&(TileCoord, f64)> =
                blades.iter().filter(|(t, _)| near(*t, at, reach)).collect();
            let danger: f64 = close.iter().map(|b| b.1).sum();
            if danger > 0.0 {
                self.hold.alert.insert(b.id(), now);
            }
            let inside = b.garrison().iter().filter(|g| g.kind == U::Villager).count();
            let quiet = self.hold.alert.get(&b.id()).is_none_or(|t| now > t + 5 * hz);
            if quiet {
                if inside > 0 && self.hold.released.get(&b.id()).is_none_or(|t| *t <= now) {
                    self.hold.released.insert(b.id(), now + 4 * hz);
                    let order = Order::BackToWork { building: b.id() };
                    self.send(turn, order, Ask::Other("back to work"));
                }
                continue;
            }
            if close.len() < 2 && danger < 1.6 {
                continue;
            }
            if self.hold.raids.iter().all(|(t, _)| !near(*t, at, 12)) {
                let (x, y) = close.iter().fold((0, 0), |s, b| (s.0 + b.0.x, s.1 + b.0.y));
                let n = close.len().max(1) as i32;
                self.hold.raids.push((TileCoord::new(x / n, y / n), now));
            }
            let guard: f64 =
                guards.iter().filter(|(t, _)| near(*t, at, 16)).map(|g| g.1).sum();
            if guard > danger * 1.8 {
                continue;
            }
            let coming = self.hold.walkers.values().filter(|(r, _)| *r == b.id()).count();
            let taken = b.garrison().len() + coming;
            let room = usize::from(b.garrison_capacity()).saturating_sub(taken);
            // Eleven arrows are all a Town Center has, five a tower.
            let most = if tower { 5 } else { (4 + close.len() * 2).min(15) };
            let wanted = room.min(most.saturating_sub(inside + coming));
            let mut hands: Vec<(i64, EntityId)> = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && near(v.tile(), at, if tower { 10 } else { 15 })
                        // Nobody runs through the enemy to reach the door.
                        && !close.iter().any(|(t, _)| {
                            gap(*t, at) + 1.0 < gap(v.tile(), at) && near(*t, v.tile(), 4)
                        })
                })
                .map(|v| (distance_squared(v.tile(), at), v.id()))
                .collect();
            hands.sort_unstable();
            let units: Vec<EntityId> = hands.into_iter().take(wanted).map(|h| h.1).collect();
            if units.is_empty() {
                continue;
            }
            for id in &units {
                busy.insert(*id);
                self.hold.walkers.insert(*id, (b.id(), now + 10 * hz));
            }
            self.start.menaced = now;
            let order = Order::GarrisonSelection { units, building: b.id() };
            self.send(turn, order, Ask::Other("man the roof"));
        }
    }

    /// Where the next attack comes from: raids first, else the nearest known enemy town.
    pub fn threat_at(&self, home: TileCoord) -> Option<TileCoord> {
        self.hold
            .raids
            .iter()
            .filter(|(t, _)| near(*t, home, 45) && !near(*t, home, 5))
            .max_by_key(|(_, at)| *at)
            .map(|(t, _)| *t)
            .or_else(|| {
                self.known
                    .values()
                    .filter(|k| !barrier(k.kind) && k.kind != B::Farm)
                    .map(super::Known::center)
                    .min_by_key(|k| (distance_squared(*k, home), *k))
            })
    }

    /// Towers: over raided camps, on the side the enemy comes from, and one for each town.
    #[allow(clippy::too_many_arguments)]
    pub fn watch_towers(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        castle: bool,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let towers: Vec<TileCoord> =
            buildings.iter().filter(|b| is_tower(b.kind())).map(Building::center).collect();
        let open = buildings.iter().any(|b| is_tower(b.kind()) && !b.complete());
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        let cost = turn.building_cost(B::WatchTower);
        // The second town waits for no tower but the first.
        let keep = if castle && towns.len() < 3 && !towers.is_empty() { 100 } else { 0 };
        let most = match castle {
            true if self.hold.naked => 4,
            true => 3 + towns.len(),
            false => 3,
        };
        if open
            || towers.len() >= most
            || turn.bank.stone < cost.stone + keep
            || turn.bank.wood < cost.wood
            || count < 20
        {
            return;
        }
        let covered = |at: TileCoord, reach: i32| towers.iter().any(|t| near(*t, at, reach));
        // A raided camp, mill or town first.
        let raided = self
            .hold
            .raids
            .iter()
            .rev()
            .filter_map(|(raid, _)| {
                buildings
                    .iter()
                    .filter(|b| {
                        matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::Mill | B::TownCenter)
                            && near(b.center(), *raid, 20)
                            && towns.iter().any(|t| near(*t, b.center(), 45))
                            && !covered(b.center(), 8)
                    })
                    .min_by_key(|b| (distance_squared(b.center(), *raid), b.id()))
                    .map(|b| toward(b.center(), *raid, 3))
            })
            .next();
        let front = || {
            towns.iter().find_map(|t| {
                let foe = self.threat_at(*t)?;
                let far = self.hold.ring.filter(|(c, _)| near(*c, *t, 4)).map_or(10, |r| r.1 - 5);
                let at = toward(*t, foe, far);
                (!covered(at, 9)).then_some(at)
            })
        };
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 8 * turn.hz;
        if let Some(at) = raided.or_else(front)
            && quiet
        {
            self.build(turn, B::WatchTower, at, 6, 3, villagers, busy);
        }
    }

    /// Chooses the ring once and measures again what is open on it: felled trees leave gaps.
    fn plan_walls(&mut self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) {
        let world = turn.world;
        let (w, h) = world.map_size();
        let ground = Ground::new(world, buildings, home, 34);
        let edge = |t: TileCoord| t.x < 3 || t.y < 3 || t.x >= w - 3 || t.y >= h - 3;
        let shut = |t: TileCoord| -> i32 {
            // The price of a tile in the ring: what stands there already costs nothing.
            if edge(t) {
                0
            } else if let Some(field) = ground.built.get(&t) {
                if *field { 14 } else { 0 }
            } else if ground.trees.contains(&t) || world.passable(t) != Some(true) {
                0
            } else {
                1
            }
        };
        let (c, r) = *self.hold.ring.get_or_insert_with(|| {
            let best = (19..=27)
                .min_by_key(|r| {
                    let mut price = 0;
                    for i in -r..=*r {
                        for t in [(i, -r), (i, *r), (-r, i), (*r, i)] {
                            price += shut(TileCoord::new(home.x + t.0, home.y + t.1));
                        }
                    }
                    (price - 4 * (r - 19), *r)
                })
                .unwrap_or(22);
            (home, best)
        });
        let mine: BTreeSet<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind().is_gate())
            .map(|b| b.footprint().min)
            .collect();
        let free = |t: TileCoord| {
            ground.free(world, t) && !edge(t) && !self.hold.refused.contains_key(&t)
        };
        let mut sides = Vec::new();
        for out in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
            let at = |i: i32| {
                if out.0 == 0 {
                    TileCoord::new(c.x + i, c.y + out.1 * r)
                } else {
                    TileCoord::new(c.x + out.0 * r, c.y + i)
                }
            };
            let mut side = Side { out, ..Side::default() };
            // Tiles that belong to a gate and stay open in the straight line.
            let mut gaps: BTreeSet<TileCoord> = BTreeSet::new();
            let mut extra: Vec<TileCoord> = Vec::new();
            for spot in [-r / 2, r / 2] {
                let shifts = (0..=(r / 2 - 4)).flat_map(|s| [spot - s, spot + s]);
                for i in shifts {
                    if out.0 == 0 {
                        // North and south: the gate lies in the line itself.
                        let origin = at(i);
                        let tiles: Vec<TileCoord> =
                            (0..4).map(|n| TileCoord::new(origin.x + n, origin.y)).collect();
                        let stands = mine.contains(&origin);
                        let clear = |dy: i32| {
                            tiles.iter().all(|t| {
                                let t = TileCoord::new(t.x, t.y + dy);
                                world.passable(t) == Some(true) && !ground.trees.contains(&t)
                            })
                        };
                        if stands || tiles.iter().all(|t| free(*t)) && clear(1) && clear(-1) {
                            gaps.extend(tiles);
                            side.gates.push(origin);
                            break;
                        }
                    } else {
                        // East and west: gates only lie flat, so the wall makes a porch: a gap
                        // of three, closed outside by a wall and on its north side by the gate.
                        let (x0, y0) = (at(i).x, at(i).y);
                        let origin = if out.0 > 0 { x0 + 1 } else { x0 - 4 };
                        let origin = TileCoord::new(origin, y0);
                        let stands = mine.contains(&origin);
                        let far = x0 + 5 * out.0;
                        let hall: Vec<TileCoord> = (1..=5)
                            .flat_map(|n| (-2..=4).map(move |m| (n, m)))
                            .map(|(n, m)| TileCoord::new(x0 + n * out.0, y0 + m))
                            .collect();
                        let door = (0..=4).map(|m| TileCoord::new(x0, y0 + m));
                        let sill = (0..=4).map(|m| TileCoord::new(x0 - out.0, y0 + m));
                        if stands
                            || hall.iter().copied().chain(door).chain(sill).all(|t| free(t))
                        {
                            gaps.extend((1..=3).map(|m| TileCoord::new(x0, y0 + m)));
                            extra.extend((0..=4).map(|m| TileCoord::new(far, y0 + m)));
                            extra.extend(
                                (1..=4).map(|n| TileCoord::new(x0 + n * out.0, y0 + 4)),
                            );
                            side.gates.push(origin);
                            break;
                        }
                    }
                }
            }
            side.walls = (-r..=r).map(at).filter(|t| !gaps.contains(t)).chain(extra).collect();
            side.walls.retain(|t| free(*t));
            side.doors = side.gates.len();
            side.gates.retain(|g| !mine.contains(g));
            sides.push(side);
        }
        self.hold.sides = sides;
        self.hold.planned = turn.now;
    }

    /// Lays the wall: the side toward the enemy first, on each side the gates before the wall.
    #[allow(clippy::too_many_arguments)]
    pub fn walls(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        count: usize,
        all: bool,
        keep: u32,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("walls", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        self.hold.refused.retain(|_, until| *until > now);
        let blades = self.blades(world);
        let safe = |t: TileCoord| !blades.iter().any(|(b, _)| near(*b, t, 13));
        let open: Vec<&Building> =
            buildings.iter().filter(|b| barrier(b.kind()) && !b.complete()).collect();
        // Foundations nobody works at.
        let masons = villagers.iter().filter(|v| v.state.task == UnitTask::Building);
        let masons: Vec<TileCoord> = masons.map(Unit::tile).collect();
        let forsaken = open
            .iter()
            .filter(|b| !self.bad_targets.contains_key(&b.id()))
            .filter(|b| safe(b.center()) && !masons.iter().any(|m| near(*m, b.center(), 7)))
            .min_by_key(|b| (!b.kind().is_gate(), distance_squared(b.center(), home), b.id()));
        if let Some(b) = forsaken
            && self.due("masons", now, 9 * hz)
        {
            let builders = self.nearest_hands(world, villagers, b.center(), 3, 40, busy);
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: b.id() };
                self.send(turn, order, Ask::Other("mason"));
            }
        }
        if open.len() > 9 {
            return;
        }
        if self.hold.sides.is_empty() || now > self.hold.planned + 20 * hz {
            self.plan_walls(turn, home, buildings);
        }
        let foe = self.threat_at(home).unwrap_or(home);
        let (dx, dy) = (foe.x - home.x, foe.y - home.y);
        let mut order: Vec<Side> = self.hold.sides.clone();
        order.sort_by_key(|s| -(s.out.0 * dx + s.out.1 * dy));
        // Two or three missing tiles are no gap worth a war.
        let hole = |s: &Side| s.walls.len() + 4 * s.gates.len();
        self.hold.closed = order.iter().all(|s| hole(s) <= 2);
        let standing =
            buildings.iter().filter(|b| b.kind().is_gate() && b.complete()).count();
        // Never wall our own people in or out: a side without a door waits for two gates. The
        // next side takes its place as the front, or nothing at all is ever built.
        order.retain(|s| s.doors > 0 || standing >= 2 || s.walls.len() <= 6);
        self.hold.front_done = order.first().is_some_and(|s| hole(s) <= 2);
        let gate_price = turn.building_cost(B::StoneGate).stone.max(1);
        let tile_price = turn.building_cost(B::StoneWall).stone.max(1);
        let purse = turn.bank.stone.saturating_sub(keep);
        for (rank, side) in order.iter().enumerate() {
            if rank > 0 && !all {
                break;
            }
            // Gates first: a wall without one shuts our own people out.
            if let Some(gate) = side.gates.iter().find(|g| safe(**g)) {
                if purse >= gate_price {
                    let builders = self.nearest_hands(world, villagers, *gate, 3, 45, busy);
                    if !builders.is_empty() {
                        turn.bank.stone = turn.bank.stone.saturating_sub(gate_price);
                        let kind = B::StoneGate;
                        let order = Order::Build { builders, kind, origin: *gate };
                        self.send(turn, order, Ask::Wall(*gate));
                        self.hold.planned = 0;
                    }
                }
                return;
            }
            if open.iter().any(|b| b.kind().is_gate()) {
                return;
            }
            // The longest straight run that the purse pays, nearest to the middle of the side.
            let most = (purse / tile_price).min(12) as usize;
            if most < 4 && side.walls.len() > most {
                return;
            }
            let wanted: BTreeSet<TileCoord> =
                side.walls.iter().copied().filter(|t| safe(*t)).collect();
            let middle = TileCoord::new(
                home.x + side.out.0 * 20,
                home.y + side.out.1 * 20,
            );
            let Some(first) = wanted.iter().min_by_key(|t| (distance_squared(**t, middle), **t))
            else {
                continue;
            };
            let mut run = (*first, *first);
            for (sx, sy) in [(1, 0), (0, 1)] {
                let (mut a, mut b, mut n) = (*first, *first, 1);
                loop {
                    let before = TileCoord::new(a.x - sx, a.y - sy);
                    let after = TileCoord::new(b.x + sx, b.y + sy);
                    let grown = n;
                    if n < most && wanted.contains(&after) {
                        b = after;
                        n += 1;
                    }
                    if n < most && wanted.contains(&before) {
                        a = before;
                        n += 1;
                    }
                    if n == grown {
                        break;
                    }
                }
                if n > (run.1.x - run.0.x + run.1.y - run.0.y) as usize + 1 {
                    run = (a, b);
                }
            }
            let hands = if count >= 60 { 6 } else { 4 };
            let builders = self.nearest_hands(world, villagers, *first, hands, 45, busy);
            if builders.is_empty() {
                return;
            }
            let length = (run.1.x - run.0.x + run.1.y - run.0.y + 1) as u32;
            turn.bank.stone = turn.bank.stone.saturating_sub(length * tile_price);
            let kind = B::StoneWall;
            let order = Order::BuildWall { builders, kind, from: run.0, to: run.1 };
            self.send(turn, order, Ask::Wall(*first));
            self.hold.planned = 0;
            return;
        }
    }

    /// The nearest Villagers with nothing important at hand.
    fn nearest_hands(
        &self,
        world: &World,
        villagers: &[Unit],
        at: TileCoord,
        most: usize,
        reach: i32,
        busy: &mut BTreeSet<EntityId>,
    ) -> Vec<EntityId> {
        let mut hands: Vec<(i64, EntityId)> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !self.stuck.contains_key(&v.id())
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && v.state.hunt_target.is_none()
                    && near(v.tile(), at, reach)
                    && (!world.land_known(v.tile())
                        || [(1, 0), (-1, 0), (0, 1), (0, -1), (0, 0)].iter().any(|d| {
                            world.land_reachable(
                                v.tile(),
                                TileCoord::new(at.x + d.0, at.y + d.1),
                            )
                        }))
            })
            .map(|v| {
                let extra = if v.idle() {
                    0
                } else if v.state.task == UnitTask::Farming {
                    500
                } else {
                    90
                };
                (distance_squared(v.tile(), at) + extra, v.id())
            })
            .collect();
        hands.sort_unstable();
        let chosen: Vec<EntityId> = hands.into_iter().take(most).map(|h| h.1).collect();
        busy.extend(chosen.iter().copied());
        chosen
    }

    /// Damaged roofs, walls and schools are mended as soon as nobody shoots at the masons.
    pub fn mend(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("mend", turn.now, 4 * turn.hz) {
            return;
        }
        let blades = self.blades(turn.world);
        self.hold.mended.retain(|_, until| *until > turn.now);
        let mut broken: Vec<(u8, u32, &Building)> = buildings
            .iter()
            .filter(|b| b.complete() && !matches!(b.kind(), B::Farm | B::Road | B::House))
            .filter(|b| !self.hold.mended.contains_key(&b.id()))
            .filter_map(|b| {
                let part = u32::from(b.state.hp) * 100 / u32::from(b.state.max_hp.max(1));
                let rank = match b.kind() {
                    B::TownCenter | B::Castle => 0,
                    k if is_tower(k) => 1,
                    k if barrier(k) => 2,
                    _ => 3,
                };
                let bad = if rank == 0 { 90 } else { 70 };
                (part < bad && !blades.iter().any(|(t, _)| near(*t, b.center(), 9)))
                    .then_some((rank, part, b))
            })
            .collect();
        broken.sort_by_key(|(rank, part, b)| (*rank, *part, b.id()));
        for (rank, _, b) in broken.into_iter().take(2) {
            let hands = if rank == 0 { 5 } else { 2 };
            let world = turn.world;
            let builders = self.nearest_hands(world, villagers, b.center(), hands, 26, busy);
            if builders.is_empty() {
                continue;
            }
            self.hold.mended.insert(b.id(), turn.now + 25 * turn.hz);
            let order = Order::Construct { builders, building: b.id() };
            self.send(turn, order, Ask::Other("mend"));
        }
    }

    /// Stone does not come by itself: a camp beside it, and a crew that stays there while walls,
    /// towers and Castles are owed.
    #[allow(clippy::too_many_arguments)]
    pub fn quarry(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        crew: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if crew == 0 || !self.due("quarry", turn.now, 4 * turn.hz) {
            return;
        }
        let world = turn.world;
        let blades = self.blades(world);
        let drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::MiningCamp | B::TownCenter))
            .map(Building::center)
            .collect();
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        let mut nodes = Vec::new();
        for town in towns.iter().take(4) {
            nodes.extend(world.resources_in(Some(R::Stone), around(*town, 42)));
        }
        nodes.retain(|n| {
            !self.bad_nodes.contains_key(&n.id)
                && !blades.iter().any(|(b, _)| near(*b, n.tile, 14))
                && !self.known.values().any(|k| !barrier(k.kind) && near(k.center(), n.tile, 16))
                && super::realm::approach(turn, home, n.tile)
        });
        let away = |t: TileCoord| drops.iter().map(|d| distance_squared(*d, t)).min();
        nodes.sort_by_key(|n| (away(n.tile), n.id));
        nodes.dedup_by_key(|n| n.id);
        let Some(best) = nodes.first().copied() else { return };
        if away(best.tile).is_none_or(|d| d > 64) {
            let fits = nodes
                .iter()
                .min_by_key(|n| (towns.iter().map(|t| distance_squared(*t, n.tile)).min(), n.id));
            let open = buildings.iter().any(|b| b.kind() == B::MiningCamp && !b.complete());
            if let Some(n) = fits
                && !open
            {
                self.build(turn, B::MiningCamp, n.tile, 4, 3, villagers, busy);
            }
            return;
        }
        let at_work = villagers.iter().filter(|v| v.state.gathering == Some(R::Stone)).count();
        let usable: Vec<_> =
            nodes.iter().filter(|n| away(n.tile).is_some_and(|d| d <= 64)).take(8).collect();
        for k in 0..crew.saturating_sub(at_work).min(3) {
            let node = usable[k % usable.len()];
            let hand = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && v.state.hunt_target.is_none()
                        && v.state.gathering != Some(R::Stone)
                        && !matches!(
                            v.state.task,
                            UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                        )
                        && v.state.carried.is_none_or(|c| c.amount <= 3)
                        && near(v.tile(), node.tile, 45)
                })
                .min_by_key(|v| {
                    (distance_squared(v.tile(), node.tile) + i64::from(!v.idle()) * 200, v.id())
                });
            let Some(v) = hand else { break };
            busy.insert(v.id());
            let order = Order::Gather { unit: v.id(), resource: node.id };
            self.send(turn, order, Ask::Node(node.id));
        }
    }

    /// Everything of this file that costs stone, in the order it is worth it.
    #[allow(clippy::too_many_arguments)]
    pub fn fortify(
        &mut self,
        turn: &mut Turn<'_>,
        age: Age,
        home: TileCoord,
        count: usize,
        soldiers: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let has = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let towns = has(B::TownCenter);
        let castles = has(B::Castle);
        self.mend(turn, villagers, buildings, busy);
        if age == Age::Dark {
            return;
        }
        let schooled = has(B::ArcheryRange) > 0 && has(B::Market) > 0;
        self.watch_towers(turn, home, castle, count, villagers, buildings, busy);
        // Fifty tiles at minute 30 cost a third of the income just when the towns should double, and
        // the war with it: walls are for a grown town that has its soldiers. The second half of the
        // ring waits for the first Castle.
        let ready =
            schooled && castle && count >= 90 && soldiers >= 20 && !self.hold.naked;
        if ready && towns > 0 {
            let first = !castle || towns >= 2;
            let all = self.hold.front_done && (castles > 0 || turn.bank.stone > 800);
            // The next Town Center and the first Castle have their stone first.
            let keep = if !first {
                100
            } else if self.hold.front_done && castle && castles == 0 {
                650
            } else {
                0
            };
            self.walls(turn, home, count, all, keep, villagers, buildings, busy);
        }
        let stone = turn.bank.stone;
        let owed = !self.hold.closed || castles < towns + count / 80;
        let crew = if !schooled || count < 26 || !owed || stone > 1100 || self.starving {
            0
        } else if count < 45 {
            4
        } else if count < 90 || self.hold.naked {
            8
        } else {
            14
        };
        self.quarry(turn, home, crew, villagers, buildings, busy);
    }
}
