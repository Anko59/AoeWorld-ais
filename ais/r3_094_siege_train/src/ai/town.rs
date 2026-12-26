//! The town: Steward settings, Villagers, buildings, ages, research, Market and training.
use super::{Ai, Purse, age_index, building_price, cost};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Order, ResourceKind, ResourceNode, Stockpile, Tech,
    TileCoord, TileRect, TradeResource, Unit, UnitKind, World, distance_squared as d2,
    program::Orders, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Town {
    stewards: BTreeSet<EntityId>,
    settings: BTreeMap<EntityId, ([u8; 4], u8, bool, u64)>,
    idle_since: BTreeMap<EntityId, u64>,
    /// Villagers on their way to build, and when they may be taken again.
    busy: BTreeMap<EntityId, u64>,
    next_build: u64,
    next_trade: u64,
    next_construct: u64,
    next_market_scan: u64,
    alarm: bool,
}

fn footprint_clear(world: &World, at: TileCoord, r: i32, kind: ResourceKind) -> usize {
    world
        .resources_in(
            Some(kind),
            TileRect::new(TileCoord::new(at.x - r, at.y - r), TileCoord::new(at.x + r, at.y + r)),
        )
        .len()
}

impl Ai {
    pub fn run_town(&mut self, world: &World, orders: &mut Orders, purse: &mut Purse, home: TileCoord) {
        let Some(economy) = world.economy() else {
            return;
        };
        let now = world.seconds();
        let age = economy.age();
        let villagers = economy.state.unit_counts[UnitKind::Villager as usize] as usize;
        let towns = world.my_complete_buildings(Some(B::TownCenter));
        let mine = world.my_buildings(None);
        let count = |k: B| mine.iter().filter(|b| b.kind() == k).count();
        let done = |k: B| mine.iter().filter(|b| b.kind() == k && b.complete()).count();

        // Which age is being saved for.
        let next_age = match age {
            Age::Dark if villagers >= 21 => Some(Tech::FeudalAge),
            Age::Feudal if villagers >= 30 => Some(Tech::CastleAge),
            Age::Castle if villagers >= 95 && done(B::SiegeWorkshop) > 0 => Some(Tech::ImperialAge),
            _ => None,
        };
        let age_ready = |tech: Tech| {
            world.civilisation().is_some_and(|civ| {
                civ.technologies().iter().any(|row| {
                    row.tech == tech
                        && (row.building_count == 0
                            || row.building_kinds.iter().filter(|&&k| done(k) > 0).count() >= row.building_count)
                })
            })
        };
        let researched: Vec<Tech> = economy.researched().collect();
        let tech_price = |t: Tech| {
            world
                .civilisation()
                .map_or_else(|| rules::tech_cost(t), |c| c.tech_cost(t, &researched))
        };
        let researching_age = towns.iter().any(|t| {
            t.state.production_queue.iter().any(|q| format!("{:?}", q.kind).contains("Age"))
        });
        let s = economy.stockpile();
        let mut saving = false;
        if let Some(tech) = next_age
            && !researching_age
            && age_ready(tech)
        {
            let price = tech_price(tech);
            // Only stop the Town Center when the price is within reach.
            saving = s.food * 100 >= price.food * 55 && s.gold * 100 >= price.gold * 40;
            if let Some(tc) = towns.iter().find(|t| t.state.production_queue.is_empty()) {
                if purse.pay(price) {
                    orders.send(Order::Research { building: tc.id(), tech });
                    saving = false;
                } else if saving {
                    purse.hold(price);
                }
            } else if saving {
                purse.hold(price);
            }
        }

        self.stewards_run(world, orders, purse, &towns, age, villagers, saving);
        self.hands(world, orders, &mine, age, villagers, home);
        self.places(world, orders, purse, &mine, &towns, age, villagers, home);
        self.train_and_study(world, orders, purse, &mine, age, saving);
        self.market(world, orders, &mine, age, count(B::TownCenter));
    }

