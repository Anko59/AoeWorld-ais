//! The realm: the Steward's weights, the straight road to the Castle Age, Town Centers, Stables,
//! research and Knights. Steward and hunting code grew out of `r1_000_feudal_archers`.
use super::{Ai, Ask, HuntParty, Turn, around, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TradeResource, Unit, UnitKind, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 19;
const CASTLE_AT: usize = 24;

const ECONOMY: [Tech; 9] = [
    Tech::DoubleBitAxe, Tech::HorseCollar, Tech::GoldMining, Tech::BowSaw,
    Tech::HeavyPlow, Tech::Wheelbarrow, Tech::GoldShaftMining, Tech::HandCart, Tech::TwoManSaw,
];
const RIDERS: [Tech; 10] = [
    Tech::Bloodlines, Tech::ScaleBardingArmor, Tech::ChainBardingArmor, Tech::Forging,
    Tech::Husbandry, Tech::Cavalier, Tech::PlateBardingArmor, Tech::IronCasting,
    Tech::Paladin, Tech::BlastFurnace,
];
const BOWS: [Tech; 10] = [
    Tech::Fletching, Tech::Crossbowman, Tech::BodkinArrow, Tech::PaddedArcherArmor,
    Tech::Arbalester, Tech::Bracer, Tech::Ballistics, Tech::LeatherArcherArmor, Tech::RingArcherArmor,
    Tech::Chemistry,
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
        let soldiers = world.my_units(None).iter().filter(|u| u.is_military() && Some(u.id()) != self.scout_id).count();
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

        let threats = world.visible_enemies();
        self.shelter_workers(turn, &villagers, &buildings, &threats, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
        self.stage_hunt(turn, eco, home, &villagers, &mut busy);
        let (alarm, threatened_town, enemy_side) = buildings.iter()
            .filter(|b| b.complete() && b.kind() == BuildingKind::TownCenter)
            .map(|town| {
                let at = town.center();
                let raiders = threats.iter().filter(|e| e.is_military() && near(e.tile(), at, 32));
                let nearest = raiders.clone().min_by_key(|e| (distance_squared(at, e.tile()), e.id())).map(Unit::tile);
                (raiders.count(), at, nearest)
            })
            .max_by_key(|(alarm, at, _)| (*alarm, std::cmp::Reverse(distance_squared(*at, home))))
            .unwrap_or((0, home, None));
        let neighbor = self.known.values()
            .filter(|b| matches!(b.kind, BuildingKind::TownCenter | BuildingKind::Barracks | BuildingKind::ArcheryRange | BuildingKind::Stable))
            .map(|b| b.center()).filter(|at| near(*at, threatened_town, 63))
            .min_by_key(|at| (distance_squared(*at, threatened_town), *at));
        let contested = neighbor.is_some() || alarm >= 3;
        let mounted_neighbor = self.known.values().filter(|b| b.kind == BuildingKind::Stable
            && near(b.center(), threatened_town, 60)).count();
        let guard_goal = if castle {
            if contested { (count * 2 / 5).clamp(16, 95) } else { (count / 4).clamp(10, 65) }
        } else if contested { (count / 3).clamp(7, 18) } else { (count / 5).clamp(5, 10) };
        let army_owed = !dark && soldiers < guard_goal.max(alarm + 6);
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let established = done(BuildingKind::Market) > 0 && done(BuildingKind::Blacksmith) > 0;
        let bow_screen = done(BuildingKind::ArcheryRange) > 0 && soldiers >= 5;
        let secure = castle || alarm <= soldiers + 3 && (bow_screen || established && count >= 29);


        // --- The next age, then Villagers without a pause.
        let table = world.civilisation().map_or_else(
            || self.table.get_or_insert_with(rules::technologies).as_slice(),
            |c| c.technologies(),
        );
        let ready = |tech: Tech| {
            table.iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let feudal_ready = ready(Tech::FeudalAge);
        let imperial_ready = ready(Tech::ImperialAge);
        let has_loom = table.iter().any(|r| r.tech == Tech::Loom);
        let next_age = match eco.age() {
            Age::Dark if count >= FEUDAL_AT || (count >= 8 && turn.bank.food >= 630) => Some(Tech::FeudalAge),
            Age::Feudal if secure && (count >= CASTLE_AT || (count >= 14 && turn.bank.food >= 800)) => Some(Tech::CastleAge),
            Age::Castle if count >= 90 && soldiers >= 40 && alarm <= soldiers / 2 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|tech| {
            let cost = turn.tech_cost(*tech);
            let flow = eco.state.recent_deliveries;
            let food_gap = cost.food.saturating_sub(turn.bank.food) as u64;
            let gold_gap = cost.gold.saturating_sub(turn.bank.gold) as u64;
            let close = if *tech == Tech::FeudalAge {
                food_gap <= 180 || count >= FEUDAL_AT + 5 && food_gap <= 340
            } else {
                food_gap <= (flow[0] / 2).clamp(140, 400) && gold_gap <= (flow[2] / 2).clamp(50, 180)
            };
            close && ready(*tech) && !studying(*tech) && !self.bad_techs.contains_key(&(*tech as u8))
        });
        let next_age = self.fund_age(turn, next_age);
        let saving = next_age.is_some();
        let towns = total(BuildingKind::TownCenter);
        let town_goal = if !castle { 1 } else if count >= 205 && soldiers >= 125 { 7 }
            else if count >= 152 && soldiers >= 85 { 6 } else if count >= 118 { 5 } else if count >= 75 { 4 }
            else if count >= 46 { 3 } else if count >= 26 { 2 } else { 1 };
        let expansion_safe = towns < 2 || !contested || soldiers >= guard_goal * 2 / 3 && soldiers >= alarm + 3;
        let expand = towns < town_goal && expansion_safe && towns == done(BuildingKind::TownCenter);
        let fort_due = castle && count >= 48 && (alarm >= 7 || count >= 77)
            && total(BuildingKind::Castle) < towns.min(4)
            && total(BuildingKind::Castle) == done(BuildingKind::Castle);
        self.steward(turn, eco, &buildings, advancing, saving, count);
        if !dark {
            self.trade(turn, eco, &buildings, saving, expand || towns == 0, fort_due && !expand, soldiers);
            let stone = turn.building_cost(BuildingKind::TownCenter).stone;
            if expand && !saving && (towns < 2 || alarm < 6) && turn.bank.stone < stone {
                let price = u32::from(eco.market_prices().stone) * 13 / 10 + 3;
                turn.bank.gold = turn.bank.gold.saturating_sub(price);
            }
        }

        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == UnitKind::Villager).count())
            .sum();
        // Harvest Guard's lesson: the town never stops growing.
        let grown = total(BuildingKind::TownCenter);
        let cap = match eco.age() {
            Age::Dark => if saving { FEUDAL_AT + 5 } else { FEUDAL_AT + 10 },
            Age::Feudal => 57,
            // The parent sat on this cap (4 Town Centers = 209 Villagers) from minute 50 to 83.
            _ => (150 + 45 * grown.saturating_sub(2)).min(330),
        };
        let mut wanted = cap.saturating_sub(count + queued);
        let mut aged = false;
        let mut room = eco.free_population() as usize;
        let ration = if castle && soldiers >= 22 { (25 + soldiers as u32 / 2).min(160) } else { 0 };
        for town in buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        {
            if turn.production.contains(&town.id()) {
                continue;
            }
            let queue = town.state.production_queue.len();
            if dark && count >= 6 && count < FEUDAL_AT && queue == 0
                && !eco.has_researched(Tech::Loom)
                && !self.bad_techs.contains_key(&(Tech::Loom as u8))
                && has_loom
                && turn.pay(turn.tech_cost(Tech::Loom))
            {
                self.send(turn, Order::Research { building: town.id(), tech: Tech::Loom }, Ask::Study(Tech::Loom));
                continue;
            }
            if let Some(tech) = next_age
                && !aged
            {
                aged = true;
                let cost = turn.tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    let order = Order::Research {
                        building: town.id(),
                        tech,
                    };
                    eprintln!("{}s {tech:?} with {count} Villagers", world.seconds());
                    self.send(turn, order, Ask::Study(tech));
                    continue;
                }
                turn.save(cost);
                continue;
            }
            let fund_defence = castle && riders && alarm >= 3 && soldiers < alarm + 8
                && done(BuildingKind::Stable) > 0 && turn.bank.gold >= 80;
            if queue < 1 + usize::from(turn.bank.food > 150 && !saving)
                && (!fund_defence || turn.bank.food >= 125)
                && (count < 80 || turn.bank.food >= turn.unit_cost(UnitKind::Villager).food + ration / 2)
                && wanted > 0 && room > 0
                && turn.pay(turn.unit_cost(UnitKind::Villager))
            {
                wanted -= 1;
                room -= 1;
                let order = Order::Train {
                    building: town.id(),
                    kind: UnitKind::Villager,
                };
                self.send(turn, order, Ask::Other("villager"));
            }
        }

        // --- Buildings the Steward does not plan, the most wanted first.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        if (eco.free_population() == 0 && self.no_site.get(&BuildingKind::House).is_some_and(|until| *until > turn.now))
            || (count >= 12 && eco.state.recent_deliveries[1] < 30 && eco.stockpile().wood < 100)
        {
            self.open_ground(turn, &villagers, &buildings, home, &mut busy);
        }
        if total(BuildingKind::TownCenter) == 0 && castle {
            self.build(turn, BuildingKind::TownCenter, home, 24, 8, &villagers, &mut busy);
        }
        let open_house = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::House && !b.complete())
            .count();
        let queues = buildings.iter().filter(|b| b.state.queued_units().next().is_some()).count() as u32;
        let margin = 3 + queues.min(20) + (done(BuildingKind::TownCenter) as u32);
        let most = if castle { 5 } else { 2 };
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < most {
            self.build(turn, BuildingKind::House, home, 18, 1, &villagers, &mut busy);
        }
        let weak_wood = eco.state.recent_deliveries[1] < 70 && eco.stockpile().wood < 175;
        if total(BuildingKind::LumberCamp) == 0 {
            if let Some(at) = self.wood_line(turn, home, &buildings) {
                let hands = if count < 6 { 1 } else { 2 };
                self.build(turn, BuildingKind::LumberCamp, at, 6, hands, &villagers, &mut busy);
            }
        }
        if (count >= 8 || castle && count >= 4) && total(BuildingKind::Mill) == 0 {
            let at = world
                .resources_in(Some(ResourceKind::Food), around(home, 16))
                .into_iter()
                .filter(|n| !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, BuildingKind::Mill, at, 8, 1, &villagers, &mut busy);
        }
        let farms = total(BuildingKind::Farm);
        let low_food_flow = eco.state.recent_deliveries[0] < (count as u64 * 8).max(85);
        let food_crisis = eco.stockpile().food < 155 && low_food_flow;
        let seed_goal = if dark || !established { count / 4 } else { count * 2 / 5 };
        let need_seed = !farmless && count >= 9 && farms < seed_goal.min(24)
            && done(BuildingKind::Mill) > 0 && farms < done(BuildingKind::Farm) + 2;
        if need_seed && food_crisis && (dark || established) && self.due("seed", turn.now, 10 * turn.hz) {
            self.seed(turn, home, &villagers, &buildings, &mut busy);
        }
        let stranded = dark && count >= 14 && !feudal_ready;
        let market_first = !dark && (farmless || (weak_wood && eco.stockpile().gold >= 250));
        if market_first && done(BuildingKind::Mill) > 0 && total(BuildingKind::Market) == 0 {
            self.build(turn, BuildingKind::Market, home, 24, 3, &villagers, &mut busy);
        }
        if advancing || !dark || stranded {
            if total(BuildingKind::Barracks) == 0 {
                self.build(turn, BuildingKind::Barracks, home, 22, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::MiningCamp) == 0 && (dark || established)
                && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, BuildingKind::MiningCamp, gold.tile, 5, 2, &villagers, &mut busy);
            }
        }
        if !dark {
            let watch_side = enemy_side.filter(|_| alarm >= 3)
                .or_else(|| neighbor.filter(|_| world.seconds() >= 18 * 60 && total(BuildingKind::WatchTower) == 0));
            if let Some(raid) = watch_side
                && !buildings.iter().any(|b| matches!(b.kind(), BuildingKind::WatchTower | BuildingKind::GuardTower | BuildingKind::Castle)
                    && near(b.center(), threatened_town, 21))
                && turn.has(turn.building_cost(BuildingKind::WatchTower))
            {
                let post = super::toward(threatened_town, raid, 7);
                self.build(turn, BuildingKind::WatchTower, post, 5, 4, &villagers, &mut busy);
            }
            if done(BuildingKind::Barracks) > 0 && (total(BuildingKind::ArcheryRange) == 0
                || (!castle && alarm >= 4 && total(BuildingKind::ArcheryRange) == 1
                    && done(BuildingKind::Market) > 0))
            {
                self.build(turn, BuildingKind::ArcheryRange, home, 22, 3, &villagers, &mut busy);
            }
            if !market_first && done(BuildingKind::Mill) > 0 && total(BuildingKind::Market) == 0 {
                self.build(turn, BuildingKind::Market, home, 24, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::Blacksmith) == 0 {
                self.build(turn, BuildingKind::Blacksmith, home, 24, 3, &villagers, &mut busy);
            }
        }
        let under_pressure = alarm >= 5 && soldiers < alarm + 8;
        turn.bank.food = turn.bank.food.saturating_sub(ration);
        let mut trained = false;
        if army_owed && (under_pressure || towns >= 2 || !castle) {
            self.study(turn, eco, &buildings, count, soldiers, riders, saving, true);
            self.train(turn, eco, &buildings, soldiers, count, school);
            trained = true;
        }
        let town_cost = turn.building_cost(BuildingKind::TownCenter);
        if expand && towns > 0 && turn.bank.stone >= town_cost.stone {
            if turn.has(town_cost) && self.due("settlement site", turn.now, 6 * turn.hz) {
                let at = self.new_town(turn, home, towns, enemy_side);
                self.build(turn, BuildingKind::TownCenter, at, 12, 7, &villagers, &mut busy);
            } else {
                turn.save(town_cost);
            }
        }
        if fort_due && turn.has(turn.building_cost(BuildingKind::Castle)) {
            let at = self.fort_post(&buildings, threatened_town, enemy_side);
            self.build(turn, BuildingKind::Castle, at, 8, 8, &villagers, &mut busy);
        }
        if castle && mounted_neighbor >= 2 && total(BuildingKind::Barracks) < 3
            && total(BuildingKind::Barracks) == done(BuildingKind::Barracks)
            && turn.has(turn.building_cost(BuildingKind::Barracks))
        {
            let at = self.production_post(&buildings, &threats, BuildingKind::Barracks, threatened_town);
            self.build(turn, BuildingKind::Barracks, at, 12, 4, &villagers, &mut busy);
        }
        if (castle || studying(Tech::CastleAge)) && total(school) < 2 && total(school) == done(school)
            && (towns >= 2 || under_pressure || !expand)
        {
            self.build(turn, school, home, 25, 3, &villagers, &mut busy);
        }
        self.camp_plan(turn, eco, home, &villagers, &buildings, &mut busy, fort_due || expand);
        // Fields in step with the town, spread round every drop-off.
        if !farmless && done(BuildingKind::Mill) > 0 && !dark && (established || food_crisis) {
            let towns = total(BuildingKind::TownCenter);
            let berries: u32 = world.resources_in(Some(ResourceKind::Food), around(home, 17))
                .iter().filter(|n| !world.known_water(n.tile)).map(|n| u32::from(n.remaining)).sum();
            let target = if castle {
                (8 * towns + soldiers / 14 + 8).max(count / 3).min(count * 44 / 100)
            } else if saving { count * 45 / 100 } else { count * 39 / 100 };
            let mut goal = target.saturating_sub((berries / 140) as usize);
            if eco.stockpile().food > 1400 { goal = goal.min(count / 4); }
            if eco.stockpile().food > 4000 { goal = goal.min(count / 10); }
            if eco.stockpile().food > 600 && total(BuildingKind::Market) == 0 { goal = 0; }
            if farms < goal && farms < done(BuildingKind::Farm) + 5
                && (food_crisis || turn.bank.wood >= turn.building_cost(BuildingKind::Farm).wood + 55)
            {
                self.field(turn, &villagers, &buildings, &mut busy);
            }
        }
        if castle {
            let schools = total(school);
            let has_mount = world.civilisation().is_none_or(|c| {
                c.training_options(BuildingKind::Stable, eco.age(), &turn.researched)
                    .iter().any(|k| c.unit_profile(*k).is_some_and(|p| p.armed && !p.siege))
            });
            if !riders && has_mount && soldiers >= 12 && count >= 45
                && total(BuildingKind::Stable) < (count / 32).clamp(2, 8)
                && total(BuildingKind::Stable) == done(BuildingKind::Stable)
                && (turn.bank.wood >= 260 || turn.bank.food >= 500)
            {
                let at = self.production_post(&buildings, &threats, BuildingKind::Stable, home);
                self.build(turn, BuildingKind::Stable, at, 13, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::SiegeWorkshop) == 0 && soldiers >= 10 {
                self.build(turn, BuildingKind::SiegeWorkshop, home, 25, 3, &villagers, &mut busy);
            }
            let want = (count / 13).clamp(2, 16);
            if schools < want && schools == done(school) && schools >= 2
                && (schools <= soldiers / 5 + 2 || turn.bank.food >= 500)
                && turn.bank.wood >= 240
            {
                let at = self.production_post(&buildings, &threats, school, home);
                self.build(turn, school, at, 14, 3, &villagers, &mut busy);
            }
            let rich = turn.bank.wood >= 700 && turn.bank.food >= 900;
            if riders && soldiers >= 8 && (total(BuildingKind::ArcheryRange) < 3
                || (rich || turn.bank.wood >= 300) && total(BuildingKind::ArcheryRange) < (count / 14).min(12))
                && total(BuildingKind::ArcheryRange) == done(BuildingKind::ArcheryRange)
            {
                let at = self.production_post(&buildings, &threats, BuildingKind::ArcheryRange, home);
                self.build(turn, BuildingKind::ArcheryRange, at, 14, 3, &villagers, &mut busy);
            }
            let hostile_riders = threats.iter().filter(|e| e.is_military()
                && (rules::unit_counter_bonus(UnitKind::Spearman, e.kind()) > 5
                    || e.state.can_auto_scout && world.seconds() >= 22 * 60)).count();
            if (eco.stockpile().food > 950 || hostile_riders >= 6)
                && turn.bank.wood >= 225 && total(BuildingKind::Barracks) < (count / 27).clamp(2, 9)
                && total(BuildingKind::Barracks) == done(BuildingKind::Barracks)
            {
                let at = self.production_post(&buildings, &threats, BuildingKind::Barracks, home);
                self.build(turn, BuildingKind::Barracks, at, 14, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::SiegeWorkshop) == 1 && count >= 90 {
                let at = self.production_post(&buildings, &threats, BuildingKind::SiegeWorkshop, home);
                self.build(turn, BuildingKind::SiegeWorkshop, at, 14, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::University) == 0 && count >= 55 && soldiers >= 20 {
                self.build(turn, BuildingKind::University, home, 26, 3, &villagers, &mut busy);
            }
        }

        if castle && count >= 95 && !under_pressure {
            self.trade_route(turn, eco, &buildings, &villagers, &mut busy);
        }
        if !dark && !trained {
            self.study(turn, eco, &buildings, count, soldiers, riders, saving, false);
        }
        if eco.age() == Age::Castle && count >= 90 && soldiers >= 40 && alarm <= 4 && !saving
            && !studying(Tech::ImperialAge) && imperial_ready
            && eco.stockpile().food + (eco.state.recent_deliveries[0] / 2) as u32 >= 850
        {
            turn.bank.gold = turn.bank.gold.saturating_sub(turn.tech_cost(Tech::ImperialAge).gold);
        }
        if !trained {
            self.train(turn, eco, &buildings, soldiers, count, school);
        }
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    fn fund_age(&mut self, turn: &Turn<'_>, tech: Option<Tech>) -> Option<Tech> {
        let Some(tech) = tech else {
            self.age_bid = None;
            return None;
        };
        if turn.has(turn.tech_cost(tech)) {
            return Some(tech);
        }
        if turn.now < self.age_retry {
            return None;
        }
        let start = match self.age_bid {
            Some((prior, start)) if prior == tech => start,
            _ => turn.now,
        };
        if turn.now.saturating_sub(start) >= 125 * turn.hz {
            self.age_bid = None;
            self.age_retry = turn.now + 50 * turn.hz;
            return None;
        }
        self.age_bid = Some((tech, start));
        Some(tech)
    }

    /// Where another Town Center goes: beside gold a little away from the towns there are.
    fn new_town(&self, turn: &Turn<'_>, home: TileCoord, towns: usize, threat: Option<TileCoord>) -> TileCoord {
        let world = turn.world;
        let mine = world.my_buildings(Some(BuildingKind::TownCenter));
        if towns >= 4 {
            let mut forest = BTreeMap::new();
            for tree in world.resources_in(Some(ResourceKind::Wood), around(home, 95)) {
                let distance = mine.iter().map(|b| distance_squared(b.center(), tree.tile)).min().unwrap_or(0);
                if !(24 * 24..=72 * 72).contains(&distance) {
                    continue;
                }
                let patch = forest.entry((tree.tile.x.div_euclid(9), tree.tile.y.div_euclid(9)))
                    .or_insert((0_u32, tree.tile, distance));
                patch.0 += u32::from(tree.remaining);
                if distance < patch.2 {
                    (patch.1, patch.2) = (tree.tile, distance);
                }
            }
            let mut patches: Vec<_> = forest.into_values().filter(|(wood, _, _)| *wood >= 850).collect();
            patches.sort_by_key(|(wood, t, d)| (d - i64::from(*wood).min(4500) / 2, *t));
            let enemies = world.visible_enemies();
            for (_, tile, _) in patches.into_iter().take(20) {
                if threat.is_some_and(|t| near(tile, t, 32))
                    || self.known.values().any(|b| matches!(b.kind, BuildingKind::TownCenter | BuildingKind::Castle) && near(tile, b.center(), 33))
                    || enemies.iter().any(|u| u.is_military() && near(u.tile(), tile, 23))
                {
                    continue;
                }
                let nearest = mine.iter().min_by_key(|b| distance_squared(b.center(), tile)).map_or(home, Building::center);
                if let Some(at) = self.standable_from(world, tile, Some(nearest)) {
                    return at;
                }
            }
        }
        let mut gold: Vec<_> = world
            .resources_in(Some(ResourceKind::Gold), around(home, 45))
            .into_iter()
            .filter(|n| {
                !near(n.tile, home, 19)
                    && !mine.iter().any(|t| near(t.center(), n.tile, 18))
                    && !self.known.values().any(|k| matches!(k.kind, BuildingKind::TownCenter | BuildingKind::Castle) && near(k.center(), n.tile, 25))
                    && threat.is_none_or(|t| !near(n.tile, t, 25))
            })
            .collect();
        gold.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
        if let Some(at) = gold.into_iter().take(16).find_map(|n| self.standable_from(world, n.tile, Some(home))) {
            return at;
        }
        let directions = [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (-1, -1), (1, -1)];
        directions.into_iter().filter_map(|(dx, dy)| {
            self.standable_from(world, TileCoord::new(home.x + dx * 22, home.y + dy * 22), Some(home))
        }).filter(|at| threat.is_none_or(|t| !near(*at, t, 19)))
            .max_by_key(|at| (
                mine.iter().map(|b| distance_squared(b.center(), *at)).min().unwrap_or(0),
                *at,
            ))
            .unwrap_or(home)
    }

    fn field(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if turn.bank.wood < turn.building_cost(BuildingKind::Farm).wood {
            turn.bank.wood = 0;
            return;
        }
        let mut drops: Vec<_> = buildings.iter()
            .filter(|b| b.complete() && matches!(b.kind(), BuildingKind::TownCenter | BuildingKind::Mill))
            .map(Building::center).collect();
        drops.sort_by_key(|at| buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && near(*at, b.center(), 9)).count());
        if !drops.is_empty() {
            let at = drops[(turn.world.seconds() as usize / 5) % drops.len()];
            self.build(turn, BuildingKind::Farm, at, 9, 1, villagers, busy);
        }
    }

    fn fort_post(&self, buildings: &[Building], home: TileCoord, raid: Option<TileCoord>) -> TileCoord {
        let town = buildings.iter()
            .filter(|b| b.complete() && b.kind() == BuildingKind::TownCenter)
            .filter(|b| !buildings.iter().any(|f| f.kind() == BuildingKind::Castle && near(f.center(), b.center(), 18)))
            .min_by_key(|b| (distance_squared(b.center(), home), b.id()))
            .map_or(home, Building::center);
        let approach = raid.or_else(|| self.known.values()
            .filter(|k| k.kind == BuildingKind::TownCenter)
            .map(|k| k.center()).min_by_key(|t| distance_squared(*t, town)));
        approach.map_or(town, |t| super::toward(town, t, 9))
    }

    fn production_post(&self, buildings: &[Building], enemies: &[Unit], kind: BuildingKind, home: TileCoord) -> TileCoord {
        buildings.iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
            .map(Building::center)
            .min_by_key(|at| {
                let schools = buildings.iter().filter(|b| b.kind() == kind && near(*at, b.center(), 15)).count();
                let danger = enemies.iter().filter(|u| u.is_military() && near(u.tile(), *at, 19)).count();
                (danger >= 3, schools, distance_squared(*at, home), *at)
            })
            .unwrap_or(home)
    }

    /// Restart logging or mining at a fresh patch, with a work party.
    fn camp_plan(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord,
                workers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>, needs_stone: bool) {
        if let Some((camp, at, until)) = self.camp.take() {
            if turn.now < until && !buildings.iter().any(|b| b.kind() == camp && near(b.center(), at, 10))
                && !turn.world.visible_enemies().iter().any(|u| u.is_military() && near(u.tile(), at, 14))
            {
                if !self.build(turn, camp, at, 5, 4, workers, busy) {
                    self.camp = Some((camp, at, until));
                }
                return;
            }
        }
        if workers.len() < 23 || !self.due("new camps", turn.now, 24 * turn.hz) {
            return;
        }
        use ResourceKind as R;
        let n = workers.len() as u64;
        let income = eco.state.recent_deliveries;
        let stock = eco.stockpile();
        let spare = workers.iter().filter(|v| v.idle()).count();
        let (kind, camp) = if (stock.wood < 180 && income[1] < n * 3)
            || (stock.wood < 450 && (spare > 12 || stock.gold > 300) && income[1] < n * 5)
        {
            (R::Wood, BuildingKind::LumberCamp)
        } else if stock.gold < 340 && income[2] < n * 3 && eco.age() != Age::Dark {
            (R::Gold, BuildingKind::MiningCamp)
        } else if needs_stone && stock.stone < 480 && income[3] < 75 && n >= 55 {
            (R::Stone, BuildingKind::MiningCamp)
        } else { return };
        let existing: Vec<_> = buildings.iter().filter(|b| b.kind() == camp || b.kind() == BuildingKind::TownCenter).collect();
        if existing.iter().any(|b| b.kind() == camp && !b.complete()) { return; }
        let enemies = turn.world.visible_enemies();
        let towns: Vec<_> = buildings.iter().filter(|b| b.complete() && b.kind() == BuildingKind::TownCenter)
            .map(Building::center).chain([home]).collect();
        let radius = if eco.age() >= Age::Castle && (kind == R::Gold || income[1] < n * 2) { 105 } else { 51 };
        let mut patches = BTreeMap::new();
        let mut nodes_seen = BTreeSet::new();
        for town in &towns {
            for r in turn.world.resources_in(Some(kind), around(*town, radius)) {
                if !nodes_seen.insert(r.id) || r.remaining == 0 { continue; }
                if existing.iter().any(|b| near(b.center(), r.tile, 8)) { continue; }
                let base = towns.iter().min_by_key(|t| distance_squared(**t, r.tile)).copied().unwrap_or(home);
                let distance = distance_squared(base, r.tile);
                let key = (r.tile.x.div_euclid(7), r.tile.y.div_euclid(7));
                let (amount, nearest, nearest_base, best) = patches.entry(key).or_insert((0u32, r.tile, base, distance));
                *amount += u32::from(r.remaining);
                if distance < *best {
                    (*nearest, *nearest_base, *best) = (r.tile, base, distance);
                }
            }
        }
        let mut sites: Vec<_> = patches.into_values().filter(|(amount, _, _, _)| *amount >= 300).collect();
        sites.sort_by_key(|(amount, at, _, distance)| (distance - i64::from(*amount).min(2400) / 3, *at));
        for (_, at, base, _) in sites.into_iter().take(24) {
            if enemies.iter().any(|u| u.is_military() && near(u.tile(), at, 15))
                || self.known.values().any(|b| matches!(b.kind, BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::WatchTower) && near(b.center(), at, 17))
            { continue; }
            let Some(edge) = self.standable_from(turn.world, at, Some(base)) else { continue };
            if !self.build(turn, camp, edge, 5, 4, workers, busy) {
                self.camp = Some((camp, edge, turn.now + 75 * turn.hz));
            }
            return;
        }
    }

    /// The Steward moves busy workers only under extreme imbalance. Count actual jobs,
    /// then take unloaded hands from a surplus crew to the nearest working drop-off.
    fn crews(&mut self, turn: &mut Turn<'_>, eco: &Economy, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        use ResourceKind as R;
        let n = villagers.len();
        if n < 7 || !self.due("crew", turn.now, 5 * turn.hz) { return; }
        let s = eco.stockpile();
        let dark = eco.age() == Age::Dark;
        let advanced = eco.age() >= Age::Castle;
        let jobs = |r| villagers.iter().filter(|v| v.state.gathering == Some(r)).count();
        let wood = jobs(R::Wood);
        let gold = jobs(R::Gold);
        let timber = if s.wood > 800 { n / 6 } else if dark { n / 3 } else if s.wood < 230 { n * 42 / 100 } else { n / 3 };
        let ore = if dark || s.gold > 1000 { 0 } else if s.gold > 430 { n / 9 }
            else if advanced { n * 28 / 100 } else { n / 5 };
        let stone = jobs(R::Stone);
        let stone_goal = if advanced && s.stone < 640 && n >= 55 { (n / 12).min(16) } else { 0 };
        let pinch = s.wood < 200 && eco.state.recent_deliveries[1] < (n * 4) as u64;
        let (kind, short) = if wood < timber && (pinch || wood + 2 < timber || gold >= ore) {
            (R::Wood, timber - wood)
        } else if gold < ore {
            (R::Gold, ore - gold)
        } else if stone < stone_goal {
            (R::Stone, stone_goal - stone)
        } else { return };
        let camp = if kind == R::Wood { BuildingKind::LumberCamp } else { BuildingKind::MiningCamp };
        let mut spots = Vec::new();
        for b in buildings.iter().rev()
            .filter(|b| b.complete() && (b.kind() == camp || b.kind() == BuildingKind::TownCenter)).take(24)
        {
            let at = b.center();
            let mut nodes = turn.world.resources_in(Some(kind), around(at, 9));
            nodes.retain(|r| !self.bad_nodes.contains_key(&r.id));
            nodes.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
            for r in nodes.into_iter().take(4) {
                spots.push((r, distance_squared(at, r.tile)));
            }
        }
        if kind == R::Wood && pinch && eco.state.recent_deliveries[1] < 60
            && let Some((BuildingKind::LumberCamp, at, _)) = self.camp
        {
            let mut forest = turn.world.resources_in(Some(R::Wood), around(at, 9));
            forest.retain(|r| r.remaining > 0 && !self.bad_nodes.contains_key(&r.id));
            forest.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
            for tree in forest.into_iter().take(7) {
                spots.push((tree, 50));
            }
        }
        if (spots.is_empty() || pinch && eco.state.recent_deliveries[1] < 30) && (pinch || kind == R::Gold && s.gold < 100)
            && let Some(home) = self.home
        {
            let mut nodes = turn.world.resources_in(Some(kind), around(home, 60));
            nodes.retain(|node| !self.bad_nodes.contains_key(&node.id));
            nodes.sort_by_key(|r| (distance_squared(home, r.tile), r.id));
            for r in nodes.into_iter().take(64) {
                if turn.world.land_reachable(home, super::toward(r.tile, home, 2)) {
                    spots.push((r, 0));
                    if spots.len() >= 12 { break; }
                }
            }
        }
        let mut assigned: BTreeMap<u64, i64> = spots.iter().map(|(r, _)| {
            let crowd = villagers.iter().filter(|v| v.state.gathering == Some(kind) && near(v.tile(), r.tile, 2)).count();
            (r.id, (crowd / 2) as i64)
        }).collect();
        for _ in 0..short.min(3) {
            let candidate = villagers.iter().filter(|v| !busy.contains(&v.id())
                && (v.state.hunt_target.is_none() || pinch && s.food > 320)
                && v.state.carried.is_none_or(|c| c.amount <= 2 || pinch && wood < n / 4)
                && (v.idle() || (v.state.task != UnitTask::Farming && (!v.state.moving || pinch) && match v.state.gathering {
                    Some(R::Gold) => kind != R::Gold && (gold > ore + 1 || pinch),
                    Some(R::Wood) => kind != R::Wood && wood > timber + 1,
                    Some(R::Food) => s.food > 350 || (pinch && wood < n / 4),
                    Some(R::Stone) => s.stone >= 100, _ => false
                })))
                .flat_map(|v| {
                    let assigned = &assigned;
                    spots.iter().map(move |(r, d)| (distance_squared(v.tile(), r.tile) + 3 * d
                        + 35 * assigned.get(&r.id).copied().unwrap_or(0) + if v.idle() { 0 } else { 100 }, v.id(), r.id))
                })
                .min();
            let Some((score, unit, resource)) = candidate else { break };
            if score > 1600 && !pinch { break; }
            busy.insert(unit);
            *assigned.entry(resource).or_default() += 1;
            self.send(turn, Order::Gather { unit, resource }, Ask::Node(resource));
        }
    }

    fn seed(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let field = buildings.iter().filter(|b| b.complete()
            && matches!(b.kind(), BuildingKind::TownCenter | BuildingKind::Mill))
            .map(Building::center)
            .filter(|t| !self.known.values().any(|k| k.kind == BuildingKind::TownCenter && near(k.center(), *t, 18)))
            .min_by_key(|t| {
                let crowded = buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && near(*t, b.center(), 8)).count();
                (crowded, distance_squared(*t, home), *t)
            });
        if let Some(at) = field {
            self.build(turn, BuildingKind::Farm, at, 7, 1, villagers, busy);
        }
    }

    fn wood_line(&self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) -> Option<TileCoord> {
        let world = turn.world;
        world.resources_in(Some(ResourceKind::Wood), around(home, 35))
            .into_iter()
            .filter(|n| !buildings.iter().any(|b| b.kind() == BuildingKind::LumberCamp && near(b.center(), n.tile, 7)))
            .filter(|n| !self.known.values().any(|k| k.kind == BuildingKind::TownCenter && near(k.center(), n.tile, 18)))
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map(|n| n.tile)
    }

    /// The Steward spreads Villagers over the resources by these weights.
    fn steward(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        advancing: bool,
        saving: bool,
        count: usize,
    ) {
        let s = eco.stockpile();
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let flow = eco.state.recent_deliveries;
        let castle = eco.age() >= Age::Castle;
        let market = buildings.iter().any(|b| b.kind() == BuildingKind::Market && b.complete());
        let wood_floor = if castle { (count as u64 * 4).max(130) } else { 110 };
        let wood_short = s.wood < 175 && flow[1] < wood_floor && (eco.age() >= Age::Feudal || count >= 12);
        let dry_gold = s.gold < 250 && flow[2] < (count as u64 * 3).clamp(70, 260);
        let dry_food = s.food < 235 && flow[0] < (count as u64 * 8).max(140);
        let weights: [u8; 4] = match eco.age() {
            Age::Dark if advancing => [38, 48, 14, 0],
            Age::Dark if saving => [74, 26, 0, 0],
            Age::Dark if turn.world.seconds() >= 180 && s.food < 100
                && eco.state.recent_deliveries[0] < 30 => [28, 72, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            _ if farmless => [10, 41, 47, 2],
            _ if s.food > 2500 && s.gold < 1000 => [8, 36, 54, 2],
            Age::Feudal if !market && wood_short => [30, 55, 15, 0],
            _ if dry_food && s.gold > 300 => [63, 26, 11, 0],
            _ if dry_gold && !wood_short => [43, 26, 31, 0],
            _ if wood_short => [39, 43, 18, 0],
            Age::Feudal if saving => [57, 27, 16, 0],
            Age::Feudal => [49, 35, 16, 0],
            _ if s.food < 380 && s.gold > 850 => [63, 30, 7, 0],
            _ if s.food > 1300 && s.gold < 450 => [30, 29, 39, 2],
            _ if s.wood > 1000 => [54, 10, 34, 2],
            _ if castle && count >= 55 && s.stone < 600 && flow[3] < 90 => [40, 27, 24, 9],
            _ => [47, 29, 22, 2],
        };
        let towns: Vec<_> = buildings.iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete()).collect();
        let training = false;
        if self.due("steward", turn.now, 4 * turn.hz) {
            for seat in towns.iter().flat_map(|t| t.garrison()) {
                if let Some(report) = seat.steward
                    && (report.weights != weights || report.training != training || report.cap != 100)
                {
                    self.send(turn, Order::StewardSettings {
                        unit: seat.id, weights, cap: 100, training,
                    }, Ask::Other("steward"));
                }
            }
        }
        let empty: Vec<_> = towns.into_iter()
            .filter(|t| !t.garrison().iter().any(|g| g.kind == UnitKind::Steward)).collect();
        if empty.is_empty() || !self.due("seat", turn.now, 6 * turn.hz) {
            return;
        }
        let roaming = turn.world.my_units(Some(UnitKind::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle()) {
            if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), steward.tile())) {
                self.send(turn, Order::Garrison { unit: steward.id(), building: town.id() }, Ask::Other("seat"));
            }
        } else if eco.age() >= Age::Castle && count >= 45 && !saving && roaming.is_empty()
            && let Some(town) = empty.iter().find(|t| t.state.production_queue.is_empty())
        {
            let cost = turn.unit_cost(UnitKind::Steward);
            if turn.has(aoe_sdk::Stockpile { food: cost.food + 100, gold: cost.gold + 100, ..cost })
                && turn.pay(cost)
            {
                self.send(turn, Order::Train { building: town.id(), kind: UnitKind::Steward }, Ask::Other("new steward"));
            }
        }
    }

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], saving: bool,
             expand: bool, fortify: bool, soldiers: usize) {
        let Some(market) = buildings
            .iter()
            .find(|b| b.kind() == BuildingKind::Market && b.complete())
        else {
            return;
        };
        let pace = if eco.stockpile().food > 3000 { turn.hz / 2 } else { 3 * turn.hz };
        if !self.due("market", turn.now, pace) {
            return;
        }
        let towns = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter)
            .count();
        let s = turn.bank;
        let prices = eco.market_prices();
        let building = market.id();
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let castle_ready = saving && s.food >= 750 && s.gold >= 190;
        let food_goal = if eco.age() == Age::Feudal && (farmless || saving) { 800 }
            else { (soldiers as u32 * 2).clamp(160, 400) };
        let gold_floor = if eco.age() == Age::Feudal { 210 } else { 100 };
        let scarce_food = farmless || eco.state.recent_deliveries[0] < 130 || s.food < 110;
        let fee = if eco.has_researched(Tech::Guilds) { 115 } else { 130 };
        let price = |base| u32::from(base) * fee / 100;
        let rebuild = towns == 0 && eco.age() >= Age::Castle;
        if rebuild && s.stone < turn.building_cost(BuildingKind::TownCenter).stone {
            if s.gold >= price(prices.stone) {
                turn.bank.gold = turn.bank.gold.saturating_sub(price(prices.stone));
                self.send(turn, Order::MarketBuy { building, resource: TradeResource::Stone }, Ask::Other("rebuild stone"));
            } else if s.wood >= 160 {
                turn.bank.wood = turn.bank.wood.saturating_sub(100);
                self.send(turn, Order::MarketSell { building, resource: TradeResource::Wood }, Ask::Other("rebuild stone"));
            }
            return;
        }
        let wood_dead = eco.state.recent_deliveries[1] < 65 && s.wood < 100;
        let buy = if s.wood < 130 && s.gold >= price(prices.wood) + if wood_dead { 0 } else { gold_floor } && !castle_ready {
            Some((TradeResource::Wood, price(prices.wood)))
        } else if s.food < food_goal && scarce_food && !castle_ready
            && s.gold >= price(prices.food) + gold_floor
        {
            Some((TradeResource::Food, price(prices.food)))
        } else if (expand && s.stone < turn.building_cost(BuildingKind::TownCenter).stone
                && s.gold >= price(prices.stone) + 55
            || fortify && s.stone < turn.building_cost(BuildingKind::Castle).stone
                && s.gold >= price(prices.stone) + 235)
            && eco.age() >= Age::Castle
        {
            Some((TradeResource::Stone, price(prices.stone)))
        } else {
            None
        };
        let order = if let Some((resource, price)) = buy {
            turn.bank.gold = turn.bank.gold.saturating_sub(price);
            Some(Order::MarketBuy { building, resource })
        } else if wood_dead && s.stone >= 200 && !expand && !fortify {
            turn.bank.stone -= 100;
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if s.wood > (if farmless || s.gold < 120 && s.food < 110 { 360 } else { 750 })
            && s.gold < 900 && prices.wood >= 20
        {
            turn.bank.wood = turn.bank.wood.saturating_sub(100);
            Some(Order::MarketSell { building, resource: TradeResource::Wood })
        } else if s.stone >= 200 && eco.age() == Age::Feudal && s.gold < 410
            && farmless
        {
            turn.bank.stone = turn.bank.stone.saturating_sub(100);
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if (s.food > 1500 || (s.food > 650 && eco.state.recent_deliveries[0] > 420)
            || (s.food > 550 && s.gold < 80 && (s.wood < 175 || expand || fortify)))
            && s.gold < 350 && prices.food > 30 || s.food > 3000 && s.gold < 3000
        {
            turn.bank.food = turn.bank.food.saturating_sub(100);
            Some(Order::MarketSell { building, resource: TradeResource::Food })
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other("trade"));
        }
    }

    fn trade_route(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building],
                   workers: &[Unit], busy: &mut BTreeSet<EntityId>) {
        if !self.due("trade route", turn.now, 9 * turn.hz) {
            return;
        }
        let world = turn.world;
        if world.civilisation().is_some_and(|c| !c.has_training(BuildingKind::Market, |k| k == UnitKind::TradeCart)) {
            return;
        }
        let markets: Vec<_> = buildings.iter().filter(|b| b.kind() == BuildingKind::Market && b.complete()).collect();
        let Some(origin) = markets.first() else { return };
        let Some(destination) = markets.iter().skip(1)
            .filter(|b| near(b.center(), origin.center(), 145))
            .max_by_key(|b| (distance_squared(b.center(), origin.center()), b.id())) else {
            if eco.stockpile().gold < 430 && eco.state.recent_deliveries[2] < workers.len() as u64 * 3
                && turn.bank.wood >= 320 && buildings.iter().filter(|b| b.kind() == BuildingKind::Market).count() == 1
            {
                let threats = world.visible_enemies();
                if let Some(town) = buildings.iter().filter(|b| b.kind() == BuildingKind::TownCenter && b.complete()
                    && !near(b.center(), origin.center(), 41)
                    && !threats.iter().any(|e| e.is_military() && near(e.tile(), b.center(), 22)))
                    .max_by_key(|b| (distance_squared(b.center(), origin.center()), b.id()))
                {
                    self.build(turn, BuildingKind::Market, town.center(), 8, 3, workers, busy);
                }
            }
            return;
        };
        if near(destination.center(), origin.center(), 38)
            || !world.land_reachable(origin.center(), destination.center())
        {
            return;
        }
        let carts = world.my_units(Some(UnitKind::TradeCart));
        self.trade_orders.retain(|_, until| *until > turn.now);
        for cart in carts.iter().filter(|u| u.idle()).take(10) {
            if self.trade_orders.contains_key(&cart.id()) {
                continue;
            }
            let market = if near(cart.tile(), origin.center(), 20) { origin } else { destination };
            self.trade_orders.insert(cart.id(), turn.now + 50 * turn.hz);
            self.send(turn, Order::Trade { unit: cart.id(), building: market.id() }, Ask::Other("start trade"));
        }
        let goal = (workers.len() / 13).clamp(6, 24);
        let queued = markets.iter().flat_map(|b| b.state.queued_units()).filter(|k| *k == UnitKind::TradeCart).count();
        let price = turn.unit_cost(UnitKind::TradeCart);
        if carts.len() + queued < goal && eco.free_population() > 5
            && turn.bank.wood >= price.wood + 110 && turn.bank.gold >= price.gold + 65
            && destination.idle() && turn.pay(price)
        {
            self.send(turn, Order::Train { building: destination.id(), kind: UnitKind::TradeCart }, Ask::Other("trade cart"));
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
        let options = |building| {
            match world.civilisation() {
                Some(c) => c.training_options(building, eco.age(), &turn.researched),
                None => rules::training_options(building, eco.age(), &turn.researched),
            }
        };
        let profile = |kind| world.civilisation().and_then(|c| c.unit_profile(kind))
            .unwrap_or_else(|| rules::unit_profile(kind));
        let pick = |building, line| {
            options(building).into_iter().find(|k| profile(*k).line == line)
        };
        let dark = eco.age() == Age::Dark;
        let castle = eco.age() >= Age::Castle;
        let home = self.home.unwrap_or(TileCoord::new(0, 0));
        let mut lines = BTreeMap::<u16, usize>::new();
        for kind in world.my_units(None).iter().filter(|u| u.is_military() && u.alive()).map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            *lines.entry(profile(kind).line as u16).or_insert(0) += 1;
        }
        let of_line = |line: UnitKind| lines.get(&(line as u16)).copied().unwrap_or(0);
        let threats = world.visible_enemies();
        let raiders = threats.iter().filter(|e| e.is_military() && near(e.tile(), home, 38)).count();
        let antirider = threats.iter().filter(|e| e.is_military()
            && rules::unit_profile(e.kind()).line == UnitKind::Spearman).count();
        let cavalry = threats.iter().filter(|e| e.is_military()
            && (rules::unit_counter_bonus(UnitKind::Spearman, e.kind()) > 5
                || e.state.can_auto_scout && world.seconds() >= 22 * 60)).count()
            .max(4 * self.known.values().filter(|b| b.kind == BuildingKind::Stable && near(b.center(), home, 62)).count());
        let ranged = threats.iter().filter(|e| e.is_military()
            && rules::unit_profile(e.kind()).range >= 3).count();
        let screen = threats.iter().filter(|e| matches!(rules::unit_profile(e.kind()).line,
            UnitKind::Skirmisher | UnitKind::Spearman)).count();
        let bowmen = of_line(UnitKind::Archer);
        let bow_goal = if !castle {
            if school == BuildingKind::ArcheryRange { 10.max(raiders.min(20)) } else { 6.max(raiders.min(16)) }
        } else if school == BuildingKind::ArcheryRange {
            usize::MAX
        } else {
            (soldiers / 2 + antirider).clamp(16, 120)
        };
        let bow = pick(BuildingKind::ArcheryRange, UnitKind::Archer)
            .or_else(|| options(BuildingKind::ArcheryRange).into_iter()
                .find(|k| profile(*k).armed && profile(*k).range >= 3 && profile(*k).line != UnitKind::Skirmisher));
        let stable = options(BuildingKind::Stable);
        let knight = pick(BuildingKind::Stable, UnitKind::Knight).or_else(|| {
            stable.iter().copied().filter(|k| {
                let price = turn.unit_cost(*k);
                profile(*k).armed && !profile(*k).siege && price.gold > 0 && price.food <= 120
            }).min_by_key(|k| {
                let price = turn.unit_cost(*k);
                (price.food + price.wood + price.gold, *k as u16)
            })
        });
        let light = stable.iter().copied().filter(|k| turn.unit_cost(*k).gold == 0 && profile(*k).armed)
            .min_by_key(|k| (turn.unit_cost(*k).food, *k as u16));
        let ram = pick(BuildingKind::SiegeWorkshop, UnitKind::BatteringRam)
            .or_else(|| options(BuildingKind::SiegeWorkshop).into_iter()
                .find(|k| profile(*k).armed && profile(*k).range <= 2));
        if let Some(kind) = ram {
            self.note_ram(kind, profile(kind));
        }
        let skirm = pick(BuildingKind::ArcheryRange, UnitKind::Skirmisher);
        let spear = pick(BuildingKind::Barracks, if dark { UnitKind::Militia } else { UnitKind::Spearman });
        let infantry = pick(BuildingKind::Barracks, UnitKind::Militia);
        let galley = [UnitKind::Galley, UnitKind::FireGalley]
            .into_iter().find_map(|line| pick(BuildingKind::Dock, line));
        let fish = pick(BuildingKind::Dock, UnitKind::FishingShip);
        let fleet = world.my_units(Some(UnitKind::FishingShip)).len();
        let farms = buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && b.complete()).count();
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let fish_goal = if farmless { 14 } else if farms < count / 3 { 10 } else { 4 };
        let fish_needed = fleet < fish_goal && turn.bank.wood > (if castle { 430 } else { 325 })
            && buildings.iter().filter(|b| b.kind() == BuildingKind::Dock && b.complete())
                .any(|b| world.resources_in(Some(ResourceKind::Food), around(b.center(), 22))
                    .iter().any(|n| world.known_water(n.tile)));
        let naval_target = self.known.values().any(|k| k.kind == BuildingKind::Dock);
        let warships = world.my_units(None).iter().filter(|u| u.is_military() && rules::unit_profile(u.kind()).naval).count();
        let crowded = eco.state.food_upkeep_shortage && turn.bank.food < 25;
        let mut skirm_goal = (ranged * 2 / 3 + 3).min(65);
        if castle && eco.stockpile().gold < 90 && turn.bank.wood >= 160 {
            skirm_goal = skirm_goal.max((2 + soldiers / 3).min(75));
        }
        let mut skirms = of_line(UnitKind::Skirmisher);
        let mut spears = of_line(UnitKind::Spearman);
        let mut swords = of_line(UnitKind::Militia);
        let mut bows = bow.map_or(bowmen, |k| of_line(profile(k).line));
        let mut rams = ram.map_or(0, |k| of_line(profile(k).line));
        let mut room = eco.free_population() as usize;
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| {
            (b.state.production_queue.len(), b.kind() != school, b.id())
        });
        for b in makers {
            let queue = b.state.production_queue.len();
            // A full store is an army not yet standing.
            let deep = if turn.bank.food > 1500 && turn.bank.gold > 900 { 4 } else { 1 };
            if room == 0 || turn.production.contains(&b.id()) || queue > deep
                || (queue == 1 && (turn.bank.wood < 280 || turn.bank.gold < 300))
            {
                continue;
            }
            let kind = match b.kind() {
                BuildingKind::SiegeWorkshop if rams < (soldiers / 17 + 2).min(14)
                    && soldiers >= 9 => ram,
                BuildingKind::Dock if fish_needed => fish,
                BuildingKind::Dock if naval_target && soldiers >= 28 && warships < 8 && turn.bank.wood > 260 => galley,
                _ if crowded => None,
                BuildingKind::Stable if castle => knight.filter(|k| turn.has(turn.unit_cost(*k)))
                    .or_else(|| light.filter(|_| turn.bank.food >= 160 && (antirider < ranged + 5 || turn.bank.food >= 550))),
                BuildingKind::ArcheryRange
                    if (ranged >= 4 || turn.bank.gold < 65) && skirms < skirm_goal =>
                    skirm.filter(|k| turn.has(turn.unit_cost(*k))).or(bow),
                BuildingKind::ArcheryRange if bows < bow_goal => bow.or(skirm),
                BuildingKind::Barracks if (raiders >= 2 && soldiers < raiders + 4
                        || cavalry >= 5)
                    && spears + of_line(UnitKind::Militia) < (cavalry * 3 / 4 + 3).min(70)
                    && (!dark || raiders >= 4) => spear,
                BuildingKind::Barracks if castle && screen > 6 && swords < (screen / 2 + 3).min(55)
                    && (light.is_none() || turn.bank.food >= 330) && turn.bank.food >= 145 => infantry,
                BuildingKind::Barracks if eco.stockpile().food > 1350 && !dark => spear,
                _ => None,
            };
            if let Some(kind) = kind && turn.pay(turn.unit_cost(kind)) {
                skirms += usize::from(Some(kind) == skirm);
                spears += usize::from(Some(kind) == spear);
                swords += usize::from(Some(kind) == infantry);
                bows += usize::from(Some(kind) == bow);
                rams += usize::from(Some(kind) == ram);
                room -= 1;
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("soldier"));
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
        riders: bool,
        saving: bool,
        urgent: bool,
    ) {
        let civ = turn.world.civilisation();
        let rows = civ.map_or_else(
            || self.table.get_or_insert_with(rules::technologies).as_slice(),
            |c| c.technologies(),
        );
        let army = turn.world.my_units(None);
        let line_count = |line| army.iter().filter(|u| u.is_military() && rules::unit_profile(u.kind()).line == line).count();
        let mounted = line_count(UnitKind::Knight) + line_count(UnitKind::Scout);
        let archers = line_count(UnitKind::Archer) + line_count(UnitKind::Skirmisher);
        let counter_studies = [
            (Tech::Pikeman, UnitKind::Spearman),
            (Tech::Halberdier, UnitKind::Spearman),
            (Tech::EliteSkirmisher, UnitKind::Skirmisher),
            (Tech::ManAtArms, UnitKind::Militia),
            (Tech::LongSwordsman, UnitKind::Militia),
            (Tech::TwoHandedSwordsman, UnitKind::Militia),
            (Tech::Champion, UnitKind::Militia),
        ];
        let upgrades: Vec<Tech> = if riders && eco.age() >= Age::Castle {
            RIDERS.into_iter().chain(BOWS).chain([Tech::LightCavalry, Tech::Hussar]).collect()
        } else {
            BOWS.into_iter().chain([Tech::LightCavalry, Tech::Hussar]).collect()
        };
        let available = turn.bank;
        let ranked = upgrades.into_iter().filter(|tech| match tech {
            Tech::Bloodlines | Tech::ScaleBardingArmor | Tech::ChainBardingArmor | Tech::PlateBardingArmor
            | Tech::Husbandry | Tech::Cavalier | Tech::Paladin => mounted >= 8,
            Tech::LightCavalry | Tech::Hussar => mounted >= 4,
            Tech::Forging | Tech::IronCasting | Tech::BlastFurnace => soldiers >= 28,
            Tech::Fletching | Tech::Crossbowman | Tech::Arbalester => archers >= 6,
            _ => archers >= 12,
        })
            .chain(counter_studies.into_iter().filter(|(_, line)| line_count(*line) >= 5).map(|(tech, _)| tech))
            .chain(ECONOMY.into_iter().filter(|tech| count >= 17 && !saving && match tech {
                Tech::DoubleBitAxe | Tech::HorseCollar => true,
                Tech::Wheelbarrow | Tech::HandCart => count >= 45 && available.food >= 330,
                _ => count >= 32 && (soldiers >= 12 || available.gold >= 280),
            }))
            .chain([Tech::CappedRam, Tech::SiegeRam].into_iter().filter(|_| soldiers >= 18));
        for tech in ranked {
            if urgent && !matches!(tech, Tech::Crossbowman | Tech::Arbalester | Tech::Pikeman
                | Tech::Halberdier | Tech::Cavalier | Tech::EliteSkirmisher)
            {
                continue;
            }
            if eco.has_researched(tech) || self.bad_techs.contains_key(&(tech as u8))
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech)) {
                continue;
            }
            let Some(row) = rows.iter().find(|r| r.tech == tech) else { continue };
            if row.age > eco.age()
                || !civ.map_or_else(
                    || row.prerequisite.is_none_or(|p| eco.has_researched(p)),
                    |c| c.meets_technology_prerequisite(row, &turn.researched),
                )
            {
                continue;
            }
            if saving && !matches!(tech, Tech::Crossbowman | Tech::Cavalier | Tech::Arbalester) {
                continue;
            }
            let Some(place) = buildings.iter()
                .find(|b| b.kind() == row.building && b.complete() && b.state.production_queue.is_empty()
                    && !turn.production.contains(&b.id()))
            else { continue };
            let cost = turn.tech_cost(tech);
            if turn.pay(cost) {
                self.send(turn, Order::Research { building: place.id(), tech }, Ask::Study(tech));
                break;
            }
            if matches!(tech, Tech::Crossbowman | Tech::Cavalier | Tech::Fletching | Tech::Arbalester) {
                turn.save(cost);
                break;
            }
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
            let Some(&(previous, since)) = self.progress.get(&b.id()).filter(|(p, _)| *p == at) else {
                progress.insert(b.id(), (at, turn.now));
                continue;
            };
            progress.insert(b.id(), (previous, since));
            let target = b.state.bridge_span.map_or_else(|| self.standable(turn.world, b.center()), |span| span.from);
            let mut candidates: Vec<_> = villagers.iter().filter(|v| available(v, busy)).collect();
            candidates.sort_by_key(|v| work_distance(v, target));
            let builders: Vec<_> = candidates.into_iter().take(7)
                .filter(|v| turn.world.land_reachable(v.tile(), target))
                .take(if matches!(b.kind(), BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::Bridge) { 3 } else { 1 })
                .map(Unit::id).collect();
            if !builders.is_empty() {
                busy.extend(builders.iter().copied());
                let order = Order::Construct {
                    builders,
                    building: b.id(),
                };
                self.send(turn, order, Ask::Other("construct"));
            } else if turn.now > since + 150 * turn.hz && at < 300 {
                self.bad_sites.push((b.footprint().min, turn.now + 300 * turn.hz));
                self.send(turn, Order::CancelConstruction { building: b.id() }, Ask::Other("stalled foundation"));
            }
        }
        self.progress = progress;
    }

    fn open_ground(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building],
                   home: TileCoord, busy: &mut BTreeSet<EntityId>) {
        let cost = turn.building_cost(BuildingKind::Bridge);
        if !turn.has(cost) || !self.due("open ground", turn.now, 35 * turn.hz)
            || buildings.iter().any(|b| b.kind() == BuildingKind::Bridge && !b.complete())
        {
            return;
        }
        let world = turn.world;
        let origin = self.standable(world, home);
        let (w, h) = world.map_size();
        let mut spans = Vec::new();
        for step in 0..16 {
            let angle = f64::from(step) * std::f64::consts::TAU / 16.0;
            let goal = TileCoord::new(
                (home.x + (angle.cos() * 65.0) as i32).clamp(2, w - 3),
                (home.y + (angle.sin() * 65.0) as i32).clamp(2, h - 3),
            );
            let Some(bank) = world.land_frontier(origin, goal).filter(|b| near(home, *b, 30)) else { continue };
            let Some((from, to)) = world.find_bridge_site(bank, goal) else { continue };
            if self.bridge_banks.get(&from).is_some_and(|until| *until > turn.now)
                || !world.land_reachable(origin, from) || world.land_reachable(origin, to)
                || villagers.iter().any(|v| v.tile() == from || v.tile() == to)
            {
                continue;
            }
            let trees = world.resources_in(Some(ResourceKind::Wood), around(to, 11)).len();
            let score = distance_squared(from, to) + distance_squared(home, from) / 3 - (trees.min(30) as i64) * 3;
            spans.push((score, from, to));
        }
        let Some((_, from, to)) = spans.into_iter().min() else { return };
        let mut hands: Vec<_> = villagers.iter().filter(|v| available(v, busy)
            && near(v.tile(), from, 26) && world.land_reachable(v.tile(), from)).collect();
        hands.sort_by_key(|v| work_distance(v, from));
        let builders: Vec<_> = hands.into_iter().take(4).map(Unit::id).collect();
        if !builders.is_empty() && turn.pay(cost) {
            busy.extend(builders.iter().copied());
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Bridge(from));
        }
    }

    /// Find a site with an approach for the worker selected to start it.
    fn site(
        &self,
        turn: &Turn<'_>,
        kind: BuildingKind,
        at: TileCoord,
        radius: i32,
        walker: TileCoord,
    ) -> Option<(TileCoord, TileCoord)> {
        let world = turn.world;
        let camp = matches!(kind, BuildingKind::LumberCamp | BuildingKind::MiningCamp);
        let layers = if camp {
            [(radius, 0), (radius + 5, 0), (radius + 10, 0)]
        } else {
            [(radius, 1), (radius + 10, 1), (radius + 18, 0)]
        };
        let mut avoid: Vec<_> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        let (w, h) = (kind.side(), kind.depth());
        for plot in &turn.planned_sites {
            for y in (plot.min.y - h)..=plot.max.y {
                for x in (plot.min.x - w)..=plot.max.x {
                    avoid.push(TileCoord::new(x, y));
                }
            }
        }
        for (reach, space) in layers {
            for _ in 0..4 {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else { break };
                let wet = kind != BuildingKind::Dock && (0..w).any(|x| (0..h)
                    .any(|y| world.known_water(TileCoord::new(site.x + x, site.y + y))));
                let approach = (!wet).then(|| (-1..=w).flat_map(|x| (-1..=h).map(move |y| (x, y)))
                    .filter(|&(x, y)| ((0..w).contains(&x) && (y == -1 || y == h))
                        || ((0..h).contains(&y) && (x == -1 || x == w)))
                    .map(|(x, y)| TileCoord::new(site.x + x, site.y + y))
                    .filter(|p| world.passable(*p) == Some(true))
                    .find(|p| !world.land_known(walker) || world.land_reachable(walker, *p))).flatten();
                if let Some(approach) = approach {
                    return Some((site, approach));
                }
                for dy in -3..=3 {
                    for dx in -3..=3 {
                        avoid.push(TileCoord::new(site.x + dx, site.y + dy));
                    }
                }
            }
        }
        None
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
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
            || turn.world.economy().is_some_and(|e| e.age() < rules::building_required_age(kind))
        {
            return false;
        }
        let Some(lead) = free_hand(villagers, at, busy) else { return false };
        let cost = turn.building_cost(kind);
        if turn.bank.stone < cost.stone {
            return false;
        }
        let needed = cost.wood.saturating_sub(turn.bank.wood);
        let mill_refund = turn.building_cost(BuildingKind::Farm).wood;
        let emergency = matches!(kind, BuildingKind::Market | BuildingKind::LumberCamp
            | BuildingKind::Barracks | BuildingKind::Blacksmith | BuildingKind::ArcheryRange);
        let mut refunds = Vec::new();
        if needed > 0 && emergency && !turn.refunded && mill_refund > 0 {
            let lots = needed.div_ceil(mill_refund) as usize;
            refunds = turn.world.my_complete_buildings(Some(BuildingKind::Mill)).iter()
                .flat_map(|m| std::iter::repeat_n(m.id(), usize::from(m.state.farm_reseeds)))
                .take(lots).collect();
            if refunds.len() < lots {
                refunds.clear();
            }
        }
        let mut salvage = Vec::new();
        if kind == BuildingKind::Market && needed > 0 && !turn.refunded
            && turn.world.my_complete_buildings(Some(BuildingKind::LumberCamp)).len() >= 2
        {
            let from_reseeds = mill_refund * refunds.len() as u32;
            let mut covered = from_reseeds;
            let camp_wood = turn.building_cost(BuildingKind::LumberCamp).wood;
            for camp in turn.world.my_buildings(Some(BuildingKind::LumberCamp)).into_iter()
                .filter(|b| !b.complete() && b.state.progress_permille <= 100)
            {
                if covered >= needed { break; }
                let refund = camp_wood * (975 - u32::from(camp.state.progress_permille)) / 1000;
                salvage.push((camp.id(), refund));
                covered += refund;
            }
            if covered < needed {
                salvage.clear();
            }
        }
        let salvaged = salvage.iter().map(|(_, wood)| *wood).sum::<u32>();
        if turn.bank.wood + salvaged + mill_refund * (refunds.len() as u32) < cost.wood
            || turn.bank.food < cost.food || turn.bank.gold < cost.gold
        {
            turn.save(cost);
            return false;
        }
        self.no_site.insert(kind, turn.now + 3 * turn.hz);
        let Some((origin, approach)) = self.site(turn, kind, at, radius, lead.tile()) else {
            self.no_site.insert(kind, turn.now + 12 * turn.hz);
            *self.refusals.entry(format!("no accessible site {kind:?}")).or_insert(0) += 1;
            return false;
        };
        busy.insert(lead.id());
        let mut builders = vec![lead.id()];
        if hands > 1 {
            let mut candidates: Vec<_> = villagers.iter()
                .filter(|v| available(v, busy)).collect();
            candidates.sort_by_key(|v| work_distance(v, origin));
            for v in candidates.into_iter().take(hands + 3) {
                if builders.len() >= hands { break; }
                if turn.world.land_reachable(v.tile(), approach) || !turn.world.land_known(v.tile()) {
                    busy.insert(v.id());
                    builders.push(v.id());
                }
            }
        }
        for (building, wood) in salvage {
            self.send(turn, Order::CancelConstruction { building }, Ask::Other("salvage wood"));
            turn.bank.wood += wood;
            turn.refunded = true;
        }
        for building in refunds {
            self.send(turn, Order::FarmReseed { building, add: false }, Ask::Other("refund"));
            turn.bank.wood += mill_refund;
            turn.refunded = true;
        }
        turn.pay(cost);
        turn.planned_sites.push(aoe_sdk::TileRect::new(origin,
            TileCoord::new(origin.x + kind.side(), origin.y + kind.depth())));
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
                    if let Some(a) = best.filter(|a| world.land_reachable(v.tile(), a.position.tile_floor())) {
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
        self.fill_fields(turn, villagers, buildings, busy);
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
            let towns = buildings.iter().filter(|b| b.kind() == BuildingKind::TownCenter)
                .filter(|b| b.garrison().iter().any(|g| g.steward.is_some())).collect::<Vec<_>>();
            idle.retain(|v| v.managed_by().is_none() || !towns.iter().any(|t| near(t.center(), v.tile(), 30)));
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
                    .filter(|n| [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|(x, y)| {
                        world.land_reachable(from, TileCoord::new(n.tile.x + x, n.tile.y + y))
                    }))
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

    fn fill_fields(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building],
                   busy: &mut BTreeSet<EntityId>) {
        if villagers.len() < 15 || !self.due("field work", turn.now, 6 * turn.hz) {
            return;
        }
        self.field_claims.retain(|_, until| *until > turn.now);
        let stock = turn.world.economy().map(|eco| eco.stockpile().food).unwrap_or_default();
        if stock >= 950 {
            return;
        }
        let hostile = turn.world.visible_enemies();
        let mut fields: Vec<_> = buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && b.complete()
            && b.state.food_remaining.is_some_and(|food| food > 0) && !self.field_claims.contains_key(&b.id())
            && !villagers.iter().any(|v| v.state.task == UnitTask::Farming && b.footprint().contains(v.tile()))
            && !hostile.iter().any(|e| e.is_military() && near(e.tile(), b.center(), 10)))
            .collect();
        let backups = villagers.iter().filter(|v| v.state.gathering == Some(ResourceKind::Wood)).count() > villagers.len() / 4;
        let mut workers: Vec<_> = villagers.iter().filter(|v| !busy.contains(&v.id())
            && (v.idle() || backups && stock < 150 && v.managed_by().is_none()
                && v.state.gathering == Some(ResourceKind::Wood) && v.state.carried.is_none()))
            .take(28).collect();
        for _ in 0..8 {
            let best = workers.iter().enumerate().flat_map(|(i, v)| {
                fields.iter().enumerate().map(move |(j, b)| (distance_squared(v.tile(), b.center()), i, j))
            }).min();
            let Some((distance, i, j)) = best else { break };
            if distance > 26 * 26 {
                break;
            }
            let field = fields.swap_remove(j);
            let worker = workers.swap_remove(i);
            if !turn.world.land_reachable(worker.tile(), field.center()) {
                continue;
            }
            busy.insert(worker.id());
            self.field_claims.insert(field.id(), turn.now + 40 * turn.hz);
            self.send(turn, Order::Farm { unit: worker.id(), farm: field.id() }, Ask::Other("field work"));
        }
    }

    fn wildlife_guard(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], busy: &mut BTreeSet<EntityId>) {
        if !self.due("wildlife", turn.now, 2 * turn.hz) {
            return;
        }
        for a in turn.world.animals() {
            let at = a.position.tile_floor();
            let attacked = a.target.is_some_and(|id| villagers.iter().any(|v| v.id() == id));
            if a.hp == 0 || self.bad_target(a.id)
                || !(a.kind == AnimalKind::Boar && attacked
                    || a.kind == AnimalKind::Wolf && villagers.iter().any(|v| near(v.tile(), at, 6)))
            {
                continue;
            }
            let mut defenders: Vec<_> = villagers.iter()
                .filter(|v| v.state.hp >= 12 && near(v.tile(), at, 12)).collect();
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

    /// On a slow food start, assemble the whole hunting party before anyone
    /// shoots. Nearby hunters then turn the carcass into the age-up fund.
    fn stage_hunt(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        if let Some(party) = self.hunt_party.take() {
            if let Some(boar) = world.animals().into_iter()
                .find(|a| a.id == party.animal && a.food_remaining > 0)
            {
                let at = boar.position.tile_floor();
                let arrived: Vec<_> = villagers.iter().filter(|v| party.workers.contains(&v.id())
                    && !busy.contains(&v.id()) && near(v.tile(), at, 4))
                    .map(Unit::id).collect();
                if arrived.len() >= 6 || (boar.hp == 0 && arrived.len() >= 3) {
                    busy.extend(arrived.iter().copied());
                    self.send(turn, Order::Hunt { units: arrived, animal: boar.id }, Ask::Animal(boar.id));
                } else if turn.now < party.expires && boar.target.is_none() {
                    busy.extend(party.workers.iter().copied());
                    self.hunt_party = Some(party);
                }
            }
            return;
        }

        if world.seconds() < 260 || world.seconds() > 1070 || villagers.len() < 12
            || !eco.has_researched(Tech::Loom)
            || eco.stockpile().food >= 360 || eco.state.recent_deliveries[0] >= 175
            || (self.home_hit != 0 && turn.now < self.home_hit + 25 * turn.hz)
            || villagers.iter().filter(|v| v.state.hunt_target.is_some()).count() >= 5
            || !self.due("hunt rendezvous", turn.now, 58 * turn.hz)
        {
            return;
        }
        let Some(boar) = world.animals().into_iter().filter(|a| a.kind == AnimalKind::Boar && a.hp > 0
            && a.target.is_none() && !self.bad_target(a.id) && near(a.position.tile_floor(), home, 18))
            .min_by_key(|a| (distance_squared(a.position.tile_floor(), home), a.id))
        else { return };
        let at = boar.position.tile_floor();
        let unavailable = world.resources_in(None, around(at, 5));
        let footprints: Vec<_> = world.my_buildings(None).iter().map(Building::footprint).collect();
        let mut posts: Vec<_> = (-3..=3).flat_map(|x| (-3..=3).map(move |y| TileCoord::new(at.x+x, at.y+y)))
            .filter(|t| near(*t, at, 3) && *t != at && !near(*t, at, 1)
                && world.passable(*t) == Some(true) && !self.bad_goals.contains_key(t)
                && !unavailable.iter().any(|n| n.tile == *t)
                && !footprints.iter().any(|r| r.contains(*t)))
            .collect();
        let mut hunters: Vec<_> = villagers.iter().filter(|v| available(v, busy)
            && v.health() >= 0.8 && near(v.tile(), at, 17)
            && v.state.hunt_target.is_none() && v.state.task != UnitTask::Farming
            && v.state.carried.is_none_or(|load| load.amount <= 5))
            .collect();
        hunters.sort_by_key(|v| (v.state.gathering == Some(ResourceKind::Wood), distance_squared(v.tile(), at), v.id()));
        let mut assignments = Vec::new();
        for v in hunters.into_iter().take(11) {
            posts.sort_by_key(|t| (distance_squared(*t, v.tile()), *t));
            if let Some(i) = posts.iter().position(|t| world.land_reachable(v.tile(), *t)) {
                assignments.push((v.id(), posts.remove(i)));
            }
            if assignments.len() == 7 { break; }
        }
        if assignments.len() < 6 { return; }
        let workers: Vec<_> = assignments.iter().map(|(id, _)| *id).collect();
        for (unit, to) in assignments {
            busy.insert(unit);
            self.send(turn, Order::Move { unit, to }, Ask::Goal(to));
        }
        self.hunt_party = Some(HuntParty { animal: boar.id, workers, expires: turn.now + 28 * turn.hz });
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
        if self.hunt_party.is_some() || villagers.len() < 10 || turn.world.seconds() > 1400 || !quiet || !self.due("hunt", turn.now, 10 * turn.hz) {
            return;
        }
        let game: Vec<_> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && (a.kind != AnimalKind::Boar || a.hp == 0 || villagers.iter()
                        .filter(|v| v.state.hp >= 24 && near(v.tile(), a.position.tile_floor(), 5)).count() >= 6)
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
        let size = if prey.kind == AnimalKind::Boar && prey.hp > 0 { 6 } else { 4 };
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
                    && (prey.kind != AnimalKind::Boar || prey.hp == 0 || near(v.tile(), at, 6))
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
    villagers.iter()
        .filter(|v| available(v, busy))
        .min_by_key(|v| work_distance(v, at))
}

fn available(v: &Unit, busy: &BTreeSet<EntityId>) -> bool {
    v.alive() && !busy.contains(&v.id())
        && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
}

fn work_distance(v: &Unit, at: TileCoord) -> (i64, EntityId) {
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
}
