//! The town: the Steward gathers, we train, build, study and age.
use super::{Ai, Ask, gap, near, rider, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, Order, ResourceKind as R, Stockpile, Tech,
    TileCoord, TileRect, TradeResource, UnitKind as U, UnitTask, World, distance_squared,
    program::Orders, rules,
};

fn covers(have: Stockpile, cost: Stockpile) -> bool {
    have.food >= cost.food
        && have.wood >= cost.wood
        && have.gold >= cost.gold
        && have.stone >= cost.stone
}

fn around(t: TileCoord, r: i32) -> TileRect {
    TileRect::new(TileCoord::new(t.x - r, t.y - r), TileCoord::new(t.x + r + 1, t.y + r + 1))
}

impl Ai {
    fn pay(&mut self, cost: Stockpile) -> bool {
        if !covers(self.bank, cost) {
            return false;
        }
        self.hold(cost);
        true
    }

    fn hold(&mut self, cost: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(cost.food);
        self.bank.wood = self.bank.wood.saturating_sub(cost.wood);
        self.bank.gold = self.bank.gold.saturating_sub(cost.gold);
        self.bank.stone = self.bank.stone.saturating_sub(cost.stone);
    }

    pub fn run_town(&mut self, world: &World, orders: &mut Orders, eco: &Economy, home: TileCoord) {
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let hidden: usize = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + hidden;
        let army = world.my_units(None).iter().filter(|u| u.is_military()).count();
        let mut horsemen = 0;
        let mut spears = 0;
        let mut rams = 0;
        for k in world
            .my_units(None)
            .iter()
            .map(|u| u.kind())
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            if rider(k, &mut self.raid.riders) {
                horsemen += 1;
            }
            let line = rules::unit_profile(k).line;
            spears += usize::from(line == U::Spearman);
            rams += usize::from(line == U::BatteringRam);
        }
        let civ = world.civilisation();
        let known: Vec<Tech> = eco.researched().collect();
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let stock = eco.stockpile();
        let clock = world.seconds();
        let tech_cost = |t: Tech| civ.map_or_else(|| rules::tech_cost(t), |c| c.tech_cost(t, &known));
        let unit_cost = |k: U| civ.map_or_else(|| rules::unit_cost(k), |c| c.unit_cost(k, &known));
        let studying =
            |t: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|q| q == t));
        let done = |k: B| buildings.iter().filter(|b| b.kind() == k && b.complete()).count();
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
        let can = |k: B| civ.is_none_or(|c| c.building_available(k));
        let has_stable = can(B::Stable);
        let under_attack = world.tick() < self.pressed;

        // --- The next age.
        let next = match age {
            Age::Dark if count >= 21 || stock.food >= 800 => Some(Tech::FeudalAge),
            Age::Feudal if count >= 29 || (count >= 22 && stock.food >= 800) => {
                Some(Tech::CastleAge)
            }
            Age::Castle if count >= 75 && army >= 25 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|t| {
            !studying(*t)
                && !self.bad_techs.iter().any(|b| b.0 == *t)
                && rules::technology(*t).is_some_and(|row| {
                    row.building_kinds.iter().filter(|k| done(**k) > 0).count()
                        >= row.building_count
                })
        });
        self.saving = false;
        if let Some(tech) = next
            && !(under_attack && army < 10)
        {
            let cost = tech_cost(tech);
            // Do not starve the recruits for a price that is far off.
            // Feudal saves at once: saving only when the price was near kept it Feudal until
            // minute 47, the recruits eating the food as it came in.
            if age != Age::Castle || (stock.food * 2 >= cost.food && stock.gold * 3 >= cost.gold) {
                // Gold that lacks is bought with spare wood or food at the Market.
                if stock.gold < cost.gold
                    && (stock.wood > 350 || stock.food > cost.food + 150)
                    && let Some(m) =
                        buildings.iter().find(|b| b.kind() == B::Market && b.complete())
                    && self.due(world, "age gold", 3)
                {
                    let resource =
                        if stock.wood > 350 { TradeResource::Wood } else { TradeResource::Food };
                    let order = Order::MarketSell { building: m.id(), resource };
                    self.send(orders, order, Ask::Other);
                }
                self.saving = true;
                let town = buildings.iter().find(|b| {
                    b.kind() == B::TownCenter && b.complete() && b.state.production_queue.is_empty()
                });
                if let Some(town) = town
                    && covers(self.bank, cost)
                {
                    eprintln!("{clock}s {tech:?} v{count} army {army}");
                    let order = Order::Research { building: town.id(), tech };
                    self.send(orders, order, Ask::Study(tech));
                }
                self.hold(cost);
            }
        }

        self.stewards(world, orders, eco, &buildings);

        // --- Villagers without a pause.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match age {
            Age::Dark => 24,
            Age::Feudal => 36,
            Age::Castle => 120,
            Age::Imperial => 140,
        };
        let mut planned = count + queued;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            // Villagers come before the age while the price is still far.
            let free = !self.saving || (age == Age::Castle && stock.food > 300);
            let cost = unit_cost(U::Villager);
            if queue == 0 && planned < cap && (free && self.pay(cost)) {
                planned += 1;
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(orders, order, Ask::Other);
            }
        }

        // --- Buildings, the most needed first; one new foundation a second.
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        if self.due(world, "plan", 2) {
            let towns = total(B::TownCenter);
            let rich = stock.wood > 500;
            let mut plan: Vec<(B, bool)> = Vec::new();
            plan.push((
                B::House,
                eco.free_population() < 3 + (done(B::Stable) + done(B::Barracks)) as u32
                    && open_house < 2,
            ));
            plan.push((B::TownCenter, towns == 0));
            plan.push((B::LumberCamp, count >= 7 && total(B::LumberCamp) == 0));
            plan.push((B::Mill, count >= 10 && total(B::Mill) == 0));
            plan.push((B::Barracks, count >= 15 && total(B::Barracks) == 0));
            if age != Age::Dark {
                plan.push((B::Stable, total(B::Stable) == 0));
                plan.push((B::Blacksmith, total(B::Blacksmith) == 0));
                plan.push((B::Market, total(B::Market) == 0 && count >= 25));
                plan.push((
                    B::MiningCamp,
                    total(B::MiningCamp) == 0 && count >= 20,
                ));
            }
            if castle {
                plan.push((B::TownCenter, towns < 2));
                plan.push((B::Stable, total(B::Stable) < 3));
                plan.push((B::Barracks, total(B::Barracks) < 3));
                plan.push((B::TownCenter, towns < 3 && count >= 45));
                plan.push((B::SiegeWorkshop, total(B::SiegeWorkshop) < 1 && army >= 14));
                plan.push((B::Castle, total(B::Castle) < 1 && stock.stone >= 650));
                plan.push((B::TownCenter, towns < 4 && count >= 75));
                plan.push((B::Stable, rich && total(B::Stable) < 3 + count / 25 && stock.food > 300));
                plan.push((B::Barracks, rich && total(B::Barracks) < 3 + count / 15));
                plan.push((B::SiegeWorkshop, total(B::SiegeWorkshop) < 2 && count >= 90));
                plan.push((B::Castle, total(B::Castle) < 4 && stock.stone >= 750));
            }
            for (kind, wanted) in plan {
                if !wanted || !can(kind) {
                    continue;
                }
                let cost = civ
                    .map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, &known));
                if !covers(self.bank, cost) {
                    // What the town lacks is put aside, so that recruits do not eat it.
                    if matches!(kind, B::Barracks | B::Stable | B::TownCenter)
                        && total(kind) == 0 | usize::from(kind == B::TownCenter)
                    {
                        self.hold(cost);
                    }
                    continue;
                }
                if self.build(world, orders, kind, home, &buildings, count) {
                    self.hold(cost);
                    break;
                }
            }
        }

        // --- Abandoned foundations.
        if self.due(world, "finish", 15) {
            let loose: Vec<&Building> =
                buildings.iter().filter(|b| !b.complete() && b.kind() != B::Farm).collect();
            for b in loose.into_iter().take(4) {
                let worked = villagers.iter().any(|v| {
                    v.state.task == UnitTask::Building && near(v.tile(), b.center(), 5)
                });
                if !worked {
                    let mut hands: Vec<_> = villagers.iter().collect();
                    hands.sort_by_key(|v| (distance_squared(v.tile(), b.center()), v.id()));
                    let builders = hands.iter().take(3).map(|v| v.id()).collect();
                    let order = Order::Construct { builders, building: b.id() };
                    self.send(orders, order, Ask::Other);
                }
            }
        }

        self.food(world, orders, eco, home, &buildings, &villagers, count);

        // --- Idle hands that no Steward looks after.
        if self.due(world, "idle", 6) {
            let loose = villagers.iter().filter(|v| v.idle() && v.managed_by().is_none());
            for (i, v) in loose.take(20).enumerate() {
                let want = if stock.food < stock.wood { R::Food } else { R::Wood };
                let kind = if i % 3 == 2 { R::Wood } else { want };
                let node = world
                    .resources_in(Some(kind), around(v.tile(), 14))
                    .into_iter()
                    .filter(|n| !world.known_water(n.tile))
                    .min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id))
                    .or_else(|| world.nearest_resource(R::Wood, home));
                if let Some(node) = node {
                    let order = Order::Gather { unit: v.id(), resource: node.id };
                    self.send(orders, order, Ask::Other);
                }
            }
        }

        // --- Soldiers.
        let options = |b: B| match civ {
            Some(c) => c.training_options(b, age, &known),
            None => rules::training_options(b, age, &known),
        };
        let fighters = |b: B| -> Vec<U> {
            options(b)
                .into_iter()
                .filter(|k| {
                    let p = rules::unit_profile(*k);
                    p.armed && !p.naval && *k != U::Spy && *k != U::Villager
                })
                .collect()
        };
        let foot = fighters(B::Barracks);
        let spear = foot.iter().copied().find(|k| rules::unit_profile(*k).line == U::Spearman);
        let sword = foot.iter().copied().find(|k| rules::unit_profile(*k).line != U::Spearman);
        let mut horse = options(B::Stable);
        horse.retain(|k| !rules::unit_profile(*k).naval);
        // Dear riders first, then the ones that cost food alone.
        horse.sort_by_key(|k| {
            let c = rules::unit_cost(*k);
            (std::cmp::Reverse(c.gold), std::cmp::Reverse(c.food))
        });
        let siege = options(B::SiegeWorkshop);
        let ram = siege.iter().copied().find(|k| rules::unit_profile(*k).line == U::BatteringRam);
        let rider_cap = match age {
            Age::Dark => 0,
            // Four Scouts in all, and no more for those who fall: the age comes first.
            Age::Feudal if self.raid.bought < 4 => 4,
            Age::Feudal => 0,
            Age::Castle => 16 + count / 3,
            Age::Imperial => 140,
        };
        let holding = self.saving && !under_attack && army >= if age == Age::Castle { 30 } else { 5 };
        for b in buildings.iter().filter(|b| b.complete()) {
            if b.state.production_queue.len() >= 1 + usize::from(stock.food > 700) {
                continue;
            }
            let kind = match b.kind() {
                B::Stable if !holding && horsemen < rider_cap => {
                    // Every third rider is a cheap one, so the gold lasts and swords get some.
                    let cheap = horsemen % 3 == 2 || self.bank.gold < 75;
                    let pick = horse
                        .iter()
                        .copied()
                        .filter(|k| !cheap || rules::unit_cost(*k).gold == 0)
                        .find(|k| covers(self.bank, unit_cost(*k)));
                    if pick.is_some() {
                        horsemen += 1;
                        self.raid.bought += 1;
                    }
                    pick
                }
                B::Barracks | B::Castle => {
                    let wanted = if under_attack && army < if castle { 25 } else { 10 } {
                        true
                    } else if holding {
                        false
                    } else {
                        match age {
                            Age::Dark => false,
                            Age::Feudal => army < 6 && clock > 900 || !has_stable && army < 20,
                            _ => army < 1000,
                        }
                    };
                    if !wanted {
                        None
                    } else if b.kind() == B::Castle {
                        fighters(B::Castle).into_iter().find(|k| {
                            !rules::unit_profile(*k).siege && covers(self.bank, unit_cost(*k))
                        })
                    } else {
                        let spear_turn = spears * 3 < army;
                        let first = if spear_turn { spear } else { sword };
                        first
                            .filter(|k| covers(self.bank, unit_cost(*k)))
                            .or_else(|| {
                                [sword, spear]
                                    .into_iter()
                                    .flatten()
                                    .find(|k| covers(self.bank, unit_cost(*k)))
                            })
                    }
                }
                B::SiegeWorkshop if rams < 2 + army / 20 && rams < 10 => {
                    if let Some(ram) = ram
                        && !covers(self.bank, unit_cost(ram))
                        && rams < 2
                    {
                        self.hold(unit_cost(ram));
                    }
                    ram.filter(|k| covers(self.bank, unit_cost(*k)))
                }
                _ => None,
            };
            if let Some(kind) = kind
                && self.pay(unit_cost(kind))
            {
                let order = Order::Train { building: b.id(), kind };
                self.send(orders, order, Ask::Other);
            }
        }

        // --- Research: whatever a military or economy building offers.
        if age != Age::Dark && self.due(world, "study", 4) {
            let rows: &[rules::Technology] = civ.map_or(&[], |c| c.technologies());
            let mut best: Option<(u32, u32, Tech, aoe_sdk::EntityId)> = None;
            for row in rows {
                let rank = match row.building {
                    B::Stable => 0,
                    B::Blacksmith => 1,
                    B::LumberCamp | B::Mill => 1,
                    B::Barracks => 2,
                    B::MiningCamp => 2,
                    B::TownCenter => 3,
                    B::SiegeWorkshop | B::Castle | B::University if age == Age::Imperial => 4,
                    _ => continue,
                };
                if matches!(row.tech, Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge)
                    || eco.has_researched(row.tech)
                    || studying(row.tech)
                    || row.age > age
                    || row.prerequisite.is_some_and(|p| !eco.has_researched(p))
                    || self.bad_techs.iter().any(|b| b.0 == row.tech)
                    || (row.building == B::Barracks && army < 8)
                {
                    continue;
                }
                let cost = tech_cost(row.tech);
                let price = cost.food + cost.wood + cost.gold + cost.stone;
                if !covers(self.bank, cost) || (age == Age::Feudal && (self.saving || price > 300)) {
                    continue;
                }
                let place = buildings.iter().find(|b| {
                    b.kind() == row.building && b.complete() && b.state.production_queue.len() < 2
                });
                if let Some(place) = place
                    && best.is_none_or(|(r, p, ..)| (rank, price) < (r, p))
                {
                    best = Some((rank, price, row.tech, place.id()));
                }
            }
            if let Some((_, _, tech, building)) = best {
                self.hold(tech_cost(tech));
                self.send(orders, Order::Research { building, tech }, Ask::Study(tech));
            }
        }

        // --- The Market turns heaps into what lacks.
        if self.due(world, "market", 2)
            && let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete())
        {
            let building = market.id();
            let s = self.bank;
            let order = if stock.wood > 900 {
                Some(Order::MarketSell { building, resource: TradeResource::Wood })
            } else if stock.food > 1500 && !self.saving {
                Some(Order::MarketSell { building, resource: TradeResource::Food })
            } else if stock.stone > 900 {
                Some(Order::MarketSell { building, resource: TradeResource::Stone })
            } else if castle && stock.wood < 80 && s.gold > 300 {
                Some(Order::MarketBuy { building, resource: TradeResource::Wood })
            } else if stock.food < 100 && s.gold > 350 {
                Some(Order::MarketBuy { building, resource: TradeResource::Food })
            } else {
                None
            };
            if let Some(order) = order {
                self.send(orders, order, Ask::Other);
            }
        }

        // --- Villagers under a roof while blades are among them.
        if self.due(world, "bell", 3) {
            let enemies = world.visible_enemies();
            for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
                let threats = enemies
                    .iter()
                    .filter(|e| e.is_military() && near(e.tile(), town.center(), 12))
                    .count();
                let guards = world
                    .my_units(None)
                    .iter()
                    .filter(|u| u.is_military() && near(u.tile(), town.center(), 16))
                    .count();
                let sheltered = town.garrison().iter().any(|g| g.kind == U::Villager);
                let building = town.id();
                if threats >= 3 && threats > guards {
                    self.send(orders, Order::TownBell { building }, Ask::Other);
                } else if threats == 0 && sheltered {
                    self.send(orders, Order::BackToWork { building }, Ask::Other);
                }
            }
        }
    }

    /// Sheep and game near home first, then fields: the Steward alone starved the town.
    #[allow(clippy::too_many_arguments)]
    fn food(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        home: TileCoord,
        buildings: &[Building],
        villagers: &[aoe_sdk::Unit],
        count: usize,
    ) {
        let stock = eco.stockpile();
        let dark = eco.age() == Age::Dark;
        let me = world.me();
        let mut busy = super::Set::new();
        // --- Hunting.
        let mut wild = 0;
        if count < 45 && stock.food < 600 {
            let herd: Vec<_> = world
                .animals()
                .into_iter()
                .filter(|a| {
                    let at = a.position.tile_floor();
                    a.food_remaining > 0
                        && !self.bad_targets.contains_key(&a.id)
                        && ((a.kind == AnimalKind::Sheep
                            && (a.owner.is_none() || a.owner == me)
                            && near(at, home, 18))
                            || (a.kind == AnimalKind::Deer && near(at, home, 20))
                            || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
                })
                .collect();
            wild = herd.len();
            if self.due(world, "hunt", 6) {
                let hunters = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
                let wanted = (count * 2 / 3).max(3).min(9).min(herd.len() * 4);
                if hunters < wanted {
                    let mut free: Vec<_> = villagers
                        .iter()
                        .filter(|v| {
                            v.state.hunt_target.is_none()
                                && !matches!(v.state.task, UnitTask::Building | UnitTask::Farming)
                                && v.state.gathering != Some(R::Wood)
                                && near(v.tile(), home, 22)
                        })
                        .collect();
                    free.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), home), v.id()));
                    for v in free.into_iter().take(wanted - hunters) {
                        let best = herd.iter().min_by_key(|a| {
                            let alive = i64::from(a.hp > 0) * 60;
                            (distance_squared(a.position.tile_floor(), v.tile()) + alive, a.id)
                        });
                        if let Some(a) = best {
                            busy.insert(v.id());
                            let order = Order::Hunt { units: vec![v.id()], animal: a.id };
                            self.send(orders, order, Ask::Target(a.id));
                        }
                    }
                }
            }
        }
        // --- Fields.
        if !self.due(world, "farms", 3) {
            return;
        }
        let farms: Vec<&Building> = buildings.iter().filter(|b| b.kind() == B::Farm).collect();
        let wanted = match eco.age() {
            _ if stock.food > 900 => 0,
            Age::Dark if count < 9 => 0,
            Age::Dark => (count * 2 / 5).saturating_sub(wild * 2),
            _ => (count * 9 / 20).min(60),
        };
        let open = farms.iter().filter(|b| !b.complete()).count();
        if farms.len() < wanted && open < 2 + count / 40 && self.bank.wood >= 60 {
            let mut drops: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
                .map(|b| b.center())
                .collect();
            drops.sort_by_key(|d| (distance_squared(*d, home), *d));
            let site = drops.iter().find_map(|d| {
                world.find_build_site(B::Farm, *d, 7, 0, &self.bad_sites)
            });
            if let Some(site) = site {
                let hand = villagers
                    .iter()
                    .filter(|v| v.state.task != UnitTask::Building && !busy.contains(&v.id()))
                    .min_by_key(|v| (!v.idle(), distance_squared(v.tile(), site), v.id()));
                if let Some(v) = hand {
                    busy.insert(v.id());
                    self.hold(Stockpile { food: 0, wood: 60, gold: 0, stone: 0 });
                    let order =
                        Order::Build { builders: vec![v.id()], kind: B::Farm, origin: site };
                    self.send(orders, order, Ask::Site(site));
                }
            } else if dark || !buildings.iter().any(|b| b.kind() == B::Mill && !b.complete()) {
                let at = TileCoord::new(
                    home.x + if farms.len() % 2 == 0 { 11 } else { -11 },
                    home.y,
                );
                self.build(world, orders, B::Mill, at, buildings, count);
            }
        }
        // Empty fields get a farmer.
        for farm in farms.iter().filter(|b| b.complete()).take(80) {
            if self.bad_targets.contains_key(&farm.id())
                || villagers.iter().any(|v| {
                    near(v.tile(), farm.center(), 3)
                        && matches!(v.state.task, UnitTask::Farming | UnitTask::Seeding)
                })
            {
                continue;
            }
            let hand = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && (v.idle()
                            || v.state.gathering == Some(R::Wood) && stock.wood > stock.food + 100)
                        && near(v.tile(), farm.center(), 24)
                })
                .min_by_key(|v| (!v.idle(), distance_squared(v.tile(), farm.center()), v.id()));
            let Some(v) = hand else { continue };
            busy.insert(v.id());
            let order = Order::Farm { unit: v.id(), farm: farm.id() };
            self.send(orders, order, Ask::Other);
            let until = world.tick() + 25 * u64::from(world.tick_hz());
            self.bad_targets.insert(farm.id(), until);
            break;
        }
    }

    /// Founds one building where it belongs.
    fn build(
        &mut self,
        world: &World,
        orders: &mut Orders,
        kind: B,
        home: TileCoord,
        buildings: &[Building],
        count: usize,
    ) -> bool {
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(|b| b.center())
            .collect();
        let enemies = world.known_enemy_buildings();
        let safe = |t: TileCoord| !enemies.iter().any(|e| near(e.center(), t, 24));
        let (at, reach) = match kind {
            B::LumberCamp => match world.nearest_resource(R::Wood, home) {
                Some(n) => (n.tile, 6),
                None => return false,
            },
            B::MiningCamp => match world.nearest_resource(R::Gold, home) {
                Some(n) if near(n.tile, home, 50) => (n.tile, 6),
                _ => return false,
            },
            B::TownCenter if !towns.is_empty() => {
                // Beside fresh gold or forest, away from what we have and from them.
                let far = |t: TileCoord| {
                    !towns.iter().any(|c| near(*c, t, 18)) && near(t, home, 60) && safe(t)
                };
                let node = [R::Gold, R::Wood].into_iter().find_map(|k| {
                    world
                        .resources_in(Some(k), around(home, 60))
                        .into_iter()
                        .filter(|n| far(n.tile))
                        .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                });
                (node.map_or(home, |n| n.tile), 14)
            }
            B::Barracks | B::Stable | B::Castle => {
                let foe = enemies.iter().map(|e| e.center()).min_by_key(|c| distance_squared(*c, home));
                let base = towns[..].iter().copied().next().unwrap_or(home);
                let base = if towns.len() > 1 {
                    towns[(buildings.len() / 3) % towns.len()]
                } else {
                    base
                };
                (foe.map_or(base, |f| toward(base, f, 7.0f64.min(gap(base, f)))), 24)
            }
            _ => {
                let base = if towns.len() > 1 {
                    towns[(buildings.len() / 2) % towns.len()]
                } else {
                    home
                };
                (base, 24)
            }
        };
        let mut avoid = self.bad_sites.clone();
        // Shallows look free and are refused.
        for y in (at.y - reach)..(at.y + reach) {
            for x in (at.x - reach)..(at.x + reach) {
                let t = TileCoord::new(x, y);
                if world.known_water(t) && world.passable(t) == Some(true) {
                    for dy in 0..4 {
                        for dx in 0..4 {
                            avoid.push(TileCoord::new(x - dx, y - dy));
                        }
                    }
                }
            }
        }
        let Some(site) = world
            .find_build_site(kind, at, reach, 1, &avoid)
            .or_else(|| world.find_build_site(kind, home, 30, 0, &avoid))
        else {
            return false;
        };
        let mut hands = world.my_units(Some(U::Villager));
        hands.retain(|v| v.state.task != UnitTask::Building);
        hands.sort_by_key(|v| (distance_squared(v.tile(), site), v.id()));
        let want = match kind {
            B::TownCenter | B::Castle => 8,
            B::House | B::LumberCamp | B::Mill => 1,
            _ if count > 30 => 3,
            _ => 2,
        };
        let builders: Vec<_> = hands.iter().take(want).map(|v| v.id()).collect();
        if builders.is_empty() {
            return false;
        }
        self.send(orders, Order::Build { builders, kind, origin: site }, Ask::Site(site));
        true
    }

    fn stewards(&mut self, world: &World, orders: &mut Orders, eco: &Economy, buildings: &[Building]) {
        if !self.due(world, "steward", 20) {
            return;
        }
        let s = eco.stockpile();
        let mut weights: [u8; 4] = match eco.age() {
            Age::Dark => [62, 38, 0, 0],
            Age::Feudal if self.saving => [56, 24, 20, 0],
            Age::Feudal => [52, 34, 14, 0],
            _ => [48, 27, 18, 7],
        };
        if !matches!(eco.age(), Age::Dark) {
            if s.wood > 700 {
                weights[1] = 8;
            }
            if s.food > 1200 {
                weights[0] = 20;
            }
            if s.gold > 1000 {
                weights[2] = 5;
            }
            if s.stone > 700 {
                weights[3] = 0;
            }
            if s.wood < 100 && s.food > 400 {
                weights[1] += 25;
            }
        }
        let mut seated = false;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    seated = true;
                    if report.weights != weights || report.training || report.cap != 100 {
                        let order = Order::StewardSettings {
                            unit: seat.id,
                            weights,
                            cap: 100,
                            training: false,
                        };
                        self.send(orders, order, Ask::Other);
                    }
                }
            }
        }
        if !seated
            && let Some(steward) = world.my_units(Some(U::Steward)).iter().find(|u| u.idle())
            && let Some(town) = world.town_center()
        {
            let order = Order::Garrison { unit: steward.id(), building: town.id() };
            self.send(orders, order, Ask::Other);
        }
    }
}
