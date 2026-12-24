//! The realm: the Steward's weights, the straight road to the Castle Age, Town Centres, schools
//! for the main line, research, fallback farms, the Market and the army's upkeep. Steward and
//! hunting code grew out of the earlier Iron Hedge and Woodline work.
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TradeResource, Unit, UnitKind, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 19;
const CASTLE_AT: usize = 24;

/// Villagers wanted in each age. One Town Center makes one Villager at a time, so the seated
/// Steward trains them too (training on) until this many live: a 38 cap starved the Feudal town.
fn villager_goal(age: Age) -> usize {
    match age {
        Age::Dark => FEUDAL_AT + 5,
        Age::Feudal => 60,
        _ => 90,
    }
}

/// Research in the order it is wanted: fewest Villagers, fewest soldiers.
const STUDIES: [(Tech, usize, usize); 20] = [
    (Tech::DoubleBitAxe, 20, 0),
    (Tech::HorseCollar, 24, 0),
    (Tech::GoldMining, 26, 2),
    (Tech::Bloodlines, 0, 5),
    (Tech::ScaleBardingArmor, 0, 7),
    (Tech::Forging, 0, 8),
    (Tech::Wheelbarrow, 34, 6),
    (Tech::Husbandry, 0, 14),
    (Tech::IronCasting, 0, 14),
    (Tech::ChainBardingArmor, 0, 16),
    (Tech::BowSaw, 40, 10),
    (Tech::HeavyPlow, 40, 10),
    (Tech::GoldShaftMining, 45, 12),
    (Tech::HandCart, 50, 14),
    (Tech::Cavalier, 0, 10),
    (Tech::BlastFurnace, 0, 15),
    (Tech::PlateBardingArmor, 0, 15),
    (Tech::CappedRam, 0, 20),
    (Tech::Paladin, 0, 30),
    (Tech::Pikeman, 60, 40),
];

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(UnitKind::Villager));
        let hidden: usize = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == UnitKind::Villager)
            .count();
        let count = villagers.len() + hidden;
        let soldiers = world.my_units(None).iter().filter(|u| u.is_military()).count();
        let studying = |tech: Tech| {
            buildings
                .iter()
                .any(|b| b.state.queued_technologies().any(|t| t == tech))
        };
        let dark = eco.age() == Age::Dark;
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let advancing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        let total = |kind: BuildingKind| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: BuildingKind| {
            buildings
                .iter()
                .filter(|b| b.kind() == kind && b.complete())
                .count()
        };
        // A realm without Knights masses Archers from Ranges instead.
        let riders = *self.riders.get_or_insert_with(|| {
            world.civilisation().is_none_or(|c| {
                c.training_options(BuildingKind::Stable, Age::Castle, &[])
                    .contains(&UnitKind::Knight)
            })
        });
        let school = if riders { BuildingKind::Stable } else { BuildingKind::ArcheryRange };
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();

        self.shelter(turn, home, &buildings);

        // --- The next age, then Villagers without a pause.
        let table = self.table.get_or_insert_with(rules::technologies);
        let ready = |tech: Tech| {
            table.iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let feudal_ready = ready(Tech::FeudalAge);
        let next_age = match eco.age() {
            Age::Dark if count >= FEUDAL_AT => Some(Tech::FeudalAge),
            Age::Feudal if count >= CASTLE_AT => Some(Tech::CastleAge),
            Age::Castle if count >= 65 && soldiers >= 30 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|tech| {
            ready(*tech) && !studying(*tech) && !self.bad_techs.contains_key(&(*tech as u8))
        });
        let saving = next_age.is_some();
        let goal = villager_goal(eco.age());
        self.steward(turn, eco, &buildings, advancing, saving, count, goal);

        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == UnitKind::Villager).count())
            .sum();
        let cap = goal;
        let mut wanted = cap.saturating_sub(count + queued);
        let mut aged = false;
        for town in buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        {
            let queue = town.state.production_queue.len();
            if let Some(tech) = next_age
                && !aged
            {
                aged = true;
                let cost = rules::tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    let order = Order::Research {
                        building: town.id(),
                        tech,
                    };
                    eprintln!("{}s {tech:?} with {count} Villagers", world.seconds());
                    self.send(turn, order, Ask::Study(tech));
                    continue;
                }
                // While the price is far off, another Villager pays for itself.
                let far = turn.bank.food * 2 < cost.food && count < CASTLE_AT + 6;
                if !far {
                    turn.save(cost);
                    continue;
                }
            }
            // In Castle Age the field army has first claim on food once the town is grown.
            let feed_army = castle && count >= 50 && turn.bank.food < 90;
            if queue < 1 + usize::from(turn.bank.food > 150 && !saving)
                && !feed_army
                && wanted > 0
                && turn.pay(rules::unit_cost(UnitKind::Villager))
            {
                wanted -= 1;
                let order = Order::Train {
                    building: town.id(),
                    kind: UnitKind::Villager,
                };
                self.send(turn, order, Ask::Other("villager"));
            }
        }

        // --- Buildings the Steward does not plan, the most wanted first.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        if total(BuildingKind::TownCenter) == 0 && !dark {
            self.build(turn, BuildingKind::TownCenter, home, 30, 8, &villagers, &mut busy);
        }
        let trees = world
            .nearest_resource(ResourceKind::Wood, home)
            .map(|n| n.tile);
        if total(BuildingKind::LumberCamp) == 0
            && let Some(at) = trees
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, BuildingKind::LumberCamp, at, 6, hands, &villagers, &mut busy);
        }
        let open_house = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::House && !b.complete())
            .count();
        let makers = done(school) + done(BuildingKind::TownCenter);
        let margin = 2 + 2 * makers as u32;
        let most = if castle { 4 } else { 2 };
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < most {
            self.build(turn, BuildingKind::House, home, 18, 1, &villagers, &mut busy);
        }
        if count >= 8 && total(BuildingKind::Mill) == 0 {
            let at = world
                .resources_in(Some(ResourceKind::Food), around(home, 16))
                .into_iter()
                .filter(|n| !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, BuildingKind::Mill, at, 8, 1, &villagers, &mut busy);
        }
        // The Steward usually keeps farms coming; when food stalls, plough one by hand.
        if !dark
            && done(BuildingKind::Mill) > 0
            && total(BuildingKind::Farm) < count / 3 + 1
            && eco.stockpile().food < 280
            && world
                .civilisation()
                .is_none_or(|c| c.building_available(BuildingKind::Farm))
            && self.due("farmhelp", turn.now, 4 * turn.hz)
        {
            let at = buildings
                .iter()
                .filter(|b| b.complete() && matches!(b.kind(), BuildingKind::Mill | BuildingKind::TownCenter))
                .min_by_key(|b| (distance_squared(b.center(), home), b.id()))
                .map_or(home, |b| b.center());
            self.build(turn, BuildingKind::Farm, at, 10, 1, &villagers, &mut busy);
        }
        // Where a camp or Mill found no site, these two open the way to the Feudal Age.
        let stranded = dark && count >= 14 && !feudal_ready;
        if advancing || !dark || stranded {
            if total(BuildingKind::MiningCamp) == 0
                && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, BuildingKind::MiningCamp, gold.tile, 5, 2, &villagers, &mut busy);
            }
            if total(BuildingKind::Barracks) == 0 {
                self.build(turn, BuildingKind::Barracks, home, 22, 3, &villagers, &mut busy);
            }
        }
        if !dark && done(BuildingKind::Barracks) > 0 {
            // The two buildings that open the Castle Age.
            if total(school) == 0 {
                self.build(turn, school, home, 24, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::Blacksmith) == 0 {
                self.build(turn, BuildingKind::Blacksmith, home, 26, 3, &villagers, &mut busy);
            }
        }
        // An early Market turns spare stone or wood into the food the Castle Age needs.
        let early_market = eco.age() == Age::Feudal
            && count >= 22
            && (turn.bank.stone >= 180 || turn.bank.wood >= 700 || turn.bank.food < 150);
        if total(BuildingKind::Market) == 0
            && (early_market || (castle && count >= 32 && soldiers >= 6))
        {
            self.build(turn, BuildingKind::Market, home, 28, 2, &villagers, &mut busy);
        }
        // A second Town Center in Feudal Age: one Town Center makes one Villager at a time. It is
        // only planned when its whole price is in hand, or build() would reserve wood for it.
        if eco.age() == Age::Feudal
            && count >= 26
            && total(BuildingKind::TownCenter) == 1
            && done(BuildingKind::TownCenter) == 1
            && !saving
            && turn.has(rules::building_cost(BuildingKind::TownCenter))
        {
            let at = self.new_town(turn, home, 1);
            self.build(turn, BuildingKind::TownCenter, at, 12, 5, &villagers, &mut busy);
        }
        // Stock that piles up is turned into more production, not hoarded.
        let rich = eco.stockpile().food + eco.stockpile().gold > 2000;
        if castle {
            let towns = total(BuildingKind::TownCenter);
            let schools = total(school);
            let built = schools == done(school);
            if schools < 2 {
                self.build(turn, school, home, 26, 3, &villagers, &mut busy);
            }
            if towns < 3 && towns == done(BuildingKind::TownCenter) && count >= 26 {
                // The second and third town stand on gold: that is what Knights are made of.
                let at = self.new_town(turn, home, towns);
                if eco.stockpile().stone >= rules::building_cost(BuildingKind::TownCenter).stone {
                    self.build(turn, BuildingKind::TownCenter, at, 12, 5, &villagers, &mut busy);
                }
            }
            let want = (count / 11).clamp(2, if rich { 12 } else { 8 });
            let most = if rich { 22 } else { 14 };
            if schools < want && built && schools >= 2 {
                self.build(turn, school, home, 30, 3, &villagers, &mut busy);
            } else if total(BuildingKind::SiegeWorkshop) == 0 && soldiers >= 14 {
                self.build(turn, BuildingKind::SiegeWorkshop, home, 28, 3, &villagers, &mut busy);
            } else if total(BuildingKind::University) == 0 && count >= 60 && soldiers >= 25 {
                self.build(turn, BuildingKind::University, home, 30, 3, &villagers, &mut busy);
            } else if schools < most
                && built
                && turn.bank.food > 300
                && turn.bank.gold > 300
                && turn.bank.wood > 250
            {
                self.build(turn, school, home, 34, 3, &villagers, &mut busy);
            }
        }

        self.trade(turn, eco, &buildings, saving);
        self.study(turn, eco, &buildings, count, soldiers);
        self.train(turn, eco, &buildings, soldiers, count, school);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// Where another Town Center goes: beside gold a little away from the towns there are.
    fn new_town(&self, turn: &Turn<'_>, home: TileCoord, towns: usize) -> TileCoord {
        let world = turn.world;
        let mine = world.my_buildings(Some(BuildingKind::TownCenter));
        world
            .resources_in(Some(ResourceKind::Gold), around(home, 45))
            .into_iter()
            .filter(|n| {
                !near(n.tile, home, 13)
                    && !mine.iter().any(|t| near(t.center(), n.tile, 13))
                    && !self.known.values().any(|k| near(k.center(), n.tile, 25))
            })
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map_or(
                TileCoord::new(home.x + if towns == 1 { 14 } else { -14 }, home.y),
                |n| n.tile,
            )
    }

    /// The Steward spreads Villagers over the resources by these weights.
    #[allow(clippy::too_many_arguments)]
    fn steward(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        advancing: bool,
        saving: bool,
        count: usize,
        goal: usize,
    ) {
        let s = eco.stockpile();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        // Wood for the buildings that open the next age must not be eaten by the Steward's
        // farms and houses one 60-wood plank at a time.
        let need_wood = eco.age() != Age::Dark
            && (!buildings.iter().any(|b| b.kind() == BuildingKind::Barracks)
                || !buildings
                    .iter()
                    .any(|b| matches!(b.kind(), BuildingKind::Stable | BuildingKind::ArcheryRange))
                || !buildings.iter().any(|b| b.kind() == BuildingKind::Blacksmith));
        let weights: [u8; 4] = match eco.age() {
            Age::Dark if advancing => [40, 45, 15, 0],
            Age::Dark if saving => [78, 22, 0, 0],
            Age::Dark if count < 8 => [60, 40, 0, 0],
            Age::Dark => [58, 42, 0, 0],
            Age::Feudal if need_wood => [30, 55, 15, 0],
            Age::Feudal if advancing => [42, 33, 25, 0],
            Age::Feudal if saving => [48, 34, 18, 0],
            Age::Feudal => [48, 40, 12, 0],
            // Another Town Center needs a little stone.
            _ if s.stone < 100 && buildings.iter().filter(|b| b.kind() == BuildingKind::TownCenter).count() < 3 => {
                [42, 24, 30, 4]
            }
            _ if s.wood > 700 => [56, 6, 38, 0],
            _ => [45, 22, 33, 0],
        };
        // Training is on while Villagers are short of the goal and food allows; saving for an age
        // or hungry soldiers switch it off. The Steward then trains one Villager per free Town
        // Center each pass, which keeps every Town Center busy without a hand order.
        let training = !saving && count < goal && s.food >= 120;
        for town in buildings {
            for seat in town.garrison() {
                if let Some(report) = seat.steward
                    && (report.weights != weights || report.training != training || report.cap != 100)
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
        self.seat_stewards(turn, buildings, castle, saving, count);
    }

    /// Every Town Center gets a Steward of its own: a roaming one is seated, and in Castle Age one
    /// is bought for each Town Center that has none.
    fn seat_stewards(
        &mut self,
        turn: &mut Turn<'_>,
        buildings: &[Building],
        castle: bool,
        saving: bool,
        count: usize,
    ) {
        let bare: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                b.kind() == BuildingKind::TownCenter
                    && b.complete()
                    && !b.garrison().iter().any(|g| g.kind == UnitKind::Steward)
            })
            .collect();
        let roaming = turn.world.my_units(Some(UnitKind::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle())
            && let Some(town) = bare
                .iter()
                .min_by_key(|t| distance_squared(t.center(), steward.tile()))
            && self.due("seat", turn.now, 6 * turn.hz)
        {
            let order = Order::Garrison {
                unit: steward.id(),
                building: town.id(),
            };
            self.send(turn, order, Ask::Other("seat"));
        }
        let queued = buildings
            .iter()
            .any(|b| b.state.queued_units().any(|k| k == UnitKind::Steward));
        if castle && roaming.is_empty() && !queued && !saving && count >= 40 {
            let cost = rules::unit_cost(UnitKind::Steward);
            if let Some(town) = bare.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train {
                        building: town.id(),
                        kind: UnitKind::Steward,
                    };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 70 {
                    // Half of the price is put aside so that the army does not eat it all.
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
            .find(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        else {
            return;
        };
        let raiders = turn
            .world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military() && near(e.tile(), home, 18))
            .count();
        let guards = turn
            .world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && near(u.tile(), home, 24))
            .count();
        let hit = self.home_hit > 0 && turn.now < self.home_hit + 6 * turn.hz;
        if !self.belled {
            if hit
                && raiders >= 3
                && guards < raiders
                && self.due("bell", turn.now, 6 * turn.hz)
            {
                self.belled = true;
                let order = Order::TownBell { building: town.id() };
                self.send(turn, order, Ask::Other("bell"));
            }
        } else if (raiders < 2 || guards > raiders + 2)
            && self.due("work", turn.now, 4 * turn.hz)
        {
            let inside: Vec<EntityId> = buildings
                .iter()
                .filter(|b| b.garrison().iter().any(|g| g.kind == UnitKind::Villager))
                .map(Building::id)
                .collect();
            if inside.is_empty() {
                self.belled = false;
            }
            for building in inside {
                self.send(turn, Order::BackToWork { building }, Ask::Other("back to work"));
            }
        }
    }

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], saving: bool) {
        let Some(market) = buildings
            .iter()
            .find(|b| b.kind() == BuildingKind::Market && b.complete())
        else {
            return;
        };
        if !self.due("market", turn.now, 3 * turn.hz) {
            return;
        }
        let towns = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter)
            .count();
        let feudal = eco.age() == Age::Feudal;
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let building = market.id();
        let floor = if saving { 350 } else { 400 };
        // Stone stays in hand for the second and third Town Center (100 each).
        let order = if feudal && s.stone >= 220 && s.food < 350 && prices.stone > 30 {
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if s.stone >= 100 && towns >= 3 && prices.stone > 40 {
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if s.wood > 800 && prices.wood > 35 {
            Some(Order::MarketSell { building, resource: TradeResource::Wood })
        } else if s.food > 1500 && s.gold < 300 && prices.food > 40 {
            Some(Order::MarketSell { building, resource: TradeResource::Food })
        } else if s.gold > floor && s.food < 300 && prices.food < 220 {
            Some(Order::MarketBuy { building, resource: TradeResource::Food })
        } else if s.gold > 600 && s.wood < 100 && prices.wood < 200 {
            Some(Order::MarketBuy { building, resource: TradeResource::Wood })
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other("trade"));
        }
    }

    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
        count: usize,
        school: BuildingKind,
    ) {
        let world = turn.world;
        let known: Vec<Tech> = eco.researched().collect();
        let pick = |building: BuildingKind, line: UnitKind| {
            let options = match world.civilisation() {
                Some(c) => c.training_options(building, eco.age(), &known),
                None => rules::training_options(building, eco.age(), &known),
            };
            options
                .into_iter()
                .find(|k| rules::unit_profile(*k).line == line)
        };
        let mut lines: BTreeMap<u16, usize> = BTreeMap::new();
        for u in world.my_units(None).iter().filter(|u| u.is_military()) {
            *lines.entry(self.profile(u.kind()).line as u16).or_insert(0) += 1;
        }
        let of_line = |line: UnitKind| lines.get(&(line as u16)).copied().unwrap_or(0);
        let spears = of_line(UnitKind::Spearman);
        let rams = of_line(UnitKind::BatteringRam);
        let home = self.home.unwrap_or(TileCoord::new(0, 0));
        let raiders = world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military() && near(e.tile(), home, 32))
            .count();
        let hit = self.home_hit > 0 && turn.now < self.home_hit + 10 * turn.hz;
        // Foes near home that counter Knights (pikes, crossbows): a Knight-only mass dies to them.
        let horse_foes = world
            .visible_enemies()
            .iter()
            .filter(|e| {
                e.is_military()
                    && near(e.tile(), home, 40)
                    && rules::unit_counter_bonus(e.kind(), UnitKind::Knight) > 5
            })
            .count();
        let rich = eco.stockpile().food + eco.stockpile().gold > 2000;
        let dark = eco.age() == Age::Dark;
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let main_line = if school == BuildingKind::Stable {
            pick(school, UnitKind::Knight)
        } else {
            pick(school, UnitKind::Archer)
        };
        // Every soldier eats one food a minute; a hungry army fights at half speed.
        let crowded = soldiers > 24 + count * 14 / 10 || eco.state.food_upkeep_shortage;
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| {
            let rank = match b.kind() {
                BuildingKind::SiegeWorkshop => 0,
                k if k == school => 1,
                _ => 2,
            };
            (rank, b.state.production_queue.len(), b.id())
        });
        for b in makers {
            let queue = b.state.production_queue.len();
            let need_guard = raiders > 0 || hit;
            let kind = match b.kind() {
                BuildingKind::SiegeWorkshop
                    if rams < (if rich { 8 } else { 4 }) && queue == 0 && soldiers >= 12 =>
                {
                    pick(BuildingKind::SiegeWorkshop, UnitKind::BatteringRam)
                }
                _ if crowded || queue >= 2 => None,
                k if k == school && castle => main_line,
                // Only as many Spearmen as it takes to live until the Knights come.
                BuildingKind::Barracks
                    if queue == 0
                        && (need_guard && soldiers < raiders + 2 && spears < 10
                            || !castle && soldiers < 2 && turn.bank.food > 280
                            || castle && horse_foes >= 6 && spears < 30) =>
                {
                    if dark {
                        pick(BuildingKind::Barracks, UnitKind::Militia)
                    } else {
                        pick(BuildingKind::Barracks, UnitKind::Spearman)
                    }
                }
                _ => None,
            };
            let Some(kind) = kind else { continue };
            // A second unit in the queue only when money lies about.
            if queue > 0 && (turn.bank.food < 250 || turn.bank.gold < 250) {
                continue;
            }
            if turn.pay(rules::unit_cost(kind)) {
                let order = Order::Train {
                    building: b.id(),
                    kind,
                };
                self.send(turn, order, Ask::Other("soldier"));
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
        let table = self.table.get_or_insert_with(rules::technologies);
        let mut chosen = None;
        for (tech, villagers, army) in STUDIES {
            if count < villagers
                || soldiers < army
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || buildings
                    .iter()
                    .any(|b| b.state.queued_technologies().any(|t| t == tech))
            {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else {
                continue;
            };
            if row.age > eco.age() || row.prerequisite.is_some_and(|p| !eco.has_researched(p)) {
                continue;
            }
            let Some(place) = buildings
                .iter()
                .filter(|b| b.kind() == row.building && b.complete())
                .min_by_key(|b| b.state.production_queue.len())
            else {
                continue;
            };
            chosen = Some((tech, place.id()));
            break;
        }
        let Some((tech, building)) = chosen else { return };
        let cost = rules::tech_cost(tech);
        if turn.pay(cost) {
            self.send(turn, Order::Research { building, tech }, Ask::Study(tech));
        } else if matches!(tech, Tech::Bloodlines | Tech::ScaleBardingArmor | Tech::Cavalier) {
            turn.save(cost);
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
            if let Some(v) = free_hand(villagers, b.center(), busy) {
                busy.insert(v.id());
                let order = Order::Construct {
                    builders: vec![v.id()],
                    building: b.id(),
                };
                self.send(turn, order, Ask::Other("construct"));
            }
        }
        self.progress = progress;
    }

    /// The nearest free site a Villager can walk to; mountains need a wide search.
    fn site(
        &mut self,
        turn: &Turn<'_>,
        kind: BuildingKind,
        at: TileCoord,
        radius: i32,
        villagers: &[Unit],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let camp = matches!(kind, BuildingKind::LumberCamp | BuildingKind::MiningCamp);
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
        let mut doubtful = None;
        let (w, h) = (kind.side(), kind.depth());
        for (reach, space) in layers {
            for _ in 0..16 {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                let walk = !world.land_known(walker)
                    || (-1..=w).any(|x| {
                        (-1..=h).any(|y| {
                            let beside = TileCoord::new(site.x + x, site.y + y);
                            (x < 0 || y < 0 || x == w || y == h)
                                && world.land_reachable(walker, beside)
                        })
                    });
                if walk {
                    return Some(site);
                }
                doubtful = doubtful.or(Some(site));
                // The ground beside it lies on the same far bank: step well away from it.
                for y in -4..=4 {
                    for x in -4..=4 {
                        avoid.push(TileCoord::new(site.x + x, site.y + y));
                    }
                }
            }
        }
        // Nobody can prove a way: let the server judge, its refusal rules the site out.
        if doubtful.is_none() {
            *self.refusals.entry(format!("no ground {kind:?}")).or_insert(0) += 1;
        }
        doubtful
    }

    /// Places a building near a tile, or saves for it.
    #[allow(clippy::too_many_arguments)]
    fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: BuildingKind,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        // What cannot be placed must not hold back the wood for everything else.
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now) {
            return false;
        }
        let cost = rules::building_cost(kind);
        if !turn.pay(cost) {
            turn.save(cost);
            return false;
        }
        // The verdict and the foundation arrive a decision later.
        self.no_site.insert(kind, turn.now + 2 * turn.hz);
        let Some(origin) = self.site(turn, kind, at, radius, villagers) else {
            *self.refusals.entry(format!("no site {kind:?}")).or_insert(0) += 1;
            self.no_site.insert(kind, turn.now + 8 * turn.hz);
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
        let order = Order::Build {
            builders,
            kind,
            origin,
        };
        self.send(turn, order, Ask::Site(kind, origin));
        true
    }

    /// Early sheep, and work for whoever the Steward leaves standing.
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
            let shepherds = villagers
                .iter()
                .filter(|v| v.state.hunt_target.is_some())
                .count();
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
                        let order = Order::Hunt {
                            units: vec![v.id()],
                            animal: a.id,
                        };
                        self.send(turn, order, Ask::Animal(a.id));
                    }
                }
            }
        }
        self.big_game(turn, home, villagers, busy);
        // The Steward gives idle Villagers work within seconds; the rest gather wood or gold.
        if !self.due("idle", turn.now, 12 * turn.hz) {
            return;
        }
        let seated = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .any(|g| g.steward.is_some());
        let mut idle: Vec<&Unit> = villagers
            .iter()
            .filter(|v| v.idle() && !busy.contains(&v.id()))
            .collect();
        if seated {
            idle.truncate(4);
        }
        for (at, v) in idle.into_iter().take(12).enumerate() {
            let kind = match at % 3 {
                0 => ResourceKind::Food,
                1 => ResourceKind::Wood,
                _ => ResourceKind::Gold,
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
                let order = Order::Gather {
                    unit: v.id(),
                    resource: node.id,
                };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// The Steward never hunts. A party takes one boar or deer at a time: together, because a
    /// boar kills Villagers who arrive one by one.
    fn big_game(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        if villagers.len() < 10 || !quiet || !self.due("hunt", turn.now, 10 * turn.hz) {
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
                    && near(a.position.tile_floor(), home, 20)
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
        let size = if prey.kind == AnimalKind::Boar && prey.hp > 0 { 7 } else { 4 };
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
                    && near(v.tile(), home, 24)
            })
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
        let units: Vec<EntityId> = party.iter().take(size).map(|v| v.id()).collect();
        busy.extend(units.iter().copied());
        let order = Order::Hunt {
            units,
            animal: prey.id,
        };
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
