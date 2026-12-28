//! Work on the land: fields, camps, crews, sites, hunting, and the ways out of a bad start.
//! (From Harvest Ledger, r2_024, with the fixes of r3_061 and r3_127. New here: no dry building on
//! a ford, r3_135, and no animal that draws the same Villagers for ever, r3_126.)
use super::{Ai, Ask, Turn, around, gap, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R,
    TileCoord, Unit, UnitKind as U, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

type Busy = BTreeSet<EntityId>;

impl Ai {
    /// Give the first Castle its own crew: the Steward normally has no drop-off on stone.
    pub(super) fn quarry(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("quarry", turn.now, 8 * turn.hz) {
            return;
        }
        let world = turn.world;
        let miners = villagers.iter().filter(|v| v.state.gathering == Some(R::Stone)).count();
        let wanted = if villagers.len() < 65 { 4 } else { 7 };
        if miners >= wanted {
            return;
        }
        let depots: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::TownCenter | B::MiningCamp))
            .map(Building::center)
            .collect();
        let mut nodes = world.resources_in(Some(R::Stone), around(home, 42));
        nodes.retain(|n| {
            !self.bad_nodes.contains_key(&n.id)
                && !self.known.values().any(|k| near(n.tile, k.center(), 16))
                && approach(turn, home, n.tile)
        });
        nodes.sort_by_key(|n| {
            let d = depots.iter().map(|b| distance_squared(*b, n.tile)).min().unwrap_or(1000);
            (d > 49, distance_squared(n.tile, home) + d * 2, n.id)
        });
        let Some(node) = nodes.first() else { return };
        if !depots.iter().any(|b| near(*b, node.tile, 7)) && turn.bank.wood >= 125 {
            self.build(turn, B::MiningCamp, node.tile, 4, 3, villagers, busy);
            return;
        }
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && (v.idle() || v.state.gathering == Some(R::Wood))
                    && v.state.carried.is_none_or(|c| c.amount < 4)
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
            })
            .collect();
        hands.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), node.tile), v.id()));
        for (i, v) in hands.into_iter().take((wanted - miners).min(2)).enumerate() {
            let n = &nodes[i % nodes.len()];
            busy.insert(v.id());
            self.send(turn, Order::Gather { unit: v.id(), resource: n.id }, Ask::Node(n.id));
        }
    }

    /// A coast with little to eat on land: a Dock and boats feed the town.
    pub(super) fn coast(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        fed: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let world = turn.world;
        let has = |kind: B| buildings.iter().any(|b| b.kind() == kind);
        if world.seconds() > 2400 || !has(B::House) {
            return;
        }
        let (land, sea) = self.wild_food(turn, home);
        if sea < 300 || (land >= 700 && !self.starving) {
            return;
        }
        if !has(B::Dock) {
            if !has(B::Mill) && !self.starving || (fed > villagers.len() * 10 && !self.lean) {
                return;
            }
            let fish = world
                .resources_in(Some(R::Food), around(home, 32))
                .into_iter()
                .filter(|n| world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(fish) = fish {
                self.build(turn, B::Dock, fish.tile, 9, 3, villagers, busy);
            }
            return;
        }
        let boats = world.my_units(Some(U::FishingShip)).len();
        let fleet = if self.tight || (!has(B::Market) && self.start.wood < 1300) { 1 } else if self.woodless || !has(B::Barracks) { 3 } else { 6 };
        for dock in buildings.iter().filter(|b| b.kind() == B::Dock && b.idle()) {
            if boats < fleet {
                let cost = turn.unit_cost(U::FishingShip);
                if turn.pay(cost) {
                    let order = Order::Train { building: dock.id(), kind: U::FishingShip };
                    self.send(turn, order, Ask::Other("boat"));
                } else if boats < 3 {
                    turn.save(cost);
                }
            }
        }
    }

    pub(super) fn is_deadly(&self, at: TileCoord) -> bool {
        self.deadly.iter().any(|(d, _)| near(*d, at, 18))
    }

    /// A place far from every town where four Villagers fell and no guard stands is given up for
    /// ten minutes: its camps are pulled down, because the Steward sends the next ones along the
    /// same road, and whoever is still there comes home to the trees beside the town.
    pub(super) fn give_up(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if self.graves.len() < 4 || !self.due("give up", turn.now, 3 * turn.hz) {
            return;
        }
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        let outside = |at: TileCoord| !towns.iter().any(|t| near(*t, at, 22));
        let spot = self
            .graves
            .iter()
            .map(|(_, at)| *at)
            .filter(|at| outside(*at) && !self.is_deadly(*at))
            .find(|at| self.graves.iter().filter(|(_, g)| near(*g, *at, 12)).count() >= 4);
        let world = turn.world;
        if let Some(at) = spot {
            let guards = world
                .my_units(None)
                .iter()
                .filter(|u| u.is_military() && near(u.tile(), at, 16))
                .count();
            if guards >= 12 {
                return;
            }
            self.deadly.push((at, turn.now + 600 * turn.hz));
            let camps: Vec<EntityId> = buildings
                .iter()
                .filter(|b| {
                    matches!(b.kind(), B::LumberCamp | B::MiningCamp)
                        && near(b.center(), at, 20)
                        && outside(b.center())
                })
                .map(Building::id)
                .collect();
            eprintln!("{}s gives up {at:?} and {} camps", world.seconds(), camps.len());
            if !camps.is_empty() {
                self.send(turn, Order::Delete { entities: camps }, Ask::Other("give up"));
            }
        }
        let Some(home) = self.home else { return };
        if self.deadly.is_empty() {
            return;
        }
        let mut trees = world.resources_in(Some(R::Wood), around(home, 30));
        trees.retain(|n| !self.bad_nodes.contains_key(&n.id) && !self.is_deadly(n.tile));
        trees.retain(|n| approach(turn, home, n.tile));
        trees.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
        let lost: Vec<EntityId> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id()) && outside(v.tile()) && self.is_deadly(v.tile())
            })
            .map(Unit::id)
            .take(12)
            .collect();
        for (i, unit) in lost.into_iter().enumerate() {
            if !self.due_unit(unit, turn.now, 20 * turn.hz) {
                continue;
            }
            busy.insert(unit);
            if let Some(tree) = trees.get(i / 2) {
                self.send(turn, Order::Gather { unit, resource: tree.id }, Ask::Node(tree.id));
            } else {
                let to = self.standable(world, toward(home, self.deadly[0].0, 6));
                self.send(turn, Order::Move { unit, to }, Ask::Goal(to));
            }
        }
    }

    /// Nothing eaten for a minute: whoever walks after food he never reaches cuts wood instead.
    pub(super) fn rescue(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], busy: &mut Busy) {
        if !self.due("rescue", turn.now, 30 * turn.hz) {
            return;
        }
        for v in villagers.iter().filter(|v| {
            v.state.task == UnitTask::Moving
                && v.state.gathering == Some(R::Food)
                && v.state.hunt_target.is_none()
        }) {
            let mut trees = turn.world.resources_in(Some(R::Wood), around(v.tile(), 14));
            trees.retain(|n| !self.bad_nodes.contains_key(&n.id));
            if let Some(tree) =
                trees.iter().min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id))
            {
                busy.insert(v.id());
                let order = Order::Gather { unit: v.id(), resource: tree.id };
                self.send(turn, order, Ask::Node(tree.id));
            }
        }
    }

    /// Nothing at all comes in for a minute: the town has built itself in. Away with foundations
    /// nobody reaches, then with a House, and every hand to another tree.
    pub(super) fn break_out(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let world = turn.world;
        let earned = eco.state.recent_deliveries.iter().map(|d| *d as usize).sum::<usize>();
        if world.seconds() < 200 || earned > 0 || villagers.is_empty() {
            self.barren_since = turn.now;
            return;
        }
        if turn.now < self.barren_since + 60 * turn.hz
            || !self.due("break out", turn.now, 40 * turn.hz)
        {
            return;
        }
        let from = villagers[0].tile();
        self.escapes += 1;
        let mut gone: Vec<EntityId> =
            buildings.iter().filter(|b| !b.complete()).map(Building::id).collect();
        if gone.is_empty() && self.escapes <= 5 {
            gone = buildings
                .iter()
                .filter(|b| b.kind() == B::House)
                .min_by_key(|b| (distance_squared(b.center(), from), b.id()))
                .map(|b| vec![b.id()])
                .unwrap_or_default();
        }
        eprintln!("{}s nothing comes in at {home:?}, {} make way", world.seconds(), gone.len());
        if !gone.is_empty() {
            self.send(turn, Order::Delete { entities: gone }, Ask::Other("make way"));
        }
        for v in villagers {
            let mut trees = world.resources_in(Some(R::Wood), around(v.tile(), 12));
            trees.retain(|n| !self.bad_nodes.contains_key(&n.id));
            let tree = trees.iter().min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id));
            if let Some(tree) = tree {
                busy.insert(v.id());
                let order = Order::Gather { unit: v.id(), resource: tree.id };
                self.send(turn, order, Ask::Node(tree.id));
                self.bad_nodes.insert(tree.id, turn.now + 90 * turn.hz);
            }
        }
    }

    /// A town on an islet or a shelf: the shortest bridge to ground nobody can walk to is laid
    /// as soon as no House finds a place.
    pub(super) fn open_up(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let bridges = buildings.iter().filter(|b| b.kind() == B::Bridge);
        if bridges.clone().any(|b| !b.complete())
            || bridges.count() >= 4
            || !self.due("open up", turn.now, 12 * turn.hz)
        {
            return;
        }
        let world = turn.world;
        let (w, h) = world.map_size();
        let mut spans: Vec<(i32, TileCoord, TileCoord)> = Vec::new();
        const DIRS: [(i32, i32); 16] = [
            (1, 0),
            (1, 1),
            (0, 1),
            (-1, 1),
            (-1, 0),
            (-1, -1),
            (0, -1),
            (1, -1),
            (2, 1),
            (1, 2),
            (-1, 2),
            (-2, 1),
            (-2, -1),
            (-1, -2),
            (1, -2),
            (2, -1),
        ];
        for (dx, dy) in DIRS {
            for dist in [24, 48, 80] {
                let goal = TileCoord::new(
                    (home.x + dx * dist).clamp(1, w - 2),
                    (home.y + dy * dist).clamp(1, h - 2),
                );
                if world.land_known(home) && world.land_reachable(home, goal) {
                    continue;
                }
                let Some(bank) = world.land_frontier(home, goal) else { continue };
                if !world.land_known(bank) || !world.land_reachable(home, bank) {
                    continue;
                }
                for offset in [0, 1, -1, 2, -2] {
                    let at = TileCoord::new(bank.x + dy * offset, bank.y + dx * offset);
                    if world.passable(at) != Some(true) || !world.land_reachable(home, at) {
                        continue;
                    }
                    if let Some((from, to)) = world.find_bridge_site(at, goal)
                        && !world.land_reachable(home, to)
                    {
                        spans.push(((from.x - to.x).abs() + (from.y - to.y).abs(), from, to));
                    }
                }
            }
        }
        spans.sort_unstable();
        spans.dedup();
        spans.retain(|(_, from, _)| !self.bad_sites.iter().any(|(b, _)| b == from));
        eprintln!(
            "{}s boxed in with {} Villagers, {} spans",
            world.seconds(),
            villagers.len(),
            spans.len()
        );
        if spans.is_empty() {
            return;
        }
        let (_, from, to) = spans[self.spans % spans.len().min(12)];
        self.spans += 1;
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && (!world.land_known(v.tile()) || world.land_reachable(v.tile(), from))
            })
            .collect();
        hands.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(4).map(|v| v.id()).collect();
        if !builders.is_empty() {
            busy.extend(builders.iter().copied());
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
        }
    }

    /// How many fields: the hands that food needs, less those whom reachable wild food feeds.
    pub(super) fn farms_wanted(
        &mut self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        age: Age,
        saving: bool,
    ) -> usize {
        if self.starving {
            return (count * 2 / 3).max(2);
        }
        if (count < 12 && !(self.lean && count >= 8)) || turn.bank.food > 6000 {
            return 0;
        }
        let (wild, _) = self.wild_food(turn, home);
        let fed = (wild / if self.lean { 350 } else { 90 }).min(14) as usize;
        // Swordsmen eat: five parts of food to two of gold.
        let share = match age {
            Age::Dark => 50,
            Age::Feudal if turn.bank.food > 700 && !saving => 40,
            Age::Feudal => 52,
            _ if turn.bank.food > 3000 => 34,
            _ => 56,
        };
        (count * share / 100).saturating_sub(fed).max(if self.lean { 5 } else { 0 })
    }

    /// One more field beside a Mill or Town Center with room, or a Mill when all are full.
    pub(super) fn field(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let open = buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        if open >= 3 + villagers.len() / 60
            || !buildings.iter().any(|b| b.kind() == B::Mill && b.complete())
        {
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
        if self.no_site.get(&B::Farm).is_some_and(|t| *t > turn.now) { return; }
        if turn.bank.wood < turn.building_cost(B::Farm).wood {
            turn.save(turn.building_cost(B::Farm));
            return;
        }
        let avoid: Vec<_> = self.bad_sites.iter().map(|(p,_)| *p).collect();
        let place = drops.iter().filter(|d| !self.bad_goals.contains_key(*d))
            .filter_map(|d| {
                let site=turn.world.find_build_site(B::Farm,*d,10,0,&avoid)?;
                let walk = villagers.iter().filter(|v| !busy.contains(&v.id()))
                    .map(|v|distance_squared(v.tile(),site)).min().unwrap_or(900);
                Some((distance_squared(site,*d)*4 + walk.min(900),*d))
            }).take(6).min();
        if let Some((_,at)) = place {
            let before = self.no_site.get(&B::Farm).copied().unwrap_or(0);
            if !self.build(turn, B::Farm, at, 7, 1, villagers, busy)
                && before <= turn.now
                && self.no_site.get(&B::Farm).is_some_and(|t| *t > turn.now + 5 * turn.hz)
            {
                // No room here for a while: look beside the next one.
                self.bad_goals.insert(at, turn.now + 90 * turn.hz);
                self.no_site.remove(&B::Farm);
            }
            return;
        }
        let mills = buildings.iter().filter(|b| b.kind() == B::Mill).count();
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if mills < 2 + plots.len()/5 && mills < 3 + 4 * towns.len()
            && !buildings.iter().any(|b| b.kind() == B::Mill && !b.complete())
        {
            const RING: [(i32, i32); 8] =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let tick = (turn.now / (6 * turn.hz)) as usize;
            let d = RING[tick % RING.len()];
            let town = towns.get(tick / RING.len() % towns.len().max(1)).copied().unwrap_or(home);
            let at = TileCoord::new(town.x + d.0, town.y + d.1);
            self.build(turn, B::Mill, at, 8, 1, villagers, busy);
        }
    }

    /// When little wood comes in, the next Lumber Camp is paid first, at a real forest away from
    /// the enemy, in every decision until it stands.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn wood_line(
        &mut self,
        turn: &mut Turn<'_>,
        income: usize,
        home: TileCoord,
        count: usize,
        stock: u32,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
        // One foundation nobody reaches must not forbid all other camps.
        let open = camps.iter().filter(|b| !b.complete()).count();
        // A grown realm eats wood, but one camp for fourteen hands is enough: more of them were
        // Barracks that nobody built.
        let grown = count >= 120;
        if count < 13
            || (count >= 60 && !self.woodless && camps.len() * 14 > count)
            || camps.is_empty()
            || open > count / 45
            || income >= count * if grown { 6 } else { 3 }
            || stock > if grown { 900 } else { 400 }
        {
            return;
        }
        if self.due("grove", turn.now, if count < 40 { 4 } else { 9 } * turn.hz) {
            self.grove = self.next_grove(turn, home, count, &camps, buildings, 0);
            // The near woods are gone: others cut forests a hundred tiles away.
            if self.grove.is_none()
                && (self.woodless || grown && stock < 200)
                && self.due("far grove", turn.now, 30 * turn.hz)
            {
                self.grove = self.next_grove(turn, home, count, &camps, buildings, 110);
            }
        }
        if let Some(at) = self.grove
            && self.build(turn, B::LumberCamp, at, 5, 4, villagers, busy)
        {
            self.grove = None;
        }
    }

    /// Whether a camp of ours still has trees, or a place for a new one is known. The trees round
    /// the first town are always felled in the end: that alone does not make a realm treeless.
    pub(super) fn has_forest(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        buildings: &[Building],
    ) -> bool {
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
        let standing = |c: &&Building| {
            let trees = turn.world.resources_in(Some(R::Wood), around(c.center(), 7));
            trees.iter().filter(|t| self.stumps.get(&t.id).is_none_or(|n| *n < 3)).count() >= 6
        };
        camps.iter().any(standing)
            || self.next_grove(turn, home, count, &camps, buildings, 0).is_some()
            || self.next_grove(turn, home, count, &camps, buildings, 110).is_some()
    }

    /// The best forest without a camp, seen from ANY of our towns.
    fn next_grove(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        camps: &[&Building],
        buildings: &[Building],
        far: i32,
    ) -> Option<TileCoord> {
        let world = turn.world;
        let mut towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if towns.is_empty() {
            towns.push(home);
        }
        let dry = self.woodless || self.start.wood < 600;
        let reach = far.max(if dry { 64 } else { 48 });
        // Each tree once, however many towns see it.
        let mut trees: BTreeMap<u64, (TileCoord, u32)> = BTreeMap::new();
        for town in towns.iter().take(if far > 0 { 2 } else { 6 }) {
            for t in world.resources_in(Some(R::Wood), around(*town, reach)) {
                if self.stumps.get(&t.id).is_none_or(|n| *n < 3) {
                    trees.insert(t.id, (t.tile, u32::from(t.remaining)));
                }
            }
        }
        let mut cells: BTreeMap<(i32, i32), (usize, u32, TileCoord, i64)> = BTreeMap::new();
        let mut stands = vec![0_usize; camps.len()];
        for (tile, left) in trees.values() {
            for (n, camp) in camps.iter().enumerate() {
                stands[n] += usize::from(near(camp.center(), *tile, 7));
            }
            let away = towns.iter().map(|t| distance_squared(*t, *tile)).min().unwrap_or(0);
            let cell = (tile.x.div_euclid(7), tile.y.div_euclid(7));
            let entry = cells.entry(cell).or_insert((0, 0, *tile, away));
            entry.0 += 1;
            entry.1 += left;
            if (away, *tile) < (entry.3, entry.2) {
                (entry.2, entry.3) = (*tile, away);
            }
        }
        // A camp that still has its forest needs hands, not a neighbour.
        let rich = stands.iter().filter(|n| **n >= 6).count();
        let thin = self.start.wood < 2600 && camps.len() < 2 && count >= 18;
        if (rich * 14 > count || (rich * 9 > count && !self.woodless)) && !thin {
            return None;
        }
        let few = if dry { 2 } else { 6 };
        let apart = if dry { 6 } else { 9 };
        // A small town has nobody to guard a camp at a neighbour's door: thirty Villagers died one
        // by one on the road to such a camp (s0056-00).
        let shy = if count < 60 { 36 } else if dry { 20 } else { 24 };
        let mut spots: Vec<(i64, TileCoord)> = cells
            .into_values()
            .filter(|(size, _, at, _)| {
                *size >= few
                    && !self.is_deadly(*at)
                    && !camps.iter().any(|c| near(c.center(), *at, apart))
                    && !self.known.values().any(|k| near(k.center(), *at, shy))
            })
            // A big forest is worth a walk of some tiles more.
            .map(|(_, left, at, away)| (away - i64::from(left.min(3000)) / 12, at))
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(24).map(|(_, at)| at).find(|at| approach(turn, home, *at))
    }

    /// Gold income grows with the number of fields we hold, not with miners.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn gold_line(
        &mut self,
        turn: &mut Turn<'_>,
        stock: u32,
        income: usize,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::MiningCamp).collect();
        if count < 40
            || stock > 900
            || income > count * if self.dry { 14 } else { 6 }
            || camps.iter().filter(|b| !b.complete()).count() > count / 90
            || camps.len() >= (count / if self.dry { 9 } else { 14 }).clamp(2, 16)
        {
            return;
        }
        let world = turn.world;
        if self.due("lode", turn.now, 12 * turn.hz) {
            let towns: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.kind() == B::TownCenter && b.complete())
                .map(Building::center)
                .collect();
            let far = |tile: TileCoord| {
                towns.iter().map(|t| distance_squared(*t, tile)).min().unwrap_or(0)
            };
            // From EVERY town: a realm of seven towns once lived on the two mines of its first.
            let mut veins = world.resources_in(Some(R::Gold), around(home, 85));
            for town in towns.iter().filter(|t| !near(**t, home, 40)) {
                veins.extend(world.resources_in(Some(R::Gold), around(*town, 45)));
            }
            let mut veins: Vec<(i64, u64, TileCoord)> = veins
                .into_iter()
                .filter(|n| !camps.iter().any(|b| near(b.center(), n.tile, 8)))
                .map(|n| (far(n.tile), n.id, n.tile))
                .collect();
            veins.sort_unstable();
            veins.dedup();
            self.lode = veins.into_iter().map(|(_, _, at)| at).find(|at| {
                !self.known.values().any(|k| near(k.center(), *at, 22))
                    && !self.is_deadly(*at)
                    && !self.bad_sites.iter().any(|(t, _)| near(*t, *at, 3))
                    && approach(turn, home, *at)
            });
        }
        if let Some(at) = self.lode {
            self.build(turn, B::MiningCamp, at, 4, 5, villagers, busy);
        }
    }

    /// A field without a farmer is 60 wood thrown away: with little food in store, some
    /// woodcutters and idle hands go to empty fields.
    pub(super) fn reap(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("reap", turn.now, 4 * turn.hz) {
            return;
        }
        let fields: Vec<(EntityId, TileCoord)> = buildings
            .iter()
            .filter(|b| {
                b.kind() == B::Farm && b.complete() && !self.bad_targets.contains_key(&b.id())
            })
            .map(|b| (b.id(), b.center()))
            .collect();
        // A hunter or a Villager walking across the map does not tend every field.
        // Count only hands actually at a field, including the short harvest walk home.
        let farmers: Vec<TileCoord> = villagers
            .iter()
            .filter(|v| {
                fields.iter().any(|(_, at)| {
                    (v.state.task == UnitTask::Farming && near(v.tile(), *at, 12))
                        || (v.state.gathering == Some(R::Food)
                            && v.state.hunt_target.is_none()
                            && v.state.task != UnitTask::Gathering
                            && near(v.tile(), *at, 8))
                })
            })
            .map(Unit::tile)
            .collect();
        let hewers = villagers.iter().filter(|v| v.state.gathering == Some(R::Wood)).count();
        let mut spare = hewers.saturating_sub(villagers.len() / 4);
        // Farmers on their way to the Mill count for some field: only the surplus is empty.
        let empty = fields.len().saturating_sub(farmers.len());
        let lonely: Vec<(EntityId, TileCoord)> = fields
            .into_iter()
            .filter(|(_, at)| !farmers.iter().any(|f| near(*f, *at, 12)))
            .take(empty.min(3))
            .collect();
        for (farm, at) in lonely {
            let hand = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && (v.idle() || spare > 0 && v.state.gathering == Some(R::Wood))
                        && v.state.carried.is_none_or(|c| c.amount <= 3)
                        && near(v.tile(), at, 30)
                })
                .min_by_key(|v| (!v.idle(), distance_squared(v.tile(), at), v.id()));
            let Some(v) = hand else { continue };
            spare = spare.saturating_sub(usize::from(!v.idle()));
            busy.insert(v.id());
            // Nobody else is sent there while he walks; a refusal blocks it for longer.
            self.bad_targets.insert(farm, turn.now + 20 * turn.hz);
            self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Animal(farm));
        }
    }

    /// Nobody earns while walking across the whole valley. Bring unloaded strays back to an
    /// empty field or a free resource tile beside one of our own nearby drop-offs.
    pub(super) fn leash(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let pause = if villagers.len() < 60 { 3 } else { 6 };
        if villagers.len() < 9 || !self.due("leash", turn.now, pause * turn.hz) {
            return;
        }
        let world = turn.world;
        let mut towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if towns.is_empty() {
            towns.push(home);
        }
        let posts: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::Mill)
                    && towns.iter().any(|t| near(*t, b.center(), 52))
            })
            .map(Building::center)
            .collect();
        let mut strays: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                let at = v.tile();
                !busy.contains(&v.id())
                    && !(self.woodless && v.state.gathering == Some(R::Wood))
                    && matches!(v.state.task, UnitTask::Moving | UnitTask::Gathering)
                    && v.state.gathering.is_some()
                    && v.state.hunt_target.is_none()
                    && v.state.carried.is_none_or(|c| c.amount <= 4)
                    && !towns.iter().any(|t| near(*t, at, 22))
                    && !posts.iter().any(|p| near(*p, at, 11))
                    && !(v.state.task == UnitTask::Moving
                        && towns.iter().any(|t| {
                            posts.iter().any(|p| gap(*t, at) + gap(at, *p) < gap(*t, *p) + 5.0)
                        }))
            })
            .collect();
        // What follows looks at every tree beside every camp: only for somebody astray.
        if strays.is_empty() {
            return;
        }
        strays.sort_by_key(|v| {
            let away = towns.iter().map(|t| distance_squared(*t, v.tile())).min().unwrap_or(0);
            (std::cmp::Reverse(away), v.id())
        });
        let mut fields: Vec<(EntityId, TileCoord)> = buildings
            .iter()
            .filter(|b| b.kind() == B::Farm && b.complete() && !self.bad_target(b.id()))
            .map(|b| (b.id(), b.center()))
            .filter(|(_, at)| {
                !villagers.iter().any(|v| {
                    (v.state.task == UnitTask::Farming && near(v.tile(), *at, 12))
                        || (v.state.gathering == Some(R::Food)
                            && v.state.hunt_target.is_none()
                            && v.state.task != UnitTask::Gathering
                            && near(v.tile(), *at, 8))
                })
            })
            .collect();
        let mut spots: Vec<(u64, TileCoord, R)> = Vec::new();
        for b in buildings.iter().filter(|b| {
            b.complete() && matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::TownCenter)
        }) {
            let at = b.center();
            if b.kind() != B::TownCenter && !posts.contains(&at) {
                continue;
            }
            for (kind, room) in [(R::Wood, 2), (R::Gold, 5)] {
                let mut nodes = world.resources_in(Some(kind), around(at, 8));
                nodes.sort_by_key(|n| (distance_squared(at, n.tile), n.id));
                let crew: Vec<TileCoord> = villagers
                    .iter()
                    .filter(|v| v.state.gathering == Some(kind) && near(v.tile(), at, 13))
                    .map(Unit::tile)
                    .collect();
                let free = nodes.iter().filter(|n| {
                    !self.bad_nodes.contains_key(&n.id)
                        && crew.iter().filter(|c| near(**c, n.tile, 2)).count() < room
                        && approach(turn, home, n.tile)
                });
                spots.extend(free.take(4).map(|n| (n.id, n.tile, kind)));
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

    /// The Steward moves busy workers only under extreme imbalance. Count actual jobs, then take
    /// unloaded hands from a surplus crew to the nearest working drop-off with a free tile.
    pub(super) fn crews(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let n = villagers.len();
        if n < 7 || !self.due("crew", turn.now, if n < 80 { 4 } else { 6 } * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let dark = eco.age() == Age::Dark;
        let castle = eco.age() >= Age::Castle;
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        let jobs = |r| villagers.iter().filter(|v| v.state.gathering == Some(r)).count();
        let wood = jobs(R::Wood);
        let gold = jobs(R::Gold);
        let timber = if self.dry {
            n / 12
        } else if s.wood > 800 {
            n / 6
        } else if dark {
            n / 3
        } else if debt || s.wood < 230 {
            n * 42 / 100
        } else {
            n * 30 / 100
        };
        let ore = if dark || s.gold > 1000 {
            0
        } else if self.dry {
            (n * 45 / 100).min(self.gold_room.max(5))
        } else if castle && s.gold > 600 && s.food < 700 && self.purse == 0 {
            // Gold beside an empty larder arms nobody.
            n / 14
        } else if s.gold > 430 {
            n / 9
        } else if castle {
            (n * 22 / 100).min(self.gold_room.max(5))
        } else {
            (n / 6).min(self.gold_room.max(5))
        };
        let (timber, ore) = match self.course {
            // The plan of the town, and nobody runs to and fro for a hand more or less.
            Some(c) if castle => {
                let ore = ((n as f64 * c.gold) as usize).min(self.gold_room.max(5));
                let timber = if s.wood > 2500 { n / 25 } else { (n as f64 * c.wood) as usize };
                (timber, ore)
            }
            _ => (timber, ore),
        };
        let logs = eco.state.recent_deliveries[1] as usize;
        let pinch = s.wood < 200 && logs < n * 4;
        let (kind, short) = if wood < timber && (pinch || wood + 2 < timber || gold >= ore) {
            (R::Wood, timber - wood)
        } else if gold < ore {
            (R::Gold, ore - gold)
        } else {
            return;
        };
        let (camp, room) =
            if kind == R::Wood { (B::LumberCamp, 2) } else { (B::MiningCamp, 5) };
        let world = turn.world;
        let crowd = |tile: TileCoord| {
            villagers
                .iter()
                .filter(|v| v.state.gathering == Some(kind) && near(v.tile(), tile, 2))
                .count()
        };
        let open = |tile: TileCoord, from: TileCoord| {
            !world.land_known(from)
                || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                    let beside = TileCoord::new(tile.x + d.0, tile.y + d.1);
                    world.passable(beside) == Some(true) && world.land_reachable(from, beside)
                })
        };
        let Some(home) = self.home else { return };
        let mut spots = Vec::new();
        for b in buildings
            .iter()
            .filter(|b| b.complete() && (b.kind() == camp || b.kind() == B::TownCenter))
            .rev()
            .take(24)
        {
            let at = b.center();
            let mut nodes = world.resources_in(Some(kind), around(at, 9));
            nodes.retain(|r| !self.bad_nodes.contains_key(&r.id));
            nodes.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
            let free =
                nodes.into_iter().take(24).filter(|r| crowd(r.tile) < room && open(r.tile, home));
            for r in free.take(3) {
                spots.push((r, distance_squared(at, r.tile)));
            }
        }
        if (spots.is_empty() || pinch && logs < 30) && (pinch || kind == R::Gold && s.gold < 100) {
            // With less than a camp's cost in stock, bring in the first loads from farther away.
            let mut nodes = world.resources_in(Some(kind), around(home, 45));
            nodes.retain(|node| !self.bad_nodes.contains_key(&node.id) && !self.is_deadly(node.tile));
            nodes.sort_by_key(|r| (distance_squared(home, r.tile), r.id));
            // The last planks for a Market are worth any walk.
            if nodes.is_empty() && kind == R::Wood && self.tight {
                nodes = world.resources_in(Some(kind), around(home, 120));
                nodes.retain(|node| !self.bad_nodes.contains_key(&node.id));
                nodes.sort_by_key(|r| (distance_squared(home, r.tile), r.id));
            }
            for r in nodes.into_iter().take(64) {
                if open(r.tile, home) {
                    spots.push((r, 0));
                    if spots.len() >= 12 {
                        break;
                    }
                }
            }
        }
        if spots.is_empty() {
            return;
        }
        let glut = s.gold > 1000 && s.wood < 200;
        for _ in 0..short.min(4) {
            let candidate = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && (v.state.hunt_target.is_none() || pinch && s.food > 320)
                        && v.state.carried.is_none_or(|c| c.amount <= 3)
                        && (v.idle()
                            || (v.state.task != UnitTask::Farming
                                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                                && match v.state.gathering {
                                    Some(R::Gold) => kind != R::Gold && (gold > ore + 1 || glut),
                                    Some(R::Wood) => kind != R::Wood && wood > timber + 1,
                                    Some(R::Food) => s.food > 350 || (pinch && wood < n / 4),
                                    Some(R::Stone) => s.stone >= 700 || pinch,
                                    _ => false,
                                }))
                })
                .flat_map(|v| {
                    spots.iter().map(move |(r, d)| {
                        let idle = if v.idle() { 0 } else { 100 };
                        (distance_squared(v.tile(), r.tile) + 3 * d + idle, v.id(), r.id)
                    })
                })
                .min();
            let Some((score, unit, resource)) = candidate else { break };
            if score > 1600 && !pinch {
                break;
            }
            busy.insert(unit);
            self.send(turn, Order::Gather { unit, resource }, Ask::Node(resource));
        }
        if kind == R::Wood {
            // The next pair gets another tree, also while this one is still on the way.
            for (r, _) in spots.iter().take(2) {
                self.bad_nodes.insert(r.id, turn.now + 25 * turn.hz);
            }
        }
    }

    /// Somebody goes back to every foundation that made no progress for a while.
    pub(super) fn finish_foundations(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("foundations", turn.now, 12 * turn.hz) {
            return;
        }
        let mut progress = BTreeMap::new();
        for b in buildings.iter().filter(|b| !b.complete() && b.kind() != B::FishTrap) {
            let at = b.state.progress_permille;
            progress.insert(b.id(), at);
            if self.progress.get(&b.id()) != Some(&at) {
                continue;
            }
            let hands = if matches!(b.kind(), B::TownCenter | B::Castle) { 3 } else { 1 };
            let mut builders = Vec::new();
            for _ in 0..hands {
                if let Some(v) = free_hand(villagers, b.center(), busy) {
                    busy.insert(v.id());
                    builders.push(v.id());
                }
            }
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: b.id() };
                self.send(turn, order, Ask::Other("construct"));
            }
        }
        self.progress = progress;
    }

    /// The nearest free site a Villager can walk to; mountains need a wide search.
    fn site(
        &mut self,
        turn: &Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        villagers: &[Unit],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let layers = match kind {
            // A camp far from its trees, or a field far from its Mill, is worth nothing.
            B::LumberCamp | B::MiningCamp => [(radius, 0), (radius + 2, 0), (radius + 5, 0)],
            B::Farm if self.starving => [(radius, 0), (radius + 4, 0), (radius + 10, 0)],
            B::Farm => [(radius, 0), (radius + 1, 0), (radius + 3, 0)],
            B::Dock => [(radius, 0), (radius + 8, 0), (radius + 16, 0)],
            _ => [(radius, 1), (radius + 12, 0), (60, 0)],
        };
        let walker = villagers
            .iter()
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?
            .tile();
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        // On a closed shelf the first places offered lie behind a cliff: three tries a ring kept a
        // town of three Villagers without its first House for minutes (r3_071, r3_086).
        let tries = if kind == B::House && villagers.len() < 14 {
            24
        } else if self.boxed {
            12
        } else {
            4
        };
        // A ford can be walked on and never built on; the search offers it all the same.
        let wet = |site: TileCoord| {
            kind != B::Dock
                && (0..kind.side()).any(|x| {
                    (0..kind.depth())
                        .any(|y| world.known_water(TileCoord::new(site.x + x, site.y + y)))
                })
        };
        let mut fords = 0;
        for (reach, space) in layers {
            let mut tried = 0;
            while tried < tries {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                if wet(site) && fords < 10 {
                    fords += 1;
                    avoid.push(site);
                    self.bad_sites.push((site, turn.now + 900 * turn.hz));
                    continue;
                }
                tried += 1;
                if !world.land_known(walker)
                    || beside(kind, site).iter().any(|t| world.land_reachable(walker, *t))
                {
                    return Some(site);
                }
                avoid.push(site);
                self.bad_sites.push((site, turn.now + 120 * turn.hz));
            }
        }
        None
    }

    /// The Steward prepays up to two Farm reseeds per Mill. Borrow only enough of that wood to
    /// place a critical foundation on this very turn.
    fn reclaim_wood(&mut self, turn: &mut Turn<'_>, needed: u32) {
        let amount = turn.building_cost(B::Farm).wood;
        if amount == 0 || turn.refunded || turn.sent >= 39 {
            return;
        }
        let count = needed.div_ceil(amount) as usize;
        let mills = turn.world.my_complete_buildings(Some(B::Mill));
        let refunds: Vec<_> = mills
            .iter()
            .flat_map(|m| std::iter::repeat_n(m.id(), usize::from(m.state.farm_reseeds)))
            .take(count)
            .collect();
        if refunds.len() < count {
            return;
        }
        for building in refunds {
            self.send(turn, Order::FarmReseed { building, add: false }, Ask::Other("refund"));
            turn.bank.wood += amount;
        }
        turn.refunded = true;
    }

    /// Places a building near a tile, or saves for it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut Busy,
    ) -> bool {
        // What cannot be placed must not hold back the wood for everything else.
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
        {
            return false;
        }
        let cost = turn.building_cost(kind);
        let owed = self.start.owed.is_some_and(|(k, _)| k == kind) || kind == B::LumberCamp;
        if turn.bank.wood < cost.wood && owed {
            self.reclaim_wood(turn, cost.wood - turn.bank.wood);
        }
        if !turn.pay(cost) {
            turn.save(cost);
            return false;
        }
        // The verdict and the foundation arrive a decision later.
        self.no_site.insert(kind, turn.now + 3 * turn.hz);
        let Some(origin) = self.site(turn, kind, at, radius, villagers) else {
            *self.refusals.entry(format!("no site {kind:?}")).or_insert(0) += 1;
            self.no_site.insert(kind, turn.now + 10 * turn.hz);
            return false;
        };
        // Only hands that can walk there: a far colony's Villager stands for ever at a river.
        let world = turn.world;
        let sides = beside(kind, origin);
        let able: Vec<Unit> = villagers
            .iter()
            .filter(|v| {
                !world.land_known(v.tile())
                    || sides.iter().any(|t| world.land_reachable(v.tile(), *t))
            })
            .copied()
            .collect();
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(&able, origin, busy) {
                busy.insert(v.id());
                builders.push(v.id());
            }
        }
        if builders.is_empty() {
            return false;
        }
        let order = Order::Build { builders, kind, origin };
        self.send(turn, order, Ask::Site(kind, origin));
        true
    }

    /// Early sheep, and work for whoever the Stewards leave standing.
    pub(super) fn hands(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        dark: bool,
        busy: &mut Busy,
    ) {
        let world = turn.world;
        let me = world.me();
        let reachable = |from: TileCoord, to: TileCoord| {
            !world.land_known(from) || world.land_reachable(from, to)
        };
        // Our sheep wherever they are: walked home, they are eaten under the Town Center.
        if dark && !self.boxed && self.due("herd", turn.now, 8 * turn.hz) {
            for a in world.animals() {
                if a.kind == AnimalKind::Sheep
                    && a.hp > 0
                    && me.is_some()
                    && a.owner == me
                    && !near(a.position.tile_floor(), home, 6)
                    && !self.bad_target(a.id)
                    && reachable(home, a.position.tile_floor())
                {
                    let to = self.standable(world, toward(home, a.position.tile_floor(), 3));
                    self.send(turn, Order::Move { unit: a.id, to }, Ask::Animal(a.id));
                }
            }
        }
        let mut flock = 0;
        if dark && !self.boxed && self.due("sheep", turn.now, 2 * turn.hz) {
            let herd: Vec<_> = world
                .animals()
                .into_iter()
                .filter(|a| {
                    let at = a.position.tile_floor();
                    let mine = a.owner.is_none() || a.owner == me;
                    a.food_remaining > 0
                        && !self.bad_target(a.id)
                        && reachable(home, at)
                        && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 14))
                            || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
                })
                .collect();
            flock = herd.len();
            let shepherds = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
            let wanted = if villagers.len() < 5 { 3 } else { 6 }.min(herd.len() * 5);
            if shepherds < wanted {
                let mut free: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| {
                        v.state.hunt_target.is_none()
                            && !busy.contains(&v.id())
                            && v.state.carried.is_none_or(|c| c.amount < 3)
                            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                            && v.state.gathering != Some(R::Wood)
                            && near(v.tile(), home, 20)
                    })
                    .collect();
                free.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), home), v.id()));
                for v in free.into_iter().take(wanted - shepherds) {
                    let best = herd.iter().filter(|a| !self.bad_target(a.id)).min_by_key(|a| {
                        let alive = i64::from(a.hp > 0) * 60;
                        (distance_squared(a.position.tile_floor(), v.tile()) + alive, a.id)
                    });
                    // 142 orders for one sheep once kept the same men from their work (r3_126).
                    if let Some(a) = best
                        && self.due_unit(v.id(), turn.now, 8 * turn.hz)
                    {
                        let calls = self.calls.entry(a.id).or_insert(0);
                        *calls += 1;
                        let hunted =
                            villagers.iter().any(|w| w.state.hunt_target == Some(a.id));
                        if hunted {
                            *calls = 1;
                        } else if *calls > 9 {
                            *calls = 0;
                            self.bad_targets.insert(a.id, turn.now + 120 * turn.hz);
                            continue;
                        }
                        busy.insert(v.id());
                        let order = Order::Hunt { units: vec![v.id()], animal: a.id };
                        self.send(turn, order, Ask::Animal(a.id));
                    }
                }
            }
        }
        // Sheep at the door come before far deer.
        if !self.boxed && (flock < 2 || villagers.len() >= 14) {
            self.big_game(turn, home, villagers, busy);
        }
        // The Steward gives idle Villagers work within seconds; the rest gather.
        if !self.due("idle", turn.now, 6 * turn.hz) {
            return;
        }
        // With a Steward seated, only those who stay idle far longer than he needs get an order.
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let now = turn.now;
        for v in villagers {
            if v.idle() {
                self.idle_since.entry(v.id()).or_insert(now);
            } else {
                self.idle_since.remove(&v.id());
            }
        }
        let patience = if seated { 20 * turn.hz } else { 0 };
        let mut idle: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.idle()
                    && !busy.contains(&v.id())
                    && self.idle_since.get(&v.id()).is_some_and(|t| now >= t + patience)
            })
            .collect();
        // A handful of trapped workers must not monopolize every dispatch.
        if idle.len() > 8 {
            let start = (now / (6 * turn.hz)) as usize * 17 % idle.len();
            idle.rotate_left(start);
        }
        if idle.len() >= 16 && self.woodless {
            // Search once for the crew. Price both legs of a trip, including the haul
            // to a working camp. Reserve distinct trees until the next dispatch.
            let depots: Vec<_> = buildings.iter().filter(|b| b.complete()
                && matches!(b.kind(),B::TownCenter|B::LumberCamp)).map(Building::center).collect();
            let mut work = Vec::new();
            for kind in [R::Wood,R::Gold,R::Stone] {
                let mut nodes = world.resources_in(Some(kind),around(home,130));
                nodes.retain(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile));
                nodes.sort_unstable_by_key(|n| (distance_squared(home,n.tile),n.id));
                for n in nodes.into_iter().take(180) {
                    let haul = if kind == R::Wood {
                        depots.iter().map(|d|distance_squared(*d,n.tile)).min().unwrap_or(900)*3
                    } else if kind == R::Gold { 4200 } else { 9000 };
                    if approach(turn,home,n.tile) { work.push((n.id,n.tile,haul)); }
                }
            }
            for v in idle.into_iter().take(23) {
                if turn.sent >= 46 {break;}
                let from = v.tile();
                let Some((i,_)) = work.iter().enumerate()
                    .min_by_key(|(_, (id,t,c))| (distance_squared(from,*t)+*c,*id)) else {break};
                let (id,_,_) = work.swap_remove(i);
                self.send(turn,Order::Gather{unit:v.id(),resource:id},Ask::Node(id));
            }
            return;
        }
        // Each of them sorts the trees round him: a few at a time, and those near by first.
        for (at, v) in idle.into_iter().take(8).enumerate() {
            let kind = match at % 3 {
                0 => R::Food,
                2 if turn.bank.gold < 600 => R::Gold,
                _ => R::Wood,
            };
            let from = v.tile();
            let node = [kind, R::Wood].into_iter().find_map(|kind| {
                let mut nodes = world.resources_in(Some(kind), around(from, 18));
                if nodes.len() < 12 {
                    nodes = world.resources_in(Some(kind), around(from, 45));
                }
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes
                    .into_iter()
                    .filter(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile))
                    .take(32)
                    .filter(|n| world.land_reachable(from, toward(n.tile, from, 2)))
                    .nth(at / 3)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// One wolf can kill a whole logging camp: a volley before it gets there.
    pub(super) fn wildlife_guard(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        busy: &mut Busy,
    ) {
        if turn.world.seconds() > 2700 || !self.due("wildlife", turn.now, turn.hz) {
            return;
        }
        for a in turn.world.animals() {
            if a.hp == 0
                || !matches!(a.kind, AnimalKind::Wolf | AnimalKind::Boar)
                || self.bad_target(a.id)
            {
                continue;
            }
            let at = a.position.tile_floor();
            if !a.target.is_some_and(|id| villagers.iter().any(|v| v.id() == id))
                && !(a.kind == AnimalKind::Wolf && villagers.iter().any(|v| near(v.tile(), at, 7)))
            {
                continue;
            }
            let mut defenders: Vec<_> = villagers
                .iter()
                .filter(|v| !busy.contains(&v.id()) && near(v.tile(), at, 14))
                .collect();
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

    /// The Steward never hunts. A party takes one boar or deer at a time, and only Villagers who
    /// arrive together: a boar kills those who come one by one.
    fn big_game(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut Busy,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        if villagers.len() < if self.lean { 6 } else { 9 }
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 5 * turn.hz)
        {
            return;
        }
        let reach = if self.lean { 28 } else { 18 };
        let game: Vec<_> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && !self.bad_target(a.id)
                    && near(a.position.tile_floor(), home, reach)
                    && (!turn.world.land_known(home)
                        || turn.world.land_reachable(home, a.position.tile_floor()))
            })
            .collect();
        let hunting = villagers
            .iter()
            .filter(|v| game.iter().any(|a| v.state.hunt_target == Some(a.id)))
            .count();
        if hunting >= 3 {
            return;
        }
        let Some(prey) = game.iter().min_by_key(|a| {
            // An open carcass rots, so it comes first.
            let alive = i64::from(a.hp > 0) * 400;
            (distance_squared(a.position.tile_floor(), home) + alive, a.id)
        }) else {
            return;
        };
        let at = prey.position.tile_floor();
        let fierce = prey.kind == AnimalKind::Boar && prey.hp > 0;
        let size = if fierce { 8 } else if self.lean { 3 } else { 4 };
        if fierce && villagers.len() < 13 {
            return;
        }
        let mut party: Vec<(f64, EntityId)> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 7)
                    && !matches!(
                        v.state.task,
                        UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                    )
                    && v.state.hunt_target.is_none()
                    && near(v.tile(), home, 24)
            })
            .map(|v| (gap(v.tile(), at), v.id()))
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        // Those whose ways are the most alike.
        let spread = |w: &[(f64, EntityId)]| w[w.len() - 1].0 - w[0].0;
        let Some(best) = party.windows(size).min_by(|a, b| spread(a).total_cmp(&spread(b))) else {
            return;
        };
        if fierce && spread(best) > 3.5 {
            return;
        }
        let chosen = if fierce { best } else { &party[..size] };
        let units: Vec<EntityId> = chosen.iter().map(|(_, id)| *id).collect();
        busy.extend(units.iter().copied());
        self.send(turn, Order::Hunt { units, animal: prey.id }, Ask::Animal(prey.id));
    }
}

