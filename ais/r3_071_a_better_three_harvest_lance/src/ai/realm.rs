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
const RIDERS: [Tech; 12] = [
    Tech::Bloodlines, Tech::ScaleBardingArmor, Tech::ChainBardingArmor, Tech::Forging,
    Tech::Husbandry, Tech::Cavalier, Tech::PlateBardingArmor, Tech::IronCasting,
    Tech::Paladin, Tech::BlastFurnace, Tech::LightCavalry, Tech::Hussar,
];
const BOWS: [Tech; 9] = [
    Tech::Fletching, Tech::Crossbowman, Tech::BodkinArrow, Tech::PaddedArcherArmor,
    Tech::Arbalester, Tech::Bracer, Tech::Ballistics, Tech::LeatherArcherArmor, Tech::Chemistry,
];

fn unfortified_towns(buildings: &[Building]) -> impl Iterator<Item = TileCoord> + '_ {
    buildings.iter()
        .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        .map(Building::center)
        .filter(|town| buildings.iter().all(|b| b.kind() != BuildingKind::Castle
            || !near(*town, b.center(), 22)))
}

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
        let soldiers = world.my_units(None).iter()
            .filter(|u| u.alive() && (u.is_military()
                || u.kind() == UnitKind::Scout && Some(u.id()) != self.scout_id)).count();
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
                    .iter().any(|k| rules::unit_profile(*k).line == UnitKind::Knight)
            })
        });
        let school = if riders { BuildingKind::Stable } else { BuildingKind::ArcheryRange };
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();
        let owed = if dark { 0 } else { self.guard_owed(world.seconds() as u64, count) };

        // On cramped ground a House can take the last place for a second Town Center.
        if total(BuildingKind::TownCenter) != 1 || count < 14 {
            self.town_plot = None;
        } else if self.due("reserve land", turn.now, 20 * turn.hz) {
            let at = self.town_plot.unwrap_or(home);
            self.town_plot = world.find_build_site(BuildingKind::TownCenter, at, 33, 0, &[])
                .filter(|t| near(home, *t, 42) && world.land_reachable(home, *t));
        }

        let threats = world.visible_enemies();
        self.shelter(turn, home, &villagers, &buildings, &threats, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
        self.stage_hunt(turn, eco, home, &villagers, &mut busy);
        let alarm = threats.iter().filter(|e| e.is_military() && near(e.tile(), home, 42)).count();
        let enemy_side = threats.iter().filter(|e| e.is_military() && near(e.tile(), home, 42))
            .min_by_key(|e| (distance_squared(home, e.tile()), e.id())).map(Unit::tile);
        self.evacuate(turn, home, &villagers, &buildings, &threats, &mut busy);
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let established = done(BuildingKind::Market) > 0 && done(BuildingKind::Blacksmith) > 0;
        let underarmed = alarm >= 4 && soldiers < alarm.saturating_mul(2);
        let [near_riders, near_bows, _] = self.enemy_mix(turn, home);
        let raid_memory = self.home_hit > 0 && turn.now < self.home_hit + 16 * turn.hz;
        let ration = castle && count >= 20 && done(school) > 0
            && (underarmed || raid_memory && soldiers < near_riders + near_bows + 5)
            && turn.bank.food < 240;
        let mut enemy_schools = BTreeMap::<u64, usize>::new();
        let mut neighbour = None;
        for k in self.known.values().filter(|k| near(home, k.center(), 52)
            && matches!(k.kind, BuildingKind::Barracks | BuildingKind::ArcheryRange | BuildingKind::Stable))
        {
            let count = enemy_schools.entry(k.owner).or_default();
            *count += 1;
            if *count >= 2 && neighbour.is_none_or(|t| distance_squared(home, k.center()) < distance_squared(home, t)) {
                neighbour = Some(k.center());
            }
        }
        let exposed = neighbour.is_some() && soldiers < 13;
        let secure = !underarmed && (soldiers >= 6 || (established && count >= 29));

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
        let has_loom = table.iter().any(|r| r.tech == Tech::Loom);
        let next_age = match eco.age() {
            Age::Dark if count >= FEUDAL_AT || (count >= 8 && turn.bank.food >= 630) => Some(Tech::FeudalAge),
            Age::Feudal if secure && (count >= CASTLE_AT || (count >= 14 && turn.bank.food >= 800)) => Some(Tech::CastleAge),
            Age::Castle if count >= 65 && soldiers >= 28 && !underarmed => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|tech| {
            ready(*tech) && !studying(*tech) && !self.bad_techs.contains_key(&(*tech as u8))
        });
        let saving = next_age.is_some();
        self.steward(turn, eco, &buildings, advancing, saving, count, ration);
        if !dark {
            self.trade(turn, eco, &buildings, saving);
        }

        // A threatened field needs troops now; an age or upgrade finishes too late.
        let screen = !castle && !dark && done(BuildingKind::ArcheryRange) > 0
            && (soldiers < 7 || underarmed || exposed);
        // A realm far below its guard feeds soldiers before more Villagers.
        let bare = castle && !saving && count >= 45 && soldiers * 4 < owed * 3;
        let early = screen || ration || bare || castle && underarmed;
        if early {
            self.train(turn, eco, &buildings, soldiers, count, school, exposed, owed);
        }
        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
        }

        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == UnitKind::Villager).count())
            .sum();
        // Harvest Guard's lesson: the town never stops growing.
        let grown = total(BuildingKind::TownCenter);
        let cap = match eco.age() {
            Age::Dark => FEUDAL_AT + 5,
            Age::Feudal => 40,
            _ => (150 + 30 * grown.saturating_sub(2)).min(400),
        };
        let mut wanted = cap.saturating_sub(count + queued);
        let mut aged = false;
        let mut room = eco.free_population() as usize;
        for town in buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        {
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
                // While the price is far off, another Villager pays for itself.
                let income = eco.state.recent_deliveries;
                let far = count < cap.min(34) && (u64::from(cost.food.saturating_sub(turn.bank.food)) > income[0] * 2
                    || u64::from(cost.gold.saturating_sub(turn.bank.gold)) > income[2] * 2);
                if !far {
                    turn.save(cost);
                    continue;
                }
            }
            if queue < 1 + usize::from(turn.bank.food > 150 && !saving)
                && (!ration || turn.bank.food >= 125)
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
        if total(BuildingKind::TownCenter) == 0 && castle {
            self.build(turn, BuildingKind::TownCenter, home, 24, 8, &villagers, &mut busy);
        }
        let open_house = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::House && !b.complete())
            .count();
        let makers = done(school) + done(BuildingKind::TownCenter) + done(BuildingKind::ArcheryRange);
        let margin = 2 + 2 * makers as u32;
        let most = if castle { 5 } else { 2 };
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < most {
            self.build(turn, BuildingKind::House, home, 18, 1, &villagers, &mut busy);
        }
        // Towns first. In the first practice game fields, camps, schools and Skirmishers ate every
        // plank and the second Town Center came at minute 53. Its price is laid aside most of the
        // time as long as nobody stands at the gate; Knights cost no wood and are trained meanwhile.
        let standing = total(BuildingKind::TownCenter);
        let town_goal = match count {
            0..=27 => 1,
            28..=47 => 2,
            48..=77 => 3,
            78..=119 => 4,
            _ => 5,
        };
        let fund = castle && standing > 0 && standing < town_goal && self.trek.is_none()
            && standing == done(BuildingKind::TownCenter)
            && alarm < 4 && !underarmed && !saving
            && soldiers >= if standing == 1 { (owed / 3).min(8) } else { owed / 2 }
            && eco.stockpile().stone >= turn.building_cost(BuildingKind::TownCenter).stone
            // With no timber coming in the next Lumber Camp is worth more than a town.
            && (eco.state.recent_deliveries[1] >= 60
                || eco.stockpile().wood >= turn.building_cost(BuildingKind::TownCenter).wood)
            && world.seconds() % 240 < 190;
        if fund {
            if self.outpost.is_none() || self.due("outpost plan", turn.now, 11 * turn.hz) {
                let hungry = eco.state.recent_deliveries[1] < 70 && eco.stockpile().wood < 175;
                self.outpost = self.frontier(turn, home, &buildings, hungry, false);
            }
            let at = self.outpost.or(self.town_plot)
                .unwrap_or_else(|| self.new_town(turn, home, standing, enemy_side.or(neighbour)));
            self.build(turn, BuildingKind::TownCenter, at, 12, 6, &villagers, &mut busy);
        }
        let tower_post = enemy_side.filter(|_| underarmed || alarm >= 7)
            .or_else(|| neighbour.filter(|_| exposed && near_riders + near_bows >= 5));
        if let Some(raid) = tower_post && !dark
            && total(BuildingKind::WatchTower) == 0 && total(BuildingKind::GuardTower) == 0
            && turn.has(turn.building_cost(BuildingKind::WatchTower))
        {
            let anchor = buildings.iter()
                .filter(|b| b.complete() && matches!(b.kind(), BuildingKind::LumberCamp
                    | BuildingKind::MiningCamp | BuildingKind::TownCenter))
                .filter(|b| near(home, b.center(), 22))
                .min_by_key(|b| distance_squared(b.center(), raid))
                .map_or(home, Building::center);
            let post = super::toward(anchor, raid, 3);
            self.build(turn, BuildingKind::WatchTower, post, 6, 4, &villagers, &mut busy);
        }
        let weak_wood = eco.state.recent_deliveries[1] < 70 && eco.stockpile().wood < 175;
        let market_first = !dark && (farmless || weak_wood && !underarmed);
        if market_first && done(BuildingKind::Mill) > 0 && total(BuildingKind::Market) == 0 {
            self.build(turn, BuildingKind::Market, home, 24, 3, &villagers, &mut busy);
        }
        let recover_wood = weak_wood && count >= 14
            && (!market_first || done(BuildingKind::Market) > 0)
            && self.due("wood recovery", turn.now, 40 * turn.hz);
        if total(BuildingKind::LumberCamp) == 0 || recover_wood {
            if let Some(at) = self.wood_line(turn, home, &buildings) {
                let hands = if count < 6 { 1 } else { 2 };
                self.build(turn, BuildingKind::LumberCamp, at, 6, hands, &villagers, &mut busy);
            }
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
        // The guard owed by the clock comes before schools, fields and further towns: realms with
        // six to twelve soldiers at minute 35 were the ones that fell.
        let guard_first = !early && castle && soldiers < owed && !saving
            && (done(BuildingKind::TownCenter) >= 2 || raid_memory && alarm > 0);
        if guard_first {
            self.train(turn, eco, &buildings, soldiers, count, school, exposed, owed);
        }
        let farms = total(BuildingKind::Farm);
        let low_food_flow = eco.state.recent_deliveries[0] < (count as u64 * 8).max(85);
        let food_crisis = eco.stockpile().food < 155 && low_food_flow;
        let seed_goal = if dark || !established { count / 4 } else { count * 2 / 5 };
        let need_seed = !farmless && count >= 9 && farms < seed_goal.min(24)
            && done(BuildingKind::Mill) > 0 && farms < done(BuildingKind::Farm) + 2;
        if need_seed && food_crisis && (dark || established || farms < 2) && self.due("seed", turn.now, 10 * turn.hz) {
            self.seed(turn, home, &villagers, &buildings, &mut busy);
        }
        let stranded = dark && count >= 14 && !feudal_ready;
        if advancing || !dark || stranded {
            if total(BuildingKind::Barracks) == 0 {
                self.build(turn, BuildingKind::Barracks, home, 22, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::MiningCamp) == 0
                && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, BuildingKind::MiningCamp, gold.tile, 5, 2, &villagers, &mut busy);
            }
        }
        if !dark {
            if done(BuildingKind::Barracks) > 0 && (total(BuildingKind::ArcheryRange) == 0
                || (!castle && (underarmed || exposed && done(BuildingKind::Market) > 0)
                    && total(BuildingKind::ArcheryRange) == 1 && done(BuildingKind::ArcheryRange) == 1))
            {
                self.build(turn, BuildingKind::ArcheryRange, home, 22, 3, &villagers, &mut busy);
            }
            if !market_first && done(BuildingKind::Mill) > 0 && total(BuildingKind::Market) == 0 {
                self.build(turn, BuildingKind::Market, home, 24, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::Blacksmith) == 0 {
                self.build(turn, BuildingKind::Blacksmith, home, 24, 3, &villagers, &mut busy);
            }
            if castle || studying(Tech::CastleAge) {
                if total(school) < 2 && total(school) == done(school) {
                    self.build(turn, school, home, 25, 3, &villagers, &mut busy);
                }
            }
        }
        if castle {
            let towns = total(BuildingKind::TownCenter);
            let fort_due = count >= 55 && (soldiers >= 18 || underarmed);
            if fort_due {
                self.fortify(turn, home, enemy_side, &villagers, &buildings, &mut busy);
            }
            if towns < 5 && towns == done(BuildingKind::TownCenter) && count >= 26
                && (!underarmed || towns < 2)
                && (towns < 2 || (soldiers >= (owed * 2 / 3).clamp(8, 30) && count >= 22 * towns))
                && turn.bank.stone >= turn.building_cost(BuildingKind::TownCenter).stone
            {
                if self.due("outpost plan", turn.now, 11 * turn.hz) {
                    self.outpost = self.frontier(turn, home, &buildings, weak_wood, false);
                }
                let at = self.outpost.or(self.town_plot)
                    .unwrap_or_else(|| self.new_town(turn, home, towns, enemy_side.or(neighbour)));
                self.build(turn, BuildingKind::TownCenter, at, 12, 5, &villagers, &mut busy);
            }
        }
        if count >= 20 && (done(BuildingKind::Market) > 0 || castle) {
            self.new_camps(turn, eco, home, &villagers, &buildings, &mut busy);
        }

        // Fields in step with the town, spread round every drop-off.
        if !farmless && done(BuildingKind::Mill) > 0 && !dark {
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
            if farms < goal && farms < done(BuildingKind::Farm) + 5 {
                self.field(turn, &villagers, &buildings, &mut busy);
            }
        }
        if castle {
            let schools = total(school);
            if total(BuildingKind::SiegeWorkshop) == 0 && soldiers >= 10 {
                self.build(turn, BuildingKind::SiegeWorkshop, home, 25, 3, &villagers, &mut busy);
            }
            let want = (count / 11).clamp(2, 12);
            if schools < want && schools == done(school) && schools >= 2
                && (schools <= soldiers / 5 + 2 || turn.bank.food >= 500)
                && turn.bank.wood >= 240
            {
                self.build(turn, school, home, 30, 3, &villagers, &mut busy);
            }
            let rich = turn.bank.wood >= 700 && turn.bank.food >= 900;
            if riders && soldiers >= 12 && (total(BuildingKind::ArcheryRange) < (count / 22).clamp(2, 10)
                || (rich || near_bows >= 12) && total(BuildingKind::ArcheryRange) < (count / 24).min(8))
            {
                self.build(turn, BuildingKind::ArcheryRange, home, 30, 3, &villagers, &mut busy);
            }
            let spear_schools = if near_riders >= 5 {
                (1 + near_riders / 9).clamp(2, 5)
            } else if eco.stockpile().food > 950 && eco.stockpile().gold < 200
                && school == BuildingKind::ArcheryRange {
                (count / 32).clamp(2, 6)
            } else if eco.stockpile().food > 2300 {
                4
            } else {
                // Spears cost no gold, and gold is what everybody runs out of.
                (count / 60).clamp(1, 4)
            };
            if total(BuildingKind::Barracks) < spear_schools
                && total(BuildingKind::Barracks) == done(BuildingKind::Barracks)
                && turn.bank.wood >= 175
            {
                self.build(turn, BuildingKind::Barracks, home, 26, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::SiegeWorkshop) == 1 && count >= 90 {
                self.build(turn, BuildingKind::SiegeWorkshop, home, 30, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::University) == 0 && count >= 55 && soldiers >= 20 {
                self.build(turn, BuildingKind::University, home, 26, 3, &villagers, &mut busy);
            }
        }

        if !dark {
            self.study(turn, eco, &buildings, count, soldiers, riders, saving);
        }
        if !(early || guard_first) {
            self.train(turn, eco, &buildings, soldiers, count, school, exposed, owed);
        }
        if castle {
            self.develop(turn, home, school, &villagers, &buildings, &mut busy);
        }
        if !farmless && !dark && count >= 32 && eco.stockpile().food < 900 {
            self.reap(turn, &villagers, &buildings, &mut busy);
        }
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
        turn.workers_ordered = busy;
        let blocked = |k| self.no_site.get(&k).is_some_and(|until| *until > turn.now + 3 * turn.hz);
        let full = eco.free_population() <= 1 && open_house == 0 && blocked(BuildingKind::House);
        let confined = castle && grown < 3 && eco.stockpile().wood >= 320
            && (blocked(BuildingKind::TownCenter) || blocked(BuildingKind::Farm));
        if world.seconds() >= 240 && (full || confined)
            && total(BuildingKind::Bridge) == done(BuildingKind::Bridge)
            && self.due("closed start", turn.now, 35 * turn.hz)
        {
            self.ford(turn, home, home, true);
        }
    }

    /// Cover each settlement from the side a raid would approach.
    fn fortify(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        raid: Option<TileCoord>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let castles: Vec<_> = buildings.iter().filter(|b| b.kind() == BuildingKind::Castle).collect();
        if castles.iter().any(|b| !b.complete()) || !turn.has(turn.building_cost(BuildingKind::Castle)) {
            return;
        }
        let enemy = raid.or_else(|| self.known.values()
            .filter(|k| k.kind == BuildingKind::TownCenter)
            .map(|k| k.center()).min_by_key(|t| distance_squared(*t, home)));
        let Some(town) = unfortified_towns(buildings)
            .min_by_key(|t| (self.bad_sites.iter().any(|(b, _)| near(*b, *t, 8)),
                distance_squared(*t, enemy.unwrap_or(home))))
        else { return };
        let at = match (enemy, turn.world.seconds() / 18 % 3) {
            (Some(e), 0) => super::toward(town, e, 7),
            (Some(e), 1) => super::toward(town, e, -6),
            _ => town,
        };
        self.build(turn, BuildingKind::Castle, at, 10, 8, villagers, busy);
    }

    /// Where another Town Center goes: beside gold a little away from the towns there are.
    fn new_town(&self, turn: &Turn<'_>, home: TileCoord, towns: usize, threat: Option<TileCoord>) -> TileCoord {
        let world = turn.world;
        let mine = world.my_buildings(Some(BuildingKind::TownCenter));
        world
            .resources_in(Some(ResourceKind::Gold), around(home, 45))
            .into_iter()
            .filter(|n| {
                !near(n.tile, home, 19)
                    && !mine.iter().any(|t| near(t.center(), n.tile, 18))
                    && !self.known.values().any(|k| near(k.center(), n.tile, 25))
                    && threat.is_none_or(|t| !near(n.tile, t, 25))
            })
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map_or(
                threat.map_or(TileCoord::new(home.x + if towns == 1 { 16 } else { -16 }, home.y),
                    |t| super::toward(home, t, -17)),
                |n| n.tile,
            )
    }

    /// Work for fields nobody tends. A returning farmer leaves his field too, so only a field
    /// whose food stood still for half a minute counts.
    fn reap(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if !self.due("reap", turn.now, 4 * turn.hz) { return; }
        let (now, hz) = (turn.now, turn.hz);
        self.farm_watch.retain(|_, (_, at)| now < *at + 360 * hz);
        let mut idle_fields = Vec::new();
        for b in buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && b.complete()) {
            let food = u32::from(b.state.food_remaining.unwrap_or(0));
            let record = self.farm_watch.entry(b.id()).or_insert((food, now));
            if record.0 != food { *record = (food, now); }
            if food > 0 && now > record.1 + 30 * hz && !self.bad_targets.contains_key(&b.id()) {
                idle_fields.push((b.id(), b.center()));
            }
        }
        idle_fields.retain(|(_, at)| !villagers.iter()
            .any(|v| v.state.task == UnitTask::Farming && near(v.tile(), *at, 2)));
        let hewers = villagers.iter().filter(|v| v.state.gathering == Some(ResourceKind::Wood)).count();
        let mut spare = hewers.saturating_sub(villagers.len() / 4);
        for (farm, at) in idle_fields.into_iter().take(2 + villagers.len() / 60) {
            let Some(v) = villagers.iter()
                .filter(|v| !busy.contains(&v.id()) && near(v.tile(), at, 32)
                    && (v.idle() || spare > 0 && v.state.gathering == Some(ResourceKind::Wood))
                    && v.state.carried.is_none_or(|c| c.amount <= 3)
                    && turn.world.land_reachable(v.tile(), at))
                .min_by_key(|v| (!v.idle(), distance_squared(v.tile(), at), v.id()))
            else { continue };
            spare = spare.saturating_sub(usize::from(!v.idle()));
            busy.insert(v.id());
            self.bad_targets.insert(farm, now + 20 * hz);
            self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Animal(farm));
        }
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

    /// Restart logging or mining at a fresh patch, with a work party.
    fn new_camps(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord,
                workers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        use ResourceKind as R;
        let n = workers.len() as u64;
        let income = eco.state.recent_deliveries;
        let stock = eco.stockpile();
        let town_sites: Vec<_> = buildings.iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
            .map(Building::center).collect();
        let needs_stone = eco.age() >= Age::Castle && n >= 45
            && stock.stone < turn.building_cost(BuildingKind::Castle).stone
            && unfortified_towns(buildings).next().is_some();
        // Every third survey belongs to gold as long as wood comes in at all: a gold tile holds
        // five miners, so more gold means more camps.
        let ore_turn = turn.world.seconds() / 18 % 3 == 1 && income[1] > n * 2;
        let demand = if stock.wood < 500 && income[1] < n * 5 && !ore_turn {
            Some((R::Wood, BuildingKind::LumberCamp))
        } else if stock.gold < 600 && income[2] < n * 6 && eco.age() != Age::Dark {
            Some((R::Gold, BuildingKind::MiningCamp))
        } else if needs_stone && income[3] < 95 {
            Some((R::Stone, BuildingKind::MiningCamp))
        } else {
            None
        };
        let Some((kind, camp)) = demand else {
            self.camp_plan = None;
            return;
        };
        let existing: Vec<_> = buildings.iter().filter(|b| b.kind() == camp || b.kind() == BuildingKind::TownCenter).collect();
        if existing.iter().any(|b| !b.complete() && b.kind() == camp) {
            self.camp_plan = None;
            return;
        }

        if self.due("new camp survey", turn.now, 18 * turn.hz) {
            let enemies = turn.world.visible_enemies();
            let bare = kind == R::Wood && !existing.iter().any(|b| b.kind() == camp);
            let mut patches = BTreeMap::new();
            let far = if bare || income[1] < n * 2 { 125_i64 } else { 76 };
            for node in turn.world.resources(Some(kind)) {
                if self.bad_nodes.contains_key(&node.id)
                    || existing.iter().any(|b| near(b.center(), node.tile, 8))
                {
                    continue;
                }
                let key = (node.tile.x / 6, node.tile.y / 6);
                let from_town = |at| town_sites.iter().map(|t| distance_squared(*t, at))
                    .min().unwrap_or_else(|| distance_squared(home, at));
                let (total, nearest, distance) = patches.entry(key)
                    .or_insert((0_u32, node.tile, from_town(node.tile)));
                *total += u32::from(node.remaining);
                let new_distance = from_town(node.tile);
                if new_distance < *distance {
                    *nearest = node.tile;
                    *distance = new_distance;
                }
            }
            let mut sites: Vec<_> = patches.values().copied()
                .filter(|(amount, _, distance)| *distance <= far * far && *amount >= if bare { 120 } else if kind == R::Stone { 250 } else { 350 })
                .collect();
            sites.sort_by_key(|(amount, at, distance)| (distance - i64::from(*amount).min(1800) / 5, *at));
            self.camp_plan = sites.into_iter().take(18).find_map(|(_, at, _)| {
                if enemies.iter().any(|u| u.is_military() && near(u.tile(), at, 16))
                    || self.known.values().any(|b| near(b.center(), at, 18) && matches!(b.kind,
                        BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::WatchTower
                            | BuildingKind::GuardTower | BuildingKind::Keep | BuildingKind::Stable
                            | BuildingKind::ArcheryRange | BuildingKind::Barracks))
                {
                    return None;
                }
                let from = town_sites.iter().min_by_key(|t| distance_squared(**t, at))
                    .copied().unwrap_or(home);
                self.standable_from(turn.world, at, Some(from)).map(|edge| (camp, edge))
            });
        }
        if let Some((planned, at)) = self.camp_plan.filter(|(planned, _)| *planned == camp) {
            if turn.world.visible_enemies().iter().any(|u| u.is_military() && near(u.tile(), at, 13)) {
                self.camp_plan = None;
                return;
            }
            // Call every decision while saving, so the next field cannot spend the camp's wood.
            if self.build(turn, planned, at, 7, 4, workers, busy) {
                self.camp_plan = None;
            }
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
        let stone_goal = if advanced && n >= 42
            && s.stone < turn.building_cost(BuildingKind::Castle).stone
            && unfortified_towns(buildings).next().is_some() { (n / 9).clamp(4, 12) } else { 0 };
        let pinch = s.wood < 200 && eco.state.recent_deliveries[1] < (n * 4) as u64;
        let (kind, short) = if wood < timber && (pinch || wood + 2 < timber || gold >= ore) {
            (R::Wood, timber - wood)
        } else if stone < stone_goal && s.wood >= 120 && s.gold >= 130 {
            (R::Stone, stone_goal - stone)
        } else if gold < ore {
            (R::Gold, ore - gold)
        } else { return };
        let camp = if kind == R::Wood { BuildingKind::LumberCamp } else { BuildingKind::MiningCamp };
        let mut spots = Vec::new();
        for b in buildings.iter().filter(|b| b.complete() && (b.kind() == camp || b.kind() == BuildingKind::TownCenter)).rev().take(24) {
            let at = b.center();
            let mut nodes = turn.world.resources_in(Some(kind), around(at, 9));
            nodes.retain(|r| !self.bad_nodes.contains_key(&r.id));
            nodes.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
            for r in nodes.into_iter().take(8)
                .filter(|r| resource_access(turn.world, at, r.tile)).take(4)
            {
                spots.push((r, distance_squared(at, r.tile)));
            }
        }
        if (spots.is_empty() || pinch && eco.state.recent_deliveries[1] < 30) && (pinch || kind == R::Gold && s.gold < 100)
            && let Some(home) = self.home
        {
            let mut nodes = turn.world.resources_in(Some(kind), around(home, 60));
            nodes.retain(|node| !self.bad_nodes.contains_key(&node.id));
            nodes.sort_by_key(|r| (distance_squared(home, r.tile), r.id));
            for r in nodes.into_iter().take(64) {
                if resource_access(turn.world, home, r.tile) {
                    spots.push((r, 0));
                    if spots.len() >= 12 { break; }
                }
            }
        }
        for _ in 0..short.min(3) {
            let candidate = villagers.iter().filter(|v| !busy.contains(&v.id())
                && (v.state.hunt_target.is_none() || pinch && s.food > 320)
                && v.state.carried.is_none_or(|c| c.amount <= 2 || pinch && wood < n / 4)
                && (v.idle() || (v.state.task != UnitTask::Farming && (!v.state.moving || pinch) && match v.state.gathering {
                    Some(R::Gold) => kind != R::Gold && (gold > ore + 1 || pinch),
                    Some(R::Wood) => kind != R::Wood && wood > timber + 1,
                    Some(R::Food) => s.food > 350 || (pinch && wood < n / 4),
                    Some(R::Stone) => stone > stone_goal, _ => false
                })))
                .flat_map(|v| spots.iter().map(move |(r, d)| (distance_squared(v.tile(), r.tile) + 3 * d + if v.idle() { 0 } else { 100 }, v.id(), r.id)))
                .min();
            let Some((score, unit, resource)) = candidate else { break };
            if score > 1600 && !pinch { break; }
            busy.insert(unit);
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
        ration: bool,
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
        let pending_fort = castle && count >= 46 && s.stone < turn.building_cost(BuildingKind::Castle).stone
            && unfortified_towns(buildings).next().is_some();
        let weights: [u8; 4] = match eco.age() {
            Age::Dark if advancing => [38, 48, 14, 0],
            Age::Dark if saving => [74, 26, 0, 0],
            Age::Dark if turn.world.seconds() >= 180 && s.food < 100
                && eco.state.recent_deliveries[0] < 30 => [28, 72, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            _ if farmless => [10, 41, 47, 2],
            _ if s.food > 2500 && s.gold < 1000 => [8, 36, 54, 2],
            Age::Feudal if !market && wood_short => [25, 62, 13, 0],
            _ if pending_fort && !wood_short => [39, 27, 21, 13],
            _ if dry_food && s.gold > 300 => [63, 26, 11, 0],
            _ if dry_gold && !wood_short => [43, 26, 31, 0],
            _ if wood_short => [39, 43, 18, 0],
            Age::Feudal if saving => [57, 27, 16, 0],
            Age::Feudal => [49, 35, 16, 0],
            _ if s.food < 380 && s.gold > 850 => [63, 30, 7, 0],
            _ if s.food > 1300 && s.gold < 450 => [30, 29, 39, 2],
            _ if s.wood > 1000 => [54, 10, 34, 2],
            _ => [47, 29, 22, 2],
        };
        let towns: Vec<_> = buildings.iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete()).collect();
        let training = castle && !saving && !ration && count < 200;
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
        let staffed = towns.iter().filter(|t| t.garrison().iter().any(|g| g.kind == UnitKind::Steward)).count();
        let empty: Vec<_> = towns.into_iter()
            .filter(|t| !t.garrison().iter().any(|g| g.kind == UnitKind::Steward)).collect();
        if empty.is_empty() {
            return;
        }
        let roaming = turn.world.my_units(Some(UnitKind::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle()) {
            if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), steward.tile()))
                && self.due("seat", turn.now, 5 * turn.hz)
            {
                self.send(turn, Order::Garrison { unit: steward.id(), building: town.id() }, Ask::Other("seat"));
            }
        } else if castle && !saving && !ration && roaming.is_empty()
            && count >= 95 && staffed * 65 <= count
            && !buildings.iter().any(|b| b.state.queued_units().any(|k| k == UnitKind::Steward))
            && let Some(town) = empty.iter().filter(|t| t.state.production_queue.len() < 3)
                .min_by_key(|t| (t.state.production_queue.len(), t.id()))
        {
            // One Steward leads at most a hundred: the next one is worth his thousand gold, and
            // in calm times it is laid aside for him part of the time.
            let cost = turn.unit_cost(UnitKind::Steward);
            let army = turn.world.my_units(None).iter().filter(|u| u.is_military()).count();
            let calm = army >= 60 + staffed * 20 && self.home_hit + 45 * turn.hz < turn.now
                && staffed < 3 && turn.world.seconds() % 180 < 100;
            if turn.has(aoe_sdk::Stockpile { food: cost.food + 100, ..cost }) && turn.pay(cost) {
                self.send(turn, Order::Train { building: town.id(), kind: UnitKind::Steward }, Ask::Other("new steward"));
            } else if calm {
                turn.bank.gold = turn.bank.gold.saturating_sub(cost.gold);
                turn.bank.food = turn.bank.food.saturating_sub(cost.food).max(turn.bank.food.min(225));
            }
        }
    }

    /// When a raid is killing workers, send the exposed workers to a quiet
    /// drop-off so the next wave still has an economy to return to.
    fn evacuate(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        enemies: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if self.worker_losses.len() < 2 || !self.due("evacuate", turn.now, 8 * turn.hz) {
            return;
        }
        let Some(&(_, struck)) = self.worker_losses.back() else { return };
        let raiders: Vec<_> = enemies.iter()
            .filter(|e| e.is_military() && near(e.tile(), struck, 20)).collect();
        if raiders.is_empty() { return; }
        let drops = buildings.iter().filter(|b| b.complete()
            && matches!(b.kind(), BuildingKind::TownCenter | BuildingKind::Mill | BuildingKind::LumberCamp))
            .map(Building::center).filter(|t| raiders.iter().all(|e| !near(e.tile(), *t, 19)));
        let goal = drops.min_by_key(|t| (distance_squared(*t, struck), *t))
            .unwrap_or_else(|| {
                let raider = raiders.iter().min_by_key(|e| distance_squared(e.tile(), home)).unwrap();
                super::toward(home, raider.tile(), -23)
            });
        let to = self.standable(turn.world, goal);
        let mut escapees: Vec<_> = villagers.iter()
            .filter(|v| !busy.contains(&v.id()) && near(v.tile(), struck, 14)
                && raiders.iter().any(|e| near(v.tile(), e.tile(), 10))
                && turn.world.land_reachable(v.tile(), to))
            .collect();
        escapees.sort_by_key(|v| (v.state.hp, distance_squared(v.tile(), struck), v.id()));
        for v in escapees.into_iter().take(14) {
            busy.insert(v.id());
            self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
        }
    }

    /// Workers choose a nearby shelter they can reach, and return to their old jobs when clear.
    fn shelter(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        threats: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        self.moving_to_shelter.retain(|_, until| *until > turn.now);
        busy.extend(self.moving_to_shelter.keys().copied());
        if !self.due("shelter sweep", turn.now, 4 * turn.hz) {
            return;
        }
        let raiders: Vec<_> = threats.iter().filter(|e| e.alive() && e.is_military()).collect();
        let recent_hit = self.home_hit > 0 && turn.now < self.home_hit + 10 * turn.hz;
        let home_raid = raiders.iter().filter(|e| near(e.tile(), home, 16)).count();
        let guard = turn.world.my_units(None).iter()
            .filter(|u| u.alive() && u.is_military() && near(u.tile(), home, 20)).count();
        if !self.belled && recent_hit && home_raid >= 4 && guard * 2 < home_raid
            && let Some(town) = buildings.iter()
                .find(|b| b.kind() == BuildingKind::TownCenter && b.complete() && near(b.center(), home, 4))
        {
            self.send(turn, Order::TownBell { building: town.id() }, Ask::Other("bell"));
            for v in villagers.iter().filter(|v| near(v.tile(), home, 25)) {
                self.moving_to_shelter.insert(v.id(), turn.now + 12 * turn.hz);
                busy.insert(v.id());
            }
            self.belled = true;
            self.bell_at = turn.now;
            return;
        }
        let mut planned: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let forts: Vec<_> = buildings.iter().filter(|b| b.complete() && matches!(b.kind(),
            BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::WatchTower
                | BuildingKind::GuardTower | BuildingKind::Keep)).collect();
        for v in villagers.iter().filter(|v| v.alive()) {
            if busy.contains(&v.id()) || (self.belled && near(v.tile(), home, 25))
                || !raiders.iter().any(|e| near(e.tile(), v.tile(), 6))
                || (guard >= 2 * home_raid && near(v.tile(), home, 10) && v.health() > 0.6)
            {
                continue;
            }
            let shelter = forts.iter().filter(|b| near(b.center(), v.tile(), 13))
                .filter(|b| {
                    let free = usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len());
                    planned.get(&b.id()).map_or(0, Vec::len) < free.min(8)
                        && turn.world.land_reachable(v.tile(), b.center())
                }).min_by_key(|b| (distance_squared(b.center(), v.tile()), b.id()));
            if let Some(b) = shelter {
                planned.entry(b.id()).or_default().push(v.id());
                self.moving_to_shelter.insert(v.id(), turn.now + 12 * turn.hz);
                busy.insert(v.id());
            }
        }
        for (building, units) in planned {
            self.send(turn, Order::GarrisonSelection { units, building }, Ask::Other("shelter workers"));
        }
        let home_safe = home_raid < 2 || guard >= home_raid + 3;
        let can_leave = turn.now >= self.bell_at + 12 * turn.hz;
        for fort in forts {
            let at_home = near(fort.center(), home, 15);
            let safe = !raiders.iter().any(|e| near(e.tile(), fort.center(), 12));
            // Only a hit near this shelter keeps its door shut: fifteen Villagers once sat out
            // thirteen minutes in a quiet town because camps elsewhere were under attack.
            let struck = recent_hit && self.hit_tile.is_none_or(|t| near(t, fort.center(), 16));
            if (safe && !struck || at_home && can_leave && home_safe)
                && fort.garrison().iter().any(|g| g.kind == UnitKind::Villager)
            {
                self.send(turn, Order::BackToWork { building: fort.id() }, Ask::Other("back to work"));
            }
        }
        if can_leave && home_safe {
            self.belled = false;
        }
    }

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], saving: bool) {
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
        // What is laid aside for something else is not for sale.
        let s = turn.bank;
        let prices = eco.market_prices();
        let building = market.id();
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let castle_ready = saving && s.food >= 750 && s.gold >= 190;
        let food_goal = if eco.age() == Age::Feudal && (farmless || saving) { 800 } else { 350 };
        let emergency_wood = s.wood < 90 && eco.state.recent_deliveries[1] < 65;
        let gold_floor = if emergency_wood { 0 } else if eco.age() == Age::Feudal { 210 } else { 100 };
        let scarce_food = farmless || eco.state.recent_deliveries[0] < 130 || s.food < 110;
        let fee = if eco.has_researched(Tech::Guilds) { 115 } else { 130 };
        let price = |base| u32::from(base) * fee / 100;
        let rebuild = towns == 0 && eco.age() >= Age::Castle;
        let castle_stone = turn.building_cost(BuildingKind::Castle).stone;
        let forts = buildings.iter().filter(|b| b.kind() == BuildingKind::Castle).count();
        let exposed = towns >= 2 && forts < towns
            && turn.world.my_units(Some(UnitKind::Villager)).len() >= 55;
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
        let buy = if s.wood < 130 && s.gold >= price(prices.wood) + gold_floor && !castle_ready {
            Some((TradeResource::Wood, price(prices.wood)))
        } else if s.food < food_goal && scarce_food && !castle_ready
            && s.gold >= price(prices.food) + gold_floor
        {
            Some((TradeResource::Food, price(prices.food)))
        } else if (s.stone < 100 && towns < 5 && s.gold > price(prices.stone) + if towns < 2 { 20 } else if towns < 4 { 90 } else { 250 }
            || s.stone < 140 && self.funding_crossing(turn) && s.gold > price(prices.stone) + 65
            || s.stone < castle_stone && exposed && s.gold > price(prices.stone)
                    + if forts == 0 { 350 } else { 700 })
            && eco.age() >= Age::Castle
        {
            Some((TradeResource::Stone, price(prices.stone)))
        } else {
            None
        };
        let order = if let Some((resource, price)) = buy {
            turn.bank.gold = turn.bank.gold.saturating_sub(price);
            Some(Order::MarketBuy { building, resource })
        } else if s.wood > (if farmless || s.gold < 130 { 350 } else { 850 })
            && s.gold < 900 && prices.wood >= 20
        {
            turn.bank.wood = turn.bank.wood.saturating_sub(100);
            Some(Order::MarketSell { building, resource: TradeResource::Wood })
        } else if s.stone >= 200 && (emergency_wood && towns > 0 && s.gold < price(prices.wood)
            || eco.age() == Age::Feudal && s.gold < 410 && (farmless || emergency_wood)
                && (self.home_hit == 0 || turn.now > self.home_hit + 25 * turn.hz))
        {
            turn.bank.stone = turn.bank.stone.saturating_sub(100);
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if !castle_ready && ((s.food > 1500 || s.food > 420 && emergency_wood
            || s.food > 650 && eco.state.recent_deliveries[0] > 420)
            && s.gold < 350 && prices.food > 30 || s.food > 3000 && s.gold < 3000)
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

    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
        count: usize,
        school: BuildingKind,
        exposed: bool,
        owed: usize,
    ) {
        let world = turn.world;
        let short = soldiers < owed;
        let pick = |building: BuildingKind, line: UnitKind| {
            let options = match world.civilisation() {
                Some(c) => c.training_options(building, eco.age(), &turn.researched),
                None => rules::training_options(building, eco.age(), &turn.researched),
            };
            options.into_iter().find(|k| rules::unit_profile(*k).line == line)
        };
        let dark = eco.age() == Age::Dark;
        let castle = eco.age() >= Age::Castle;
        let home = self.home.unwrap_or(TileCoord::new(0, 0));
        let mut lines = BTreeMap::<u16, usize>::new();
        for kind in world.my_units(None).iter().filter(|u| u.is_military()).map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            *lines.entry(rules::unit_profile(kind).line as u16).or_insert(0) += 1;
        }
        let count_line = |line: UnitKind| lines.get(&(line as u16)).copied().unwrap_or(0);
        let threats = world.visible_enemies();
        let raiders = threats.iter().filter(|e| e.is_military() && near(e.tile(), home, 38)).count();
        let [recent_riders, recent_bows, recent_spears] = self.enemy_mix(turn, home);
        let antirider = recent_spears.max(threats.iter().filter(|e| e.is_military()
            && rules::unit_profile(e.kind()).line == UnitKind::Spearman).count());
        let cavalry = recent_riders.max(threats.iter().filter(|e| e.is_military()
            && rules::unit_counter_bonus(UnitKind::Spearman, e.kind()) > 5).count());
        let ranged = recent_bows.max(threats.iter().filter(|e| e.is_military()
            && rules::unit_profile(e.kind()).range >= 3).count());
        let spear_goal = (cavalry * 3 / 4 + 3).min(80);
        let bow_goal = if !castle {
            let screen = if exposed { 13 } else if school == BuildingKind::ArcheryRange { 10 } else { 6 };
            screen.max(raiders.min(20)).max(owed * 2 / 3)
        } else if school == BuildingKind::ArcheryRange {
            usize::MAX
        } else {
            (soldiers / 6 + antirider / 2).clamp(6, 32)
        };
        let bow = pick(BuildingKind::ArcheryRange, UnitKind::Archer);
        let knight = pick(BuildingKind::Stable, UnitKind::Knight);
        let light = pick(BuildingKind::Stable, UnitKind::Scout);
        let ram = pick(BuildingKind::SiegeWorkshop, UnitKind::BatteringRam);
        let skirm = pick(BuildingKind::ArcheryRange, UnitKind::Skirmisher);
        let spear = pick(BuildingKind::Barracks, if dark { UnitKind::Militia } else { UnitKind::Spearman });
        let galley = [UnitKind::Galley, UnitKind::FireGalley]
            .into_iter().find_map(|line| pick(BuildingKind::Dock, line));
        let fish = pick(BuildingKind::Dock, UnitKind::FishingShip);
        let fleet = world.my_units(Some(UnitKind::FishingShip)).len();
        let farms = buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && b.complete()).count();
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let fish_goal = if farmless { 10 } else if farms < count / 4 { 4 } else { 0 };
        let fish_needed = fleet < fish_goal && turn.bank.wood > 180
            && buildings.iter().filter(|b| b.kind() == BuildingKind::Dock && b.complete())
                .any(|b| world.resources_in(Some(ResourceKind::Food), around(b.center(), 22))
                    .iter().any(|n| world.known_water(n.tile)));
        let naval_target = self.known.values().any(|k| k.kind == BuildingKind::Dock);
        let warships = world.my_units(None).iter().filter(|u| u.is_military() && rules::unit_profile(u.kind()).naval).count();
        let crowded = eco.state.food_upkeep_shortage;
        let reserves = castle && eco.stockpile().food >= 700 && eco.stockpile().wood >= 250;
        let upkeep = (soldiers as u32).saturating_mul(2).min(350);
        let food_held = upkeep.min(turn.bank.food);
        turn.bank.food -= food_held;
        let mut room = eco.free_population() as usize;
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| {
            let urgent = b.kind() == BuildingKind::Barracks
                && cavalry >= 5 && count_line(UnitKind::Spearman) < spear_goal;
            (b.state.production_queue.len(), !urgent, b.kind() != school, b.id())
        });
        for b in makers {
            let of_line = |line: UnitKind| lines.get(&(line as u16)).copied().unwrap_or(0);
            let queue = b.state.production_queue.len();
            // Let independent schools all start work before filling their queues.
            let deep = if turn.bank.food > 1200 && (turn.bank.gold > 650 || turn.bank.food > 2200) { 5 } else { 1 };
            if room == 0 || queue >= deep {
                continue;
            }
            let kind = match b.kind() {
                BuildingKind::SiegeWorkshop if of_line(UnitKind::BatteringRam) < (soldiers / 18 + 2).min(10)
                    && soldiers >= 9 => ram,
                BuildingKind::Dock if fish_needed => fish,
                BuildingKind::Dock if naval_target && soldiers >= 28 && warships < 8 && turn.bank.wood > 260 => galley,
                _ if crowded => None,
                BuildingKind::Stable if castle => {
                    let gold_short = knight.is_none_or(|k| turn.bank.gold < turn.unit_cost(k).gold);
                    // Light riders die by the hundred for nothing; they only turn a food glut
                    // into soldiers.
                    if gold_short && turn.bank.food >= 275 && eco.state.recent_deliveries[0] >= 175
                        && (of_line(UnitKind::Scout) < soldiers / 6 + 8 || turn.bank.food > 950)
                    {
                        light.or(knight)
                    } else {
                        knight
                    }
                },
                BuildingKind::Barracks if castle && turn.bank.food >= 360
                    && (eco.stockpile().food > 1800 || school == BuildingKind::ArcheryRange
                        && turn.bank.gold < 95 && of_line(UnitKind::Spearman) < soldiers / 3 + count / 4) => spear,
                BuildingKind::ArcheryRange
                    if (ranged >= 4 || turn.bank.gold < 45)
                        && of_line(UnitKind::Skirmisher) < (ranged / 2 + 3
                            + if reserves && turn.bank.gold < 45 { soldiers / 3 + count / 3 }
                            else if short { owed / 2 }
                            else if castle && turn.bank.gold < 45 { soldiers / 2 + 5 }
                            else { 0 }).min(300)
                            => skirm.or(bow),
                BuildingKind::ArcheryRange if of_line(UnitKind::Archer) < bow_goal => bow.or(skirm),
                BuildingKind::Barracks if castle && (short || turn.bank.wood > 600)
                    && of_line(UnitKind::Spearman) < (soldiers / 4).max(owed / 3) => spear,
                BuildingKind::Barracks if (raiders >= 2 && soldiers < raiders + 4
                        || cavalry >= 5 || exposed && !castle && turn.bank.food >= 80)
                    && of_line(UnitKind::Spearman) + of_line(UnitKind::Militia) < spear_goal
                    && (!dark || raiders >= 4) => spear,
                _ => None,
            };
            if let Some(kind) = kind && turn.pay(turn.unit_cost(kind)) {
                room -= 1;
                *lines.entry(rules::unit_profile(kind).line as u16).or_insert(0) += 1;
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("soldier"));
            }
        }
        turn.bank.food += food_held;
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
    ) {
        let [near_riders, near_bows, _] = self.home.map_or([0; 3], |home| self.enemy_mix(turn, home));
        let civ = turn.world.civilisation();
        let rows = civ.map_or_else(
            || self.table.get_or_insert_with(rules::technologies).as_slice(),
            |c| c.technologies(),
        );
        let army = turn.world.my_units(None);
        let line_count = |line| army.iter().filter(|u| u.is_military() && rules::unit_profile(u.kind()).line == line).count();
        let counter_studies = [
            (Tech::Pikeman, UnitKind::Spearman),
            (Tech::Halberdier, UnitKind::Spearman),
            (Tech::EliteSkirmisher, UnitKind::Skirmisher),
        ];
        let upgrade_due = |tech| match tech {
            Tech::Pikeman | Tech::Halberdier => near_riders >= 6 && line_count(UnitKind::Spearman) >= 4,
            Tech::EliteSkirmisher => near_bows >= 8 && line_count(UnitKind::Skirmisher) >= 4,
            _ => false,
        };
        let upgrades: Vec<Tech> = if riders && eco.age() >= Age::Castle {
            RIDERS.into_iter().filter(|tech| !matches!(tech, Tech::LightCavalry | Tech::Hussar)
                || army.iter().filter(|u| rules::unit_profile(u.kind()).line == UnitKind::Scout).count() >= 5)
                .chain(BOWS).collect()
        } else {
            BOWS.into_iter().collect()
        };
        let ranked = counter_studies.iter().map(|(tech, _)| *tech).filter(|tech| upgrade_due(*tech))
            .chain(ECONOMY.into_iter().filter(|t| count >= 45 && !saving && soldiers >= 12
                && matches!(t, Tech::DoubleBitAxe | Tech::HorseCollar | Tech::BowSaw | Tech::Wheelbarrow
                    | Tech::HeavyPlow | Tech::GoldMining | Tech::HandCart)))
            // Ten Knights with four upgrades are fewer than twenty Knights.
            .chain(upgrades.into_iter().filter(|t| soldiers >= 14
                || soldiers >= 5 && matches!(t, Tech::Fletching | Tech::Crossbowman)))
            .chain(counter_studies.into_iter()
                .filter(|(tech, line)| !upgrade_due(*tech) && line_count(*line) >= 5)
                .map(|(tech, _)| tech))
            .chain(ECONOMY.into_iter().filter(|_| count >= 17 && !saving))
            .chain([Tech::CappedRam, Tech::SiegeRam].into_iter().filter(|_| soldiers >= 18));
        for tech in ranked {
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
            if saving && !upgrade_due(tech)
                && !matches!(tech, Tech::Crossbowman | Tech::Cavalier | Tech::Arbalester) {
                continue;
            }
            let Some(place) = buildings.iter()
                .filter(|b| b.kind() == row.building && b.complete() && (b.state.production_queue.is_empty()
                    || count > 60 && b.state.production_queue.len() <= 2))
                .min_by_key(|b| (b.state.production_queue.len(), b.id()))
            else { continue };
            let cost = turn.tech_cost(tech);
            if turn.pay(cost) {
                self.send(turn, Order::Research { building: place.id(), tech }, Ask::Study(tech));
                break;
            }
            let flow = eco.state.recent_deliveries;
            // The parent bought Cavaliers 25 minutes after its Imperial Age, because every coin
            // went into the next rider. A real army lays its upgrades aside for three minutes.
            let army_grown = soldiers >= 45;
            let minutes = if army_grown { 3 } else { 1 };
            let near_price = u64::from(cost.food.saturating_sub(turn.bank.food)) <= flow[0] * minutes
                && u64::from(cost.wood.saturating_sub(turn.bank.wood)) <= flow[1] * minutes
                && u64::from(cost.gold.saturating_sub(turn.bank.gold)) <= flow[2] * minutes;
            if near_price && (upgrade_due(tech)
                || army_grown && matches!(tech, Tech::ChainBardingArmor | Tech::PlateBardingArmor
                    | Tech::IronCasting | Tech::BlastFurnace | Tech::BodkinArrow | Tech::Bracer
                    | Tech::Bloodlines | Tech::Wheelbarrow | Tech::HandCart | Tech::BowSaw | Tech::HeavyPlow)
                || matches!(tech, Tech::Crossbowman | Tech::Cavalier | Tech::Fletching | Tech::Arbalester))
            {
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
        for b in buildings.iter().filter(|b| !b.complete() && b.kind() != BuildingKind::FishTrap) {
            let at = b.state.progress_permille;
            let since = self.progress.get(&b.id()).filter(|(old, _)| *old == at)
                .map_or(turn.now, |(_, tick)| *tick);
            progress.insert(b.id(), (at, since));
            if turn.now < since + 12 * turn.hz {
                continue;
            }
            if at <= 50 && turn.now >= since + 100 * turn.hz
                && matches!(b.kind(), BuildingKind::LumberCamp | BuildingKind::MiningCamp)
            {
                self.bad_sites.push((b.footprint().min, turn.now + 180 * turn.hz));
                self.send(turn, Order::CancelConstruction { building: b.id() }, Ask::Other("move stalled camp"));
                continue;
            }
            if let Some(v) = villagers.iter()
                .filter(|v| available(v, busy) && turn.world.land_reachable(v.tile(), b.center()))
                .min_by_key(|v| work_distance(v, b.center()))
            {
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
        if let Some(t) = self.town_plot
            && !matches!(kind, BuildingKind::TownCenter | BuildingKind::Castle)
            && radius < 50
        {
            for y in t.y - h..=t.y + BuildingKind::TownCenter.depth() {
                for x in t.x - w..=t.x + BuildingKind::TownCenter.side() {
                    avoid.push(TileCoord::new(x, y));
                }
            }
        }
        for plot in &turn.planned_sites {
            for y in (plot.min.y - h)..=plot.max.y {
                for x in (plot.min.x - w)..=plot.max.x {
                    avoid.push(TileCoord::new(x, y));
                }
            }
        }
        for (reach, space) in layers {
            // On broken ground the nearest dozen places lie behind a cliff: four tries left a
            // realm with three Villagers and no House for good.
            for _ in 0..24 {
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
    pub(super) fn build(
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
        let found = self.site(turn, kind, at, radius, lead.tile()).or_else(|| {
            // Cramped ground: anywhere on the explored land of the first town will do, but a
            // colony is never moved back there.
            let home = self.home.filter(|h| near(*h, at, 55))?;
            let town = kind == BuildingKind::TownCenter && self.trek.is_none();
            let must = matches!(kind, BuildingKind::House | BuildingKind::Barracks | BuildingKind::Stable
                | BuildingKind::ArcheryRange | BuildingKind::Market | BuildingKind::Blacksmith
                | BuildingKind::SiegeWorkshop | BuildingKind::University);
            let pivot = if town { self.town_plot.unwrap_or(home) } else { home };
            (town || must).then(|| self.site(turn, kind, pivot, 58, lead.tile())).flatten()
        });
        let Some((origin, approach)) = found else {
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
                        && !self.bad_target(a.id) && world.land_reachable(home, at)
                        && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 14))
                            || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
                })
                .collect();
            let shepherds = villagers
                .iter()
                .filter(|v| v.state.hunt_target.is_some())
                .count();
            // Without a House the Steward needs free hands to find a place for one himself.
            let homeless = villagers.len() >= 3 && world.seconds() > 40
                && !buildings.iter().any(|b| b.kind() == BuildingKind::House);
            let wanted = if homeless { 1 } else if villagers.len() < 5 { 3 } else { 6 }.min(herd.len() * 5);
            if homeless && shepherds > 1 && self.due("free hands", turn.now, 20 * turn.hz) {
                for v in villagers.iter().filter(|v| v.state.hunt_target.is_some()).skip(1).take(2) {
                    self.send(turn, Order::Stop { unit: v.id() }, Ask::Other("free hands"));
                }
            }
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
        // One Steward adopts a hundred at most; beyond that somebody else must find them work.
        if seated && villagers.len() < 75 {
            let towns = buildings.iter().filter(|b| b.kind() == BuildingKind::TownCenter)
                .filter(|b| b.garrison().iter().any(|g| g.steward.is_some())).collect::<Vec<_>>();
            idle.retain(|v| !towns.iter().any(|t| near(t.center(), v.tile(), 30)));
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
                    && turn.world.land_reachable(home, a.position.tile_floor())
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

fn resource_access(world: &aoe_sdk::World, from: TileCoord, node: TileCoord) -> bool {
    [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().any(|(dx, dy)| {
        world.land_reachable(from, TileCoord::new(node.x + dx, node.y + dy))
    })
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
