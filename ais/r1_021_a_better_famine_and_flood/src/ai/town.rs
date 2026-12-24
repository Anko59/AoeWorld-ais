//! The realm: Stewards, Town Centers, ages, buildings, farms, research, training, shelter, hunts.
//! Archers cost no food, so all food becomes Villagers and ages; wood for the next farm is put
//! aside before any soldier or Range is paid.
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 30;

/// Research in the order it is wanted: fewest Villagers, fewest soldiers.
const STUDIES: [(Tech, usize, usize); 26] = [
    (Tech::Fletching, 0, 4),
    (Tech::HorseCollar, 22, 0),
    (Tech::DoubleBitAxe, 20, 0),
    (Tech::Wheelbarrow, 34, 8),
    (Tech::Crossbowman, 0, 6),
    (Tech::GoldMining, 30, 0),
    (Tech::BodkinArrow, 0, 10),
    (Tech::BowSaw, 40, 6),
    (Tech::PaddedArcherArmor, 25, 14),
    (Tech::Arbalester, 0, 15),
    (Tech::HeavyPlow, 45, 10),
    (Tech::LeatherArcherArmor, 30, 20),
    (Tech::Bracer, 0, 20),
    (Tech::CappedRam, 0, 20),
    (Tech::HandCart, 60, 10),
    (Tech::GoldShaftMining, 50, 20),
    (Tech::RingArcherArmor, 30, 30),
    (Tech::Forging, 60, 30),
    (Tech::EliteSkirmisher, 40, 20),
    (Tech::TwoManSaw, 80, 20),
    (Tech::CropRotation, 70, 20),
    (Tech::SiegeRam, 60, 30),
    (Tech::Pikeman, 40, 20),
    (Tech::Halberdier, 70, 40),
    (Tech::Chemistry, 50, 30),
    (Tech::Ballistics, 40, 20),
];

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + hidden;
        let soldiers = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && Some(u.id()) != self.war.spy && u.kind() != U::Scout)
            .count();
        let studying =
            |tech: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
        let age = eco.age();
        let dark = age == Age::Dark;
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let stock = eco.stockpile();
        let raided = self.home_hit > 0 && turn.now < self.home_hit + 20 * turn.hz;
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();
        let fed = eco.state.recent_deliveries[0] as usize;
        self.starving = world.seconds() > 170 && stock.food < 120 && fed < 8 + count;
        if world.seconds() < 1200 && count < 12 && self.due("census", turn.now, 60 * turn.hz) {
            let mut jobs: BTreeMap<String, usize> = BTreeMap::new();
            for v in &villagers {
                let s = &v.state;
                let what = format!("{:?}/{:?}/hunt {}", s.task, s.gathering, s.hunt_target.is_some());
                *jobs.entry(what).or_insert(0) += 1;
            }
            eprintln!(
                "{}s f{} w{} deliveries {:?} starving {} jobs {jobs:?} foundations {:?}",
                world.seconds(),
                stock.food,
                stock.wood,
                eco.state.recent_deliveries,
                self.starving,
                buildings.iter().filter(|b| !b.complete()).map(|b| b.kind()).collect::<Vec<_>>()
            );
        }

        self.shelter(turn, home, &buildings);
        self.beasts(turn, home, &villagers, &mut busy);

        // --- The next age.
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT => Some(Tech::FeudalAge),
            Age::Feudal if count >= CASTLE_AT || (count >= 26 && stock.food >= 700) => {
                Some(Tech::CastleAge)
            }
            Age::Castle if count >= 80 && soldiers >= 30 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|t| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some();

        self.stewards(turn, eco, &buildings, saving, count);

        // --- Villagers without a pause: by hand until the Stewards take over in the Castle Age.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match age {
            Age::Dark => FEUDAL_AT + 6,
            Age::Feudal => 60,
            _ => 170,
        };
        let mut aged = false;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if let Some(tech) = next_age
                && !aged
            {
                aged = true;
                let cost = rules::tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    let order = Order::Research { building: town.id(), tech };
                    self.send(turn, order, Ask::Study(tech));
                    continue;
                }
                // The wait for Feudal is just long enough to dress the Villagers.
                if dark
                    && queue == 0
                    && stock.food < 400
                    && !eco.has_researched(Tech::Loom)
                    && !self.bad_techs.contains_key(&(Tech::Loom as u8))
                    && turn.pay(rules::tech_cost(Tech::Loom))
                {
                    let order = Order::Research { building: town.id(), tech: Tech::Loom };
                    self.send(turn, order, Ask::Study(Tech::Loom));
                    turn.save(cost);
                    continue;
                }
                turn.save(cost);
                // While the price is far off a Villager pays for itself.
                if turn.bank.food < 50 || queue > 0 {
                    continue;
                }
            }
            if queue < 1 + usize::from(turn.bank.food > 200)
                && count + queued < cap
                && turn.pay(rules::unit_cost(U::Villager))
            {
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other("villager"));
            }
        }

        // --- What the town cannot live without.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        let towns = total(B::TownCenter);
        if towns == 0 {
            let at = villagers.first().map_or(home, Unit::tile);
            self.build(turn, B::TownCenter, at, 30, 8, &villagers, &mut busy);
        }
        // A coast with little to eat on land: a Dock and boats feed the town, as nothing else can.
        let (land_food, sea_food) = self.wild_food(turn, home);
        let coast = sea_food > 300 && land_food < 700;
        if dark && coast && total(B::House) > 0 && total(B::Dock) == 0 {
            let fish = world
                .resources_in(Some(ResourceKind::Food), around(home, 28))
                .into_iter()
                .filter(|n| world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(fish) = fish {
                self.build(turn, B::Dock, fish.tile, 9, 3, &villagers, &mut busy);
            }
        }
        if coast || self.starving {
            let boats = world.my_units(Some(U::FishingShip)).len();
            for dock in buildings.iter().filter(|b| b.kind() == B::Dock && b.complete()) {
                if boats < 7 && dock.state.production_queue.is_empty() && sea_food > 0 {
                    let cost = rules::unit_cost(U::FishingShip);
                    if turn.pay(cost) {
                        let order = Order::Train { building: dock.id(), kind: U::FishingShip };
                        self.send(turn, order, Ask::Other("boat"));
                    } else if boats < 3 {
                        turn.save(cost);
                    }
                }
            }
        }
        // Nothing eaten for a minute: whoever walks after food he never reaches cuts wood
        // instead, and the wood becomes fields.
        if self.starving
            && fed == 0
            && world.seconds() > 170
            && self.due("rescue", turn.now, 30 * turn.hz)
        {
            let lost: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    v.state.task == UnitTask::Moving
                        && v.state.gathering == Some(ResourceKind::Food)
                        && v.state.hunt_target.is_none()
                })
                .collect();
            for v in lost {
                if let Some(tree) = world.nearest_resource(ResourceKind::Wood, v.tile()) {
                    busy.insert(v.id());
                    let order = Order::Gather { unit: v.id(), resource: tree.id };
                    self.send(turn, order, Ask::Node(tree.id));
                }
            }
        }
        if total(B::LumberCamp) == 0
            && let Some(tree) = world.nearest_resource(ResourceKind::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, tree.tile, 6, hands, &villagers, &mut busy);
        }
        self.wood_line(turn, eco, home, count, &villagers, &buildings, &mut busy);
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let makers = done(B::ArcheryRange) + done(B::Barracks) + done(B::TownCenter);
        let margin = 2 + 2 * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }
        // Berries are five to ten tiles away: with an empty larder the Mill cannot wait.
        if (count >= 8 || (count >= 6 && stock.food < 60)) && total(B::Mill) == 0 {
            let at = world
                .resources_in(Some(ResourceKind::Food), around(home, 16))
                .into_iter()
                .filter(|n| !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, &villagers, &mut busy);
        }
        // Four farms come before the first two Ranges, ten before the rest of the army.
        let farms = total(B::Farm);
        self.farm_goal = self.farms_wanted(turn, home, count, age, saving);
        let arming = (!dark || studying(Tech::FeudalAge)) && total(B::ArcheryRange) < 2;
        let first_farms = match total(B::ArcheryRange) {
            0 if arming => 2,
            1 if arming && stock.food > 60 => 5,
            _ => 10,
        };
        if farms < self.farm_goal.min(first_farms) {
            self.farms(turn, home, &villagers, &buildings, &mut busy);
        }

        // --- The first guard, and its upgrades: without them it only feeds the enemy.
        if soldiers >= 8 {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        // An army bigger than ours was seen: soldiers before everything that can wait.
        let threat = self.foe_strength(None) > 0.9 * soldiers as f64;
        let early_guard = !dark && (soldiers < 9 || (raided && soldiers < 24) || threat);
        if early_guard {
            self.train(turn, eco, &buildings, soldiers, count, raided);
        }

        // --- Buildings.
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        if (dark && studying(Tech::FeudalAge)) || !dark || stranded {
            if total(B::Barracks) == 0 {
                self.build(turn, B::Barracks, home, 20, 3, &villagers, &mut busy);
            }
            if total(B::MiningCamp) == 0
                && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, B::MiningCamp, gold.tile, 5, 2, &villagers, &mut busy);
            }
        }
        if !dark && done(B::Barracks) > 0 {
            let ranges = total(B::ArcheryRange);
            if ranges > 0 && total(B::Barracks) < 2 && self.riders_seen() >= 5 {
                self.build(turn, B::Barracks, home, 24, 3, &villagers, &mut busy);
            } else if farmless && total(B::Market) == 0 && ranges > 0 {
                self.build(turn, B::Market, home, 26, 3, &villagers, &mut busy);
            } else if ranges < 2 {
                self.build(turn, B::ArcheryRange, home, 24, 3, &villagers, &mut busy);
            } else if total(B::Blacksmith) == 0 {
                self.build(turn, B::Blacksmith, home, 24, 2, &villagers, &mut busy);
            } else if total(B::Market) == 0 {
                self.build(turn, B::Market, home, 26, 2, &villagers, &mut busy);
            } else if !castle && ranges < 4 && count >= 28 && stock.wood >= 260 {
                self.build(turn, B::ArcheryRange, home, 24, 2, &villagers, &mut busy);
            }
        }
        if castle {
            let ranges = total(B::ArcheryRange);
            let wanted = (count / 12).clamp(3, 12);
            if total(B::SiegeWorkshop) == 0 {
                self.build(turn, B::SiegeWorkshop, home, 28, 4, &villagers, &mut busy);
            }
            if towns < if count >= 90 { 4 } else { 3 } && count >= 30
                && turn.bank.stone >= rules::building_cost(B::TownCenter).stone {
                let at = self.expansion(turn, home, &buildings);
                self.build(turn, B::TownCenter, at, 14, 6, &villagers, &mut busy);
            }
            if ranges < wanted && (ranges < 4 || turn.bank.wood >= 180) {
                self.build(turn, B::ArcheryRange, home, 30, 2, &villagers, &mut busy);
            } else if total(B::SiegeWorkshop) < 2 && count >= 90 {
                self.build(turn, B::SiegeWorkshop, home, 30, 3, &villagers, &mut busy);
            } else if total(B::University) == 0 && count >= 60 {
                self.build(turn, B::University, home, 30, 3, &villagers, &mut busy);
            } else if total(B::Barracks) < 2 && count >= 60 {
                self.build(turn, B::Barracks, home, 30, 2, &villagers, &mut busy);
            }
        }
        if farms >= first_farms && farms < self.farm_goal {
            self.farms(turn, home, &villagers, &buildings, &mut busy);
        }

        self.trade(turn, eco, &buildings, saving, farmless);
        if soldiers < 8 {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        if !early_guard {
            self.train(turn, eco, &buildings, soldiers, count, raided);
        }
        self.miners(turn, eco, &villagers, &buildings, count, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// Where the next Town Center goes: a gold or wood field away from the other towns.
    fn expansion(&mut self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) -> TileCoord {
        let world = turn.world;
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        world
            .resources_in(Some(ResourceKind::Gold), around(home, 48))
            .into_iter()
            .chain(world.resources_in(Some(ResourceKind::Wood), around(home, 32)))
            .filter(|n| {
                towns.iter().all(|t| !near(*t, n.tile, 18))
                    && !self.known.values().any(|k| near(k.center(), n.tile, 30))
                    && (!world.land_known(home)
                        || world.land_reachable(home, super::toward(n.tile, home, 2)))
            })
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map_or(home, |n| n.tile)
    }

    /// Every Town Center gets a Steward; he spreads Villagers over the resources and trains them.
    fn stewards(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
        count: usize,
    ) {
        let s = eco.stockpile();
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let advancing = buildings
            .iter()
            .any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        let ranges = buildings.iter().filter(|b| b.kind() == B::ArcheryRange).count();
        let weights: [u8; 4] = match age {
            // Mine, Barracks and two Ranges cost 625 wood: that decides when the first Archer
            // stands.
            Age::Dark if advancing => [22, 62, 16, 0],
            Age::Dark if saving => [70, 30, 0, 0],
            Age::Feudal if ranges < 2 && s.food > 60 => [26, 56, 18, 0],
            // He would send them after food that nobody can reach.
            Age::Dark if self.starving && eco.state.recent_deliveries[0] == 0 => [5, 95, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            // Fields and military production both depend on wood.  Food-heavy settings
            // cannot recover a town whose farms have expired and whose forest is idle.
            _ if s.wood < 150 && eco.state.recent_deliveries[1] < (count as u64 * 3) => [25, 65, 8, 2],
            _ if s.food < 200 && s.gold > 600 => [72, 26, 2, 0],
            // Ranges, Blacksmith and Market wait for wood while food lies about.
            Age::Feudal if s.food > 550 && s.wood < 300 => [28, 50, 22, 0],
            Age::Feudal if saving => [54, 24, 22, 0],
            Age::Feudal => [42, 37, 21, 0],
            _ if s.food > 4000 => [4, if s.wood > 2000 { 4 } else { 30 }, 64, 2],
            _ if s.wood > 900 => [46, 8, 44, 2],
            _ if s.gold > 1500 && s.food < 600 => [65, 27, 6, 2],
            _ if s.food > 1300 && s.gold < 500 => [26, 26, 46, 2],
            _ => [42, 26, 30, 2],
        };
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && count < 165;
                    if (report.weights != weights
                        || report.training != training
                        || report.cap != 100)
                        && self.due("steward", turn.now, 2 * turn.hz)
                    {
                        let order =
                            Order::StewardSettings { unit: seat.id, weights, cap: 100, training };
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
        if let Some(steward) = roaming.iter().find(|u| u.idle())
            && self.due("seat", turn.now, 6 * turn.hz)
        {
            let at = steward.tile();
            if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), at)) {
                let order = Order::Garrison { unit: steward.id(), building: town.id() };
                self.send(turn, order, Ask::Other("seat"));
            }
        }
        let queued = buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if castle && roaming.is_empty() && !queued && !saving && count >= 40 {
            let cost = rules::unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 75 && self.home_hit + 60 * turn.hz < turn.now {
                    // One Steward leads a hundred Villagers at most: the whole price is put
                    // aside, a part of it would never grow into the rest.
                    turn.save(cost);
                }
            }
        }
    }

    /// The bell for real raids, back to work as soon as it is quiet.
    fn shelter(&mut self, turn: &mut Turn<'_>, home: TileCoord, buildings: &[Building]) {
        let Some(town) = buildings
            .iter()
            .find(|b| b.kind() == B::TownCenter && b.complete() && near(b.center(), home, 4))
        else {
            return;
        };
        let blades: Vec<TileCoord> = turn
            .world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military())
            .map(Unit::tile)
            .take(80)
            .collect();
        let raiders = blades.iter().filter(|b| near(**b, home, 16)).count();
        let guards = turn
            .world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && near(u.tile(), home, 24))
            .count();
        let hit = self.home_hit > 0 && turn.now < self.home_hit + 6 * turn.hz;
        // Villagers at far camps run for the Town Center when blades come close.
        if !self.belled && self.due("flee", turn.now, 2 * turn.hz) {
            if blades.len() > 1 {
                let mut room = 15usize.saturating_sub(town.garrison().len());
                for v in turn.world.my_units(Some(U::Villager)) {
                    if room == 0 {
                        break;
                    }
                    if near(v.tile(), town.center(), 24)
                        && blades.iter().any(|b| near(*b, v.tile(), 5))
                    {
                        room -= 1;
                        let order = Order::Garrison { unit: v.id(), building: town.id() };
                        self.send(turn, order, Ask::Other("flee"));
                    }
                }
            }
            if raiders == 0
                && town.garrison().iter().any(|g| g.kind == U::Villager)
                && self.due("work", turn.now, 4 * turn.hz)
            {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            }
        }
        if !self.belled {
            if hit && raiders >= 2 && guards < raiders && self.due("bell", turn.now, 6 * turn.hz) {
                self.belled = true;
                let order = Order::TownBell { building: town.id() };
                self.send(turn, order, Ask::Other("bell"));
            }
        } else if (raiders < 2 || guards > raiders + 2) && self.due("work", turn.now, 4 * turn.hz) {
            if town.garrison().iter().any(|g| g.kind == U::Villager) {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            } else {
                self.belled = false;
            }
        }
    }

    fn trade(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
        farmless: bool,
    ) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let building = market.id();
        let hungry = s.food < if saving { 850 } else { 200 };
        let spare = if farmless { 130 } else { 380 };
        let wood_crisis = s.wood < 200 && eco.state.recent_deliveries[1] < 100;
        let order = if wood_crisis && s.gold > 500 && u32::from(prices.wood) * 2 < s.gold {
            Some(Order::MarketBuy { building, resource: TradeResource::Wood })
        } else if s.stone >= if saving { 200 } else { 500 } && prices.stone > 40 {
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if s.wood > 900 && prices.wood > 30 {
            Some(Order::MarketSell { building, resource: TradeResource::Wood })
        } else if s.food > 1800 && s.gold < 1200 && prices.food > 30 {
            Some(Order::MarketSell { building, resource: TradeResource::Food })
        } else if s.wood < 120
            && (s.gold > 900 || s.gold > 350 && eco.state.recent_deliveries[1] < 60)
            && u32::from(prices.wood) * 3 < s.gold
        {
            // Gold never runs out: a high price is better than Ranges that stand still.
            Some(Order::MarketBuy { building, resource: TradeResource::Wood })
        } else if (s.gold > spare && hungry && u32::from(prices.food) * 2 < s.gold)
            || (s.gold > 2000 && s.food < 1200)
        {
            Some(Order::MarketBuy { building, resource: TradeResource::Food })
        } else if s.gold > 600 && s.wood < 150 && prices.wood < 200 {
            Some(Order::MarketBuy { building, resource: TradeResource::Wood })
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other("trade"));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
        count: usize,
        raided: bool,
    ) {
        let world = turn.world;
        let known: Vec<Tech> = eco.researched().collect();
        let pick = |building: B, line: U| {
            let options = match world.civilisation() {
                Some(c) => c.training_options(building, eco.age(), &known),
                None => rules::training_options(building, eco.age(), &known),
            };
            options.into_iter().find(|k| rules::unit_profile(*k).line == line)
        };
        let army = world.my_units(None);
        let mut lines: BTreeMap<u16, usize> = BTreeMap::new();
        for u in army.iter().filter(|u| u.is_military()) {
            *lines.entry(self.profile(u.kind()).line as u16).or_insert(0) += 1;
        }
        let of_line = |line: U| lines.get(&(line as u16)).copied().unwrap_or(0);
        let foes = world.visible_enemies();
        let riders = foes
            .iter()
            .filter(|e| e.is_military() && rules::unit_counter_bonus(U::Spearman, e.kind()) > 5)
            .count()
            .max(self.riders_seen());
        let bowmen = foes
            .iter()
            .filter(|e| e.is_military() && rules::unit_counter_bonus(U::Skirmisher, e.kind()) > 0)
            .count();
        let spears = of_line(U::Spearman);
        let swords = of_line(U::Militia);
        let skirms = of_line(U::Skirmisher);
        let rams = of_line(U::BatteringRam);
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| {
            let rank = match b.kind() {
                // Spearmen before Archers while more riders were seen than we have spears.
                B::Barracks if riders >= 2 && spears < riders + 2 => 0,
                B::SiegeWorkshop => 0,
                B::ArcheryRange => 1,
                _ => 2,
            };
            (rank, b.state.production_queue.len(), b.id())
        });
        let limit = match eco.age() {
            Age::Dark => 4,
            Age::Feudal => 12 + count,
            _ => (20 + count * 3 / 2).min(230),
        };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        let rams_wanted = if soldiers >= 50 { 7 } else { 4 };
        for b in makers {
            let queue = b.state.production_queue.len();
            let kind = match b.kind() {
                B::SiegeWorkshop if rams < rams_wanted && queue == 0 && soldiers >= 8 => {
                    pick(B::SiegeWorkshop, U::BatteringRam)
                }
                _ if queue >= 2 => None,
                B::ArcheryRange if !crowded || (raided && soldiers < limit + 10) => {
                    let broke = turn.bank.gold < 45 && (skirms * 3 < soldiers || soldiers < 12);
                    if (skirms < bowmen.min(soldiers / 3) || broke)
                        && turn.bank.food > 100
                        && turn.bank.wood > 60
                    {
                        pick(B::ArcheryRange, U::Skirmisher)
                    } else {
                        pick(B::ArcheryRange, U::Archer)
                            .or_else(|| pick(B::ArcheryRange, U::Skirmisher))
                    }
                }
                B::Barracks if eco.age() == Age::Dark => {
                    if raided && soldiers < 4 { pick(B::Barracks, U::Militia) } else { None }
                }
                B::Barracks
                    if (queue == 0 && !crowded) || (riders >= 2 && spears < riders + 2) =>
                {
                    if riders > 0 && spears < (riders + 2).min(40) {
                        pick(B::Barracks, U::Spearman)
                    } else if (raided && soldiers < 10)
                        || (turn.bank.wood < 25 && turn.bank.gold > 300 && turn.bank.food > 200)
                    {
                        pick(B::Barracks, U::Militia)
                    } else if swords < soldiers / 6 && turn.bank.food > 400 && count >= 45 {
                        pick(B::Barracks, U::Militia)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some(kind) = kind else { continue };
            if turn.pay(rules::unit_cost(kind)) {
                let order = Order::Train { building: b.id(), kind };
                self.send(turn, order, Ask::Other("soldier"));
            } else if b.kind() == B::SiegeWorkshop {
                turn.save(rules::unit_cost(kind));
            }
        }
    }

    fn study(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        count: usize,
        soldiers: usize,
    ) {
        if eco.age() == Age::Dark {
            return;
        }
        let table = rules::technologies();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        for (tech, villagers, army) in STUDIES {
            if count < villagers
                || soldiers < army
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
                || self.lacks(turn, tech)
            {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else { continue };
            if row.age > eco.age() || row.prerequisite.is_some_and(|p| !eco.has_researched(p)) {
                continue;
            }
            let Some(place) = buildings
                .iter()
                .filter(|b| b.kind() == row.building && b.complete() && !used.contains(&b.id()))
                .min_by_key(|b| b.state.production_queue.len())
            else {
                continue;
            };
            if place.state.production_queue.len() > 1 {
                continue;
            }
            let cost = rules::tech_cost(tech);
            if turn.pay(cost) {
                used.insert(place.id());
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
            } else if matches!(tech, Tech::Crossbowman | Tech::BodkinArrow | Tech::Arbalester) {
                turn.save(cost);
            }
        }
    }

    fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }

    /// Without wood there are no Archers, no farms and no camps to get wood with. When little of
    /// it comes in, the next Lumber Camp is paid first, at a real forest away from the enemy.
    #[allow(clippy::too_many_arguments)]
    fn wood_line(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let income = eco.state.recent_deliveries[1] as usize;
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
        if count < 13
            || camps.is_empty()
            || camps.iter().any(|b| !b.complete())
            || income >= count * 2
            || eco.stockpile().wood > 400
        {
            return;
        }
        let world = turn.world;
        let trees = world.resources_in(Some(ResourceKind::Wood), around(home, 46));
        // A camp that still has its forest needs hands, not a neighbour.
        let rich = camps
            .iter()
            .filter(|c| trees.iter().filter(|t| near(t.tile, c.center(), 7)).count() >= 6)
            .count();
        if rich * 12 > count.min(48) {
            return;
        }
        let mut cells: BTreeMap<(i32, i32), (usize, TileCoord)> = BTreeMap::new();
        for t in &trees {
            let cell = (t.tile.x.div_euclid(7), t.tile.y.div_euclid(7));
            let entry = cells.entry(cell).or_insert((0, t.tile));
            entry.0 += 1;
            if distance_squared(t.tile, home) < distance_squared(entry.1, home) {
                entry.1 = t.tile;
            }
        }
        let best = cells
            .into_values()
            .filter(|(size, at)| {
                *size >= 6
                    && !camps.iter().any(|c| near(c.center(), *at, 9))
                    && !self.known.values().any(|k| near(k.center(), *at, 24))
                    && (!world.land_known(home)
                        || world.land_reachable(home, super::toward(*at, home, 2)))
            })
            .min_by_key(|(size, at)| {
                (distance_squared(*at, home) - 6 * (*size).min(30) as i64, *at)
            });
        if let Some((_, at)) = best {
            self.build(turn, B::LumberCamp, at, 5, 4, villagers, busy);
        }
    }

    /// Food near home that nobody planted: on land (berries, sheep, carcasses) and in the water.
    fn wild_food(&self, turn: &Turn<'_>, home: TileCoord) -> (u32, u32) {
        let world = turn.world;
        let (mut land, mut sea) = (0, 0);
        for n in world.resources_in(Some(ResourceKind::Food), around(home, 28)) {
            if world.known_water(n.tile) {
                sea += u32::from(n.remaining);
            } else if near(n.tile, home, 18)
                && (!world.land_known(home)
                    || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                        let beside = TileCoord::new(n.tile.x + d.0, n.tile.y + d.1);
                        world.land_reachable(home, beside)
                    }))
            {
                land += u32::from(n.remaining);
            }
        }
        for a in world.animals() {
            if near(a.position.tile_floor(), home, 14) && (a.kind == AnimalKind::Sheep || a.hp == 0)
            {
                land += u32::from(a.food_remaining);
            }
        }
        (land, sea)
    }

    /// How many farms the town should have: the hands that food needs, less those whom berries
    /// and animals still feed. The Steward starts too late, when the wood is already spent.
    fn farms_wanted(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        age: Age,
        saving: bool,
    ) -> usize {
        // Some starts have only fish and berries behind water: no food comes in and none is left.
        // Fields are the only way out then, however few we are.
        if self.starving {
            return (count * 2 / 3).max(2);
        }
        if count < 12 || turn.bank.food > 5000 {
            return 0;
        }
        let (wild, _) = self.wild_food(turn, home);
        let fed = (wild / 90).min(14) as usize;
        let share = match age {
            Age::Dark => 50,
            Age::Feudal if turn.bank.food > 600 => 34,
            Age::Feudal if saving => 52,
            Age::Feudal => 46,
            _ if turn.bank.food > 2000 => 25,
            _ => 44,
        };
        (count * share / 100).saturating_sub(fed)
    }

    /// One more farm beside a Mill or Town Center; its builder farms it and the Steward keeps it.
    /// Without the wood for it, the wood is put aside.
    fn farms(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let open = buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        let mut drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .collect();
        if open >= 3 || !buildings.iter().any(|b| b.kind() == B::Mill && b.complete()) {
            return;
        }
        drops.sort_by_key(|d| (distance_squared(*d, home), *d));
        let plots: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::Farm).map(Building::center).collect();
        // Eight plots fit around a drop-off; the first one with room gets the next.
        let place = drops
            .iter()
            .find(|d| {
                plots.iter().filter(|p| near(**p, **d, 8)).count() < 8
                    && !self.bad_goals.contains_key(*d)
            })
            .copied();
        if let Some(at) = place {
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
        if mills < 9 && !buildings.iter().any(|b| b.kind() == B::Mill && !b.complete()) {
            let ring =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let d = ring[(turn.now / (6 * turn.hz)) as usize % ring.len()];
            let at = TileCoord::new(home.x + d.0, home.y + d.1);
            self.build(turn, B::Mill, at, 8, 1, villagers, busy);
        }
    }

    /// Bows are paid in gold and wood; the Steward is slow to send anyone, so send them.
    fn miners(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        villagers: &[Unit],
        buildings: &[Building],
        count: usize,
        busy: &mut BTreeSet<EntityId>,
    ) {
        let s = eco.stockpile();
        let advancing = eco.age() == Age::Dark
            && buildings
                .iter()
                .any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        if (eco.age() == Age::Dark && !advancing) || !self.due("miners", turn.now, 5 * turn.hz) {
            return;
        }
        let on = |r| villagers.iter().filter(|v| v.state.gathering == Some(r)).count();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        // The Town Center trains nobody during the research: food can wait, Barracks cannot.
        // And a town whose wood has run dry is helped by hand, whatever the Steward does.
        let dry = s.wood < 100 && eco.state.recent_deliveries[1] < 40;
        let glut = s.gold > 1000 && s.wood < 200;
        let need = if glut || (advancing || dry) && on(ResourceKind::Wood) * 5 < count * 2 {
            ResourceKind::Wood
        } else if s.gold < 300 && on(ResourceKind::Gold) * if castle { 4 } else { 5 } < count {
            ResourceKind::Gold
        } else if s.wood < 120 && on(ResourceKind::Wood) * 4 < count {
            ResourceKind::Wood
        } else {
            return;
        };
        let Some(home) = self.home else { return };
        let drop = if need == ResourceKind::Gold { B::MiningCamp } else { B::LumberCamp };
        let camps: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == drop && b.complete())
            .map(Building::center)
            .collect();
        let from: Vec<TileCoord> = if camps.is_empty() { vec![home] } else { camps };
        // Five miners fill a gold tile and two a tree: look for one with room, beside any camp.
        let room = if need == ResourceKind::Gold { 5 } else { 2 };
        let busy_at = |tile: TileCoord| {
            villagers
                .iter()
                .filter(|v| v.state.gathering == Some(need) && near(v.tile(), tile, 2))
                .count()
        };
        // One must be able to stand beside it: most trees on hills and banks fail this.
        let world = turn.world;
        let open = |tile: TileCoord| {
            !world.land_known(home)
                || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                    let beside = TileCoord::new(tile.x + d.0, tile.y + d.1);
                    world.passable(beside) == Some(true) && world.land_reachable(home, beside)
                })
        };
        let mut best: Option<(i64, u64, TileCoord)> = None;
        let mut places: Vec<(TileCoord, i32)> = from.iter().take(8).map(|c| (*c, 11)).collect();
        if need == ResourceKind::Wood {
            // The Town Center takes wood as well: with the camps' forests gone, any tree will do.
            places.push((home, 30));
        }
        for (camp, reach) in &places {
            if best.is_some() && *reach > 11 {
                break;
            }
            let mut nodes = world.resources_in(Some(need), around(*camp, *reach));
            nodes.retain(|n| !self.bad_nodes.contains_key(&n.id));
            nodes.sort_by_key(|n| (distance_squared(n.tile, *camp), n.id));
            for n in nodes.iter().take(40) {
                if busy_at(n.tile) < room && open(n.tile) {
                    let key = (distance_squared(n.tile, *camp), n.id, n.tile);
                    if best.is_none_or(|b| (key.0, key.1) < (b.0, b.1)) {
                        best = Some(key);
                    }
                    break;
                }
            }
        }
        let Some((_, node_id, node_tile)) = best else {
            // Every gold tile we hold is full: a camp at the next one. Gold never runs out.
            if need == ResourceKind::Gold && buildings.iter().all(|b| b.kind() != drop || b.complete())
            {
                let world = turn.world;
                let next = world
                    .resources_in(Some(need), around(home, 70))
                    .into_iter()
                    .filter(|n| {
                        !buildings.iter().any(|b| b.kind() == drop && near(b.center(), n.tile, 10))
                            && !self.known.values().any(|k| near(k.center(), n.tile, 26))
                            && (!world.land_known(home)
                                || world.land_reachable(home, super::toward(n.tile, home, 2)))
                    })
                    .min_by_key(|n| (distance_squared(n.tile, home), n.id));
                if let Some(gold) = next {
                    self.build(turn, drop, gold.tile, 5, 3, villagers, busy);
                }
            }
            return;
        };
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && v.state.gathering != Some(need)
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && v.state.carried.is_none_or(|c| c.amount < 6)
                    && (v.idle()
                        || glut && need == ResourceKind::Wood && v.state.gathering == Some(ResourceKind::Gold)
                        || v.state.gathering == Some(ResourceKind::Food)
                            && (s.food > if castle { 700 } else { 400 } || advancing)
                        || v.state.gathering == Some(ResourceKind::Wood) && s.wood > 250)
            })
            .collect();
        hands.sort_by_key(|v| {
            // A field without its farmer is wasted wood, as long as food is needed at all.
            let farmer = v.state.task == UnitTask::Farming && s.food < 2500;
            (!v.idle(), farmer, distance_squared(v.tile(), node_tile), v.id())
        });
        if need == ResourceKind::Wood {
            // The next pair gets another tree, also while this one is still on the way.
            self.bad_nodes.insert(node_id, turn.now + 40 * turn.hz);
        }
        for v in hands.into_iter().take(room.min(4)) {
            busy.insert(v.id());
            let order = Order::Gather { unit: v.id(), resource: node_id };
            self.send(turn, order, Ask::Node(node_id));
        }
    }

    /// Somebody goes back to every foundation that made no progress for a while.
    fn finish_foundations(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("foundations", turn.now, 12 * turn.hz) {
            return;
        }
        let mut progress = BTreeMap::new();
        for b in buildings.iter().filter(|b| !b.complete()) {
            let at = b.state.progress_permille;
            progress.insert(b.id(), at);
            if self.progress.get(&b.id()) != Some(&at) {
                continue;
            }
            let hands = if b.kind() == B::TownCenter { 3 } else { 1 };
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
            B::LumberCamp | B::MiningCamp => [(radius, 0), (radius + 4, 0), (radius + 8, 0)],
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
        for (reach, space) in layers {
            for _ in 0..3 {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                let beside = [
                    TileCoord::new(site.x - 1, site.y),
                    TileCoord::new(site.x + kind.side(), site.y),
                    TileCoord::new(site.x, site.y - 1),
                    TileCoord::new(site.x, site.y + kind.depth()),
                ];
                if !world.land_known(walker)
                    || beside.iter().any(|t| world.land_reachable(walker, *t))
                {
                    return Some(site);
                }
                avoid.push(site);
                self.bad_sites.push((site, turn.now + 120 * turn.hz));
            }
        }
        None
    }

    /// Places a building near a tile, or saves for it.
    #[allow(clippy::too_many_arguments)]
    fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        // What cannot be placed must not hold back the wood for everything else.
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
        {
            return false;
        }
        let cost = rules::building_cost(kind);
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
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(villagers, origin, busy) {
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
    fn hands(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        dark: bool,
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        if dark && self.due("sheep", turn.now, 2 * turn.hz) {
            let me = world.me();
            let herd: Vec<_> = world
                .animals()
                .into_iter()
                .filter(|a| {
                    let at = a.position.tile_floor();
                    let mine = a.owner.is_none() || a.owner == me;
                    a.food_remaining > 0
                        && !self.bad_target(a.id)
                        && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 14))
                            || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
                })
                .collect();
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
                            && v.state.gathering != Some(ResourceKind::Wood)
                            && near(v.tile(), home, 20)
                    })
                    .collect();
                free.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), home), v.id()));
                for v in free.into_iter().take(wanted - shepherds) {
                    let best = herd.iter().min_by_key(|a| {
                        let alive = i64::from(a.hp > 0) * 60;
                        (distance_squared(a.position.tile_floor(), v.tile()) + alive, a.id)
                    });
                    if let Some(a) = best {
                        busy.insert(v.id());
                        let order = Order::Hunt { units: vec![v.id()], animal: a.id };
                        self.send(turn, order, Ask::Animal(a.id));
                    }
                }
            }
        }
        self.big_game(turn, home, villagers, busy);
        // The Steward gives idle Villagers work within seconds; the rest gather.
        if !self.due("idle", turn.now, 10 * turn.hz) {
            return;
        }
        // A manual order takes a Villager away from the Steward for good: with a Steward seated,
        // only those who stay idle far longer than he needs get one.
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let now = turn.now;
        for v in villagers {
            if v.idle() {
                self.idle_since.entry(v.id()).or_insert(now);
            } else {
                self.idle_since.remove(&v.id());
            }
        }
        let patience = if seated { 30 * turn.hz } else { 0 };
        let idle: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.idle()
                    && !busy.contains(&v.id())
                    && self.idle_since.get(&v.id()).is_some_and(|t| now >= t + patience)
            })
            .collect();
        for (at, v) in idle.into_iter().take(12).enumerate() {
            let kind = match at % 3 {
                0 => ResourceKind::Food,
                2 if turn.bank.gold < 600 => ResourceKind::Gold,
                _ => ResourceKind::Wood,
            };
            let from = v.tile();
            let node = [kind, ResourceKind::Wood].into_iter().find_map(|kind| {
                let mut nodes = world.resources_in(Some(kind), around(from, 30));
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes
                    .into_iter()
                    .filter(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile))
                    .nth(at / 2)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// One wolf eats ten Villagers one by one, and hunters whose deer is gone go for a boar
    /// alone. Whoever is near stands together at once: a boar killed like that is food as well.
    fn beasts(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if turn.world.seconds() > 2400 || !self.due("beasts", turn.now, turn.hz) {
            return;
        }
        for a in turn.world.animals() {
            let at = a.position.tile_floor();
            let wolf = a.kind == AnimalKind::Wolf;
            let angry = a.kind == AnimalKind::Boar && a.target.is_some();
            if a.hp == 0
                || !(wolf || angry)
                || self.bad_target(a.id)
                || !near(at, home, 30)
                || (wolf && !villagers.iter().any(|v| near(v.tile(), at, 8)))
            {
                continue;
            }
            let on_it = |v: &Unit| {
                v.state.attack_target == Some(a.id) || v.state.hunt_target == Some(a.id)
            };
            let already = villagers.iter().filter(|v| on_it(v)).count();
            let wanted = if wolf { 6 } else { 8 };
            let mut party: Vec<&Unit> = villagers
                .iter()
                .filter(|v| !on_it(v) && !busy.contains(&v.id()) && near(v.tile(), at, 15))
                .collect();
            party.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            party.truncate(wanted - already.min(wanted));
            if party.is_empty() || party.len() + already < 3 {
                continue;
            }
            let units: Vec<EntityId> = party.iter().map(|v| v.id()).collect();
            busy.extend(units.iter().copied());
            let order = if wolf {
                Order::AttackSelection { units, target: a.id }
            } else {
                Order::Hunt { units, animal: a.id }
            };
            self.send(turn, order, Ask::Animal(a.id));
        }
    }

    /// The Steward never hunts. A party takes one boar or deer at a time, and only Villagers who
    /// arrive together: a boar kills those who come one by one.
    fn big_game(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        if villagers.len() < 9
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 5 * turn.hz)
        {
            return;
        }
        let game: Vec<_> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && !self.bad_target(a.id)
                    && near(a.position.tile_floor(), home, 18)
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
        let size = if fierce { 8 } else { 4 };
        if fierce && villagers.len() < 13 {
            return;
        }
        let mut party: Vec<(f64, &Unit)> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 7)
                    && !matches!(
                        v.state.task,
                        UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                    )
                    && near(v.tile(), home, 24)
            })
            .map(|v| (super::gap(v.tile(), at), v))
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id().cmp(&b.1.id())));
        // The seven whose ways are the most alike.
        let Some(best) = party
            .windows(size)
            .min_by(|a, b| (a[size - 1].0 - a[0].0).total_cmp(&(b[size - 1].0 - b[0].0)))
        else {
            return;
        };
        if fierce && best[size - 1].0 - best[0].0 > 3.5 {
            return;
        }
        let chosen = if fierce { best } else { &party[..size] };
        let units: Vec<EntityId> = chosen.iter().map(|(_, v)| v.id()).collect();
        busy.extend(units.iter().copied());
        let order = Order::Hunt { units, animal: prey.id };
        self.send(turn, order, Ask::Animal(prey.id));
    }
}

/// The best Villager to call away: idle or on wood, near, not already building.
fn free_hand<'a>(
    villagers: &'a [Unit],
    at: TileCoord,
    busy: &BTreeSet<EntityId>,
) -> Option<&'a Unit> {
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
                500
            } else if v.state.gathering == Some(ResourceKind::Wood) {
                60
            } else {
                140
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}