/// Whether somebody from home can stand somewhere beside this place. Asking for one tile only
/// strikes out whole forests and mines on broken ground.
pub(super) fn approach(turn: &Turn<'_>, home: TileCoord, at: TileCoord) -> bool {
    const SIDES: [(i32, i32); 8] =
        [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)];
    !turn.world.land_known(home)
        || (1..=3).any(|d| {
            SIDES.iter().any(|(x, y)| {
                turn.world.land_reachable(home, TileCoord::new(at.x + x * d, at.y + y * d))
            })
        })
}

/// One tile on each side of a building: somebody must be able to stand there.
fn beside(kind: B, site: TileCoord) -> [TileCoord; 4] {
    [
        TileCoord::new(site.x - 1, site.y),
        TileCoord::new(site.x + kind.side(), site.y),
        TileCoord::new(site.x, site.y - 1),
        TileCoord::new(site.x, site.y + kind.depth()),
    ]
}

/// The best Villager to call away: idle or on wood, near, not already building.
fn free_hand<'a>(villagers: &'a [Unit], at: TileCoord, busy: &Busy) -> Option<&'a Unit> {
    villagers
        .iter()
        .filter(|v| {
            !busy.contains(&v.id())
                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
        })
        .min_by_key(|v| {
            let extra = if v.idle() {
                0
            } else if v.state.task == UnitTask::Farming {
                900
            } else if v.state.gathering == Some(R::Gold) {
                80
            } else {
                110
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}
