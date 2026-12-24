//! Two Bell Rush: a manually controlled double-Barracks opening and permanent pressure.
use aoe_sdk::{program::{Orders, Player}, *};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Rush {
    refused: Vec<TileCoord>,
    site_orders: BTreeMap<u64, TileCoord>,
    home: Option<TileCoord>,
    next_build: u64,
    next_reseed: u64,
    next_search: u64,
    search_leg: usize,
    made: usize,
    objective: Option<EntityId>,
    objective_since: u64,
    orders_at: BTreeMap<EntityId, u64>,
    steward_parked: bool,
}

pub fn new() -> impl Player { Rush::default() }

impl Player for Rush {
    fn decide(&mut self, w: &World, events: &[Event], o: &mut Orders) {
        let now = w.seconds();
        self.learn(w, events, now);
        let Some(economy) = w.economy() else { return };
        let buildings = w.my_buildings(None);
        if let Some(tc) = w.town_center() { self.home = Some(tc.center()); }
        let Some(home) = self.home else { return };
        let villagers = w.my_units(Some(UnitKind::Villager));
        let army: Vec<_> = w.my_units(None).into_iter()
            .filter(|u| u.alive() && u.is_military() && u.kind() != UnitKind::Scout)
            .collect();

        self.park_steward(w, o, home, now);
        self.produce(w, o, &economy, &buildings, villagers.len(), army.len());
        self.economy(w, o, &economy, &buildings, villagers, home, now);
        self.fight(w, o, &army, home, now);
    }
}

