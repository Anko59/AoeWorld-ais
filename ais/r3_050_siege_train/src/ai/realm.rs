//! The realm (after Harvest Guard, r1_017): Stewards, Town Centers, ages, buildings, research,
//! training, shelter, hunting. The army is a siege train: workshops first, then infantry.
use super::{Ai, Ask, Turn, around, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 27;

/// Research in the order it is wanted: fewest Villagers, fewest soldiers.
const STUDIES: [(Tech, usize, usize); 34] = [
    (Tech::LightCavalry, 60, 25),
    (Tech::EliteSkirmisher, 50, 20),
    (Tech::Hussar, 80, 60),
    (Tech::DoubleBitAxe, 16, 0),
    (Tech::Wheelbarrow, 28, 0),
    (Tech::HorseCollar, 24, 0),
    (Tech::Fletching, 0, 4),
    (Tech::GoldMining, 30, 0),
    (Tech::LongSwordsman, 0, 8),
    (Tech::Crossbowman, 0, 6),
    (Tech::BowSaw, 40, 6),
    (Tech::Forging, 40, 14),
    (Tech::CappedRam, 0, 20),
    (Tech::HeavyPlow, 45, 10),
    (Tech::BodkinArrow, 0, 14),
    (Tech::HandCart, 60, 10),
    (Tech::IronCasting, 50, 30),
    (Tech::ChainMailArmor, 50, 30),
    (Tech::TwoHandedSwordsman, 60, 20),
    (Tech::SiegeRam, 60, 30),
    (Tech::GoldShaftMining, 50, 20),
    (Tech::Pikeman, 40, 20),
    (Tech::Arbalester, 0, 25),
    (Tech::Champion, 80, 30),
    (Tech::BlastFurnace, 80, 40),
    (Tech::PlateMailArmor, 80, 40),
    (Tech::Cavalier, 70, 30),
    (Tech::TwoManSaw, 80, 20),
    (Tech::CropRotation, 70, 20),
    (Tech::Halberdier, 80, 40),
    (Tech::Bracer, 60, 40),
    (Tech::Chemistry, 80, 40),
    (Tech::Ballistics, 60, 30),
    (Tech::PaddedArcherArmor, 50, 30),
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
        let soldiers = world.my_units(None).iter().filter(|u| u.is_military()).count();
        let studying =
            |tech: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
        let age = eco.age();
        let dark = age == Age::Dark;
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();

        self.shelter(turn, home, &buildings);
        self.wildlife_guard(turn, &villagers, &mut busy);

        // --- The next age.
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT => Some(Tech::FeudalAge),
            Age::Feudal if count >= CASTLE_AT && (soldiers >= 3 || count >= 30) => {
                Some(Tech::CastleAge)
            }
            Age::Castle if count >= 80 && soldiers >= 30 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|t| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some();

        self.stewards(turn, eco, &buildings, saving, count);

        let emergency = self.home_hit > 0 && turn.now < self.home_hit + 25 * turn.hz && soldiers < 16;
        let advancing = studying(Tech::CastleAge);
        let stock = eco.stockpile();
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let alarm = world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military() && near(e.tile(), home, 36))
            .take(20)
            .count();
        // Soldiers the town owes by the clock: paid before anything else is built.
        let quota = match world.seconds() {
            0..=899 => 0,
            900..=1499 => 8,
            1500..=2399 => count / 4,
            _ => count * 2 / 5,
        };
        let defend = !dark
            && (emergency
                || soldiers < alarm.min(16)
                || (castle && soldiers < quota)
                || (soldiers < 4 && done(B::ArcheryRange) > 0 && !saving));
        // The next camp is paid before anything else may spend its wood.
        if let Some(at) = self.grove {
            if buildings.iter().any(|b| b.kind() == B::LumberCamp && near(b.center(), at, 8)) {
                self.grove = None;
            } else {
                self.build(turn, B::LumberCamp, at, 5, 4, &villagers, &mut busy);
            }
        }
        // A tower from the starting stone where raiders come.
        if age == Age::Feudal
            && self.home_hit > 0
            && total(B::WatchTower) == 0
            && stock.stone >= 125
        {
            self.build(turn, B::WatchTower, home, 8, 3, &villagers, &mut busy);
        }
        // The first rams are paid before fields, towns and schools can take their wood.
        if castle && !saving {
            self.first_rams(turn, eco, &buildings);
        }
        if defend {
            self.train(turn, eco, &buildings, soldiers, count);
        }
        // --- Villagers without a pause.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match age {
            Age::Dark => FEUDAL_AT + 5,
            Age::Feudal => 42,
            _ => 180,
        };
        let mut aged = false;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if dark
                && count >= 10
                && count < FEUDAL_AT
                && queue <= 1
                && !eco.has_researched(Tech::Loom)
                && !studying(Tech::Loom)
                && !self.bad_techs.contains_key(&(Tech::Loom as u8))
                && !self.lacks(turn, Tech::Loom)
                && turn.pay(turn.tech_cost(Tech::Loom))
            {
                let order = Order::Research { building: town.id(), tech: Tech::Loom };
                self.send(turn, order, Ask::Study(Tech::Loom));
                continue;
            }
            if let Some(tech) = next_age
                && !aged
            {
                aged = true;
                let cost = turn.tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    let order = Order::Research { building: town.id(), tech };
                    self.send(turn, order, Ask::Study(tech));
                    continue;
                }
                turn.save(cost);
                if turn.bank.food < 50 || queue > 0 {
                    continue;
                }
            }
            if queue < 1 + usize::from(turn.bank.food > 200)
                && count + queued < cap
                && turn.pay(turn.unit_cost(U::Villager))
            {
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other("villager"));
            }
        }

        // --- Buildings.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        let towns = total(B::TownCenter);
        if towns == 0 && stock.stone >= 100 {
            let at = villagers.first().map_or(home, Unit::tile);
            self.build(turn, B::TownCenter, at, 30, 8, &villagers, &mut busy);
        }
        let poor_wood = eco.state.recent_deliveries[1] < (count as u64 * 5).max(115);
        let urgent_market = !dark
            && total(B::Market) == 0
            && done(B::Mill) > 0
            && (poor_wood || stock.gold > 300 || stock.food > 500 || farmless);
        if urgent_market {
            self.build(turn, B::Market, home, 24, 4, &villagers, &mut busy);
        }
        if total(B::LumberCamp) == 0
            && let Some(tree) = world.nearest_resource(ResourceKind::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, tree.tile, 6, hands, &villagers, &mut busy);
        }
        if count >= 20 && self.due("new camps", turn.now, 14 * turn.hz) {
            self.new_camps(turn, eco, &villagers, &buildings, &mut busy);
        }
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let makers = done(B::ArcheryRange)
            + done(B::Barracks)
            + done(B::TownCenter)
            + done(B::Stable)
            + done(B::SiegeWorkshop);
        let margin = 1 + makers as u32 + if castle { 5 } else { 0 };
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }
        if count >= 8 && total(B::Mill) == 0 {
            let at = world
                .resources_in(Some(ResourceKind::Food), around(home, 16))
                .into_iter()
                .filter(|n| !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, &villagers, &mut busy);
        }
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        if (dark && studying(Tech::FeudalAge)) || !dark || stranded {
            if total(B::MiningCamp) == 0
                && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, B::MiningCamp, gold.tile, 5, 2, &villagers, &mut busy);
            }
            if total(B::Barracks) == 0 {
                self.build(turn, B::Barracks, home, 20, 3, &villagers, &mut busy);
            }
        }
        let ranges = total(B::ArcheryRange);
        let farms = total(B::Farm);
        let transition = !dark || studying(Tech::FeudalAge) || (count >= 14 && stock.food < 100);
        let mut goal = 0;
        if transition && !farmless && done(B::Mill) > 0 {
            let berries: u32 = world
                .resources_in(Some(ResourceKind::Food), around(home, 17))
                .iter()
                .filter(|n| !world.known_water(n.tile))
                .map(|n| u32::from(n.remaining))
                .sum();
            let target = if castle {
                (8 * towns + soldiers / 8 + 8).max(count * 42 / 100).min(count * 54 / 100)
            } else if saving || advancing {
                count * 45 / 100
            } else {
                count * 39 / 100
            };
            goal = target.saturating_sub((berries / 140) as usize);
            if stock.food > 1400 {
                goal = goal.min(count / 4);
            }
            if stock.food > 600 && total(B::Market) == 0 {
                goal = 0;
            }
        }
        let floor = if ranges == 0 {
            3
        } else if total(B::Market) == 0 {
            4
        } else if !castle {
            9
        } else {
            11 + 4 * (towns.saturating_sub(1))
        };
        if farms < goal.min(floor) {
            self.field(turn, &villagers, &buildings, &mut busy);
        }
        if !dark {
            if done(B::Barracks) > 0 && ranges == 0 && (!farmless || total(B::Market) > 0) {
                self.build(turn, B::ArcheryRange, home, 24, 4, &villagers, &mut busy);
            }
            if !urgent_market && total(B::Market) == 0 && done(B::Mill) > 0 {
                self.build(turn, B::Market, home, 24, 3, &villagers, &mut busy);
            }
            if total(B::Blacksmith) == 0 {
                self.build(turn, B::Blacksmith, home, 24, 3, &villagers, &mut busy);
            }
        }
        if castle {
            if total(B::SiegeWorkshop) == 0 {
                self.build(turn, B::SiegeWorkshop, home, 28, 4, &villagers, &mut busy);
            }
            if towns < 4
                && towns > 0
                && towns == done(B::TownCenter)
                && (towns == 1 || count >= 20 * towns)
                && stock.stone >= 100
            {
                let at = if turn.bank.wood >= 240 {
                    self.expansion(turn, home, &buildings)
                } else {
                    home
                };
                self.build(turn, B::TownCenter, at, 14, 7, &villagers, &mut busy);
            }
        }
        if farms >= floor && farms < goal {
            self.field(turn, &villagers, &buildings, &mut busy);
        }
        if castle {
            // Every 900 in store asks for one more school of war.
            let glut = ((stock.food.min(stock.gold + 1000) + stock.wood) / 1500) as usize;
            if total(B::Barracks) < (count / 30).clamp(2, 5) + glut.min(3) {
                self.build(turn, B::Barracks, home, 30, 2, &villagers, &mut busy);
            } else if total(B::SiegeWorkshop) < 2 && count >= 55 {
                self.build(turn, B::SiegeWorkshop, home, 30, 3, &villagers, &mut busy);
            } else if ranges < (count / 30).clamp(1, 4) {
                self.build(turn, B::ArcheryRange, home, 30, 2, &villagers, &mut busy);
            } else if total(B::University) == 0 && count >= 60 {
                self.build(turn, B::University, home, 30, 3, &villagers, &mut busy);
            } else if total(B::Stable) < (count / 40).min(3) + glut.min(2) {
                self.build(turn, B::Stable, home, 30, 2, &villagers, &mut busy);
            } else if total(B::SiegeWorkshop) < 3 && count >= 110 {
                self.build(turn, B::SiegeWorkshop, home, 30, 3, &villagers, &mut busy);
            }
        }
        self.trade(turn, eco, &buildings, saving);
        if castle || advancing || (!dark && !saving && (stock.food > 280 || emergency)) {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        if !defend {
            self.train(turn, eco, &buildings, soldiers, count);
        }
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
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
                        || world.land_reachable(home, toward_tile(n.tile, home)))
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
        let weights: [u8; 4] = match age {
            Age::Dark if advancing => [30, 45, 25, 0],
            Age::Dark if saving => [74, 26, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            _ if turn.world.civilisation().is_some_and(|c| !c.building_available(B::Farm)) => {
                [23, 36, 41, 0]
            }
            _ if s.wood < 230 && s.gold > 450 => [42, 55, 3, 0],
            _ if s.wood < 165 => [33, 50, 17, 0],
            _ if s.food < 200 && s.gold > 600 => [59, 38, 3, 0],
            Age::Feudal if saving => [53, 33, 14, 0],
            Age::Feudal => [45, 33, 22, 0],
            _ if s.wood > 700 => [62, 8, 28, 2],
            _ if s.gold > 1500 && s.food < 600 => [65, 27, 6, 2],
            _ if s.food > 1500 && s.gold < 500 => [32, 30, 36, 2],
            _ => [52, 21, 25, 2],
        };
        let towns: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .collect();
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && count < 175;
                    if (report.weights != weights
                        || report.training != training
                        || report.cap != 100)
                        && self.due("steward", turn.now, 2 * turn.hz)
                    {
                        let order = Order::StewardSettings {
                            unit: seat.id,
                            weights,
                            cap: 100,
                            training,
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
            let cost = turn.unit_cost(U::Steward);
            let town = empty.iter().min_by_key(|t| t.state.production_queue.len());
            if let Some(town) = town {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 96 && turn.bank.food > 360 {
                    let mut half = cost;
                    half.food /= 2;
                    half.gold /= 2;
                    turn.save(half);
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
        let raiders = turn
            .world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military() && near(e.tile(), home, 16))
            .count();
        let guards = turn
            .world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && near(u.tile(), home, 24))
            .count();
        let hit = self.home_hit > 0 && turn.now < self.home_hit + 6 * turn.hz;
        if !self.belled && self.due("flee", turn.now, 2 * turn.hz) {
            let blades: Vec<TileCoord> = turn
                .world
                .visible_enemies()
                .iter()
                .filter(|e| e.is_military())
                .map(Unit::tile)
                .take(60)
                .collect();
            if !blades.is_empty() {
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

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], saving: bool) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let building = market.id();
        let wood = rules::market_quote(prices.wood, true);
        let food = rules::market_quote(prices.food, true);
        let reserve = if saving { 200 } else { 60 };
        let buy = |resource| Some(Order::MarketBuy { building, resource });
        let sell = |resource| Some(Order::MarketSell { building, resource });
        let order = if s.gold > 1850 && s.food < 1100 && s.wood >= 120 {
            buy(TradeResource::Food)
        } else if s.wood < 165
            && s.gold >= wood + reserve
            && (wood < 300 || s.gold > 900 || s.wood < 60)
        {
            buy(TradeResource::Wood)
        } else if s.food < if saving { 805 } else { 150 }
            && s.gold >= food + reserve
            && (food < 350 || s.gold > 900 || s.food < 60)
        {
            buy(TradeResource::Food)
        } else if s.stone < 100
            && s.gold > 700
            && matches!(eco.age(), Age::Castle | Age::Imperial)
        {
            buy(TradeResource::Stone)
        } else if s.stone >= 400 {
            sell(TradeResource::Stone)
        } else if s.wood > 700 && (s.gold < 600 || s.food < 250) {
            sell(TradeResource::Wood)
        } else if s.food > if saving { 1200 } else { 750 } && (s.gold < 500 || s.wood < 200) {
            sell(TradeResource::Food)
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other("trade"));
        }
    }

    /// Six rams as early as the workshop stands.
    fn first_rams(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building]) {
        let world = turn.world;
        let shops: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::SiegeWorkshop && b.complete())
            .collect();
        if shops.is_empty() {
            return;
        }
        let mut have = 0;
        for u in world.my_units(None) {
            have += usize::from(self.profile(u.kind()).siege);
        }
        have += shops.iter().map(|b| b.state.production_queue.len()).sum::<usize>();
        let known: Vec<Tech> = eco.researched().collect();
        for b in shops {
            if have >= 6 || !b.state.production_queue.is_empty() {
                continue;
            }
            let can = match world.civilisation() {
                Some(c) => c.training_options(B::SiegeWorkshop, eco.age(), &known),
                None => rules::training_options(B::SiegeWorkshop, eco.age(), &known),
            };
            let Some(kind) = can
                .iter()
                .copied()
                .find(|k| self.profile(*k).line == U::BatteringRam)
                .or_else(|| can.iter().copied().find(|k| self.profile(*k).siege))
            else {
                return;
            };
            let price = turn.unit_cost(kind);
            if turn.pay(price) {
                let order = Order::Train { building: b.id(), kind };
                self.send(turn, order, Ask::Other("ram"));
                have += 1;
            } else {
                turn.save(price);
            }
        }
    }

    /// Rams first, infantry beside them; bows and riders take what is left.
    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
        count: usize,
    ) {
        let world = turn.world;
        let known: Vec<Tech> = eco.researched().collect();
        let options = |building: B| match world.civilisation() {
            Some(c) => c.training_options(building, eco.age(), &known),
            None => rules::training_options(building, eco.age(), &known),
        };
        let army = world.my_units(None);
        let mut lines: BTreeMap<u16, usize> = BTreeMap::new();
        let mut siege = 0;
        for u in army.iter().filter(|u| u.is_military()) {
            let p = self.profile(u.kind());
            *lines.entry(p.line as u16).or_insert(0) += 1;
            siege += usize::from(p.siege);
        }
        siege += buildings
            .iter()
            .filter(|b| b.kind() == B::SiegeWorkshop)
            .map(|b| b.state.production_queue.len())
            .sum::<usize>();
        let of_line = |line: U| lines.get(&(line as u16)).copied().unwrap_or(0);
        let foes = world.visible_enemies();
        let riders = foes
            .iter()
            .filter(|e| e.is_military() && rules::unit_counter_bonus(U::Spearman, e.kind()) > 5)
            .count();
        let bowmen = foes
            .iter()
            .filter(|e| e.is_military() && rules::unit_counter_bonus(U::Skirmisher, e.kind()) > 0)
            .count();
        let spears = of_line(U::Spearman);
        let swords = of_line(U::Militia);
        let skirms = of_line(U::Skirmisher);
        let bows = of_line(U::Archer);
        let raided = self.home_hit > 0 && turn.now < self.home_hit + 20 * turn.hz
            || self.home.is_some_and(|h| {
                foes.iter().any(|e| e.is_military() && near(h, e.tile(), 26))
            });
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| {
            let rank = match b.kind() {
                B::SiegeWorkshop => 0,
                B::Barracks => 1,
                B::Stable => 2,
                B::ArcheryRange => 3,
                _ => 4,
            };
            (rank, b.state.production_queue.len(), b.id())
        });
        let limit = match eco.age() {
            Age::Dark => 4,
            Age::Feudal if raided => 34,
            Age::Feudal => 14,
            _ => (20 + count * 3 / 2).min(260),
        };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        let advanced = matches!(eco.age(), Age::Castle | Age::Imperial);
        let rams_wanted = (soldiers / 5).clamp(5, 28);
        for b in makers {
            let queue = b.state.production_queue.len();
            let room = queue < 2 || (queue < 4 && turn.bank.food > 1200 && turn.bank.gold > 800);
            let kind = match b.kind() {
                B::SiegeWorkshop if siege < rams_wanted && queue < 2 => {
                    let can = options(B::SiegeWorkshop);
                    can.iter()
                        .copied()
                        .find(|k| self.profile(*k).line == U::BatteringRam)
                        .or_else(|| can.iter().copied().find(|k| self.profile(*k).siege))
                }
                _ if !room || crowded => None,
                B::ArcheryRange if !advanced || bows + skirms < soldiers / 3 + 4 => {
                    let can = options(B::ArcheryRange);
                    let skirm = (skirms < bowmen.min(soldiers / 3) || turn.bank.gold < 45)
                        && turn.bank.wood > 60;
                    let want = if skirm { U::Skirmisher } else { U::Archer };
                    let other = if skirm { U::Archer } else { U::Skirmisher };
                    let found = can.iter().copied().find(|k| self.profile(*k).line == want);
                    found.or_else(|| can.iter().copied().find(|k| self.profile(*k).line == other))
                }
                B::Barracks if eco.age() == Age::Dark => None,
                B::Barracks => {
                    let can = options(B::Barracks);
                    let spear = spears < riders.min(40) || (count >= 55 && spears < soldiers / 8);
                    let want = if spear {
                        Some(U::Spearman)
                    } else if advanced || (raided && soldiers < 10) {
                        Some(U::Militia)
                    } else {
                        None
                    };
                    want.and_then(|w| {
                        can.iter().copied().find(|k| self.profile(*k).line == w)
                    })
                }
                B::Stable if advanced && swords + spears >= soldiers / 5 => {
                    // Knights while there is gold, riders for food alone when there is none.
                    let can = options(B::Stable);
                    let knight = can.iter().copied().find(|k| self.profile(*k).line == U::Knight);
                    let light = can.iter().copied().find(|k| *k == U::LightCavalry);
                    match knight {
                        Some(k) if turn.bank.gold >= turn.unit_cost(k).gold => Some(k),
                        _ => light,
                    }
                }
                _ => None,
            };
            let Some(kind) = kind else { continue };
            let price = turn.unit_cost(kind);
            if turn.pay(price) {
                let order = Order::Train { building: b.id(), kind };
                self.send(turn, order, Ask::Other("soldier"));
            } else if b.kind() == B::SiegeWorkshop && siege < 8 {
                turn.save(price);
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
            let cost = turn.tech_cost(tech);
            if turn.pay(cost) {
                used.insert(place.id());
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
            } else if matches!(tech, Tech::LongSwordsman | Tech::CappedRam | Tech::SiegeRam)
                && soldiers >= 20
            {
                turn.save(cost);
            }
        }
    }

    fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }

    fn field(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if turn.bank.wood < turn.building_cost(B::Farm).wood {
            turn.bank.wood = 0;
            return;
        }
        let mut drops: Vec<_> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .collect();
        drops.sort_by_key(|at| {
            buildings.iter().filter(|b| b.kind() == B::Farm && near(*at, b.center(), 9)).count()
        });
        if !drops.is_empty() {
            let at = drops[(turn.world.seconds() as usize / 5) % drops.len()];
            self.build(turn, B::Farm, at, 9, 1, villagers, busy);
        }
    }

    /// Fresh logging and mining, looked for round every Town Center.
    fn new_camps(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        workers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        use ResourceKind as R;
        let n = workers.len() as u64;
        let income = eco.state.recent_deliveries;
        let stock = eco.stockpile();
        let spare = workers.iter().filter(|v| v.idle()).count();
        let (kind, camp) = if (stock.wood < 450 || spare > 12) && income[1] < n * 5 {
            (R::Wood, B::LumberCamp)
        } else if stock.gold < 500 && income[2] < n * 4 && eco.age() != Age::Dark {
            (R::Gold, B::MiningCamp)
        } else {
            return;
        };
        let existing: Vec<_> = buildings
            .iter()
            .filter(|b| b.kind() == camp || b.kind() == B::TownCenter)
            .collect();
        if existing.iter().any(|b| !b.complete()) || (turn.bank.wood < 100 && kind != R::Wood) {
            return;
        }
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let enemies = turn.world.visible_enemies();
        let mut patches = BTreeMap::new();
        for town in &towns {
            for r in turn.world.resources_in(Some(kind), around(*town, 48)) {
                if self.bad_nodes.contains_key(&r.id)
                    || existing.iter().any(|b| near(b.center(), r.tile, 8))
                {
                    continue;
                }
                let key = (r.tile.x / 6, r.tile.y / 6);
                let far = distance_squared(r.tile, *town);
                let entry = patches.entry(key).or_insert((BTreeMap::new(), far, r.tile, *town));
                entry.0.insert(r.id, u32::from(r.remaining));
                if far < entry.1 {
                    entry.1 = far;
                    entry.2 = r.tile;
                    entry.3 = *town;
                }
            }
        }
        let mut sites: Vec<(i64, TileCoord, TileCoord)> = patches
            .values()
            .filter_map(|(nodes, far, at, town)| {
                let amount: u32 = nodes.values().sum();
                (amount >= 400).then(|| (far - i64::from(amount).min(1800) / 5, *at, *town))
            })
            .collect();
        sites.sort_unstable();
        for (_, at, town) in sites.into_iter().take(16) {
            if enemies.iter().any(|u| near(u.tile(), at, 15))
                || self.known.values().any(|b| near(b.center(), at, 18))
            {
                continue;
            }
            let edge = self.standable(turn.world, at);
            if !turn.world.land_reachable(town, edge) {
                continue;
            }
            if camp == B::LumberCamp {
                self.grove = Some(edge);
            } else {
                self.build(turn, camp, edge, 5, 4, workers, busy);
            }
            break;
        }
    }

    /// The Steward moves busy workers only under extreme imbalance. Count actual jobs,
    /// then take unloaded hands from a surplus crew to the nearest working drop-off.
    fn crews(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        use ResourceKind as R;
        let n = villagers.len();
        if n < 7 || !self.due("crew", turn.now, 5 * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let dark = eco.age() == Age::Dark;
        let advanced = eco.age() >= Age::Castle;
        let jobs = |r| villagers.iter().filter(|v| v.state.gathering == Some(r)).count();
        let wood = jobs(R::Wood);
        let gold = jobs(R::Gold);
        let timber = if s.wood > 800 {
            n / 6
        } else if dark {
            n / 3
        } else if s.wood < 230 {
            n * 42 / 100
        } else if advanced && n >= 90 {
            n / 5
        } else {
            n / 3
        };
        let ore = if dark || s.gold > 1000 {
            0
        } else if s.gold > 430 {
            n / 9
        } else if advanced {
            n * 28 / 100
        } else {
            n / 5
        };
        let pinch = s.wood < 200 && eco.state.recent_deliveries[1] < (n * 4) as u64;
        let (kind, short) = if wood < timber && (pinch || wood + 2 < timber || gold >= ore) {
            (R::Wood, timber - wood)
        } else if gold < ore {
            (R::Gold, ore - gold)
        } else {
            return;
        };
        let camp = if kind == R::Wood { B::LumberCamp } else { B::MiningCamp };
        let mut spots = Vec::new();
        for b in buildings
            .iter()
            .filter(|b| b.complete() && (b.kind() == camp || b.kind() == B::TownCenter))
            .take(15)
        {
            let at = b.center();
            let mut nodes = turn.world.resources_in(Some(kind), around(at, 9));
            nodes.retain(|r| !self.bad_nodes.contains_key(&r.id));
            nodes.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
            for r in nodes.into_iter().take(4) {
                spots.push((r, distance_squared(at, r.tile)));
            }
        }
        if (spots.is_empty() || pinch && eco.state.recent_deliveries[1] < 30)
            && (pinch || kind == R::Gold && s.gold < 100)
            && let Some(home) = self.home
        {
            let mut nodes = turn.world.resources_in(Some(kind), around(home, 60));
            nodes.retain(|node| !self.bad_nodes.contains_key(&node.id));
            nodes.sort_by_key(|r| (distance_squared(home, r.tile), r.id));
            for r in nodes.into_iter().take(64) {
                if turn.world.land_reachable(home, toward_tile(r.tile, home)) {
                    spots.push((r, 0));
                    if spots.len() >= 12 {
                        break;
                    }
                }
            }
        }
        if spots.is_empty() {
            if pinch
                && kind == R::Wood
                && self.due("find trees", turn.now, 25 * turn.hz)
                && let Some(v) = villagers.iter().find(|v| {
                    !busy.contains(&v.id())
                        && (v.idle() || v.state.gathering == Some(R::Gold) && s.gold > 250)
                })
                && let Some(home) = self.home
                && let Some(to) = self.unseen(turn, home, v.tile())
            {
                busy.insert(v.id());
                self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
            }
            return;
        }
        for _ in 0..short.min(3) {
            let candidate = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && (v.state.hunt_target.is_none() || pinch && s.food > 320)
                        && v.state.carried.is_none_or(|c| c.amount <= 2 || pinch && wood < n / 4)
                        && (v.idle()
                            || (v.state.task != UnitTask::Farming
                                && (!v.state.moving || pinch)
                                && match v.state.gathering {
                                    Some(R::Gold) => kind != R::Gold && (gold > ore + 1 || pinch),
                                    Some(R::Wood) => kind != R::Wood && wood > timber + 1,
                                    Some(R::Food) => s.food > 350 || (pinch && wood < n / 4),
                                    Some(R::Stone) => s.stone >= 100,
                                    _ => false,
                                }))
                })
                .flat_map(|v| {
                    spots.iter().map(move |(r, d)| {
                        let cost = distance_squared(v.tile(), r.tile)
                            + 3 * d
                            + if v.idle() { 0 } else { 100 };
                        (cost, v.id(), r.id)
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
        let camp = matches!(kind, B::LumberCamp | B::MiningCamp | B::Farm);
        let space = i32::from(!camp);
        let layers = if camp {
            [(radius, 0), (radius + 4, 0), (radius + 8, 0)]
        } else {
            [(radius, space), (radius + 12, 0), (60, 0)]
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
        let cost = turn.building_cost(kind);
        if turn.bank.wood < cost.wood
            && matches!(
                kind,
                B::Market | B::LumberCamp | B::Barracks | B::ArcheryRange | B::SiegeWorkshop
            )
            && (matches!(kind, B::LumberCamp | B::Market)
                || turn.world.my_buildings(Some(kind)).is_empty())
        {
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
        let patience = if seated { 20 * turn.hz } else { 0 };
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
                let mut nodes = world.resources_in(Some(kind), around(from, 45));
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes
                    .into_iter()
                    .filter(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile))
                    .take(32)
                    .filter(|n| world.land_reachable(from, toward_tile(n.tile, from)))
                    .nth(at / 3)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// One wolf can kill a whole logging camp; a volley meets it first.
    fn wildlife_guard(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("wildlife", turn.now, 2 * turn.hz) {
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
                && !(a.kind == AnimalKind::Wolf && villagers.iter().any(|v| near(v.tile(), at, 6)))
            {
                continue;
            }
            let mut defenders: Vec<_> = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && near(v.tile(), at, 13)
                        && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                })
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

    /// The Steward never hunts. A party takes one boar or deer at a time, together.
    fn big_game(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        if villagers.len() < 10
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 10 * turn.hz)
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
                    && (a.kind != AnimalKind::Boar
                        || a.hp == 0
                        || villagers
                            .iter()
                            .filter(|v| near(v.tile(), a.position.tile_floor(), 6))
                            .count()
                            >= 5)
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
            let alive = i64::from(a.hp > 0) * 400;
            (distance_squared(a.position.tile_floor(), home) + alive, a.id)
        }) else {
            return;
        };
        let at = prey.position.tile_floor();
        let size = if prey.kind == AnimalKind::Boar && prey.hp > 0 { 8 } else { 4 };
        let mut party: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 5)
                    && !matches!(
                        v.state.task,
                        UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                    )
                    && v.state.hunt_target.is_none()
                    && (v.state.gathering != Some(ResourceKind::Wood) || turn.bank.wood > 180)
                    && near(v.tile(), home, 24)
            })
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
        let units: Vec<EntityId> = party.iter().take(size).map(|v| v.id()).collect();
        busy.extend(units.iter().copied());
        let order = Order::Hunt { units, animal: prey.id };
        self.send(turn, order, Ask::Animal(prey.id));
    }
}

/// A tile two steps from a resource toward home, to ask whether one can walk there.
fn toward_tile(node: TileCoord, home: TileCoord) -> TileCoord {
    toward(node, home, 2)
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
                2600
            } else if v.state.gathering == Some(ResourceKind::Gold) {
                80
            } else {
                140
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}
