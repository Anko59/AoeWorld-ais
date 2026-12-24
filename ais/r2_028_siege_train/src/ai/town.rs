//! The town: Villagers, food from animals, Stewards, houses, farms, market, buildings, research
//! and training. Whatever matters most is paid first.
use super::{Ai, Ask, Turn, gap, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R,
    Stockpile, Tech, TileCoord, TradeResource, Unit, UnitKind as U, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Villagers one realm grows to.
const WORKERS: usize = 125;

#[derive(Default)]
pub struct Town {
    idle_since: BTreeMap<EntityId, u64>,
    hunters: BTreeMap<EntityId, EntityId>,
    /// Unfinished buildings: progress and the tick it last moved.
    works: BTreeMap<EntityId, (u16, u64, u64)>,
    busy: BTreeSet<EntityId>,
    /// Farms somebody was sent to, and until when nobody else is.
    farmed: BTreeMap<EntityId, u64>,
}

fn cost(turn: &Turn<'_>, eco: &Economy, kind: B) -> Stockpile {
    let done: Vec<Tech> = eco.researched().collect();
    turn.world
        .civilisation()
        .map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, &done))
}

fn price(turn: &Turn<'_>, eco: &Economy, kind: U) -> Stockpile {
    let done: Vec<Tech> = eco.researched().collect();
    turn.world
        .civilisation()
        .map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &done))
}

impl Ai {
    pub fn can_build(&self, turn: &Turn<'_>, kind: B) -> bool {
        !self.no_kind.contains(&(kind as u16))
            && turn
                .world
                .civilisation()
                .is_none_or(|c| c.building_available(kind))
    }