impl Rush {
    fn learn(&mut self, w: &World, events: &[Event], now: u64) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(site) = self.site_orders.remove(sequence)
                        && *result != CommandResult::Accepted {
                        self.refused.push(site);
                    }
                    if *result != CommandResult::Accepted && self.refused.len() > 100 {
                        self.refused.drain(0..50);
                    }
                }
                Event::UnitSpawned { kind, .. }
                    if matches!(kind, UnitKind::Militia | UnitKind::Spearman | UnitKind::ManAtArms) => {
                    self.made += 1;
                }
                Event::UnitDied { id, .. } => { self.orders_at.remove(id); }
                Event::BuildingDestroyed { id, mine: false, .. } => {
                    if self.objective == Some(*id) { self.objective = None; }
                }
                Event::WorldReset => *self = Self::default(),
                _ => {}
            }
        }
        // A remembered objective is only sticky while that building still exists.
        if let Some(id) = self.objective {
            if w.building(id).is_none() || now > self.objective_since + 90 {
                self.objective = None;
            }
        }
        let _ = w;
    }

    /// An active Steward adopts workers and buys houses, Mills and even Docks.
    /// Outside the TC it does nothing, leaving the opening's wood under our control.
    fn park_steward(&mut self, w: &World, o: &mut Orders, home: TileCoord, now: u64) {
        if self.steward_parked { return; }
        let (width, height) = w.map_size();
        let park = TileCoord::new((home.x + 18).min(width - 2), (home.y + 18).min(height - 2));
        // Gateway/garrison reports can arrive a little after the first snapshot.
        // Keep trying briefly rather than latching "parked" on an empty report.
        for tc in w.my_complete_buildings(Some(BuildingKind::TownCenter)) {
            for guest in tc.garrison() {
                if guest.steward.is_some() {
                    o.send(Order::Ungarrison { building: tc.id(), unit: Some(guest.id) });
                    o.send(Order::Move { unit: guest.id, to: park });
                }
            }
        }
        for steward in w.my_units(Some(UnitKind::Steward)) {
            o.send(Order::Move { unit: steward.id(), to: park });
        }
        if now >= 8 { self.steward_parked = true; }
    }

    fn produce(&mut self, w: &World, o: &mut Orders, e: &Economy,
               bs: &[Building], villagers: usize, army: usize) {
        let stock = e.stockpile();
        let mut food = stock.food;
        let mut gold = stock.gold;
        let mut wood = stock.wood;
        let barracks: Vec<_> = bs.iter().filter(|b| b.kind() == BuildingKind::Barracks && b.complete()).collect();

        // After the first wave, save deliberately instead of letting continuous queues
        // prevent an age or upgrade from ever becoming affordable.
        if self.made >= 12 && villagers >= 18 && e.age() == Age::Dark {
            if let Some(tc) = bs.iter().find(|b| b.kind() == BuildingKind::TownCenter && b.idle())
                && e.can_afford(rules::tech_cost(Tech::FeudalAge)) {
                o.send(Order::Research { building: tc.id(), tech: Tech::FeudalAge });
            }
            return;
        }
        if self.made >= 14 && e.age() == Age::Feudal && !e.has_researched(Tech::ManAtArms) {
            if let Some(b) = barracks.iter().find(|b| b.idle())
                && e.can_afford(rules::tech_cost(Tech::ManAtArms)) {
                o.send(Order::Research { building: b.id(), tech: Tech::ManAtArms });
            }
            return;
        }

        // Alternate the queues explicitly. Military gets food at 100, then the TC
        // can use a separate 100; taking the TC order first at the same threshold
        // starves the Barracks forever on low-income starts.
        for b in barracks.iter().filter(|b| b.idle()) {
            let kind = if e.has_researched(Tech::ManAtArms) {
                UnitKind::ManAtArms
            } else if gold >= 20 { UnitKind::Militia } else { UnitKind::Spearman };
            let cost = rules::unit_cost(kind);
            if food >= cost.food + 50 && gold >= cost.gold && wood >= cost.wood && army < 140 {
                o.send(Order::Train { building: b.id(), kind });
                food = food.saturating_sub(cost.food);
                gold = gold.saturating_sub(cost.gold);
                wood = wood.saturating_sub(cost.wood);
            }
        }
        let villager_cap = if self.made < 12 { 12 } else { 28 };
        let want_villager = self.made >= 2 && villagers < villager_cap;
        if want_villager && food >= 100 {
            for tc in bs.iter().filter(|b| b.kind() == BuildingKind::TownCenter && b.idle()) {
                o.send(Order::Train { building: tc.id(), kind: UnitKind::Villager });
                break;
            }
        }
        let _ = w;
    }

    #[allow(clippy::too_many_arguments)]
    fn economy(&mut self, w: &World, o: &mut Orders, e: &Economy, bs: &[Building],
               mut villagers: Vec<Unit>, home: TileCoord, now: u64) {
        if villagers.is_empty() { return; }
        let count = |kind| bs.iter().filter(|b| b.kind() == kind).count();
        let complete = |kind| bs.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let unfinished: Vec<_> = bs.iter().filter(|b| !b.complete()).collect();
        let n = villagers.len();
        let barracks = count(BuildingKind::Barracks);
        let stock = e.stockpile();
        let mut assigned = BTreeSet::new();

        let want = if barracks < 2 {
            // No House may interrupt the two-queue opening, even at population cap.
            Some(BuildingKind::Barracks)
        } else if e.free_population() <= 2 && !unfinished.iter().any(|b| b.kind() == BuildingKind::House) {
            Some(BuildingKind::House)
        } else if complete(BuildingKind::LumberCamp) == 0 && count(BuildingKind::LumberCamp) == 0 {
            Some(BuildingKind::LumberCamp)
        } else if complete(BuildingKind::Mill) == 0 && count(BuildingKind::Mill) == 0 {
            Some(BuildingKind::Mill)
        } else if e.free_population() <= 3 && !unfinished.iter().any(|b| b.kind() == BuildingKind::House) {
            Some(BuildingKind::House)
        } else if self.made >= 8 && barracks < 3 {
            Some(BuildingKind::Barracks)
        } else if complete(BuildingKind::Mill) > 0
            && count(BuildingKind::Farm) < (n / 2).max(2)
            && (stock.food < 350 || count(BuildingKind::Farm) < 3) {
            Some(BuildingKind::Farm)
        } else if self.made >= 16 && e.age() == Age::Dark && count(BuildingKind::Mill) > 0
            && count(BuildingKind::LumberCamp) > 0 {
            // Feudal is a follow-up, never a precondition for the first attack.
            None
        } else { None };

        if let Some(kind) = want
            && now >= self.next_build
            && unfinished.len() < 2
            && e.can_afford(rules::building_cost(kind)) {
            let near = match kind {
                BuildingKind::Mill => w.nearest_resource(ResourceKind::Food, home).map_or(home, |r| r.tile),
                BuildingKind::LumberCamp => w.nearest_resource(ResourceKind::Wood, home).map_or(home, |r| r.tile),
                _ => home,
            };
            if let Some(site) = w.find_build_site(kind, near, 60, 0, &self.refused) {
                villagers.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), site)));
                let builder = villagers[0].id();
                let sequence = o.send(Order::Build { builders: vec![builder], kind, origin: site });
                self.site_orders.insert(sequence, site);
                assigned.insert(builder);
                self.next_build = now + 2;
            } else {
                self.next_build = now + 8;
            }
        }

        // Rescue abandoned foundations before assigning new work.
        if now % 5 == 0 {
            for b in unfinished.iter().take(2) {
                let helped = villagers.iter().any(|v| matches!(v.state.task, UnitTask::Building | UnitTask::Seeding));
                if !helped {
                    if let Some(v) = villagers.iter().min_by_key(|v| distance_squared(v.tile(), b.center())) {
                        o.send(Order::Construct { builders: vec![v.id()], building: b.id() });
                        assigned.insert(v.id());
                    }
                }
            }
        }

        // Prepay farm renewal from the Mill; without a Steward nobody else does it.
        if now >= self.next_reseed && stock.wood >= 140 && stock.food < 300 {
            if let Some(mill) = bs.iter().find(|b| b.kind() == BuildingKind::Mill && b.complete()
                && b.state.farm_reseeds < 4)
                && count(BuildingKind::Farm) > 0 {
                o.send(Order::FarmReseed { building: mill.id(), add: true });
                self.next_reseed = now + 20;
            }
        }

        let mut wood_workers = villagers.iter().filter(|v| v.state.gathering == Some(ResourceKind::Wood)).count();
        let mut food_workers = villagers.iter().filter(|v| v.state.gathering == Some(ResourceKind::Food)).count();
        let wood_goal = if barracks < 2 { 2 } else { (n * 2 / 5).max(3) };
        let farms: Vec<_> = bs.iter().filter(|b| b.kind() == BuildingKind::Farm && b.complete()
            && b.state.food_remaining.is_none_or(|food| food > 0)).collect();
        let mut occupied_farms = BTreeSet::new();
        for v in &villagers {
            if v.state.task == UnitTask::Farming {
                for farm in &farms {
                    if farm.footprint().contains(v.tile()) { occupied_farms.insert(farm.id()); }
                }
            }
        }
        let mut idle = villagers.iter().filter(|v| !assigned.contains(&v.id()) && (v.idle()
            || (now % 10 == 0 && stock.food < 100 && wood_workers > wood_goal
                && v.state.gathering == Some(ResourceKind::Wood)))).take(12).collect::<Vec<_>>();
        idle.sort_by_key(|v| v.id());
        for v in idle {
            // Reclaim an unoccupied paid farm before sending someone to finite food.
            let free_farm = farms.iter().filter(|f| !occupied_farms.contains(&f.id()))
                .min_by_key(|f| (distance_squared(f.center(), v.tile()), f.id()));
            if let Some(farm) = free_farm {
                o.send(Order::Farm { unit: v.id(), farm: farm.id() });
                occupied_farms.insert(farm.id());
                if v.state.gathering == Some(ResourceKind::Wood) { wood_workers = wood_workers.saturating_sub(1); }
                food_workers += 1;
                continue;
            }
            let kind = if wood_workers < wood_goal {
                ResourceKind::Wood
            } else { ResourceKind::Food };
            // Resource tiles themselves are commonly occupied by trees or berries;
            // reachability must be tested beside a node, not on its blocked centre.
            let mut node = w.nearest_resource(kind, v.tile());
            if node.is_none() && kind == ResourceKind::Food {
                node = w.nearest_resource(ResourceKind::Wood, v.tile());
            }
            if let Some(node) = node {
                if node.kind == ResourceKind::Wood { wood_workers += 1; } else { food_workers += 1; }
                o.send(Order::Gather { unit: v.id(), resource: node.id });
            } else if let Some(animal) = w.animals().iter().find(|a|
                a.food_remaining > 0 && a.kind == AnimalKind::Sheep
                && distance_squared(home, a.position.tile_floor()) < 400) {
                o.send(Order::Hunt { units: vec![v.id()], animal: animal.id });
            }
        }
    }

    fn fight(&mut self, w: &World, o: &mut Orders, army: &[Unit], home: TileCoord, now: u64) {
        if army.is_empty() && w.my_units(Some(UnitKind::Scout)).is_empty() { return; }
        let (width, height) = w.map_size();
        let mirror = TileCoord::new(width - 1 - home.x, height - 1 - home.y);
        let enemies = w.visible_enemies();
        let bases = w.known_enemy_buildings();

        // The starting Scout runs straight at the mirror; AutoScout takes over after contact.
        for scout in w.my_units(Some(UnitKind::Scout)) {
            if bases.is_empty() && now < 150 && distance_squared(scout.tile(), mirror) > 100 {
                if scout.idle() || now % 8 == 0 {
                    o.send(Order::Move { unit: scout.id(), to: mirror });
                }
            } else if !scout.state.auto_scout {
                o.send(Order::AutoScout { unit: scout.id(), enabled: true });
            }
        }
        if army.is_empty() { return; }
        let cx = army.iter().map(|u| i64::from(u.tile().x)).sum::<i64>() / army.len() as i64;
        let cy = army.iter().map(|u| i64::from(u.tile().y)).sum::<i64>() / army.len() as i64;
        let centre = TileCoord::new(cx as i32, cy as i32);

        // Finish training buildings first: every destroyed queue is a future wave prevented.
        if self.objective.is_none() || now % 15 == 0 {
            let producer = |b: &&Building| matches!(b.kind(), BuildingKind::TownCenter
                | BuildingKind::Barracks | BuildingKind::ArcheryRange | BuildingKind::Stable
                | BuildingKind::SiegeWorkshop | BuildingKind::Castle | BuildingKind::Dock);
            self.objective = bases.iter().filter(producer)
                .filter(|b| w.land_reachable(centre, b.center()))
                .min_by_key(|b| (b.kind() == BuildingKind::TownCenter, distance_squared(centre, b.center())))
                .or_else(|| bases.iter().filter(|b| w.land_reachable(centre, b.center()))
                    .min_by_key(|b| distance_squared(centre, b.center())))
                .map(|b| b.id());
            if self.objective.is_some() { self.objective_since = now; }
        }
        let remembered = self.objective.and_then(|id| w.building(id));
        let mut goal = remembered.as_ref().map(Building::center);
        if goal.is_none() {
            if now >= self.next_search {
                self.search_leg = (self.search_leg + 1) % 5;
                self.next_search = now + 35;
            }
            let guess = match self.search_leg {
                0 => mirror,
                1 => TileCoord::new(width - 3, 3),
                2 => TileCoord::new(3, height - 3),
                3 => TileCoord::new(width - 3, height - 3),
                _ => TileCoord::new(3, 3),
            };
            goal = Some(w.land_frontier(centre, guess).unwrap_or(guess));
        }

        // Local groups prevent new recruits from dragging veterans back to a centroid.
        let mut groups: BTreeMap<(i32, i32), Vec<Unit>> = BTreeMap::new();
        if army.len() <= 12 {
            // The opening wave is one group from the first soldier onward: grid
            // splitting here previously left every fragment waiting for six peers.
            groups.entry((0, 0)).or_default().extend(army.iter().copied());
        } else {
            for unit in army {
                groups.entry((unit.tile().x / 12, unit.tile().y / 12)).or_default().push(*unit);
            }
        }
        for (_, units) in groups {
            let ids: Vec<_> = units.iter().map(Unit::id).collect();
            let ucentre = TileCoord::new(
                units.iter().map(|u| u.tile().x).sum::<i32>() / units.len() as i32,
                units.iter().map(|u| u.tile().y).sum::<i32>() / units.len() as i32,
            );
            let retry = ids.iter().any(|id| self.orders_at.get(id).is_none_or(|t| now >= *t + 5));
            if !retry { continue; }

            // Hit exposed workers and soldiers, but do not chase beyond this group's neighbourhood.
            let target_unit = enemies.iter().filter(|e| e.alive()
                    && (e.kind() == UnitKind::Villager || e.is_military())
                    && distance_squared(ucentre, e.tile()) < 180)
                .min_by_key(|e| (e.kind() != UnitKind::Villager, distance_squared(ucentre, e.tile())));
            if let Some(enemy) = target_unit {
                o.send(Order::AttackSelection { units: ids.clone(), target: enemy.id() });
                for id in ids { self.orders_at.insert(id, now); }
                continue;
            }
            let target_building = bases.iter().filter(|b| b.visible
                    && distance_squared(ucentre, b.center()) < 144)
                .min_by_key(|b| (!matches!(b.kind(), BuildingKind::Barracks | BuildingKind::TownCenter),
                    distance_squared(ucentre, b.center())));
            if let Some(building) = target_building {
                o.send(Order::AttackSelection { units: ids.clone(), target: building.id() });
                for id in ids { self.orders_at.insert(id, now); }
                continue;
            }
            if let Some(mut to) = goal {
                // A tiny first wave raids the edge rather than feeding a garrisoned TC.
                if remembered.as_ref().is_some_and(|b| b.kind() == BuildingKind::TownCenter)
                    && army.len() < 7 && distance_squared(ucentre, to) < 400 {
                    let dx = home.x - to.x;
                    let dy = home.y - to.y;
                    let len = (dx * dx + dy * dy).max(1) as f64;
                    to = TileCoord::new(to.x + (10.0 * dx as f64 / len.sqrt()) as i32,
                        to.y + (10.0 * dy as f64 / len.sqrt()) as i32);
                }
                if units.iter().all(|u| distance_squared(u.tile(), to) <= 4) { continue; }
                o.send(Order::FormationMove { units: ids.clone(), formation: Formation::Line,
                    to, queued: false, attack_move: true });
                for id in ids { self.orders_at.insert(id, now); }
            }
        }
    }
}