    fn stewards_run(
        &mut self,
        world: &World,
        orders: &mut Orders,
        purse: &mut Purse,
        towns: &[Building],
        age: Age,
        villagers: usize,
        saving: bool,
    ) {
        let now = world.seconds();
        for unit in world.my_units(Some(UnitKind::Steward)) {
            self.town.stewards.insert(unit.id());
        }
        let mut seated = BTreeSet::new();
        let mut occupied = BTreeSet::new();
        for tc in towns {
            for guest in tc.garrison() {
                if guest.kind == UnitKind::Steward {
                    self.town.stewards.insert(guest.id);
                    seated.insert(guest.id);
                    occupied.insert(tc.id());
                }
            }
        }
        // A walking Steward takes an empty chair.
        if now % 6 == 0 {
            for unit in world.my_units(Some(UnitKind::Steward)) {
                if unit.idle()
                    && let Some(tc) = towns
                        .iter()
                        .filter(|t| !occupied.contains(&t.id()))
                        .min_by_key(|t| d2(t.center(), unit.tile()))
                {
                    occupied.insert(tc.id());
                    orders.send(Order::Garrison { unit: unit.id(), building: tc.id() });
                }
            }
        }
        let s = world.economy().map(|e| e.stockpile()).unwrap_or_default();
        let mut w: [u32; 4] = match age {
            Age::Dark => [68, 32, 0, 0],
            Age::Feudal => [52, 33, 15, 0],
            Age::Castle => [46, 27, 22, 5],
            Age::Imperial => [48, 24, 24, 4],
        };
        if age >= Age::Feudal {
            if s.wood < 150 {
                w[1] += 20;
            }
            if s.wood > 1500 {
                w[1] /= 3;
            }
            if s.food > 2000 {
                w[0] /= 2;
            }
            if s.gold > 1500 {
                w[2] /= 3;
            }
            if age >= Age::Castle && s.stone < 150 && towns.len() < 4 {
                w[3] += 6;
            }
        }
        let weights = [w[0] as u8, w[1] as u8, w[2] as u8, w[3] as u8];
        // Settings for every Steward seen; a seated one is not listed among the units.
        let training = !saving;
        let wanted = (weights, 100u8, training);
        for &id in &self.town.stewards {
            let old = self.town.settings.get(&id);
            let stale = old.is_none_or(|o| {
                o.2 != training
                    || now >= o.3 + 45
                    || (now >= o.3 + 10 && (o.0, o.1) != (wanted.0, wanted.1))
            });
            if stale {
                orders.send(Order::StewardSettings {
                    unit: id,
                    weights: wanted.0,
                    cap: wanted.1,
                    training: wanted.2,
                });
                self.town.settings.insert(id, (wanted.0, wanted.1, wanted.2, now));
            }
        }
        // Beyond one Steward's hundred, and without one, the Town Centers are ours to run.
        let goal = if towns.len() >= 2 { 190 } else { 120 };
        let ours = seated.is_empty() || villagers >= 99;
        if ours && !saving && villagers < goal {
            let price = cost(world, UnitKind::Villager);
            for tc in towns {
                if tc.state.production_queue.is_empty() && purse.pay(price) {
                    orders.send(Order::Train { building: tc.id(), kind: UnitKind::Villager });
                }
            }
        }
        // A second and third Steward for the further towns.
        if age >= Age::Castle
            && villagers >= 90
            && towns.len() >= 2
            && seated.len() < 2
            && world.my_units(Some(UnitKind::Steward)).is_empty()
            && let Some(tc) = towns.iter().find(|t| !occupied.contains(&t.id()) && t.state.production_queue.is_empty())
        {
            let price = cost(world, UnitKind::Steward);
            if purse.pay(price) {
                orders.send(Order::Train { building: tc.id(), kind: UnitKind::Steward });
            }
        }
    }

