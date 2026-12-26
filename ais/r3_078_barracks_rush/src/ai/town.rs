//! The town of the rush: two Barracks, just enough Villagers to keep both busy.
use super::{Ask, Rush, around, near, toward};
use aoe_sdk::{
    AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R,
    TileCoord, Unit, UnitKind as U, UnitTask, World, distance_squared, program::Orders, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const VILLAGERS: usize = 22;

#[derive(Default)]
pub struct Town {
    /// What each Villager was last told to fetch.
    jobs: BTreeMap<EntityId, R>,
    /// Builders are left alone until then.
    busy: BTreeMap<EntityId, u64>,
}

impl Rush {
    pub fn run_town(&mut self, world: &World, eco: &Economy, orders: &mut Orders, home: TileCoord) {
        let (now, hz) = (world.tick(), u64::from(world.tick_hz().max(1)));
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let count = villagers.len();
        let mut bank = eco.stockpile();
        self.town.busy.retain(|_, until| *until > now);
        self.town.jobs.retain(|id, _| villagers.iter().any(|v| v.id() == *id));
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
        let done = |k: B| buildings.iter().filter(|b| b.kind() == k && b.complete()).count();
        let pending = |k: B| total(k) - done(k);
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(B::Farm));

        // A Steward would train and spend for himself: only his weights are ours.
        if self.due("steward", now, 30 * hz) {
            for town in buildings.iter().filter(|b| b.kind() == B::TownCenter) {
                for seat in town.garrison() {
                    if seat.steward.is_some() {
                        let order = Order::StewardSettings {
                            unit: seat.id,
                            weights: [55, 25, 20, 0],
                            cap: 0,
                            training: false,
                        };
                        self.send(orders, order, Ask::Other("steward"));
                    }
                }
            }
        }

        // --- Buildings, in the order of need. One new foundation per decision.
        let barracks = total(B::Barracks);
        let house_due = pending(B::House) == 0
            && eco.free_population() <= 1 + done(B::Barracks) as u32
            && (barracks > 0 || eco.free_population() == 0);
        let tree = world.nearest_resource(R::Wood, home);
        let gold = world.nearest_resource(R::Gold, home).filter(|g| near(g.tile, home, 40));
        let berries = world.nearest_resource(R::Food, home).filter(|g| near(g.tile, home, 30));
        let gate = {
            let (w, h) = world.map_size();
            let aim = self
                .raid
                .goal(home)
                .unwrap_or_else(|| TileCoord::new(w / 2, h / 2));
            toward(home, aim, 7)
        };
        let want: Option<(B, TileCoord, usize)> = if barracks == 0 {
            Some((B::Barracks, gate, 2))
        } else if house_due {
            Some((B::House, home, 1))
        } else if barracks < 2 && count >= 6 {
            Some((B::Barracks, gate, 2))
        } else if total(B::LumberCamp) == 0 && count >= 7 && tree.is_some() {
            tree.map(|t| (B::LumberCamp, t.tile, 1))
        } else if total(B::MiningCamp) == 0 && count >= 9 && gold.is_some() {
            gold.map(|g| (B::MiningCamp, g.tile, 1))
        } else if total(B::Mill) == 0 && count >= 8 {
            Some((B::Mill, berries.map_or(home, |n| n.tile), 1))
        } else {
            None
        };
        let mut hired = BTreeSet::new();
        if let Some((kind, at, hands)) = want {
            let cost = rules::building_cost(kind);
            if bank.wood >= cost.wood && bank.stone >= cost.stone {
                self.raise(world, orders, kind, at, hands, &villagers, &mut hired);
                bank.wood = bank.wood.saturating_sub(cost.wood);
            } else if kind == B::Barracks {
                // Nothing else takes the wood of a Barracks.
                bank.wood = 0;
            }
        }
        // A foundation without a builder gets one.
        for b in buildings.iter().filter(|b| !b.complete() && b.kind() != B::Farm) {
            let helped = villagers.iter().any(|v| {
                matches!(v.state.task, UnitTask::Building) && near(v.tile(), b.center(), 5)
            }) || self.town.busy.keys().any(|id| {
                villagers.iter().any(|v| v.id() == *id && near(v.tile(), b.center(), 30))
            });
            if !helped
                && self.due("helper", now, 4 * hz)
                && let Some(v) = villagers
                    .iter()
                    .filter(|v| !hired.contains(&v.id()))
                    .min_by_key(|v| distance_squared(v.tile(), b.center()))
            {
                let order = Order::Construct { builders: vec![v.id()], building: b.id() };
                self.town.busy.insert(v.id(), now + 15 * hz);
                self.town.jobs.remove(&v.id());
                hired.insert(v.id());
                self.send(orders, order, Ask::Other("construct"));
            }
        }

        // --- Training: ten Villagers first, then every Barracks before the next Villager.
        let soldiers = self.raid.soldiers;
        let villager_queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let militia_cost = rules::unit_cost(U::Militia);
        let spear_cost = rules::unit_cost(U::Spearman);
        let villager_first = count < 10;
        let train_villager = |rush: &mut Rush, orders: &mut Orders, food: &mut u32| {
            if count + villager_queued >= VILLAGERS || *food < 50 || eco.free_population() == 0 {
                return;
            }
            if let Some(town) = buildings
                .iter()
                .find(|b| b.kind() == B::TownCenter && b.idle())
            {
                *food -= 50;
                let order = Order::Train { building: town.id(), kind: U::Villager };
                rush.send(orders, order, Ask::Other("villager"));
            }
        };
        if villager_first {
            train_villager(self, orders, &mut bank.food);
        }
        if soldiers < 45 && (count >= 5) {
            for b in buildings.iter().filter(|b| b.kind() == B::Barracks && b.idle()) {
                let kind = if bank.food >= militia_cost.food && bank.gold >= militia_cost.gold {
                    U::Militia
                } else if bank.gold < militia_cost.gold
                    && bank.food >= spear_cost.food
                    && bank.wood >= spear_cost.wood + 25
                    && world
                        .civilisation()
                        .is_none_or(|c| {
                            c.training_options(B::Barracks, eco.age(), &[]).contains(&U::Spearman)
                        })
                    && eco.age() != aoe_sdk::Age::Dark
                {
                    U::Spearman
                } else {
                    continue;
                };
                let cost = rules::unit_cost(kind);
                bank.food = bank.food.saturating_sub(cost.food);
                bank.gold = bank.gold.saturating_sub(cost.gold);
                bank.wood = bank.wood.saturating_sub(cost.wood);
                self.send(orders, Order::Train { building: b.id(), kind }, Ask::Other("soldier"));
            }
        }
        if !villager_first {
            train_villager(self, orders, &mut bank.food);
        }

        self.fields(world, eco, orders, home, &buildings, &villagers, farmless, &mut hired);
        self.work(world, eco, orders, home, &buildings, &villagers, &hired);
    }

    #[allow(clippy::too_many_arguments)]
    fn raise(
        &mut self,
        world: &World,
        orders: &mut Orders,
        kind: B,
        at: TileCoord,
        hands: usize,
        villagers: &[Unit],
        hired: &mut BTreeSet<EntityId>,
    ) {
        let (now, hz) = (world.tick(), u64::from(world.tick_hz().max(1)));
        if !self.due("build", now, 2 * hz) {
            return;
        }
        let gap = i32::from(matches!(kind, B::Barracks | B::House));
        let site = world
            .find_build_site(kind, at, 14, gap, &self.bad_sites)
            .or_else(|| world.find_build_site(kind, at, 34, 0, &self.bad_sites));
        let Some(site) = site else { return };
        let mut near_first: Vec<&Unit> = villagers
            .iter()
            .filter(|v| !self.town.busy.contains_key(&v.id()))
            .filter(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), site))
            .collect();
        near_first.sort_by_key(|v| (distance_squared(v.tile(), site), v.id()));
        let builders: Vec<EntityId> = near_first.iter().take(hands).map(|v| v.id()).collect();
        if builders.is_empty() {
            return;
        }
        for id in &builders {
            self.town.busy.insert(*id, now + 20 * hz);
            self.town.jobs.remove(id);
            hired.insert(*id);
        }
        self.send(orders, Order::Build { builders, kind, origin: site }, Ask::Site(site));
    }

    /// Fields once the sheep and bushes run short.
    #[allow(clippy::too_many_arguments)]
    fn fields(
        &mut self,
        world: &World,
        eco: &Economy,
        orders: &mut Orders,
        home: TileCoord,
        buildings: &[Building],
        villagers: &[Unit],
        farmless: bool,
        hired: &mut BTreeSet<EntityId>,
    ) {
        if farmless || !buildings.iter().any(|b| b.kind() == B::Mill && b.complete()) {
            return;
        }
        let farms = buildings.iter().filter(|b| b.kind() == B::Farm).count();
        let wild = world
            .resources_in(Some(R::Food), around(home, 14))
            .iter()
            .map(|n| u32::from(n.remaining))
            .sum::<u32>();
        let wanted = if wild > 300 { 4 } else { 9 }.min(villagers.len() / 2);
        let stock = eco.stockpile();
        if farms < wanted && stock.wood >= 90 && villagers.len() >= 10 {
            let mill = buildings
                .iter()
                .find(|b| b.kind() == B::Mill)
                .map_or(home, Building::center);
            let at = if near(mill, home, 14) { home } else { mill };
            self.raise(world, orders, B::Farm, at, 1, villagers, hired);
        }
    }

    /// Every Villager without a job gets one; a few change sides when the mix drifts.
    #[allow(clippy::too_many_arguments)]
    fn work(
        &mut self,
        world: &World,
        eco: &Economy,
        orders: &mut Orders,
        home: TileCoord,
        buildings: &[Building],
        villagers: &[Unit],
        hired: &BTreeSet<EntityId>,
    ) {
        let (now, hz) = (world.tick(), u64::from(world.tick_hz().max(1)));
        if !self.due("work", now, hz) {
            return;
        }
        let n = villagers.len();
        let stock = eco.stockpile();
        let barracks = buildings.iter().filter(|b| b.kind() == B::Barracks).count();
        let mut gold = if barracks == 0 || n < 6 { 0 } else { (n / 4).min(5) };
        if stock.gold > 250 {
            gold = gold.min(2);
        }
        let mut wood = if barracks < 2 { n / 2 } else { n * 3 / 10 }.max(1);
        if stock.wood > 350 {
            wood = wood.min(3);
        }
        let want: [(R, usize); 3] = [
            (R::Gold, gold),
            (R::Wood, wood),
            (R::Food, n.saturating_sub(gold + wood)),
        ];
        let mut have: BTreeMap<u8, usize> = BTreeMap::new();
        for job in self.town.jobs.values() {
            *have.entry(*job as u8).or_default() += 1;
        }
        let farms: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::Farm && b.complete())
            .collect();
        let mut taken: BTreeSet<EntityId> = BTreeSet::new();
        for v in villagers {
            if v.state.task == UnitTask::Farming {
                for f in &farms {
                    if f.footprint().contains(v.tile()) {
                        taken.insert(f.id());
                    }
                }
            }
        }
        let mut shift = 1;
        let mut given = 0;
        for v in villagers {
            if hired.contains(&v.id())
                || self.town.busy.contains_key(&v.id())
                || matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
            {
                continue;
            }
            let job = self.town.jobs.get(&v.id()).copied();
            let surplus = job.is_some_and(|j| {
                let wanted = want.iter().find(|w| w.0 == j).map_or(0, |w| w.1);
                have.get(&(j as u8)).copied().unwrap_or(0) > wanted + 1
            });
            let change = surplus && shift > 0;
            if !(v.idle() || job.is_none() || change) || given >= 8 {
                continue;
            }
            let pick = want
                .iter()
                .find(|(r, w)| have.get(&(*r as u8)).copied().unwrap_or(0) < *w)
                .map_or(R::Food, |w| w.0);
            if change {
                shift -= 1;
            }
            if let Some(j) = job
                && let Some(c) = have.get_mut(&(j as u8))
            {
                *c = c.saturating_sub(1);
            }
            *have.entry(pick as u8).or_default() += 1;
            self.town.jobs.insert(v.id(), pick);
            given += 1;
            if pick == R::Food {
                // A free field, then sheep by the town, then bushes.
                if let Some(farm) = farms.iter().find(|f| !taken.contains(&f.id())) {
                    taken.insert(farm.id());
                    let order = Order::Farm { unit: v.id(), farm: farm.id() };
                    self.send(orders, order, Ask::Other("farm"));
                    continue;
                }
                let sheep = world
                    .animals()
                    .into_iter()
                    .filter(|a| {
                        matches!(a.kind, AnimalKind::Sheep | AnimalKind::Deer)
                            && a.food_remaining > 0
                            && near(a.position.tile_floor(), home, 18)
                            && !self.bad_targets.contains_key(&a.id)
                    })
                    .min_by_key(|a| {
                        let d = distance_squared(a.position.tile_floor(), home);
                        (a.kind != AnimalKind::Sheep, d, a.id)
                    });
                if let Some(animal) = sheep {
                    let order = Order::Hunt { units: vec![v.id()], animal: animal.id };
                    self.send(orders, order, Ask::Animal(animal.id));
                    continue;
                }
            }
            let search = |kind: R, rush: &Rush| {
                let from = if kind == R::Food { home } else { v.tile() };
                [12, 24, 48, 90].into_iter().find_map(|r| {
                    world
                        .resources_in(Some(kind), around(home, r))
                        .into_iter()
                        .filter(|x| !rush.bad_nodes.contains_key(&x.id) && !world.known_water(x.tile))
                        .min_by_key(|x| (distance_squared(x.tile, from), x.id))
                })
            };
            let node = search(pick, self).or_else(|| search(R::Wood, self));
            if let Some(node) = node {
                if node.kind != pick {
                    self.town.jobs.insert(v.id(), node.kind);
                }
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(orders, order, Ask::Node(node.id));
            }
        }
    }
}