    /// Orders a building near `near` if it can be paid; otherwise its price is put aside.
    fn build(&mut self, turn: &mut Turn<'_>, eco: &Economy, kind: B, near_to: TileCoord) -> bool {
        if !self.can_build(turn, kind) {
            return false;
        }
        let price = cost(turn, eco, kind);
        if !turn.has(price) {
            turn.save(price);
            return false;
        }
        let avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(t, _)| *t).collect();
        let world = turn.world;
        let Some(site) = world
            .find_build_site(kind, near_to, 26, 1, &avoid)
            .or_else(|| world.find_build_site(kind, near_to, 44, 0, &avoid))
        else {
            return false;
        };
        let mut hands: Vec<Unit> = world.my_units(Some(U::Villager));
        hands.retain(|v| {
            !self.town.busy.contains(&v.id()) && !self.town.hunters.contains_key(&v.id())
        });
        hands.sort_by_key(|v| (distance_squared(v.tile(), site), v.id()));
        let want = if matches!(kind, B::House) { 1 } else { 3 };
        let builders: Vec<EntityId> = hands.iter().take(want).map(Unit::id).collect();
        if builders.is_empty() {
            return false;
        }
        self.town.busy.extend(builders.iter().copied());
        turn.save(price);
        let order = Order::Build { builders, kind, origin: site };
        self.send(turn, order, Ask::Site(kind, site));
        true
    }

    /// Foundations that nobody works on get hands again, hopeless ones are cancelled.
    fn finish_works(&mut self, turn: &mut Turn<'_>, buildings: &[Building]) {
        let now = turn.now;
        let open: Vec<&Building> = buildings.iter().filter(|b| !b.complete()).collect();
        self.town.works.retain(|id, _| open.iter().any(|b| b.id() == *id));
        for b in open {
            let progress = b.state.hp;
            let entry = self.town.works.entry(b.id()).or_insert((progress, now, now));
            if progress != entry.0 {
                *entry = (progress, now, entry.2);
                continue;
            }
            let (still, born) = (now - entry.1, now - entry.2);
            if still < 8 * turn.hz {
                continue;
            }
            entry.1 = now;
            if born > 150 * turn.hz && b.kind() != B::Bridge {
                self.bad_sites.push((b.footprint().min, now + 600 * turn.hz));
                let order = Order::CancelConstruction { building: b.id() };
                self.send(turn, order, Ask::Other("cancel"));
                continue;
            }
            let mut hands: Vec<Unit> = turn.world.my_units(Some(U::Villager));
            hands.sort_by_key(|v| (distance_squared(v.tile(), b.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(3).map(Unit::id).collect();
            if !builders.is_empty() {
                self.town.busy.extend(builders.iter().copied());
                let order = Order::Construct { builders, building: b.id() };
                self.send(turn, order, Ask::Other("construct"));
            }
        }
    }

    /// Sheep, boar and deer near home, which no Steward touches. Wolves and angry boar are met
    /// by everybody near.
    fn hunt(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit]) {
        if !self.due("hunt", turn.now, 2 * turn.hz) {
            return;
        }
        let world = turn.world;
        let animals = world.animals();
        for a in &animals {
            let at = a.position.tile_floor();
            let angry = (a.kind == AnimalKind::Wolf
                && a.hp > 0
                && villagers.iter().any(|v| near(v.tile(), at, 6)))
                || (a.kind == AnimalKind::Boar && a.hp > 0 && a.target.is_some_and(|t| {
                    villagers.iter().any(|v| v.id() == t)
                }));
            if angry && !self.bad_target(a.id) {
                let mut hands: Vec<&Unit> =
                    villagers.iter().filter(|v| near(v.tile(), at, 12)).collect();
                hands.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
                let units: Vec<EntityId> = hands.iter().take(8).map(|v| v.id()).collect();
                if !units.is_empty() {
                    self.town.busy.extend(units.iter().copied());
                    self.send(turn, Order::Hunt { units, animal: a.id }, Ask::Animal(a.id));
                }
                return;
            }
        }
        self.town.hunters.retain(|v, prey| {
            villagers.iter().any(|u| u.id() == *v)
                && animals.iter().any(|a| a.id == *prey && a.food_remaining + a.hp > 0)
        });
        if world.seconds() > 900 || villagers.len() < 6 {
            return;
        }
        let me = world.me();
        let prey = animals
            .iter()
            .filter(|a| a.kind != AnimalKind::Wolf && !self.bad_target(a.id))
            .filter(|a| a.owner.is_none() || a.owner == me)
            .filter(|a| a.food_remaining > 0 || a.hp > 0)
            .filter(|a| near(a.position.tile_floor(), home, 24))
            .min_by_key(|a| {
                let rank = match a.kind {
                    AnimalKind::Sheep => 0,
                    AnimalKind::Boar => 1,
                    _ => 2,
                };
                (rank, distance_squared(a.position.tile_floor(), home), a.id)
            });
        let Some(prey) = prey else { return };
        let want = match prey.kind {
            AnimalKind::Sheep => 4,
            AnimalKind::Boar => 7,
            _ => 4,
        }
        .min(villagers.len() * 2 / 5);
        // A boar is fought together or not at all.
        if prey.kind == AnimalKind::Boar && want < 7 {
            return;
        }
        let at = prey.position.tile_floor();
        let have = self.town.hunters.values().filter(|p| **p == prey.id).count();
        let working = villagers
            .iter()
            .filter(|v| self.town.hunters.get(&v.id()) == Some(&prey.id) && !v.idle())
            .count();
        if have >= want && working >= have {
            return;
        }
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| !self.town.busy.contains(&v.id()))
            .collect();
        hands.sort_by_key(|v| {
            (!self.town.hunters.contains_key(&v.id()), distance_squared(v.tile(), at), v.id())
        });
        let units: Vec<EntityId> = hands
            .iter()
            .take(want)
            .filter(|v| v.idle() || !self.town.hunters.contains_key(&v.id()))
            .map(|v| v.id())
            .collect();
        if units.is_empty() {
            return;
        }
        for u in &units {
            self.town.hunters.insert(*u, prey.id);
            self.town.busy.insert(*u);
        }
        self.send(turn, Order::Hunt { units, animal: prey.id }, Ask::Animal(prey.id));
    }

    /// Villagers whom nobody employs for some seconds go where the realm is shortest.
    fn idle_hands(&mut self, turn: &mut Turn<'_>, eco: &Economy, villagers: &[Unit]) {
        let now = turn.now;
        self.town.idle_since.retain(|id, _| villagers.iter().any(|v| v.id() == *id && v.idle()));
        let mut free = Vec::new();
        for v in villagers.iter().filter(|v| v.idle()) {
            let since = *self.town.idle_since.entry(v.id()).or_insert(now);
            let wait = if v.managed_by().is_some() { 12 } else { 4 };
            if now >= since + wait * turn.hz && !self.town.busy.contains(&v.id()) {
                free.push(*v);
            }
        }
        if free.is_empty() || !self.due("idle", now, 3 * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let world = turn.world;
        self.town.farmed.retain(|_, until| *until > now);
        let farms = world.my_complete_buildings(Some(B::Farm));
        for (i, v) in free.iter().take(10).enumerate() {
            // A field nobody has been sent to lately, when food is what is short.
            if s.food < s.wood.max(400)
                && let Some(farm) = farms
                    .iter()
                    .filter(|f| !self.town.farmed.contains_key(&f.id()))
                    .filter(|f| near(f.center(), v.tile(), 40))
                    .min_by_key(|f| (distance_squared(f.center(), v.tile()), f.id()))
            {
                self.town.farmed.insert(farm.id(), now + 90 * turn.hz);
                self.town.idle_since.insert(v.id(), now);
                let order = Order::Farm { unit: v.id(), farm: farm.id() };
                self.send(turn, order, Ask::Other("farmer"));
                continue;
            }
            let kind =if s.wood < 150 || i % 3 == 0 {
                R::Wood
            } else if s.gold < s.food / 2 {
                R::Gold
            } else {
                R::Food
            };
            let at = v.tile();
            let node = [kind, R::Wood]
                .iter()
                .find_map(|kind| {
                    world
                        .resources(Some(*kind))
                        .into_iter()
                        .filter(|n| {
                            !self.bad_nodes.contains_key(&n.id)
                                && !world.known_water(n.tile)
                                && near(n.tile, at, 50)
                        })
                        .min_by_key(|n| (distance_squared(n.tile, at), n.id))
                });
            if let Some(node) = node {
                self.town.idle_since.insert(v.id(), now);
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// Weights for the Stewards, as food, wood, gold, stone.
    fn weights(&self, eco: &Economy, villagers: usize) -> [u8; 4] {
        let s = eco.stockpile();
        match eco.age() {
            Age::Dark if villagers >= 18 => [68, 32, 0, 0],
            Age::Dark => [62, 38, 0, 0],
            Age::Feudal if s.wood < 150 => [36, 48, 16, 0],
            Age::Feudal if s.food > 800 => [30, 40, 30, 0],
            Age::Feudal => [50, 30, 20, 0],
            _ => {
                let mut w = [40_u8, 34, 26, 0];
                if s.wood < 200 {
                    w = [34, 52, 14, 0];
                } else if s.food < 200 {
                    w = [62, 26, 12, 0];
                } else if s.gold < 250 {
                    w = [32, 30, 38, 0];
                } else if s.wood > 900 && s.food < 900 {
                    w = [56, 16, 28, 0];
                }
                if s.stone < 100 && villagers > 45 && s.wood > 200 {
                    w[0] -= 8;
                    w[3] = 8;
                }
                w
            }
        }
    }

    fn stewards(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], count: usize) {
        let mut weights = self.weights(eco, count);
        if !self.can_build(turn, B::Farm) && eco.age() != Age::Dark {
            // Wood and gold buy what the fields cannot give.
            weights = [20, 55, 25, 0];
        }
        let towns: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .collect();
        let mut seated = 0;
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    seated += 1;
                    let moved =
                        report.weights.iter().zip(weights).any(|(a, b)| a.abs_diff(b) >= 4);
                    if (moved || report.training || report.cap != 100)
                        && self.due("steward", turn.now, 3 * turn.hz)
                    {
                        let order = Order::StewardSettings {
                            unit: seat.id,
                            weights,
                            cap: 100,
                            training: false,
                        };
                        self.send(turn, order, Ask::Other("steward"));
                    }
                }
            }
        }
        let empty: Vec<&&Building> = towns
            .iter()
            .filter(|t| !t.garrison().iter().any(|g| g.kind == U::Steward))
            .collect();
        if empty.is_empty() {
            return;
        }
        let roaming = turn.world.my_units(Some(U::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle()) {
            if self.due("seat", turn.now, 8 * turn.hz) {
                let at = steward.tile();
                if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), at)) {
                    let order = Order::Garrison { unit: steward.id(), building: town.id() };
                    self.send(turn, order, Ask::Other("seat"));
                }
            }
            return;
        }
        let queued = buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let enough = if seated == 0 { count >= 15 } else { count >= 8 + 22 * seated };
        if castle && roaming.is_empty() && !queued && enough {
            let price = price(turn, eco, U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len())
                && turn.pay(price)
            {
                let order = Order::Train { building: town.id(), kind: U::Steward };
                self.send(turn, order, Ask::Other("new steward"));
            }
        }
    }

    fn market(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building]) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, 4 * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let building = market.id();
        let buy = |resource| Order::MarketBuy { building, resource };
        let sell = |resource| Order::MarketSell { building, resource };
        let order = if s.food < 150 && s.gold > 140 && s.wood > 120 {
            buy(TradeResource::Food)
        } else if s.food < 150 && s.wood > 350 {
            sell(TradeResource::Wood)
        } else if s.wood < 120 && s.gold > 350 {
            buy(TradeResource::Wood)
        } else if s.food < 150 && s.gold > 350 {
            buy(TradeResource::Food)
        } else if s.wood > 700 && s.food < 500 || s.wood > 1500 && s.gold < 500 {
            sell(TradeResource::Wood)
        } else if s.food > 1500 && s.gold < 600 {
            sell(TradeResource::Food)
        } else if s.stone > 800 {
            sell(TradeResource::Stone)
        } else if s.gold > 1500 && s.wood < 600 {
            buy(TradeResource::Wood)
        } else if s.gold > 1500 && s.food < 600 {
            buy(TradeResource::Food)
        } else {
            return;
        };
        self.send(turn, order, Ask::Other("market"));
    }

    /// A realm that cannot lay Farms lives on the sea and on the Market.
    fn without_farms(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        home: TileCoord,
    ) {
        if self.can_build(turn, B::Farm) || !self.due("sea", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let s = eco.stockpile();
        if eco.age() != Age::Dark
            && let Some(m) = buildings.iter().find(|b| b.kind() == B::Market && b.complete())
        {
            let building = m.id();
            if s.food < 500 && s.wood > 300 {
                let lots = ((s.wood - 200) / 100).min(5);
                let order = Order::MarketTrade {
                    building,
                    resource: TradeResource::Wood,
                    buy: false,
                    lots,
                };
                self.send(turn, order, Ask::Other("sell wood"));
            }
            if s.food < 300 && s.gold >= 150 {
                let order = Order::MarketBuy { building, resource: TradeResource::Food };
                self.send(turn, order, Ask::Other("buy food"));
            }
        } else if eco.age() != Age::Dark && !buildings.iter().any(|b| b.kind() == B::Market) {
            self.build(turn, eco, B::Market, home);
        }
        let fish: Vec<_> = world
            .resources(Some(R::Food))
            .into_iter()
            .filter(|n| world.known_water(n.tile) && !self.bad_nodes.contains_key(&n.id))
            .filter(|n| near(n.tile, home, 70))
            .collect();
        if fish.is_empty() {
            return;
        }
        let Some(dock) = buildings.iter().find(|b| b.kind() == B::Dock) else {
            if let Some(n) = fish.iter().min_by_key(|n| (distance_squared(n.tile, home), n.id)) {
                self.build(turn, eco, B::Dock, n.tile);
            }
            return;
        };
        let boats = world.my_units(Some(U::FishingShip));
        let price = price(turn, eco, U::FishingShip);
        if dock.idle() && boats.len() < 12 && turn.pay(price) {
            let order = Order::Train { building: dock.id(), kind: U::FishingShip };
            self.send(turn, order, Ask::Other("boat"));
        }
        for boat in boats.iter().filter(|b| b.idle()).take(4) {
            if let Some(n) =
                fish.iter().min_by_key(|n| (distance_squared(n.tile, boat.tile()), n.id))
            {
                let order = Order::Gather { unit: boat.id(), resource: n.id };
                self.send(turn, order, Ask::Node(n.id));
            }
        }
    }

    fn research(&mut self,turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], tech: Tech) -> bool {
        let Some(civ) = turn.world.civilisation() else {
            return false;
        };
        if eco.has_researched(tech)
            || self.bad_techs.contains_key(&(tech as u8))
            || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
        {
            return false;
        }
        let done: Vec<Tech> = eco.researched().collect();
        let Some(row) = civ.technologies().iter().find(|row| row.tech == tech) else {
            return false;
        };
        if row.age > eco.age() || !civ.meets_technology_prerequisite(row, &done) {
            return false;
        }
        let Some(at) = buildings
            .iter()
            .find(|b| b.kind() == row.building && b.complete() && b.state.production_queue.is_empty())
        else {
            return false;
        };
        let price = civ.tech_cost(tech, &done);
        if !turn.pay(price) {
            return false;
        }
        let building = at.id();
        self.send(turn, Order::Research { building, tech }, Ask::Study(tech));
        true
    }

    /// Trains the line `line` at every free building of `kind`, at most `limit` in the queues.
    fn train_line(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        kind: B,
        lines: &[U],
        limit: usize,
    ) -> usize {
        let Some(civ) = turn.world.civilisation() else {
            return 0;
        };
        let done: Vec<Tech> = eco.researched().collect();
        let options = civ.training_options(kind, eco.age(), &done);
        let Some(unit) = lines.iter().find_map(|line| {
            options.iter().copied().find(|o| rules::unit_profile(*o).line == *line)
        }) else {
            return 0;
        };
        let price = civ.unit_cost(unit, &done);
        let mut sent = 0;
        for b in buildings.iter().filter(|b| b.kind() == kind && b.idle()) {
            if sent >= limit || eco.free_population() == 0 || !turn.pay(price) {
                break;
            }
            self.send(turn, Order::Train { building: b.id(), kind: unit }, Ask::Other("train"));
            sent += 1;
        }
        sent
    }

    /// Whether the civilisation can ever train this line in this building.
    fn has_line(&self, turn: &Turn<'_>, kind: B, line: U) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| c.has_training(kind, |u| rules::unit_profile(u).line == line))
    }

    pub fn run_town(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let count = villagers.len();
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        if self.due("free", turn.now, 6 * turn.hz) {
            self.town.busy.clear();
        }
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
        let done = |k: B| buildings.iter().filter(|b| b.kind() == k && b.complete()).count();
        let pending = |k: B| total(k) - done(k);
        let queued_tech =
            |t: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|x| x == t));

        self.finish_works(turn, &buildings);
        self.hunt(turn, home, &villagers);
        self.idle_hands(turn, eco, &villagers);
        self.stewards(turn, eco, &buildings, count);
        self.market(turn, eco, &buildings);
        self.without_farms(turn, eco, &buildings, home);

        let towns: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .collect();
        // A realm without a Town Center builds one before anything else.
        if total(B::TownCenter) == 0 {
            if let Some(v) = villagers.first() {
                if eco.stockpile().stone < 100
                    && eco.stockpile().wood > 400
                    && let Some(m) = buildings.iter().find(|b| b.kind() == B::Market && b.complete())
                    && self.due("stone", turn.now, 3 * turn.hz)
                {
                    let order = Order::MarketBuy { building: m.id(), resource: TradeResource::Stone };
                    self.send(turn, order, Ask::Other("stone"));
                }
                self.build(turn, eco, B::TownCenter, v.tile());
            }
        }

        // --- Ages.
        let feudal_types = [B::Barracks, B::Mill, B::LumberCamp, B::MiningCamp]
            .iter()
            .filter(|k| done(**k) > 0)
            .count();
        let advancing = queued_tech(Tech::FeudalAge) || queued_tech(Tech::CastleAge);
        let mut hold_villagers = false;
        if age == Age::Dark && count >= 21 && !advancing && feudal_types >= 2 {
            if !self.research(turn, eco, &buildings, Tech::FeudalAge) {
                turn.save(Stockpile { food: 500, wood: 0, gold: 0, stone: 0 });
                hold_villagers = eco.stockpile().food >= 350;
            }
        }
        let castle_types = [B::ArcheryRange, B::Stable, B::Blacksmith, B::Market]
            .iter()
            .filter(|k| done(**k) > 0)
            .count();
        if age == Age::Feudal && count >= 28 && !advancing && castle_types >= 2 {
            if !self.research(turn, eco, &buildings, Tech::CastleAge) {
                turn.save(Stockpile { food: 800, wood: 0, gold: 200, stone: 0 });
            }
        }

        // --- Villagers.
        let in_queue: usize = towns
            .iter()
            .map(|t| t.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        if count + in_queue < WORKERS && !hold_villagers {
            let price = price(turn, eco, U::Villager);
            for town in &towns {
                if town.state.production_queue.is_empty() && eco.free_population() > 0 {
                    if !turn.pay(price) {
                        break;
                    }
                    let order = Order::Train { building: town.id(), kind: U::Villager };
                    self.send(turn, order, Ask::Other("villager"));
                }
            }
        }

        // --- Houses.
        let coming = pending(B::House) as u32 * 5;
        let want_room = if castle { 14 } else if age == Age::Feudal { 7 } else { 4 };
        if eco.free_population() + coming < want_room
            && eco.population_cap() + coming < 300
            && pending(B::House) < if castle { 3 } else { 1 }
            && self.due("house", turn.now, 3 * turn.hz)
        {
            let n = total(B::House) as i32;
            let near_to = TileCoord::new(home.x + (n % 3 - 1) * 9, home.y + ((n / 3) % 3 - 1) * 9);
            self.build(turn, eco, B::House, near_to);
        }

        // --- The first rams come before anything else that costs wood or gold.
        if castle {
            let rams = world.my_units(Some(U::BatteringRam)).len()
                + world.my_units(Some(U::CappedRam)).len()
                + world.my_units(Some(U::SiegeRam)).len();
            if rams < 5 && done(B::SiegeWorkshop) > 0 {
                let shops = buildings.iter().any(|b| b.kind() == B::SiegeWorkshop && b.idle());
                if shops
                    && self.train_line(turn, eco, &buildings, B::SiegeWorkshop, &[U::BatteringRam], 2)
                        == 0
                {
                    let ram = price(turn, eco, U::BatteringRam);
                    turn.save(ram);
                }
            }
        }

        // --- A Mining Camp at the next gold field when gold runs short.
        if castle
            && eco.stockpile().gold < 250
            && total(B::MiningCamp) < 1 + count / 25
            && pending(B::MiningCamp) == 0
            && self.due("gold camp", turn.now, 20 * turn.hz)
        {
            let camps: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| matches!(b.kind(), B::MiningCamp | B::TownCenter))
                .map(Building::center)
                .collect();
            let gold = world
                .resources(Some(R::Gold))
                .into_iter()
                .filter(|n| camps.iter().all(|c| !near(n.tile, *c, 7)))
                .filter(|n| !self.known.values().any(|k| near(k.center(), n.tile, 25)))
                .map(|n| n.tile)
                .min_by_key(|t| (distance_squared(*t, home), *t));
            if let Some(at) = gold
                && near(at, home, 60)
            {
                self.build(turn, eco, B::MiningCamp, at);
            }
        }

        // --- Buildings, one order of each kind at a time.
        // Every decision, so that the price stays put aside until it is paid.
        {
            if age == Age::Dark && count >= 17 && feudal_types < 2 && total(B::LumberCamp) == 0 {
                let wood = world.nearest_resource(R::Wood, home).map(|n| n.tile);
                if let Some(at) = wood {
                    self.build(turn, eco, B::LumberCamp, at);
                }
            }
            if total(B::Barracks) == 0 && count >= 14 {
                self.build(turn, eco, B::Barracks, home);
            }
            if age != Age::Dark {
                if total(B::Blacksmith) == 0 {
                    self.build(turn, eco, B::Blacksmith, home);
                }
                if total(B::Market) == 0 && total(B::Blacksmith) > 0 {
                    self.build(turn, eco, B::Market, home);
                }
                if total(B::ArcheryRange) == 0 && total(B::Market) > 0 {
                    self.build(turn, eco, B::ArcheryRange, home);
                }
            }
            if castle {
                let rich = eco.stockpile().wood > 600 && eco.stockpile().food > 500;
                let (mut shops, mut barracks, mut ranges) = (1, 2, 1);
                if count >= 45 {
                    (shops, barracks, ranges) = (2, 3, 3);
                }
                if rich && count >= 70 {
                    (shops, barracks, ranges) = (3, 6, 6);
                }
                if total(B::SiegeWorkshop) < shops && done(B::Blacksmith) > 0 {
                    self.build(turn, eco, B::SiegeWorkshop, home);
                }
                if total(B::Barracks) < barracks {
                    self.build(turn, eco, B::Barracks, home);
                }
                if total(B::ArcheryRange) < ranges && total(B::SiegeWorkshop) > 0 {
                    self.build(turn, eco, B::ArcheryRange, home);
                }
                // Imperial needs a second Castle Age building beside the Workshop.
                if count >= 75
                    && total(B::University) + total(B::Castle) + total(B::Monastery) == 0
                {
                    let kind = if eco.stockpile().stone >= 650 {
                        B::Castle
                    } else if self.can_build(turn, B::University) {
                        B::University
                    } else {
                        B::Monastery
                    };
                    self.build(turn, eco, kind, home);
                }
                let towns_wanted = if count >= 60 { 4 } else if count >= 32 { 3 } else { 1 };
                if total(B::TownCenter) > 0
                    && total(B::TownCenter) < towns_wanted
                    && pending(B::TownCenter) == 0
                    && total(B::SiegeWorkshop) > 0
                {
                    // By the richest free wood or gold, away from the towns that stand.
                    let apart: Vec<TileCoord> = buildings
                        .iter()
                        .filter(|b| b.kind() == B::TownCenter)
                        .map(Building::center)
                        .collect();
                    let spot = world
                        .resources(Some(R::Gold))
                        .into_iter()
                        .chain(world.resources(Some(R::Wood)))
                        .filter(|n| apart.iter().all(|t| !near(n.tile, *t, 16)))
                        .filter(|n| !self.known.values().any(|k| near(k.center(), n.tile, 30)))
                        .map(|n| n.tile)
                        .min_by_key(|t| (distance_squared(*t, home), *t));
                    let eco_stone = eco.stockpile().stone;
                    if eco_stone >= 100 {
                        self.build(turn, eco, B::TownCenter, spot.unwrap_or(home));
                    } else if let Some(m) =
                        buildings.iter().find(|b| b.kind() == B::Market && b.complete())
                        && eco.stockpile().gold > 500
                    {
                        let order =
                            Order::MarketBuy { building: m.id(), resource: TradeResource::Stone };
                        self.send(turn, order, Ask::Other("stone"));
                    }
                }
            }
        }

        // --- Farms, when the Steward lays too few.
        let fields = total(B::Farm);
        let wanted = (count * 2 / 5).min(48);
        if (age != Age::Dark || count >= 19)
            && fields < wanted
            && pending(B::Farm) < 2
            && eco.stockpile().food < 900
            && self.due("farm", turn.now, 4 * turn.hz)
        {
            if done(B::Mill) == 0 && self.can_build(turn, B::Farm) {
                if total(B::Mill) == 0 {
                    let near_to = TileCoord::new(home.x + 6, home.y + 6);
                    self.build(turn, eco, B::Mill, near_to);
                }
            }
            let at = buildings
                .iter()
                .filter(|b| matches!(b.kind(), B::TownCenter | B::Mill) && b.complete())
                .min_by_key(|t| {
                    let close = buildings
                        .iter()
                        .filter(|f| f.kind() == B::Farm && gap(f.center(), t.center()) < 14.0)
                        .count();
                    (close / 6, distance_squared(t.center(), home))
                })
                .map_or(home, Building::center);
            self.build(turn, eco, B::Farm, at);
        }

        // --- Research.
        if self.due("study", turn.now, 4 * turn.hz) && (age != Age::Dark) {
            let economy = [
                Tech::DoubleBitAxe,
                Tech::HorseCollar,
                Tech::Wheelbarrow,
                Tech::GoldMining,
                Tech::BowSaw,
                Tech::HandCart,
                Tech::HeavyPlow,
            ];
            if castle || eco.stockpile().wood > 200 {
                for tech in economy {
                    if self.research(turn, eco, &buildings, tech) {
                        break;
                    }
                }
            }
            if castle && total(B::SiegeWorkshop) > 0 && count >= 40 {
                for tech in [Tech::Pikeman, Tech::LongSwordsman, Tech::Crossbowman, Tech::Forging] {
                    if self.research(turn, eco, &buildings, tech) {
                        break;
                    }
                }
            }
            if age == Age::Castle
                && count >= 80
                && eco.stockpile().food > 1100
                && total(B::University) + total(B::Castle) + total(B::Monastery) > 0
            {
                self.research(turn, eco, &buildings, Tech::ImperialAge);
            }
            if age == Age::Imperial {
                for tech in [Tech::CappedRam, Tech::SiegeRam, Tech::Arbalester, Tech::TwoHandedSwordsman]
                {
                    if self.research(turn, eco, &buildings, tech) {
                        break;
                    }
                }
            }
        }

        // --- Soldiers. Rams first: they are what ends a game.
        let soldiers = world.my_units(None);
        let alive = |line: U| {
            soldiers.iter().filter(|u| rules::unit_profile(u.kind()).line == line).count()
        };
        let foot = alive(U::Militia) + alive(U::Spearman);
        let bows = alive(U::Archer) + alive(U::Skirmisher);
        let rams = soldiers.iter().filter(|u| rules::unit_profile(u.kind()).siege).count();
        let rams_left = self.has_line(turn, B::SiegeWorkshop, U::BatteringRam);
        let threatened = world
            .visible_enemies()
            .iter()
            .any(|e| e.is_military() && near(e.tile(), home, 28));
        if castle {
            let want_rams = 6 + foot / 6 + bows / 8;
            if rams < want_rams.min(if rams_left { 18 } else { 10 }) {
                self.train_line(
                    turn,
                    eco,
                    &buildings,
                    B::SiegeWorkshop,
                    &[U::BatteringRam, U::Mangonel],
                    3,
                );
            }
        }
        let bow_line = self.has_line(turn, B::ArcheryRange, U::Archer);
        let guard = if age == Age::Dark {
            0
        } else if age == Age::Feudal {
            if threatened || count >= 40 { 14 } else if count >= 24 { 4 } else { 0 }
        } else if eco.state.recent_deliveries[0] < 200 && eco.stockpile().food < 300 {
            // A hungry town cannot keep a big army.
            (count / 2).max(20)
        } else {
            110
        };
        if foot + bows < guard {
            if bow_line && (castle || threatened) && bows < foot + 8 {
                self.train_line(turn, eco, &buildings, B::ArcheryRange, &[U::Archer, U::Skirmisher], 6);
            }
            // In Feudal the gold is for the Castle Age: spears, unless somebody is at the door.
            let lines: &[U] = if age == Age::Feudal && !threatened {
                &[U::Spearman, U::Militia]
            } else if foot % 3 == 2 {
                &[U::Spearman, U::Militia]
            } else {
                &[U::Militia, U::Spearman]
            };
            let sent = self.train_line(turn, eco, &buildings, B::Barracks, lines, 6);
            if sent == 0 && eco.stockpile().gold < 100 {
                self.train_line(turn, eco, &buildings, B::Barracks, &[U::Spearman], 4);
            }
        }
    }
}