    /// Villagers nobody manages are given work; foundations are given builders.
    fn hands(
        &mut self,
        world: &World,
        orders: &mut Orders,
        mine: &[Building],
        age: Age,
        villagers: usize,
        home: TileCoord,
    ) {
        let now = world.seconds();
        let units = world.my_units(Some(UnitKind::Villager));
        let mut farmers: BTreeSet<TileCoord> = BTreeSet::new();
        for u in &units {
            farmers.insert(u.tile());
        }
        self.town.busy.retain(|_, until| *until > now);
        let mut free: Vec<&Unit> = Vec::new();
        for u in &units {
            if u.idle() && !self.town.busy.contains_key(&u.id()) {
                let since = *self.town.idle_since.entry(u.id()).or_insert(now);
                let grace = if u.managed_by().is_some() { 25 } else if villagers > 99 || self.town.stewards.is_empty() { 3 } else { 10 };
                if now >= since + grace {
                    free.push(u);
                }
            } else {
                self.town.idle_since.remove(&u.id());
            }
        }
        if !free.is_empty() {
            let farms: Vec<&Building> = mine
                .iter()
                .filter(|b| {
                    b.kind() == B::Farm
                        && b.complete()
                        && b.state.food_remaining.is_some_and(|f| f > 0)
                        && !units.iter().any(|u| {
                            let f = b.footprint();
                            let t = u.tile();
                            t.x >= f.min.x && t.x < f.max.x && t.y >= f.min.y && t.y < f.max.y
                        })
                })
                .collect();
            let mut farms = farms.into_iter();
            let s = world.economy().map(|e| e.stockpile()).unwrap_or_default();
            let trees: Vec<ResourceNode> = world.resources(Some(ResourceKind::Wood));
            let foods: Vec<ResourceNode> = world.resources(Some(ResourceKind::Food));
            let golds: Vec<ResourceNode> = world.resources(Some(ResourceKind::Gold));
            let mut taken: BTreeMap<u64, u8> = BTreeMap::new();
            for (i, u) in free.iter().take(12).enumerate() {
                if let Some(farm) = farms.next() {
                    orders.send(Order::Farm { unit: u.id(), farm: farm.id() });
                    self.town.busy.insert(u.id(), now + 25);
                    continue;
                }
                let list = if age == Age::Dark {
                    if i % 3 == 2 { &trees } else { &foods }
                } else if s.gold < s.wood && i % 2 == 0 {
                    &golds
                } else if s.food < s.wood && i % 3 == 0 {
                    &foods
                } else {
                    &trees
                };
                let node = [list, &trees, &golds, &foods]
                    .into_iter()
                    .filter_map(|l| {
                        l.iter()
                            .filter(|n| d2(n.tile, u.tile()) < 70 * 70 && taken.get(&n.id).is_none_or(|&c| c < 2))
                            .min_by_key(|n| d2(n.tile, u.tile()))
                    })
                    .next();
                if let Some(node) = node {
                    *taken.entry(node.id).or_default() += 1;
                    orders.send(Order::Gather { unit: u.id(), resource: node.id });
                    self.town.busy.insert(u.id(), now + 20);
                }
            }
        }
        // Foundations without builders.
        if now >= self.town.next_construct {
            self.town.next_construct = now + 8;
            let mut used = BTreeSet::new();
            for site in mine.iter().filter(|b| !b.complete() && !matches!(b.kind(), B::Farm | B::FishTrap)) {
                if self.hopeless.get(&site.id()).is_some_and(|&n| n >= 3) {
                    orders.send(Order::CancelConstruction { building: site.id() });
                    self.refused_sites.push(site.footprint().min);
                    continue;
                }
                let near = units
                    .iter()
                    .filter(|u| {
                        matches!(u.state.task, aoe_sdk::UnitTask::Building) && d2(u.tile(), site.center()) < 100
                    })
                    .count();
                let want = if matches!(site.kind(), B::TownCenter | B::Castle) { 6 } else if site.kind() == B::House { 1 } else { 3 };
                if near >= want {
                    continue;
                }
                let mut pool: Vec<&Unit> = units
                    .iter()
                    .filter(|u| {
                        !used.contains(&u.id())
                            && !matches!(u.state.task, aoe_sdk::UnitTask::Building)
                            && !self.town.busy.contains_key(&u.id())
                    })
                    .collect();
                pool.sort_by_key(|u| d2(u.tile(), site.center()));
                let builders: Vec<EntityId> = pool.iter().take(want - near).map(|u| u.id()).collect();
                if builders.is_empty() {
                    continue;
                }
                used.extend(builders.iter().copied());
                for &b in &builders {
                    self.town.busy.insert(b, now + 15);
                }
                let seq = orders.send(Order::Construct { builders, building: site.id() });
                self.ask_construct(seq, site.id());
            }
        }
        let _ = home;
    }

