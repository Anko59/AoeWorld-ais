//! Who gathers what: the AI hands out every job itself, with no Steward.
use super::{Ai, Ask, Turn, around, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R,
    TileCoord, Unit, UnitKind, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Work {
    progress: BTreeMap<EntityId, u16>,
    /// Since when each idle Villager has stood.
    idle: BTreeMap<EntityId, u64>,
    /// Orders to hunt one animal: after too many, leave it.
    chases: BTreeMap<EntityId, u32>,
}

fn job(v: &Unit) -> Option<R> {
    if v.state.task == UnitTask::Farming {
        Some(R::Food)
    } else {
        v.state.gathering
    }
}

impl Ai {
    /// Somebody goes back to every foundation that made no progress for a while.
    pub fn finish_foundations(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("foundations", turn.now, 10 * turn.hz) {
            return;
        }
        let mut progress = BTreeMap::new();
        for b in buildings.iter().filter(|b| !b.complete() && b.kind() != B::FishTrap) {
            let at = b.state.progress_permille;
            progress.insert(b.id(), at);
            if self.work.progress.get(&b.id()) != Some(&at) {
                continue;
            }
            let hands = if matches!(b.kind(), B::TownCenter | B::Castle) { 4 } else { 1 };
            let mut near_by: Vec<&Unit> = villagers
                .iter()
                .filter(|v| !busy.contains(&v.id()) && v.state.task != UnitTask::Building)
                .collect();
            near_by.sort_by_key(|v| (distance_squared(v.tile(), b.center()), v.id()));
            let builders: Vec<EntityId> = near_by.iter().take(hands).map(|v| v.id()).collect();
            if !builders.is_empty() {
                busy.extend(builders.iter().copied());
                let order = Order::Construct { builders, building: b.id() };
                self.send(turn, order, Ask::Other);
            }
        }
        self.work.progress = progress;
    }

    /// How many fields: the hands that food needs, less those whom wild food feeds.
    pub fn farms_wanted(&self, turn: &Turn<'_>, home: TileCoord, count: usize, age: Age) -> usize {
        if count < 9 || turn.bank.food > 4000 {
            return 0;
        }
        let wild: u32 = turn
            .world
            .resources_in(Some(R::Food), around(home, 16))
            .iter()
            .filter(|n| !turn.world.known_water(n.tile))
            .map(|n| u32::from(n.remaining))
            .sum();
        let fed = (wild / 120).min(12) as usize;
        let share = match age {
            Age::Dark => 45,
            Age::Feudal => 48,
            _ if turn.bank.food > 2000 => 30,
            _ => 48,
        };
        (count * share / 100).saturating_sub(fed)
    }

    /// One more field beside a Mill or Town Center with room, or a Mill when all are full.
    pub fn field(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !buildings.iter().any(|b| b.kind() == B::Mill && b.complete()) {
            return;
        }
        if turn.bank.wood < turn.building_cost(B::Farm).wood {
            return;
        }
        let mut drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .collect();
        drops.sort_by_key(|d| (distance_squared(*d, home), *d));
        let plots: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::Farm).map(Building::center).collect();
        let place = drops.iter().copied().find(|d| {
            plots.iter().filter(|p| near(**p, *d, 8)).count() < 9 && !self.bad_goals.contains_key(d)
        });
        if let Some(at) = place {
            let hands: Vec<Unit> =
                villagers.iter().filter(|v| near(v.tile(), at, 25)).copied().collect();
            if hands.is_empty() || !self.build(turn, B::Farm, at, 7, 1, &hands, busy) {
                // No room or no hands here: look beside the next one.
                self.bad_goals.insert(at, turn.now + 60 * turn.hz);
                self.no_site.remove(&B::Farm);
            }
            return;
        }
        if !buildings.iter().any(|b| b.kind() == B::Mill && !b.complete()) {
            const RING: [(i32, i32); 8] =
                [(12, 0), (0, 12), (-12, 0), (0, -12), (12, 12), (-12, -12), (12, -12), (-12, 12)];
            let tick = (turn.now / (5 * turn.hz)) as usize;
            let d = RING[tick % RING.len()];
            let towns: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.kind() == B::TownCenter && b.complete())
                .map(Building::center)
                .collect();
            let town = towns.get(tick / RING.len() % towns.len().max(1)).copied().unwrap_or(home);
            let at = TileCoord::new(town.x + d.0, town.y + d.1);
            self.build(turn, B::Mill, at, 8, 1, villagers, busy);
        }
    }

    /// The Steward seated in a Town Center spreads the Villagers round him: he is told the mix.
    /// An empty one is seated again. Returns the Town Centers that have one.
    pub fn steward(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        owed_wood: bool,
    ) -> Vec<TileCoord> {
        let s = eco.stockpile();
        let age = eco.age();
        let mut weights: [u8; 4] = match age {
            // He plants a field with every plank unless wood is what he is asked for.
            Age::Dark if s.wood < 175 && s.food > 100 => [35, 65, 0, 0],
            Age::Dark => [55, 45, 0, 0],
            _ if owed_wood && s.food > 100 => [18, 72, 10, 0],
            Age::Feudal if s.wood < 200 && s.food > 200 => [28, 58, 14, 0],
            Age::Feudal => [48, 40, 12, 0],
            _ if s.wood > 1000 => [56, 8, 30, 6],
            _ if s.food > 1500 => [20, 38, 34, 8],
            // Stone for the Town Centers of the land grab.
            _ if s.stone < 200 => [40, 30, 18, 12],
            _ => [46, 30, 18, 6],
        };
        if s.stone > 600 {
            weights[3] = 0;
        }
        let mut seated = Vec::new();
        let mut empty = Vec::new();
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let seat = town.garrison().iter().find(|g| g.kind == UnitKind::Steward);
            let Some(seat) = seat else {
                empty.push(town);
                continue;
            };
            seated.push(town.center());
            if let Some(report) = seat.steward
                && (report.weights != weights || report.training || report.cap != 100)
                && self.due("steward", turn.now, 2 * turn.hz)
            {
                let order =
                    Order::StewardSettings { unit: seat.id, weights, cap: 100, training: false };
                self.send(turn, order, Ask::Other);
            }
        }
        if empty.is_empty() || !self.due("seat", turn.now, 7 * turn.hz) {
            return seated;
        }
        let roaming = turn.world.my_units(Some(UnitKind::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle()) {
            let at = steward.tile();
            if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), at)) {
                let order = Order::Garrison { unit: steward.id(), building: town.id() };
                self.send(turn, order, Ask::Other);
            }
        } else if roaming.is_empty()
            && age >= Age::Castle
            && !buildings.iter().any(|b| b.state.queued_units().any(|k| k == UnitKind::Steward))
            && turn.bank.food > 1500
            && turn.bank.gold > 1200
            && turn.pay(turn.unit_cost(UnitKind::Steward))
        {
            let order = Order::Train { building: empty[0].id(), kind: UnitKind::Steward };
            self.send(turn, order, Ask::Other);
        }
        seated
    }

    /// A wolf or boar among the Villagers: the neighbours strike it down.
    pub fn wildlife(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if turn.world.seconds() > 3000 || !self.due("wildlife", turn.now, turn.hz) {
            return;
        }
        for a in turn.world.animals() {
            let at = a.position.tile_floor();
            if a.hp == 0
                || !matches!(a.kind, AnimalKind::Wolf | AnimalKind::Boar)
                || self.bad_targets.contains_key(&a.id)
                || !(a.target.is_some_and(|id| villagers.iter().any(|v| v.id() == id))
                    || a.kind == AnimalKind::Wolf && villagers.iter().any(|v| near(v.tile(), at, 6)))
            {
                continue;
            }
            let mut defenders: Vec<&Unit> =
                villagers.iter().filter(|v| near(v.tile(), at, 12)).collect();
            defenders.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            let mut units = Vec::new();
            for v in defenders.into_iter().take(8) {
                busy.insert(v.id());
                if v.state.hunt_target != Some(a.id) {
                    units.push(v.id());
                }
            }
            if !units.is_empty() {
                self.send(turn, Order::Hunt { units, animal: a.id }, Ask::Animal(a.id));
            }
            break;
        }
    }

    /// Idle hands get work at once; every few seconds some move from the glut to the shortage.
    pub fn jobs(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        seated: &[TileCoord],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("jobs", turn.now, 2 * turn.hz) {
            return;
        }
        let world = turn.world;
        let n = villagers.len();
        if n == 0 {
            return;
        }
        let s = eco.stockpile();
        let age = eco.age();
        let castle = age >= Age::Castle;
        // Shares of food, wood, gold, stone.
        let mut share: [usize; 4] = match age {
            Age::Dark => [65, 35, 0, 0],
            Age::Feudal => [52, 35, 13, 0],
            _ => [46, 30, 18, 6],
        };
        if n < 7 {
            share = [100, 0, 0, 0];
        } else if age == Age::Dark && n >= 17 && !buildings.iter().any(|b| b.kind() == B::MiningCamp) {
            share = [65, 35, 0, 0];
        }
        if s.stone >= 500 || !castle && !(age == Age::Feudal && n >= 36) {
            share[3] = 0;
        } else if age == Age::Feudal {
            share[3] = 5;
        }
        let have = [s.food, s.wood, s.gold, s.stone];
        for i in 0..3 {
            if have[i] > 1500 {
                share[i] /= 3;
            } else if have[i] > 700 {
                share[i] = share[i] * 2 / 3;
            } else if have[i] < 100 && i < 2 {
                share[i] = share[i] * 4 / 3;
            }
        }
        let sum: usize = share.iter().sum::<usize>().max(1);
        let mut want: [usize; 4] = share.map(|p| p * n / sum);
        const KINDS: [R; 4] = [R::Food, R::Wood, R::Gold, R::Stone];
        let index = |r: R| KINDS.iter().position(|k| *k == r).unwrap_or(0);
        let mut at_work = [0_usize; 4];
        let mut crowd: BTreeMap<TileCoord, usize> = BTreeMap::new();
        for v in villagers {
            if let Some(r) = job(v) {
                at_work[index(r)] += 1;
                *crowd.entry(v.tile()).or_default() += 1;
            }
            if v.idle() {
                self.work.idle.entry(v.id()).or_insert(turn.now);
            } else {
                self.work.idle.remove(&v.id());
            }
        }

        // --- Food that lies about: fields, herds, bushes.
        let fields: Vec<(EntityId, TileCoord)> = buildings
            .iter()
            .filter(|b| b.kind() == B::Farm && b.complete() && !self.bad_targets.contains_key(&b.id()))
            .map(|b| (b.id(), b.center()))
            .collect();
        let farmers: Vec<TileCoord> = villagers
            .iter()
            .filter(|v| job(v) == Some(R::Food) && v.state.hunt_target.is_none())
            .map(Unit::tile)
            .collect();
        let mut lonely: Vec<(EntityId, TileCoord)> =
            fields.into_iter().filter(|(_, at)| !farmers.iter().any(|f| near(*f, *at, 2))).collect();
        let me = world.me();
        // Our sheep are walked home: eaten under the Town Center, out of the wolves' way.
        if age == Age::Dark && self.due("herd", turn.now, 8 * turn.hz) {
            for a in world.animals() {
                let at = a.position.tile_floor();
                if a.kind == AnimalKind::Sheep
                    && a.hp > 0
                    && me.is_some()
                    && a.owner == me
                    && !near(at, home, 6)
                    && !self.bad_targets.contains_key(&a.id)
                {
                    let to = self.standable(world, toward(home, at, 3));
                    self.send(turn, Order::Move { unit: a.id, to }, Ask::Animal(a.id));
                }
            }
        }
        let mut game: Vec<(EntityId, TileCoord, u16, usize)> = world
            .animals()
            .into_iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                let sheep = a.kind == AnimalKind::Sheep && (a.owner.is_none() || a.owner == me);
                let quarry = matches!(a.kind, AnimalKind::Deer | AnimalKind::Boar)
                    && n >= 12
                    && world.seconds() < 1500;
                a.food_remaining > 0
                    && near(at, home, if sheep { 11 } else { 18 })
                    && (sheep || quarry || a.hp == 0 && a.kind != AnimalKind::Wolf)
                    && !self.bad_targets.contains_key(&a.id)
                    && self.work.chases.get(&a.id).copied().unwrap_or(0) < 40
            })
            .map(|a| {
                let hunters = villagers.iter().filter(|v| v.state.hunt_target == Some(a.id)).count();
                let rank = if a.hp == 0 {
                    0
                } else if a.kind == AnimalKind::Sheep {
                    1
                } else {
                    2
                };
                let size = if a.kind == AnimalKind::Boar && a.hp > 0 { 8 } else { rank * 1000 + 6 };
                (a.id, a.position.tile_floor(), size, hunters)
            })
            .collect();
        game.sort_by_key(|g| (g.2, distance_squared(g.1, home), g.0));

        // --- Who is free to be moved: the idle first, then the surplus crews.
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && self.work.idle.get(&v.id()).is_some_and(|t| {
                        // Near a Steward he is given the time to do it.
                        let patience = if seated.iter().any(|s| near(*s, v.tile(), 40)) { 7 } else { 1 };
                        turn.now >= t + patience * turn.hz
                    })
            })
            .take(24)
            .collect();
        let mut surplus = [0_usize; 4];
        for i in 0..4 {
            surplus[i] = at_work[i].saturating_sub(want[i] + 1 + n / 30);
        }
        // Early sheep and carcasses: the Steward never hunts, so hunters are called to them.
        if age == Age::Dark && !game.is_empty() {
            let hunting = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
            let wanted = if n < 7 { n.min(4) } else { 6 };
            let mut free: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && v.state.hunt_target.is_none()
                        && job(v) != Some(R::Wood)
                        && v.state.carried.is_none_or(|c| c.amount < 4)
                        && !matches!(
                            v.state.task,
                            UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                        )
                })
                .collect();
            free.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), game[0].1), v.id()));
            for v in free.into_iter().take(wanted.saturating_sub(hunting).min(3)) {
                let g = &game[0];
                let (id, size) = (g.0, g.2);
                if size == 8 && hunting < 5 {
                    break;
                }
                *self.work.chases.entry(id).or_insert(0) += 1;
                busy.insert(v.id());
                self.send(turn, Order::Hunt { units: vec![v.id()], animal: id }, Ask::Animal(id));
            }
        }
        if self.due("shift", turn.now, 8 * turn.hz) {
            let mut moved = 0;
            let short: usize = (0..4).map(|i| want[i].saturating_sub(at_work[i])).sum();
            for v in villagers {
                if moved >= short.min(2 + n / 30) {
                    break;
                }
                let Some(r) = job(v) else { continue };
                let i = index(r);
                if surplus[i] > 0
                    && !busy.contains(&v.id())
                    && v.state.hunt_target.is_none()
                    && v.state.carried.is_none_or(|c| c.amount <= 3)
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                {
                    surplus[i] -= 1;
                    at_work[i] -= 1;
                    moved += 1;
                    hands.push(v);
                }
            }
        }
        if hands.is_empty() {
            return;
        }
        for i in 0..4 {
            want[i] = want[i].max(1);
        }

        let depots: Vec<(B, TileCoord)> = buildings
            .iter()
            .filter(|b| {
                b.complete() && matches!(b.kind(), B::TownCenter | B::LumberCamp | B::MiningCamp | B::Mill)
            })
            .map(|b| (b.kind(), b.center()))
            .collect();
        // Open nodes beside our drop-offs, for each kind.
        let mut spots: [Vec<(u64, TileCoord, i64, usize)>; 4] = Default::default();
        for i in 0..4 {
            let kind = KINDS[i];
            let camp = match kind {
                R::Food => B::Mill,
                R::Wood => B::LumberCamp,
                _ => B::MiningCamp,
            };
            for (b, at) in &depots {
                if *b != camp && *b != B::TownCenter {
                    continue;
                }
                let mut nodes = world.resources_in(Some(kind), around(*at, 9));
                nodes.retain(|r| !self.bad_nodes.contains_key(&r.id) && !world.known_water(r.tile));
                nodes.sort_by_key(|r| (distance_squared(*at, r.tile), r.id));
                for r in nodes.into_iter().take(20) {
                    if self.approach(turn, home, r.tile) && !spots[i].iter().any(|s| s.0 == r.id) {
                        let used = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                            .iter()
                            .filter_map(|d| crowd.get(&TileCoord::new(r.tile.x + d.0, r.tile.y + d.1)))
                            .sum();
                        spots[i].push((r.id, r.tile, distance_squared(*at, r.tile), used));
                    }
                }
            }
        }

        let mut orders = 0;
        for v in hands {
            if orders >= 14 {
                break;
            }
            let from = v.tile();
            // The kinds, the most wanted first.
            let mut kinds: Vec<usize> = (0..4).collect();
            kinds.sort_by_key(|i| (at_work[*i] * 100 / want[*i].max(1), *i));
            let mut done = false;
            for i in kinds {
                if i == 3 && share[3] == 0 {
                    continue;
                }
                if i == 0 {
                    if let Some(g) = game.iter_mut().find(|g| {
                        let room = if g.2 == 8 { 8 } else { 6 };
                        g.3 < room && near(g.1, from, 30)
                    }) {
                        g.3 += 1;
                        *self.work.chases.entry(g.0).or_insert(0) += 1;
                        let id = g.0;
                        let order = Order::Hunt { units: vec![v.id()], animal: id };
                        self.send(turn, order, Ask::Animal(id));
                        done = true;
                    } else {
                        let field = lonely
                            .iter()
                            .enumerate()
                            .filter(|(_, f)| near(f.1, from, 45))
                            .min_by_key(|(_, f)| (distance_squared(f.1, from), f.0))
                            .map(|(at, f)| (at, f.0));
                        if let Some((at, farm)) = field {
                            lonely.swap_remove(at);
                            self.bad_targets.insert(farm, turn.now + 15 * turn.hz);
                            let order = Order::Farm { unit: v.id(), farm };
                            self.send(turn, order, Ask::Animal(farm));
                            done = true;
                        }
                    }
                }
                if !done {
                    let room = if i == 1 { 2 } else { 4 };
                    let best = spots[i]
                        .iter_mut()
                        .filter(|s| s.3 < room)
                        .min_by_key(|s| (distance_squared(s.1, from) + 6 * s.2, s.0));
                    if let Some(s) = best
                        && (near(s.1, from, 60) || at_work[i] * 2 < want[i])
                    {
                        s.3 += 1;
                        let resource = s.0;
                        self.send(turn, Order::Gather { unit: v.id(), resource }, Ask::Node(resource));
                        done = true;
                    }
                }
                if done {
                    at_work[i] += 1;
                    orders += 1;
                    busy.insert(v.id());
                    break;
                }
            }
            // Nothing beside any drop-off: the nearest tree or mine, however far.
            if !done && v.idle() {
                let node = [R::Wood, R::Gold, R::Food].into_iter().find_map(|kind| {
                    let mut nodes = world.resources_in(Some(kind), around(from, 45));
                    nodes.retain(|r| !self.bad_nodes.contains_key(&r.id) && !world.known_water(r.tile));
                    nodes.sort_by_key(|r| (distance_squared(r.tile, from), r.id));
                    nodes
                        .into_iter()
                        .take(24)
                        .find(|r| world.land_reachable(from, toward(r.tile, from, 2)) || near(r.tile, from, 3))
                });
                if let Some(node) = node {
                    orders += 1;
                    let order = Order::Gather { unit: v.id(), resource: node.id };
                    self.send(turn, order, Ask::Node(node.id));
                }
            }
        }
    }
}
