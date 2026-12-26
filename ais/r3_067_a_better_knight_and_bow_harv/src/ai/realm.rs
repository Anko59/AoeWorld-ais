//! The realm: the Steward's weights, the straight road to the Castle Age, Town Centers, Stables,
//! research and Knights. Steward and hunting code grew out of `r1_000_feudal_archers`.
use super::{Ai, Ask, HuntParty, Known, Turn, around, near};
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
const BOWS: [Tech; 9] = [
    Tech::Fletching, Tech::Crossbowman, Tech::BodkinArrow, Tech::PaddedArcherArmor,
    Tech::Arbalester, Tech::Bracer, Tech::Ballistics, Tech::LeatherArcherArmor, Tech::Chemistry,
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
        // Empty fields are an immediate famine, not an idle-work problem.  Reclaim them
        // before construction or the Steward can give these hands another job.
        self.recover_farms(turn, eco, &villagers, &buildings, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
        self.stage_hunt(turn, eco, home, &villagers, &mut busy);
        let threats = world.visible_enemies();
        // The first Town Center is not necessarily the one under attack.  Plan the
        // guard and tower for the most threatened of all our towns.
        let (alarm, threatened_town, enemy_side) = buildings.iter()
            .filter(|b| b.complete() && b.kind() == BuildingKind::TownCenter)
            .map(|town| {
                let at = town.center();
                let raiders = threats.iter().filter(|e| e.is_military() && near(e.tile(), at, 34));
                let nearest = raiders.clone().min_by_key(|e| (distance_squared(at, e.tile()), e.id())).map(Unit::tile);
                (raiders.count(), at, nearest)
            })
            .max_by_key(|(n, at, _)| (*n, std::cmp::Reverse(distance_squared(*at, home))))
            .unwrap_or((0, home, None));
        self.evacuate(turn, threatened_town, &villagers, &buildings, &threats, &mut busy);
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let established = done(BuildingKind::Market) > 0 && done(BuildingKind::Blacksmith) > 0;
        let contested = alarm >= 3 || self.known.values().any(|k| {
            matches!(k.kind, BuildingKind::Barracks | BuildingKind::ArcheryRange | BuildingKind::Stable)
                && near(k.center(), threatened_town, 65)
        });
        let bow_screen = done(BuildingKind::ArcheryRange) > 0 && soldiers >= 8;
        // Do not buy a Castle with the last food while the Feudal screen is still tiny.
        let secure = castle || bow_screen
            || (established && count >= 29 && soldiers >= 10 && (alarm < 3 || turn.bank.food >= 950));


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
            Age::Castle if count >= 80 && soldiers >= 45 && alarm <= soldiers / 2 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|tech| {
            ready(*tech) && !studying(*tech) && !self.bad_techs.contains_key(&(*tech as u8))
        });
        let saving = next_age.is_some();
        self.steward(turn, eco, &buildings, advancing, saving, count);
        if !dark {
            self.trade(turn, eco, &buildings, saving);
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
            _ => (150 + 30 * grown.saturating_sub(2)).min(230),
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
                let far = turn.bank.food * 2 < cost.food && count < CASTLE_AT + 6;
                if !far {
                    turn.save(cost);
                    continue;
                }
            }
            let fund_defence = castle && riders && alarm >= 3 && soldiers < alarm + 8
                && done(BuildingKind::Stable) > 0 && turn.bank.gold >= 80;
            if queue < 1 + usize::from(turn.bank.food > 150 && !saving)
                && (!fund_defence || turn.bank.food >= 125)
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

        // An owed army gets first claim on each new log.  Otherwise fields and Houses
        // can keep every Range empty while thousands of food pile up (a recorded FFA20 loss).
        let mut trained = false;
        let army_owed = soldiers < (count / 3).clamp(10, 80)
            || (eco.stockpile().food > 1200 && soldiers < 40);
        if !dark && army_owed {
            self.study(turn, eco, &buildings, count, soldiers, riders, saving);
            self.train(turn, eco, &buildings, soldiers, count, school);
            trained = true;
        }

        // --- Buildings the Steward does not plan, the most wanted first.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        if (count >= 6 && eco.state.recent_deliveries[0] < 35 && eco.stockpile().food < 100)
            || (eco.free_population() == 0 && self.no_site.get(&BuildingKind::House)
                .is_some_and(|until| *until > turn.now))
        {
            self.open_ground(turn, home, &villagers, &buildings, &mut busy);
        }
        if total(BuildingKind::TownCenter) == 0 && castle {
            self.build(turn, BuildingKind::TownCenter, home, 24, 8, &villagers, &mut busy);
        }
        let weak_wood = eco.state.recent_deliveries[1] < 70 && eco.stockpile().wood < 175;
        if total(BuildingKind::LumberCamp) == 0
            || (weak_wood && count >= 14 && self.due("wood recovery", turn.now, 40 * turn.hz))
        {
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
        let farms = total(BuildingKind::Farm);
        let low_food_flow = eco.state.recent_deliveries[0] < (count as u64 * 8).max(85);
        let food_crisis = eco.stockpile().food < 155 && low_food_flow;
        let seed_goal = if dark || !established { count / 4 } else { count * 2 / 5 };
        let need_seed = !farmless && count >= 9 && farms < seed_goal.min(24)
            && done(BuildingKind::Mill) > 0 && farms < done(BuildingKind::Farm) + 2;
        if need_seed && food_crisis && self.due("seed", turn.now, 10 * turn.hz) {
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
            if total(BuildingKind::MiningCamp) == 0
                && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, BuildingKind::MiningCamp, gold.tile, 5, 2, &villagers, &mut busy);
            }
        }
        if !dark {
            let watch_side = enemy_side.filter(|_| alarm >= 2).or_else(|| {
                self.known.values().filter(|k| matches!(k.kind,
                    BuildingKind::Barracks | BuildingKind::ArcheryRange | BuildingKind::Stable)
                    && near(k.center(), threatened_town, 65))
                    .min_by_key(|k| distance_squared(k.center(), threatened_town)).map(Known::center)
            });
            if let Some(raid) = watch_side
                && total(BuildingKind::WatchTower) == 0 && total(BuildingKind::GuardTower) == 0
            {
                let post = super::toward(threatened_town, raid, 8);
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
            if castle || studying(Tech::CastleAge) {
                if total(school) < 2 && total(school) == done(school) {
                    self.build(turn, school, home, 25, 3, &villagers, &mut busy);
                }
            }
        }
        // Housing comes after camps and production: a full Town Center is recoverable,
        // but an empty Range with no wood is a lost game.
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
        if count >= 20 && self.due("new camps", turn.now, 24 * turn.hz) {
            self.new_camps(turn, eco, home, &villagers, &buildings, &mut busy);
        }
        if castle {
            let towns = total(BuildingKind::TownCenter);
            let schools = total(school);
            if towns < 5 && towns == done(BuildingKind::TownCenter) && count >= 26
                && (towns < 2 && (!contested || soldiers >= 18 || total(BuildingKind::WatchTower) > 0)
                    || towns >= 2 && soldiers >= 16 && count >= 24 * towns
                    && soldiers * 2 >= count && alarm < 4 && self.worker_losses.len() < 3)
            {
                // build() reserves the whole price; waiting for a stone pile here used to
                // leave a rich realm permanently on one or two Town Centers.
                let at = self.new_town(turn, home, towns, enemy_side);
                self.build(turn, BuildingKind::TownCenter, at, 12, 7, &villagers, &mut busy);
            }
            if total(BuildingKind::SiegeWorkshop) == 0 && soldiers >= 10 {
                self.build(turn, BuildingKind::SiegeWorkshop, home, 25, 3, &villagers, &mut busy);
            }
            let mounted_near = self.known.values().any(|k| k.kind == BuildingKind::Stable
                && near(k.center(), home, 75));
            if mounted_near && total(BuildingKind::Barracks) < 3
                && total(BuildingKind::Barracks) == done(BuildingKind::Barracks)
                && turn.bank.wood >= 180
            {
                self.build(turn, BuildingKind::Barracks, home, 28, 4, &villagers, &mut busy);
            }
            let want = (count / 11).clamp(2, 12);
            if schools < want && schools == done(school) && schools >= 2
                && (schools <= soldiers / 5 + 2 || turn.bank.food >= 500)
                && turn.bank.wood >= 240
            {
                self.build(turn, school, home, 30, 3, &villagers, &mut busy);
            }
            let rich = turn.bank.wood >= 700 && turn.bank.food >= 900;
            if riders && soldiers >= 8 && (total(BuildingKind::ArcheryRange) < 3
                || (rich || turn.bank.wood >= 300) && total(BuildingKind::ArcheryRange) < (count / 14).min(12))
                && total(BuildingKind::ArcheryRange) == done(BuildingKind::ArcheryRange)
            {
                self.build(turn, BuildingKind::ArcheryRange, home, 30, 3, &villagers, &mut busy);
            }
            if eco.stockpile().food > 2500 && turn.bank.wood >= 400 && total(BuildingKind::Barracks) < 4
                && total(BuildingKind::Barracks) == done(BuildingKind::Barracks)
            {
                self.build(turn, BuildingKind::Barracks, home, 30, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::SiegeWorkshop) == 1 && count >= 90 {
                self.build(turn, BuildingKind::SiegeWorkshop, home, 30, 3, &villagers, &mut busy);
            }
            if towns >= 2 && count >= 65 && soldiers >= 20 && total(BuildingKind::Castle) <= towns.min(3)
                && total(BuildingKind::Castle) == done(BuildingKind::Castle)
                && turn.has(turn.building_cost(BuildingKind::Castle))
            {
                let approach = enemy_side.or_else(|| self.known.values()
                    .filter(|k| k.kind == BuildingKind::TownCenter)
                    .map(|k| k.center()).min_by_key(|t| distance_squared(*t, home)));
                let at = approach.map_or(home, |t| super::toward(home, t, 14));
                self.build(turn, BuildingKind::Castle, at, 12, 6, &villagers, &mut busy);
            }
            if total(BuildingKind::University) == 0 && count >= 55 && soldiers >= 20 {
                self.build(turn, BuildingKind::University, home, 26, 3, &villagers, &mut busy);
            }
        }

        if !trained {
            if !dark {
                self.study(turn, eco, &buildings, count, soldiers, riders, saving);
            }
            self.train(turn, eco, &buildings, soldiers, count, school);
        }
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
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
        let spare = workers.iter().filter(|v| v.idle()).count();
        let (kind, camp) = if (stock.wood < 450 || spare > 12) && income[1] < n * 5 {
            (R::Wood, BuildingKind::LumberCamp)
        } else if stock.gold < 340 && income[2] < n * 3 && eco.age() != Age::Dark {
            (R::Gold, BuildingKind::MiningCamp)
        } else { return };
        let existing: Vec<_> = buildings.iter().filter(|b| b.kind() == camp || b.kind() == BuildingKind::TownCenter).collect();
        if existing.iter().any(|b| !b.complete()) || (turn.bank.wood < 100 && kind != R::Wood) { return; }
        let enemies = turn.world.visible_enemies();
        let mut patches = BTreeMap::new();
        for r in turn.world.resources_in(Some(kind), around(home, 125)) {
            if self.bad_nodes.contains_key(&r.id) || existing.iter().any(|b| near(b.center(), r.tile, 8)) { continue; }
            let key = (r.tile.x / 6, r.tile.y / 6);
            let (total, nearest) = patches.entry(key).or_insert((0u32, r.tile));
            *total += u32::from(r.remaining);
            if distance_squared(r.tile, home) < distance_squared(*nearest, home) { *nearest = r.tile; }
        }
        let mut sites: Vec<_> = patches.values().copied().filter(|(amount, _)| *amount >= 400).collect();
        sites.sort_by_key(|(amount, at)| (distance_squared(*at, home) - i64::from(*amount).min(1800) / 5, *at));
        for (_, at) in sites.into_iter().take(16) {
            if enemies.iter().any(|u| near(u.tile(), at, 15)) || self.known.values().any(|b| near(b.center(), at, 18)) { continue; }
            let edge = self.standable(turn.world, at);
            if !turn.world.land_reachable(home, edge) { continue; }
            self.build(turn, camp, edge, 5, 4, workers, busy);
            break;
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
        let pinch = s.wood < 200 && eco.state.recent_deliveries[1] < (n * 4) as u64;
        let (kind, short) = if wood < timber && (pinch || wood + 2 < timber || gold >= ore) {
            (R::Wood, timber - wood)
        } else if gold < ore {
            (R::Gold, ore - gold)
        } else { return };
        let camp = if kind == R::Wood { BuildingKind::LumberCamp } else { BuildingKind::MiningCamp };
        let mut spots = Vec::new();
        for b in buildings.iter().filter(|b| b.complete() && (b.kind() == camp || b.kind() == BuildingKind::TownCenter)).take(15) {
            let at = b.center();
            let mut nodes = turn.world.resources_in(Some(kind), around(at, 9));
            nodes.retain(|r| !self.bad_nodes.contains_key(&r.id));
            nodes.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
            for r in nodes.into_iter().take(4) {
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
                if turn.world.land_reachable(home, super::toward(r.tile, home, 2)) {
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
                    Some(R::Stone) => s.stone >= 100, _ => false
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
        world.resources_in(Some(ResourceKind::Wood), around(home, 90))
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
            _ => [47, 29, 22, 2],
        };
        let towns: Vec<_> = buildings.iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete()).collect();
        let training = castle && !saving && count < 200;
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
        if self.worker_losses.len() < 4 || !self.due("evacuate", turn.now, 8 * turn.hz) {
            return;
        }
        let Some(&(_, struck)) = self.worker_losses.back() else { return };
        let raiders: Vec<_> = enemies.iter()
            .filter(|e| e.is_military() && near(e.tile(), struck, 20)).collect();
        if raiders.len() < 4 { return; }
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

    /// Ring every threatened town, not just the first one on the building list.
    fn shelter(&mut self, turn: &mut Turn<'_>, _home: TileCoord, buildings: &[Building]) {
        let enemies = turn.world.visible_enemies();
        let soldiers = turn.world.my_units(None);
        let towns: Vec<_> = buildings.iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete()).collect();
        let mut endangered = false;
        let mut quiet = true;
        let mut alarms = Vec::new();
        for town in &towns {
            let at = town.center();
            let raiders = enemies.iter().filter(|e| e.is_military() && near(e.tile(), at, 22)).count();
            let guards = soldiers.iter().filter(|u| u.is_military() && near(u.tile(), at, 26)).count();
            let hit = self.hit_tile.is_some_and(|t| near(t, at, 35))
                && self.home_hit > 0 && turn.now < self.home_hit + 8 * turn.hz;
            quiet &= raiders < 2;
            if raiders >= 3 && guards < raiders && (hit || raiders >= 6) {
                endangered = true;
                alarms.push(town.id());
            }
        }
        if endangered {
            if !self.belled && self.due("bell", turn.now, 35 * turn.hz) {
                for building in alarms {
                    self.send(turn, Order::TownBell { building }, Ask::Other("bell"));
                }
            }
            self.belled = true;
            self.bell_at = turn.now;
        } else if self.belled && (quiet || turn.now >= self.bell_at + 40 * turn.hz)
            && self.due("work", turn.now, 6 * turn.hz)
        {
            let inside: Vec<EntityId> = buildings.iter()
                .filter(|b| b.garrison().iter().any(|g| g.kind == UnitKind::Villager))
                .map(Building::id).collect();
            for building in inside {
                self.send(turn, Order::BackToWork { building }, Ask::Other("back to work"));
            }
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
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let building = market.id();
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let castle_ready = saving && s.food >= 750 && s.gold >= 190;
        let food_goal = if eco.age() == Age::Feudal && (farmless || saving) { 800 } else { 350 };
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
        let buy = if s.wood < 130 && s.gold >= price(prices.wood) + gold_floor && !castle_ready {
            Some((TradeResource::Wood, price(prices.wood)))
        } else if s.food < food_goal && scarce_food && !castle_ready
            && s.gold >= price(prices.food) + gold_floor
        {
            Some((TradeResource::Food, price(prices.food)))
        } else if s.stone < 140 && towns < 5 && eco.age() >= Age::Castle
            && s.gold > price(prices.stone) + if towns < 2 { 180 } else { 420 }
        {
            Some((TradeResource::Stone, price(prices.stone)))
        } else {
            None
        };
        let order = if let Some((resource, price)) = buy {
            turn.bank.gold = turn.bank.gold.saturating_sub(price);
            Some(Order::MarketBuy { building, resource })
        } else if s.wood > (if farmless || (s.gold < 120 && eco.state.recent_deliveries[2] < 60) { 275 } else { 750 })
            && s.gold < 900 && prices.wood >= 20
        {
            turn.bank.wood = turn.bank.wood.saturating_sub(100);
            Some(Order::MarketSell { building, resource: TradeResource::Wood })
        } else if s.stone >= 200 && eco.age() == Age::Feudal && s.gold < 410
            && (farmless || s.wood < 160)
        {
            turn.bank.stone = turn.bank.stone.saturating_sub(100);
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if (s.food > 1500 || (s.food > 650 && eco.state.recent_deliveries[0] > 420))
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
        let of_line = |line: UnitKind| lines.get(&(line as u16)).copied().unwrap_or(0);
        let threats = world.visible_enemies();
        let towns: Vec<_> = buildings.iter().filter(|b| b.kind() == BuildingKind::TownCenter)
            .map(Building::center).chain([home]).collect();
        let raiders = threats.iter().filter(|e| e.is_military()
            && towns.iter().any(|t| near(e.tile(), *t, 38))).count();
        let antirider = threats.iter().filter(|e| e.is_military()
            && rules::unit_profile(e.kind()).line == UnitKind::Spearman).count();
        let cavalry = threats.iter().filter(|e| e.is_military()
            && rules::unit_counter_bonus(UnitKind::Spearman, e.kind()) > 5).count();
        let ranged = threats.iter().filter(|e| e.is_military()
            && rules::unit_profile(e.kind()).range >= 3).count();
        let bowmen = of_line(UnitKind::Archer);
        // A remembered Stable is warning even when the view is focused on a campaign.
        // Massed bows without a pike screen melt to the first Knight counterattack.
        let mounted_threat = cavalry >= 3 || self.known.values().any(|k| {
            k.kind == BuildingKind::Stable && near(k.center(), home, 75)
        });
        let melee_threat = raiders >= 6 && threats.iter().any(|e| e.is_military()
            && towns.iter().any(|t| near(e.tile(), *t, 38))
            && rules::unit_profile(e.kind()).range < 3);
        let counter_threat = mounted_threat || melee_threat;
        let bow_goal = if !castle {
            if school == BuildingKind::ArcheryRange { 12.max(raiders.min(20)) } else { 10.max(raiders.min(16)) }
        } else if school == BuildingKind::ArcheryRange {
            if counter_threat { (soldiers * 2 / 3).clamp(20, 100) } else { usize::MAX }
        } else {
            (soldiers / 2 + antirider).clamp(16, 120)
        };
        let bow = pick(BuildingKind::ArcheryRange, UnitKind::Archer);
        let knight = pick(BuildingKind::Stable, UnitKind::Knight);
        let ram = pick(BuildingKind::SiegeWorkshop, UnitKind::BatteringRam);
        let skirm = pick(BuildingKind::ArcheryRange, UnitKind::Skirmisher);
        let spear = pick(BuildingKind::Barracks, if dark { UnitKind::Militia } else { UnitKind::Spearman });
        let galley = [UnitKind::Galley, UnitKind::FireGalley]
            .into_iter().find_map(|line| pick(BuildingKind::Dock, line));
        let fish = pick(BuildingKind::Dock, UnitKind::FishingShip);
        let fleet = world.my_units(Some(UnitKind::FishingShip)).len();
        let farms = buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && b.complete()).count();
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let fish_goal = if farmless { 14 } else if farms < count / 3 { 10 } else { 4 };
        let fish_needed = fleet < fish_goal && turn.bank.wood > 180
            && buildings.iter().filter(|b| b.kind() == BuildingKind::Dock && b.complete())
                .any(|b| world.resources_in(Some(ResourceKind::Food), around(b.center(), 22))
                    .iter().any(|n| world.known_water(n.tile)));
        let naval_target = self.known.values().any(|k| k.kind == BuildingKind::Dock);
        let warships = world.my_units(None).iter().filter(|u| u.is_military() && rules::unit_profile(u.kind()).naval).count();
        let crowded = eco.state.food_upkeep_shortage || soldiers > 28 + count * 2;
        // Upkeep and starvation slow every soldier.  Training may spend the surplus,
        // never the food already owed to the army standing in the field.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(200));
        let mut room = eco.free_population() as usize;
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| {
            let counter_first = counter_threat && b.kind() == BuildingKind::Barracks;
            (b.state.production_queue.len(), b.kind() != school && !counter_first, b.id())
        });
        for b in makers {
            let queue = b.state.production_queue.len();
            // A full store is an army not yet standing.
            let deep = if turn.bank.food > 1500 && turn.bank.gold > 900 { 4 } else { 1 };
            if room == 0 || queue > deep || (queue == 1 && (turn.bank.wood < 280 || turn.bank.gold < 300)) {
                continue;
            }
            let kind = match b.kind() {
                BuildingKind::SiegeWorkshop if of_line(UnitKind::BatteringRam) < (soldiers / 18 + 2).min(10)
                    && soldiers >= 9 => ram,
                BuildingKind::Dock if fish_needed => fish,
                BuildingKind::Dock if naval_target && soldiers >= 28 && warships < 8 && turn.bank.wood > 260 => galley,
                _ if crowded => None,
                // Never Scouts: the war leaves them out and they only fill the population.
                BuildingKind::Stable => knight,
                BuildingKind::Barracks if eco.stockpile().food > 2500 && !dark => spear,
                BuildingKind::ArcheryRange
                    if (ranged >= 4 || turn.bank.gold < 45)
                        && of_line(UnitKind::Skirmisher) < (ranged / 3 + 2).min(24) => skirm.or(bow),
                BuildingKind::ArcheryRange if bowmen < bow_goal => bow.or(skirm),
                BuildingKind::Barracks if (raiders >= 2 && soldiers < raiders + 4
                        || counter_threat)
                    && of_line(UnitKind::Spearman) + of_line(UnitKind::Militia)
                        < if counter_threat { (soldiers / 3 + 6).min(35) } else { (cavalry / 2 + 3).min(24) }
                    && (!dark || raiders >= 4) => spear,
                _ => None,
            };
            if let Some(kind) = kind && turn.pay(turn.unit_cost(kind)) {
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
    ) {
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
        let upgrades: Vec<Tech> = if riders && eco.age() >= Age::Castle {
            RIDERS.into_iter().chain(BOWS).collect()
        } else {
            BOWS.into_iter().collect()
        };
        let ranked = upgrades.into_iter().filter(|_| soldiers >= 5)
            .chain(counter_studies.into_iter().filter(|(_, line)| line_count(*line) >= 5).map(|(tech, _)| tech))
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
            if saving && !matches!(tech, Tech::Crossbowman | Tech::Cavalier | Tech::Arbalester) {
                continue;
            }
            let Some(place) = buildings.iter()
                .find(|b| b.kind() == row.building && b.complete() && b.state.production_queue.is_empty())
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

    /// A poor enclosed start needs a route, not more orders to unreachable sheep.
    /// Probe sixteen banks and spend the starting stone on the most promising span.
    fn open_ground(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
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
            if self.bad_goals.contains_key(&from) || !world.land_reachable(origin, from)
                || world.land_reachable(origin, to)
            {
                continue;
            }
            let trees = world.resources_in(Some(ResourceKind::Wood), around(to, 11)).len();
            let score = distance_squared(from, to) + distance_squared(home, from) / 3
                - (trees.min(30) as i64) * 3;
            spans.push((score, from, to));
        }
        let Some((_, from, to)) = spans.into_iter().min() else { return };
        let mut hands: Vec<_> = villagers.iter().filter(|v| available(v, busy)
            && near(v.tile(), from, 26) && world.land_reachable(v.tile(), from)).collect();
        hands.sort_by_key(|v| work_distance(v, from));
        let builders: Vec<_> = hands.into_iter().take(4).map(Unit::id).collect();
        if !builders.is_empty() && turn.pay(cost) {
            busy.extend(builders.iter().copied());
            self.bad_goals.insert(from, turn.now + 100 * turn.hz);
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Other("open ground"));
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
        {
            return false;
        }
        let Some(lead) = free_hand(villagers, at, busy) else { return false };
        let cost = turn.building_cost(kind);
        if turn.bank.stone < cost.stone {
            if matches!(kind, BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::WatchTower) {
                turn.save(cost);
            }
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

    /// Put a farmer on every completed field before assigning generic gathering work.
    /// In particular, idle hands must never be sent to a wild node while farms stand empty.
    fn recover_farms(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("farm recovery", turn.now, 4 * turn.hz) {
            return;
        }
        let hunger = eco.stockpile().food < 180
            && eco.state.recent_deliveries[0] < (villagers.len() as u64 * 7).max(100);
        let mut assigned = 0;
        let farms: Vec<_> = buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && b.complete()
            && !self.bad_target(b.id())).collect();
        for farm in farms {
            let tended = villagers.iter().any(|v| {
                v.state.task == UnitTask::Farming && near(v.tile(), farm.center(), 12)
            });
            if tended {
                continue;
            }
            let worker = villagers.iter()
                .filter(|v| !busy.contains(&v.id()) && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding))
                .filter(|v| v.idle() || hunger && v.state.gathering == Some(ResourceKind::Food)
                    && v.state.carried.is_none_or(|c| c.amount <= 3))
                .min_by_key(|v| (distance_squared(v.tile(), farm.center()), v.id()));
            if let Some(v) = worker {
                busy.insert(v.id());
                // The task changes only after the order is executed; remember the claim now.
                self.bad_targets.insert(farm.id(), turn.now + 10 * turn.hz);
                self.send(turn, Order::Farm { unit: v.id(), farm: farm.id() }, Ask::Farm(farm.id()));
                assigned += 1;
                if assigned >= 10 {
                    break;
                }
            }
        }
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
                    if let Some(a) = best.filter(|a| {
                        let at = a.position.tile_floor();
                        world.land_reachable(v.tile(), at)
                            || world.land_reachable(v.tile(), super::toward(at, v.tile(), 2))
                    }) {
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
                    && (turn.world.land_reachable(home, a.position.tile_floor())
                        || turn.world.land_reachable(home, super::toward(a.position.tile_floor(), home, 2)))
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
    !busy.contains(&v.id())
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