    pub fn place(&mut self, world: &World, orders: &mut Orders, kind: B, near: TileCoord, count: usize) -> bool {
        let now = world.seconds();
        let mut pool: Vec<Unit> = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|u| !self.town.busy.contains_key(&u.id()) && u.state.task != aoe_sdk::UnitTask::Building)
            .collect();
        pool.sort_by_key(|u| d2(u.tile(), near));
        if pool.is_empty() {
            return false;
        }
        let mut avoid = self.refused_sites.clone();
        for _ in 0..8 {
            let Some(site) = [10, 22, 34]
                .into_iter()
                .find_map(|r| world.find_build_site(kind, near, r, 1, &avoid))
            else {
                return false;
            };
            let Some(builder) = pool.iter().take(6).find(|u| world.land_reachable(u.tile(), site)) else {
                avoid.push(site);
                continue;
            };
            let first = builder.id();
            let mut builders = vec![first];
            builders.extend(pool.iter().filter(|u| u.id() != first).take(count.saturating_sub(1)).map(|u| u.id()));
            for &b in &builders {
                self.town.busy.insert(b, now + 20);
            }
            let seq = orders.send(Order::Build { builders, kind, origin: site });
            self.ask_site(seq, site);
            return true;
        }
        false
    }

    /// The next building the town owes itself, one per two seconds.
    fn places(
        &mut self,
        world: &World,
        orders: &mut Orders,
        purse: &mut Purse,
        mine: &[Building],
        towns: &[Building],
        age: Age,
        villagers: usize,
        home: TileCoord,
    ) {
        let now = world.seconds();
        let economy = world.economy().unwrap();
        let count = |k: B| mine.iter().filter(|b| b.kind() == k).count();
        let done = |k: B| mine.iter().filter(|b| b.kind() == k && b.complete()).count();
        let pending = |k: B| mine.iter().any(|b| b.kind() == k && !b.complete());
        let s = economy.stockpile();
        let mut wants: Vec<(B, TileCoord, usize)> = Vec::new();
        let base = towns.first().map_or(home, |t| t.center());
        let front = self.war.muster(base);
        let schools_at = toward(base, front, 9);

        // Houses, as a backstop for the Steward.
        let houses_pending = mine.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let room = economy.free_population();
        let schools: usize = mine.iter().filter(|b| matches!(b.kind(), B::Barracks | B::SiegeWorkshop | B::TownCenter)).count();
        if room < 3 + schools as u32 && houses_pending < 2 + schools / 5 && (self.town.stewards.is_empty() || room < 2 + schools as u32 / 2) {
            wants.push((B::House, toward(base, front, -8), 2));
        }
        if towns.is_empty() {
            wants.insert(0, (B::TownCenter, home, 8));
        }
        if count(B::Mill) == 0 && villagers >= 10 {
            let food = world
                .resources(Some(ResourceKind::Food))
                .into_iter()
                .filter(|n| d2(n.tile, base) < 30 * 30)
                .min_by_key(|n| d2(n.tile, base));
            wants.push((B::Mill, food.map_or(base, |n| n.tile), 1));
        }
        if count(B::LumberCamp) == 0 && villagers >= 7 {
            if let Some(tree) = world.nearest_resource(ResourceKind::Wood, base) {
                wants.push((B::LumberCamp, tree.tile, 2));
            }
        }
        if count(B::Barracks) == 0 && villagers >= 17 {
            wants.push((B::Barracks, schools_at, 3));
        }
        if age >= Age::Feudal {
            if count(B::Blacksmith) == 0 {
                wants.push((B::Blacksmith, base, 3));
            }
            if count(B::Market) == 0 {
                wants.push((B::Market, base, 3));
            }
            if count(B::Barracks) < 2 && villagers >= 30 {
                wants.push((B::Barracks, schools_at, 3));
            }
        }
        if age >= Age::Castle {
            if count(B::SiegeWorkshop) == 0 {
                wants.insert(0, (B::SiegeWorkshop, schools_at, 4));
            }
            if count(B::TownCenter) < 2 && count(B::SiegeWorkshop) > 0 {
                if let Some(at) = self.new_town(world, base) {
                    wants.push((B::TownCenter, at, 8));
                }
            }
            if count(B::Barracks) < 5 && villagers >= 60 {
                wants.push((B::Barracks, schools_at, 3));
            }
            if count(B::SiegeWorkshop) < 2 && villagers >= 90 && s.wood > 500 {
                wants.push((B::SiegeWorkshop, schools_at, 4));
            }
            if count(B::Castle) < 1 + usize::from(villagers > 150) && s.stone >= 650 {
                wants.push((B::Castle, toward(base, front, 12), 8));
            }
            if count(B::TownCenter) < 3 && villagers >= 120 && s.wood > 600 {
                if let Some(at) = self.new_town(world, base) {
                    wants.push((B::TownCenter, at, 8));
                }
            }
            if count(B::Barracks) < 16 && s.food > 900 && s.wood > 350 && s.gold > 150
                && !mine.iter().any(|b| b.kind() == B::Barracks && b.idle())
            {
                wants.push((B::Barracks, schools_at, 3));
            }
            if count(B::ArcheryRange) < 2 && self.war.enemy_archers > 8 && villagers >= 60 {
                wants.push((B::ArcheryRange, schools_at, 3));
            }
            if age == Age::Castle && villagers >= 85 && count(B::University) == 0 && count(B::Castle) == 0 && done(B::SiegeWorkshop) > 0 {
                wants.push((B::University, base, 3));
            }
        }
        // Camps beside stone or gold when none is near.
        if age >= Age::Feudal && villagers >= 25 {
            for (kind, camp_cap) in [(ResourceKind::Gold, 3), (ResourceKind::Stone, 2)] {
                if kind == ResourceKind::Stone && age < Age::Castle {
                    continue;
                }
                let near = towns.iter().filter_map(|t| {
                    world
                        .resources(Some(kind))
                        .into_iter()
                        .filter(|n| d2(n.tile, t.center()) < 40 * 40 && self.war.safe(n.tile))
                        .min_by_key(|n| d2(n.tile, t.center()))
                });
                let mut near: Vec<ResourceNode> = near.collect();
                near.sort_by_key(|n| d2(n.tile, base));
                for node in near {
                    let served = mine
                        .iter()
                        .any(|b| matches!(b.kind(), B::MiningCamp | B::TownCenter) && d2(b.center(), node.tile) < 64);
                    if !served && count(B::MiningCamp) < camp_cap + towns.len() {
                        wants.push((B::MiningCamp, node.tile, 2));
                        break;
                    }
                }
            }
        }

        if now < self.town.next_build {
            // Still keep the money of the first want aside.
            if let Some(&(kind, ..)) = wants.iter().find(|w| w.0 != B::Castle) {
                if matches!(kind, B::SiegeWorkshop | B::TownCenter | B::Barracks | B::Blacksmith | B::Market) && !pending(kind) {
                    purse.hold(building_price(world, kind));
                }
            }
            return;
        }
        let mut held = false;
        for (kind, near, builders) in wants {
            if kind != B::House && pending(kind) && kind != B::Barracks {
                continue;
            }
            if age_index(age) < age_index(rules::building_required_age(kind)) {
                continue;
            }
            if rules::building_requires(kind).is_some_and(|need| done(need) == 0) {
                continue;
            }
            if world.civilisation().is_some_and(|c| !c.building_available(kind)) {
                continue;
            }
            let price = building_price(world, kind);
            if purse.covers(price) {
                if self.place(world, orders, kind, near, builders) {
                    purse.hold(price);
                    self.town.next_build = now + 2;
                    break;
                }
            } else if !held && kind != B::House {
                // Keep this one's price; cheaper things behind it wait too.
                held = true;
                purse.hold(price);
            }
        }
    }

    fn new_town(&mut self, world: &World, base: TileCoord) -> Option<TileCoord> {
        let mut best: Option<(i64, TileCoord)> = None;
        let towns = world.my_buildings(Some(B::TownCenter));
        for radius in [26, 36, 48] {
            for (dx, dy) in [(10, 0), (7, 7), (0, 10), (-7, 7), (-10, 0), (-7, -7), (0, -10), (7, -7)] {
                let at = TileCoord::new(base.x + dx * radius / 10, base.y + dy * radius / 10);
                if !world.land_known(at) || !world.land_reachable(base, at) || !self.war.safe(at) {
                    continue;
                }
                if towns.iter().any(|t| d2(t.center(), at) < 22 * 22) {
                    continue;
                }
                let wood = footprint_clear(world, at, 14, ResourceKind::Wood).min(80) as i64;
                let gold = footprint_clear(world, at, 14, ResourceKind::Gold).min(12) as i64;
                let score = wood + gold * 6 - i64::from(radius);
                if best.is_none_or(|(b, _)| score > b)
                    && world.find_build_site(B::TownCenter, at, 8, 1, &self.refused_sites).is_some()
                {
                    best = Some((score, at));
                }
            }
        }
        best.map(|b| b.1)
    }

    fn train_and_study(
        &mut self,
        world: &World,
        orders: &mut Orders,
        purse: &mut Purse,
        mine: &[Building],
        age: Age,
        saving: bool,
    ) {
        let Some(civ) = world.civilisation() else {
            return;
        };
        let economy = world.economy().unwrap();
        let researched: Vec<Tech> = economy.researched().collect();
        let army = self.war.census(world);
        let pop_room = economy.free_population() > 0;

        // Rams come first: they are what wins.
        let want_rams = if age == Age::Imperial { 14 } else { 7 };
        let mut queued_rams = 0;
        for b in mine.iter().filter(|b| b.kind() == B::SiegeWorkshop) {
            queued_rams += b.state.production_queue.len();
        }
        for b in mine.iter().filter(|b| b.kind() == B::SiegeWorkshop && b.complete()) {
            if army.siege + queued_rams >= want_rams || b.state.production_queue.len() >= 2 {
                continue;
            }
            let options = civ.training_options(B::SiegeWorkshop, age, &researched);
            let kind = options
                .iter()
                .copied()
                .filter(|&k| rules::unit_profile(k).siege)
                .max_by_key(|&k| {
                    let ram = rules::unit_building_bonus(k, B::House) > 20;
                    (ram, rules::unit_profile(k).range < 2, rules::unit_building_bonus(k, B::House))
                });
            if let Some(kind) = kind
                && pop_room
                && purse.take(cost(world, kind))
            {
                orders.send(Order::Train { building: b.id(), kind });
                queued_rams += 1;
            }
        }

        // Research: one thing at a time per building, upgrades of what we field first.
        let have_workshop = mine.iter().any(|b| b.kind() == B::SiegeWorkshop && b.complete());
        if !saving && age >= Age::Feudal {
            let mut busy = BTreeSet::new();
            for row in civ.technologies() {
                if researched.contains(&row.tech)
                    || age_index(row.age) > age_index(age)
                    || matches!(row.tech, Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge)
                    || !civ.meets_technology_prerequisite(row, &researched)
                {
                    continue;
                }
                let military = row.upgrades.iter().chain(row.improves.iter()).any(|&u| {
                    let line = rules::unit_profile(u).line;
                    line == UnitKind::Militia
                        || (line == UnitKind::Spearman && army.spears > 5)
                        || (line == UnitKind::Skirmisher && army.shots > 5)
                        || (rules::unit_profile(u).siege && have_workshop && army.siege >= 4 && rules::unit_building_bonus(u, B::House) > 20)
                });
                let economic = row.economic && army.foot >= 10;
                if !(military || economic) {
                    continue;
                }
                if age == Age::Feudal && !economic && army.foot < 8 {
                    continue;
                }
                let price = civ.tech_cost(row.tech, &researched);
                let Some(b) = mine.iter().find(|b| {
                    b.kind() == row.building && b.complete() && b.state.production_queue.is_empty() && !busy.contains(&b.id())
                }) else {
                    continue;
                };
                // Do not strip the bank for a study.
                let s = economy.stockpile();
                if s.food >= price.food + 100 && s.wood >= price.wood + 100 && purse.pay(price) {
                    busy.insert(b.id());
                    orders.send(Order::Research { building: b.id(), tech: row.tech });
                }
            }
        }

        // Soldiers.
        let rich = economy.stockpile().food > 1500;
        let limit = match age {
            Age::Dark => if self.war.alarm { 6 } else { 0 },
            Age::Feudal => if self.war.alarm { 30 } else { 8 },
            Age::Castle => if self.war.alarm || rich { 110 } else { 60 },
            Age::Imperial => 250,
        };
        let mut queued: usize = mine
            .iter()
            .filter(|b| matches!(b.kind(), B::Barracks | B::ArcheryRange))
            .map(|b| b.state.production_queue.len())
            .sum();
        let mut free = economy.free_population() as usize;
        for b in mine.iter().filter(|b| matches!(b.kind(), B::Barracks | B::ArcheryRange) && b.complete()) {
            if b.state.production_queue.len() >= 2 || army.foot + queued >= limit || free <= 1 {
                continue;
            }
            let options = civ.training_options(b.kind(), age, &researched);
            let of = |line: UnitKind| options.iter().copied().find(|&k| rules::unit_profile(k).line == line);
            let spears_wanted = self.war.enemy_riders * 2 > army.spears * 3 + 2;
            let kind = if b.kind() == B::Barracks {
                if spears_wanted { of(UnitKind::Spearman).or_else(|| of(UnitKind::Militia)) } else { of(UnitKind::Militia).or_else(|| of(UnitKind::Spearman)) }
            } else if self.war.enemy_archers > army.shots {
                of(UnitKind::Skirmisher).or_else(|| options.iter().copied().find(|&k| rules::unit_profile(k).range > 1))
            } else {
                None
            };
            let Some(mut kind) = kind else {
                continue;
            };
            // Without gold the spears still march.
            if economy.stockpile().gold < cost(world, kind).gold
                && let Some(spear) = of(UnitKind::Spearman).or_else(|| of(UnitKind::Skirmisher))
            {
                kind = spear;
            }
            if purse.pay(cost(world, kind)) {
                orders.send(Order::Train { building: b.id(), kind });
                queued += 1;
                free -= 1;
            }
        }
        // A scout if none lives.
        if age >= Age::Feudal
            && world.my_units(Some(civ.starting_scout())).is_empty()
            && let Some(stable) = mine.iter().find(|b| b.kind() == B::Stable && b.idle())
            && purse.pay(cost(world, civ.starting_scout()))
        {
            orders.send(Order::Train { building: stable.id(), kind: civ.starting_scout() });
        }
    }

    fn market(&mut self, world: &World, orders: &mut Orders, mine: &[Building], age: Age, towns: usize) {
        let now = world.seconds();
        if now < self.town.next_trade {
            return;
        }
        let Some(market) = mine.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let Some(economy) = world.economy() else {
            return;
        };
        let s = economy.stockpile();
        let p = economy.market_prices();
        let buy_price = |price: u16| rules::market_quote(price, true);
        let trade = if s.wood < 150 && s.gold >= buy_price(p.wood) + 150 {
            Some((TradeResource::Wood, true))
        } else if s.food < 100 && s.gold >= buy_price(p.food) + 150 {
            Some((TradeResource::Food, true))
        } else if age >= Age::Castle && towns < 2 && s.stone < 100 && s.gold >= buy_price(p.stone) + 100 {
            Some((TradeResource::Stone, true))
        } else if s.gold < 250 && s.food > 1200 {
            Some((TradeResource::Food, false))
        } else if s.gold < 250 && s.wood > 1200 {
            Some((TradeResource::Wood, false))
        } else if s.gold < 200 && s.stone > 900 {
            Some((TradeResource::Stone, false))
        } else if s.food > 3000 && s.gold < 1500 {
            Some((TradeResource::Food, false))
        } else if s.wood > 3000 && s.gold < 1500 {
            Some((TradeResource::Wood, false))
        } else {
            None
        };
        if let Some((resource, buy)) = trade {
            self.town.next_trade = now + 3;
            orders.send(if buy {
                Order::MarketBuy { building: market.id(), resource }
            } else {
                Order::MarketSell { building: market.id(), resource }
            });
        }
        let _: Option<Stockpile> = None;
    }
}

/// A tile `by` tiles from `from` in the direction of `to`.
pub fn toward(from: TileCoord, to: TileCoord, by: i32) -> TileCoord {
    let (dx, dy) = (f64::from(to.x - from.x), f64::from(to.y - from.y));
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    TileCoord::new(
        from.x + (dx / len * f64::from(by)) as i32,
        from.y + (dy / len * f64::from(by)) as i32,
    )
}
