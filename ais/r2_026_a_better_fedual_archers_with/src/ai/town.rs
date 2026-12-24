//! The town: Villagers, buildings, research, training and shelter.
use super::{Ai, Ask, Turn, around, near, toward};
use aoe_sdk::{
    Age, AnimalKind, AnimalTask, Building, BuildingKind, Economy, EntityId, Order, ResourceKind,
    Tech, TileCoord, TradeResource, Unit, UnitKind, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 16;

/// Research in the order it is wanted. The number is the fewest Villagers for it.
const STUDIES: [(Tech, usize); 20] = [
    (Tech::Fletching, 0),
    (Tech::DoubleBitAxe, 20),
    (Tech::Crossbowman, 0),
    (Tech::BodkinArrow, 0),
    (Tech::HorseCollar, 24),
    (Tech::GoldMining, 24),
    (Tech::PaddedArcherArmor, 24),
    (Tech::ManAtArms, 26),
    (Tech::Wheelbarrow, 28),
    (Tech::Arbalester, 0),
    (Tech::LeatherArcherArmor, 28),
    (Tech::BowSaw, 30),
    (Tech::GoldShaftMining, 30),
    (Tech::Bracer, 0),
    (Tech::ThumbRing, 30),
    (Tech::HandCart, 40),
    (Tech::HeavyPlow, 40),
    (Tech::RingArcherArmor, 30),
    (Tech::LongSwordsman, 36),
    (Tech::Forging, 40),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Food,
    Wood,
    Gold,
    Other,
    None,
}

fn job(unit: &Unit) -> Job {
    let state = &unit.state;
    if unit.idle() {
        return Job::None;
    }
    if state.hunt_target.is_some()
        || matches!(
            state.task,
            UnitTask::Farming | UnitTask::Hunting | UnitTask::Shepherding | UnitTask::Seeding
        )
    {
        return Job::Food;
    }
    if state.task == UnitTask::Building {
        return Job::Other;
    }
    match state.gathering.or(state.carried.map(|c| c.kind)) {
        Some(ResourceKind::Food) => Job::Food,
        Some(ResourceKind::Wood) => Job::Wood,
        Some(ResourceKind::Gold) => Job::Gold,
        _ => Job::Other,
    }
}

impl Ai {
    pub fn run_town(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(UnitKind::Villager));
        let sheltered: usize = buildings.iter().map(|b| b.garrison().len()).sum();
        let count = villagers.len() + sheltered;
        let soldiers = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && u.kind() != UnitKind::Scout)
            .count();
        let queued_tech = |tech: Tech| {
            buildings
                .iter()
                .any(|b| b.state.queued_technologies().any(|t| t == tech))
        };
        let advancing = eco.age() == Age::Dark && queued_tech(Tech::FeudalAge);
        let stock = eco.stockpile();
        let fed = eco.state.recent_deliveries[0] as usize;
        self.starving = world.seconds() > 170 && stock.food < 120 && fed < 8 + count;
        self.assess_start(turn, home, &buildings, count);
        let farmless = world
            .civilisation()
            .is_some_and(|c| !c.building_available(BuildingKind::Farm));
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();

        self.shelter(turn, home, &villagers, &buildings, &mut busy);
        self.beasts(turn, home, &villagers, &mut busy);
        self.configure_steward(turn, eco, &buildings, count, fed);

        // --- Town Centers: Villagers without a pause, then the next age.
        let cap = match eco.age() {
            Age::Dark => FEUDAL_AT + 8,
            Age::Feudal => 48,
            _ => 75,
        };
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == UnitKind::Villager).count())
            .sum();
        let done = |kind: BuildingKind| buildings.iter().any(|b| b.kind() == kind && b.complete());
        for town in buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        {
            let queue = town.state.production_queue.len();
            let next_age = match eco.age() {
                Age::Dark if count + queued >= FEUDAL_AT => Some(Tech::FeudalAge),
                Age::Feudal if count >= 26 && soldiers >= 10 => Some(Tech::CastleAge),
                Age::Castle if count >= 50 && soldiers >= 30 => Some(Tech::ImperialAge),
                _ => None,
            };
            // Saving for an age whose buildings are missing would stop the town for good.
            let ready = |tech: Tech| {
                rules::technologies()
                    .iter()
                    .find(|row| row.tech == tech)
                    .is_some_and(|row| {
                        row.building_kinds.iter().filter(|k| done(**k)).count()
                            >= row.building_count
                    })
            };
            if let Some(tech) = next_age
                && ready(tech)
                && !queued_tech(tech)
                && !self.bad_techs.contains_key(&(tech as u8))
            {
                let cost = rules::tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    let order = Order::Research {
                        building: town.id(),
                        tech,
                    };
                    self.send(turn, order, Ask::Research(tech));
                    continue;
                }
                turn.save(cost);
                continue;
            }
            if queue < 1 + usize::from(count > 8)
                && count + queued < cap
            {
                let cost = rules::unit_cost(UnitKind::Villager);
                if turn.pay(cost) {
                    let order = Order::Train {
                        building: town.id(),
                        kind: UnitKind::Villager,
                    };
                    self.send(turn, order, Ask::Other("villager"));
                }
            }
        }

        // --- Buildings, the most wanted first.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        let total = |kind: BuildingKind| buildings.iter().filter(|b| b.kind() == kind).count();
        let open = |kind: BuildingKind| {
            buildings
                .iter()
                .filter(|b| b.kind() == kind && !b.complete())
                .count()
        };
        let makers = total(BuildingKind::ArcheryRange) + total(BuildingKind::Barracks);
        let margin = 3 + 2 * makers as u32 + u32::from(count > 20) * 2;
        let coming = 5 * open(BuildingKind::House) as u32;
        if eco.free_population() + coming < margin && open(BuildingKind::House) < 3 {
            let hands = 1 + usize::from(count < 5);
            self.build(turn, BuildingKind::House, home, 16, hands, &villagers, &mut busy);
        }
        let jobs = |wanted: Job| villagers.iter().filter(|v| job(v) == wanted).count();
        if count >= 6 {
            self.lumber_camp(turn, home, &buildings, jobs(Job::Wood), &villagers, &mut busy);
            self.wood_line(turn, eco, home, count, &villagers, &buildings, &mut busy);
        }
        // A coast with little to eat on land: a Dock and boats feed the town.
        let (land_food, sea_food) = self.wild_food(turn, home);
        let coast = sea_food > 300 && land_food < 700;
        if eco.age() == Age::Dark && coast && total(BuildingKind::House) > 0 && total(BuildingKind::Dock) == 0 {
            let fish = world
                .resources_in(Some(ResourceKind::Food), around(home, 28))
                .into_iter()
                .filter(|n| world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(fish) = fish {
                self.build(turn, BuildingKind::Dock, fish.tile, 9, 3, &villagers, &mut busy);
            }
        }
        if coast || self.starving {
            let boats = world.my_units(Some(UnitKind::FishingShip)).len();
            for dock in buildings.iter().filter(|b| b.kind() == BuildingKind::Dock && b.complete()) {
                if boats < 7 && dock.state.production_queue.is_empty() && sea_food > 0 {
                    let cost = rules::unit_cost(UnitKind::FishingShip);
                    if turn.pay(cost) {
                        let order = Order::Train { building: dock.id(), kind: UnitKind::FishingShip };
                        self.send(turn, order, Ask::Other("boat"));
                    } else if boats < 3 {
                        turn.save(cost);
                    }
                }
            }
        }
        if self.starving && fed == 0 && world.seconds() > 170 && self.due("rescue", turn.now, 30 * turn.hz) {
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
                    self.send(turn, order, Ask::Node(v.id(), tree.id));
                }
            }
        }
        if count >= 9 && total(BuildingKind::Mill) == 0 {
            let berries = self.berries(turn, home);
            let at = berries.first().copied().unwrap_or(home);
            self.build(turn, BuildingKind::Mill, at, 8, 1, &villagers, &mut busy);
        }
        // Where no wood is worth a camp, the mine is the second building the Feudal Age asks for.
        let stranded = count >= 13 && total(BuildingKind::LumberCamp) == 0;
        if advancing || stranded || eco.age() != Age::Dark {
            self.mining_camp(turn, home, &buildings, &villagers, &mut busy);
        }
        let ranges = total(BuildingKind::ArcheryRange);
        if (advancing || eco.age() != Age::Dark) && total(BuildingKind::Barracks) == 0 {
            self.build(turn, BuildingKind::Barracks, home, 20, 2, &villagers, &mut busy);
        }
        // A real farm economy: fields before the rest of the army, and the wood of the next
        // field put aside before any Range or soldier is paid.
        let saving = advancing || (eco.age() == Age::Feudal && stock.food < 800);
        self.farm_goal = self.farms_wanted(turn, home, count, eco, saving);
        let arming = !matches!(eco.age(), Age::Dark) || advancing;
        let first_farms = match total(BuildingKind::ArcheryRange) {
            0 if arming => if self.bad_start { 3 } else { 2 },
            0 => 2,
            1 if arming && turn.bank.food > 60 => 5,
            _ => 10,
        };
        let farm_now = |ai: &Ai| ai.farm_goal.min(first_farms);
        // On a poor start the first fields come before extra military buildings.
        let farms = total(BuildingKind::Farm);
        if !farmless && farms < farm_now(self) {
            self.farms(turn, home, &villagers, &buildings, &mut busy);
        }
        if eco.age() != Age::Dark && done(BuildingKind::Barracks) {
            let wanted = match count {
                0..=19 => 1,
                20..=25 => 2,
                26..=33 => 3,
                34..=45 => 4,
                _ => 6,
            };
            if self.bad_start
                && ranges >= 1
                && total(BuildingKind::Market) == 0
                && done(BuildingKind::Mill)
            {
                // On a poor start the Market comes before the second Range and the Smith:
                // it is the only way to turn gold or stone into fields and wood.
                self.build(turn, BuildingKind::Market, home, 26, 2, &villagers, &mut busy);
            } else if ranges < wanted.min(2) {
                self.build(turn, BuildingKind::ArcheryRange, home, 24, 3, &villagers, &mut busy);
            } else if total(BuildingKind::Blacksmith) == 0 && soldiers >= 4 {
                self.build(turn, BuildingKind::Blacksmith, home, 24, 2, &villagers, &mut busy);
            } else if farmless && total(BuildingKind::Market) == 0 && ranges > 0 {
                self.build(turn, BuildingKind::Market, home, 26, 2, &villagers, &mut busy);
            } else if total(BuildingKind::Market) == 0
                && done(BuildingKind::Mill)
                && (count >= 22 || turn.bank.gold > 250 || self.bad_start)
            {
                self.build(turn, BuildingKind::Market, home, 26, 2, &villagers, &mut busy);
            } else if ranges < wanted && turn.bank.wood >= 160 {
                self.build(turn, BuildingKind::ArcheryRange, home, 26, 2, &villagers, &mut busy);
            }
        }
        let farms = total(BuildingKind::Farm);
        if !farmless && farms >= farm_now(self) && farms < self.farm_goal {
            self.farms(turn, home, &villagers, &buildings, &mut busy);
        }
        if matches!(eco.age(), Age::Castle | Age::Imperial) {
            if total(BuildingKind::SiegeWorkshop) == 0 {
                self.build(turn, BuildingKind::SiegeWorkshop, home, 28, 3, &villagers, &mut busy);
            }
            if total(BuildingKind::TownCenter) < 2 {
                self.build(turn, BuildingKind::TownCenter, home, 30, 4, &villagers, &mut busy);
            }
        }

        // Gold beyond what the ranges can use buys what is missing.
        self.trade(turn, eco, &buildings);

        self.study(turn, eco, &buildings, count, soldiers);
        self.train(turn, eco, &buildings, soldiers, count);
        self.work(turn, eco, home, &villagers, &buildings, advancing, &mut busy);
    }

    /// Keep the seated Steward pointed at the resources the army needs and let him run
    /// farms, camps and idle hands so the town never stalls on a forgotten plot.
    fn configure_steward(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        count: usize,
        fed: usize,
    ) {
        let s = eco.stockpile();
        let age = eco.age();
        let advancing = age == Age::Dark
            && buildings
                .iter()
                .any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        let ranges = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::ArcheryRange)
            .count();
        let low_wood = s.wood < 150 && eco.state.recent_deliveries[1] < count as u64 * 3;
        let weights: [u8; 4] = match age {
            Age::Dark if self.starving && fed == 0 => [5, 95, 0, 0],
            Age::Dark if advancing => [22, 62, 16, 0],
            Age::Dark => [60, 40, 0, 0],
            Age::Feudal if ranges < 2 && s.food > 60 => [26, 56, 18, 0],
            _ if low_wood => [25, 65, 8, 2],
            _ if s.food < 200 && s.gold > 600 => [72, 26, 2, 0],
            Age::Feudal if s.food > 550 && s.wood < 300 => [28, 50, 22, 0],
            Age::Feudal if s.food < 550 && self.bad_start => [50, 32, 18, 0],
            Age::Feudal => {
                if count > 28 {
                    [46, 26, 28, 0]
                } else {
                    [54, 28, 18, 0]
                }
            }
            _ if s.wood > 900 => [46, 8, 44, 2],
            _ => [44, 24, 32, 0],
        };
        for town in buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        {
            for g in town.garrison() {
                if let Some(report) = g.steward
                    && (report.weights != weights || turn.now % (90 * turn.hz) < 2)
                {
                    let order = Order::StewardSettings {
                        unit: g.id,
                        weights,
                        cap: 90,
                        training: false,
                    };
                    self.send(turn, order, Ask::Other("steward"));
                }
            }
        }
    }

    /// Notice a poor start early: little wood or gold near, steep or closed ground, or a
    /// neighbour close enough to raid before the first Archers stand.
    fn assess_start(
        &mut self,
        turn: &Turn<'_>,
        home: TileCoord,
        _buildings: &[Building],
        _count: usize,
    ) {
        let world = turn.world;
        if !self.start_seen {
            if world.seconds() < 55 || !self.due("startprobe", turn.now, 5 * turn.hz) {
                return;
            }
            let wood = world.resources_in(Some(ResourceKind::Wood), around(home, 20)).len();
            let gold = world.resources_in(Some(ResourceKind::Gold), around(home, 36)).len();
            let (land, sea) = self.wild_food(turn, home);
            let mut passable = 0;
            for dy in -12..=12 {
                for dx in -12..=12 {
                    let at = TileCoord::new(home.x + dx, home.y + dy);
                    if world.passable(at) == Some(true) {
                        passable += 1;
                    }
                }
            }
            let site_ok = world
                .find_build_site(BuildingKind::House, home, 12, 0, &[])
                .is_some();
            let enemy_near = world.known_enemy_buildings().iter().any(|b| near(b.center(), home, 28))
                || (world.seconds() < 220
                    && world
                        .visible_enemies()
                        .iter()
                        .any(|e| e.is_military() && near(e.tile(), home, 24)));
            let bad = wood < 26
                || gold < 4
                || land + sea < 400
                || passable < 210
                || !site_ok
                || enemy_near;
            if world.seconds() >= 75 || enemy_near {
                self.bad_start = bad;
                self.start_seen = true;
                eprintln!(
                    "{}s start: wood {wood} gold {gold} food {} sea {} passable {passable} site {} enemy {} -> bad {}",
                    world.seconds(), land, sea, site_ok, enemy_near, self.bad_start
                );
            }
        } else if world.seconds() < 300
            && self.due("neighbour", turn.now, 10 * turn.hz)
            && world.known_enemy_buildings().iter().any(|b| near(b.center(), home, 28))
        {
            self.bad_start = true;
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
            if near(a.position.tile_floor(), home, 14) && (a.kind == AnimalKind::Sheep || a.hp == 0) {
                land += u32::from(a.food_remaining);
            }
        }
        (land, sea)
    }

    /// How many fields the town should have: the hands food needs, less what wild food feeds.
    fn farms_wanted(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        eco: &Economy,
        saving: bool,
    ) -> usize {
        if self.starving {
            return (count * 2 / 3).max(2);
        }
        if count < 12 || eco.stockpile().food > 5000 {
            return 0;
        }
        let (wild, _) = self.wild_food(turn, home);
        let fed = (wild / 90).min(14) as usize;
        let share = match eco.age() {
            Age::Dark => if self.bad_start { 50 } else { 45 },
            Age::Feudal if eco.stockpile().food > 600 => 34,
            Age::Feudal if saving => 52,
            Age::Feudal => if self.bad_start { 50 } else { 46 },
            _ if eco.stockpile().food > 2000 => 25,
            _ => 44,
        };
        let wanted = (count * share / 100).saturating_sub(fed);
        if eco.age() == Age::Dark {
            wanted.min(count / 3 + 1)
        } else {
            wanted
        }
    }

    /// One more field beside a Mill or Town Center; its builder farms it.
    fn farms(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let open = buildings.iter().filter(|b| b.kind() == BuildingKind::Farm && !b.complete()).count();
        let mut drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), BuildingKind::TownCenter | BuildingKind::Mill))
            .map(Building::center)
            .collect();
        if open >= 3 || !buildings.iter().any(|b| b.kind() == BuildingKind::Mill && b.complete()) {
            return;
        }
        drops.sort_by_key(|d| (distance_squared(*d, home), *d));
        let plots: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::Farm)
            .map(Building::center)
            .collect();
        let place = drops
            .iter()
            .find(|d| {
                plots.iter().filter(|p| near(**p, **d, 8)).count() < 8
                    && !self.bad_goals.contains_key(*d)
            })
            .copied();
        if let Some(at) = place {
            let before = self.no_site.get(&BuildingKind::Farm).copied().unwrap_or(0);
            if !self.build(turn, BuildingKind::Farm, at, 7, 1, villagers, busy)
                && before <= turn.now
                && self.no_site.get(&BuildingKind::Farm).is_some_and(|t| *t > turn.now + 5 * turn.hz)
            {
                self.bad_goals.insert(at, turn.now + 90 * turn.hz);
                self.no_site.remove(&BuildingKind::Farm);
            }
            return;
        }
        let mills = buildings.iter().filter(|b| b.kind() == BuildingKind::Mill).count();
        if mills < 9 && !buildings.iter().any(|b| b.kind() == BuildingKind::Mill && !b.complete()) {
            let ring = [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let d = ring[(turn.now / (6 * turn.hz)) as usize % ring.len()];
            let at = TileCoord::new(home.x + d.0, home.y + d.1);
            self.build(turn, BuildingKind::Mill, at, 8, 1, villagers, busy);
        }
    }

    /// When little wood comes in, the next Lumber Camp is paid first, at a real forest away
    /// from the enemy. A town with no wood income cannot buy fields or Archers at any price.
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
        let camps: Vec<&Building> = buildings.iter().filter(|b| b.kind() == BuildingKind::LumberCamp).collect();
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
                        || world.land_reachable(home, toward(*at, home, 2)))
            })
            .min_by_key(|(size, at)| {
                (distance_squared(*at, home) - 6 * (*size).min(30) as i64, *at)
            });
        if let Some((_, at)) = best {
            self.build(turn, BuildingKind::LumberCamp, at, 5, 4, villagers, busy);
        }
    }

    /// A Market turns idle gold and surplus goods into what is missing.
    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building]) {
        let Some(market) = buildings.iter().find(|b| b.kind() == BuildingKind::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let building = market.id();
        let hungry = s.food < 200;
        let wood_crisis = s.wood < 200 && eco.state.recent_deliveries[1] < 100;
        let order = if wood_crisis && s.gold > 500 && u32::from(prices.wood) * 2 < s.gold {
            Some(Order::MarketBuy { building, resource: TradeResource::Wood })
        } else if s.stone >= 300 && prices.stone > 40 {
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if s.wood > 900 && prices.wood > 30 {
            Some(Order::MarketSell { building, resource: TradeResource::Wood })
        } else if s.food > 1800 && s.gold < 1200 && prices.food > 30 {
            Some(Order::MarketSell { building, resource: TradeResource::Food })
        } else if s.wood < 120
            && (s.gold > 900 || (s.gold > 350 && eco.state.recent_deliveries[1] < 60))
            && u32::from(prices.wood) * 3 < s.gold
        {
            Some(Order::MarketBuy { building, resource: TradeResource::Wood })
        } else if (s.gold > 380 && hungry && u32::from(prices.food) * 2 < s.gold)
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

    /// Wolves and provoked boars kill Villagers one by one; the nearest hands strike together.
    fn beasts(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("beasts", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        for beast in world.animals() {
            if beast.hp <= 0 || self.bad_targets.contains_key(&beast.id) {
                continue;
            }
            let at = beast.position.tile_floor();
            let wolf = beast.kind == AnimalKind::Wolf;
            let boar = beast.kind == AnimalKind::Boar;
            if !wolf && !boar {
                continue;
            }
            let danger = if wolf {
                near(at, home, 12) || villagers.iter().any(|v| near(v.tile(), at, 8))
            } else {
                beast.target.is_some() && villagers.iter().any(|v| near(v.tile(), at, 12))
            };
            if !danger {
                continue;
            }
            if boar && villagers.iter().any(|v| v.state.hunt_target == Some(beast.id)) {
                continue;
            }
            let mut crowd: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    near(v.tile(), at, if wolf { 13 } else { 12 })
                        && v.state.hp >= 15
                        && !busy.contains(&v.id())
                })
                .collect();
            crowd.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            let take = if wolf { 6 } else { 8 };
            let mut ids = Vec::new();
            for v in crowd.into_iter().take(take) {
                busy.insert(v.id());
                self.claims.insert(v.id(), (u64::from(beast.id.0), turn.now));
                ids.push(v.id());
            }
            if ids.is_empty() {
                continue;
            }
            if wolf {
                for id in ids {
                    let order = Order::Attack { unit: id, target: beast.id };
                    self.send(turn, order, Ask::Attack(beast.id));
                }
            } else {
                let order = Order::Hunt { units: ids, animal: beast.id };
                self.send(turn, order, Ask::Animal(beast.id));
            }
        }
    }

    /// Villagers hide in the Town Center from real raids; its arrows then do the work.
    fn shelter(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        let raiders: Vec<Unit> = world
            .visible_enemies()
            .into_iter()
            .filter(|e| (e.is_military() || e.kind() == UnitKind::Scout) && near(e.tile(), home, 20))
            .collect();
        let Some(town) = buildings
            .iter()
            .find(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        else {
            return;
        };
        let inside = town.garrison().len();
        self.sheltering = inside > 0;
        // A blow counts for a while; raiders in sight keep everybody inside a little longer.
        let quiet = turn.now.saturating_sub(self.home_hit);
        let patience = if raiders.is_empty() { 6 } else { 30 };
        if self.home_hit == 0 || quiet > patience * turn.hz {
            if inside > 0 && self.due("bell", turn.now, 3 * turn.hz) {
                let order = Order::Ungarrison {
                    building: town.id(),
                    unit: None,
                };
                self.send(turn, order, Ask::Other("leave shelter"));
            }
            return;
        }
        let defenders = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && near(u.tile(), home, 24))
            .count();
        let wanted = (raiders.len() * 3).min(14);
        if defenders >= raiders.len() * 2 || inside >= wanted {
            return;
        }
        if raiders.is_empty() || !self.due("shelter", turn.now, 3 * turn.hz) {
            return;
        }
        // One or two riders are not worth hiding from: the Villagers around them hit back.
        if raiders.len() <= 2 {
            for raider in &raiders {
                let mut crowd: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| near(v.tile(), raider.tile(), 7) && v.state.hp > 10)
                    .collect();
                crowd.sort_by_key(|v| (distance_squared(v.tile(), raider.tile()), v.id()));
                for v in crowd.into_iter().take(6) {
                    if busy.insert(v.id()) && v.state.attack_target.is_none() {
                        let order = Order::Attack {
                            unit: v.id(),
                            target: raider.id(),
                        };
                        self.send(turn, order, Ask::Attack(raider.id()));
                    }
                }
            }
            return;
        }
        let mut hiding: Vec<&Unit> = villagers
            .iter()
            .filter(|v| near(v.tile(), home, 14))
            .collect();
        hiding.sort_by_key(|v| {
            let danger = raiders.iter().map(|r| distance_squared(r.tile(), v.tile())).min();
            (danger, v.id())
        });
        for v in hiding.into_iter().take(wanted - inside) {
            busy.insert(v.id());
            let order = Order::Garrison {
                unit: v.id(),
                building: town.id(),
            };
            self.send(turn, order, Ask::Other("shelter"));
        }
    }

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
        let options = |building: BuildingKind| match world.civilisation() {
            Some(c) => c.training_options(building, eco.age(), &known),
            None => rules::training_options(building, eco.age(), &known),
        };
        let pick = |building: BuildingKind, line: UnitKind| {
            options(building)
                .into_iter()
                .find(|k| rules::unit_profile(*k).line == line)
        };
        let army = world.my_units(None);
        let of_line = |line: UnitKind| {
            army.iter()
                .filter(|u| u.is_military() && rules::unit_profile(u.kind()).line == line)
                .count()
        };
        let riders = world
            .visible_enemies()
            .iter()
            .filter(|e| rules::unit_counter_bonus(UnitKind::Spearman, e.kind()) > 5)
            .count();
        let screen = of_line(UnitKind::Militia) + of_line(UnitKind::Spearman);
        let archers = of_line(UnitKind::Archer) + of_line(UnitKind::Skirmisher);
        let rams = of_line(UnitKind::BatteringRam);
        // Rams first: Archers alone scratch at buildings for an hour.
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| (b.kind() != BuildingKind::SiegeWorkshop, b.id()));
        // Every soldier eats; an army the farms cannot feed fights at half speed.
        let crowded = soldiers > 14 + count * 13 / 10;
        for b in makers {
            let queue = b.state.production_queue.len();
            let siege = b.kind() == BuildingKind::SiegeWorkshop;
            if queue >= 2 || eco.stockpile().food < 30 || (crowded && !siege) {
                continue;
            }
            let kind = match b.kind() {
                BuildingKind::ArcheryRange => {
                    if turn.bank.gold < 45 && turn.bank.food > 250 && turn.bank.wood > 150 {
                        pick(BuildingKind::ArcheryRange, UnitKind::Skirmisher)
                    } else {
                        pick(BuildingKind::ArcheryRange, UnitKind::Archer)
                    }
                }
                BuildingKind::Barracks if eco.age() != Age::Dark => {
                    let wanted = (archers / 3).min(14) + riders.min(8);
                    if queue > 0 || screen >= wanted {
                        None
                    } else if riders >= 2 || turn.bank.gold < 100 {
                        pick(BuildingKind::Barracks, UnitKind::Spearman)
                            .or_else(|| pick(BuildingKind::Barracks, UnitKind::Militia))
                    } else {
                        pick(BuildingKind::Barracks, UnitKind::Militia)
                            .or_else(|| pick(BuildingKind::Barracks, UnitKind::Spearman))
                    }
                }
                BuildingKind::SiegeWorkshop if rams < 4 && queue == 0 && soldiers >= 12 => {
                    pick(BuildingKind::SiegeWorkshop, UnitKind::BatteringRam)
                }
                _ => None,
            };
            let Some(kind) = kind else { continue };
            if turn.pay(rules::unit_cost(kind)) {
                let order = Order::Train {
                    building: b.id(),
                    kind,
                };
                self.send(turn, order, Ask::Other("soldier"));
            } else if siege {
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
        let lacks = |tech: Tech| {
            turn.world
                .civilisation()
                .is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech))
        };
        for (tech, villagers) in STUDIES {
            if count < villagers
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || lacks(tech)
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
            let cost = rules::tech_cost(tech);
            if turn.pay(cost) {
                let order = Order::Research {
                    building: place.id(),
                    tech,
                };
                self.send(turn, order, Ask::Research(tech));
            } else if soldiers >= 8 && villagers <= 20 {
                turn.save(cost);
            }
            return;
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

    /// The nearest free site a Villager can walk to. Mountains leave little flat ground at home,
    /// so the search gives up its spacing first and then goes far out.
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
        let gap = i32::from(!camp && kind != BuildingKind::Farm);
        // A camp far from its trees or gold is worth nothing.
        let layers: &[(i32, i32)] = if camp {
            &[(radius, 0), (radius + 4, 0), (radius + 7, 0)]
        } else {
            &[(radius, gap), (radius, 0), (radius + 12, 0), (60, 0), (120, 0)]
        };
        let walker = villagers
            .iter()
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?
            .tile();
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        for &(reach, space) in layers {
            for _ in 0..3 {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                let (right, bottom) = (site.x + kind.side(), site.y + kind.depth());
                let beside = [
                    TileCoord::new(site.x - 1, site.y),
                    TileCoord::new(right, site.y),
                    TileCoord::new(site.x, site.y - 1),
                    TileCoord::new(site.x, bottom),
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
        kind: BuildingKind,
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
        let before = turn.bank;
        if !turn.pay(cost) {
            turn.save(cost);
            return false;
        }
        let Some(origin) = self.site(turn, kind, at, radius, villagers) else {
            *self.refusals.entry(format!("no site {kind:?}")).or_insert(0) += 1;
            self.no_site.insert(kind, turn.now + 5 * turn.hz);
            turn.bank = before;
            return false;
        };
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(villagers, origin, busy) {
                busy.insert(v.id());
                self.claims.remove(&v.id());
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

    fn lumber_camp(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        buildings: &[Building],
        cutters: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        let camps: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::LumberCamp)
            .map(|b| b.center())
            .collect();
        let rich = camps
            .iter()
            .filter(|c| world.resources_in(Some(ResourceKind::Wood), around(**c, 7)).len() >= 4)
            .count();
        if (rich > 0 && rich * 7 >= cutters) || !self.due("lumber", turn.now, 4 * turn.hz) {
            return;
        }
        let reach = 38;
        let side = (2 * reach + 1) as usize;
        let trees = world.resources_in(Some(ResourceKind::Wood), around(home, reach));
        // Prefix sums: how many trees stand in the 7x7 square around each tree.
        let mut sum = vec![0_i32; (side + 1) * (side + 1)];
        for t in &trees {
            let (x, y) = (t.tile.x - home.x + reach, t.tile.y - home.y + reach);
            sum[(y as usize + 1) * (side + 1) + x as usize + 1] = 1;
        }
        for y in 1..=side {
            for x in 1..=side {
                sum[y * (side + 1) + x] += sum[(y - 1) * (side + 1) + x]
                    + sum[y * (side + 1) + x - 1]
                    - sum[(y - 1) * (side + 1) + x - 1];
            }
        }
        let square = |tile: TileCoord| {
            let clip = |v: i32| v.clamp(0, side as i32) as usize;
            let (x, y) = (tile.x - home.x + reach, tile.y - home.y + reach);
            let (x0, x1, y0, y1) = (clip(x - 3), clip(x + 4), clip(y - 3), clip(y + 4));
            let at = |y: usize, x: usize| sum[y * (side + 1) + x];
            at(y1, x1) - at(y0, x1) - at(y1, x0) + at(y0, x0)
        };
        let best = trees
            .iter()
            .filter(|t| camps.iter().all(|c| !near(*c, t.tile, 8)) && !near(home, t.tile, 5))
            .map(|t| {
                // In dry country a few trees far away are still better than no camp.
                let d = (distance_squared(t.tile, home) as f64).sqrt();
                let wood = square(t.tile).min(16);
                let poor = if wood < 4 { 12.0 } else { 0.0 };
                (f64::from(wood) - 0.9 * d - poor, t)
            })
            .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.id.cmp(&a.1.id)));
        if let Some((_, tree)) = best {
            self.build(turn, BuildingKind::LumberCamp, tree.tile, 5, 2, villagers, busy);
        }
    }

    fn mining_camp(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        buildings: &[Building],
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let camps: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::MiningCamp)
            .map(|b| b.center())
            .collect();
        let served = |tile: TileCoord| camps.iter().any(|c| near(*c, tile, 6));
        let gold = turn
            .world
            .resources_in(Some(ResourceKind::Gold), around(home, 40));
        let places = gold.iter().filter(|g| served(g.tile)).count();
        let miners = villagers.iter().filter(|v| job(v) == Job::Gold).count();
        if places * 5 > miners + 2 || !self.due("mining", turn.now, 4 * turn.hz) {
            return;
        }
        let next = gold
            .iter()
            .filter(|g| !served(g.tile))
            .min_by_key(|g| (distance_squared(g.tile, home), g.id));
        if let Some(node) = next {
            self.build(turn, BuildingKind::MiningCamp, node.tile, 4, 2, villagers, busy);
        }
    }

    fn berries(&self, turn: &Turn<'_>, home: TileCoord) -> Vec<TileCoord> {
        let mut all: Vec<TileCoord> = turn
            .world
            .resources_in(Some(ResourceKind::Food), around(home, 16))
            .into_iter()
            .filter(|n| !turn.world.known_water(n.tile))
            .map(|n| n.tile)
            .collect();
        all.sort_by_key(|t| (distance_squared(*t, home), *t));
        all
    }

    /// Gives idle Villagers work and moves a few when a resource runs short.
    #[allow(clippy::too_many_arguments)]
    fn work(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        advancing: bool,
        busy: &mut BTreeSet<EntityId>,
    ) {
        let alive: BTreeSet<EntityId> = villagers.iter().map(|v| v.id()).collect();
        self.claims.retain(|id, _| alive.contains(id));
        let mut have = [0_i32; 3];
        for v in villagers {
            match job(v) {
                Job::Food => have[0] += 1,
                Job::Wood => have[1] += 1,
                Job::Gold => have[2] += 1,
                _ => {}
            }
            if v.idle() {
                self.claims.remove(&v.id());
            }
        }
        let n = villagers.len() as f64;
        let s = eco.stockpile();
        let mut share = match eco.age() {
            Age::Dark if !advancing => {
                let part = if s.wood > 260 { 0.19 } else { 0.38 };
                let wood = ((n - 5.0) * part).max(0.0) / n.max(1.0);
                [1.0 - wood, wood, 0.0]
            }
            Age::Dark => [0.36, 0.40, 0.24],
            Age::Feudal => [0.43, 0.32, 0.25],
            _ => [0.46, 0.27, 0.27],
        };
        if eco.age() != Age::Dark {
            // Shift hands from what lies about to what is missing.
            for (part, stock) in share.iter_mut().zip([s.food, s.wood, s.gold]) {
                *part *= (280.0 / (f64::from(stock) + 60.0)).clamp(0.35, 1.5);
            }
            let sum: f64 = share.iter().sum();
            share = share.map(|x| x / sum);
        }
        let want = share.map(|x| (x * n).round() as i32);
        let short = |have: &[i32; 3]| {
            (0..3_usize)
                .max_by_key(|&i| (want[i] - have[i], 2 - i))
                .unwrap_or(0)
        };
        self.herd(turn, home, villagers);
        self.boar(turn, home, villagers, busy);
        let mut hands: Vec<Unit> = villagers
            .iter()
            .filter(|v| v.idle() && !busy.contains(&v.id()))
            .copied()
            .collect();
        if hands.is_empty() && self.due("shift", turn.now, 4 * turn.hz) {
            let to = short(&have);
            let from = (0..3_usize)
                .max_by_key(|&i| (have[i] - want[i], i))
                .unwrap_or(0);
            if want[to] - have[to] >= 2 && have[from] - want[from] >= 2 {
                let kind = [Job::Food, Job::Wood, Job::Gold][from];
                let mover = villagers
                    .iter()
                    .filter(|v| {
                        job(v) == kind
                            && !busy.contains(&v.id())
                            && v.state.task != UnitTask::Farming
                            && v.state.carried.is_none_or(|c| c.amount < 3)
                    })
                    .min_by_key(|v| (distance_squared(v.tile(), home), v.id()));
                if let Some(v) = mover {
                    have[from] -= 1;
                    hands.push(*v);
                }
            }
        }
        let mut farms = 0;
        for v in hands {
            let first = short(&have);
            let mut tries = vec![first];
            tries.extend((0..3).filter(|i| *i != first));
            for kind in tries {
                let sent = match kind {
                    0 => self.feed(turn, home, &v, villagers, buildings, &mut farms),
                    1 => self.gather(turn, ResourceKind::Wood, 2, home, &v, buildings),
                    _ => self.gather(turn, ResourceKind::Gold, 5, home, &v, buildings),
                };
                if sent {
                    have[kind] += 1;
                    break;
                }
            }
        }
        // Prepaid farms: farmers never stop to ask for wood.
        if eco.age() != Age::Dark
            && turn.bank.wood > 160
            && self.due("reseed", turn.now, 5 * turn.hz)
            && let Some(mill) = buildings
                .iter()
                .find(|b| b.kind() == BuildingKind::Mill && b.complete())
            && mill.state.farm_reseeds < 4
            && buildings.iter().any(|b| b.kind() == BuildingKind::Farm)
        {
            let order = Order::FarmReseed {
                building: mill.id(),
                add: true,
            };
            self.send(turn, order, Ask::Other("reseed"));
        }
    }

    fn claimed(&self, node: u64) -> usize {
        self.claims.values().filter(|(n, _)| *n == node).count()
    }

    fn gather(
        &mut self,
        turn: &mut Turn<'_>,
        kind: ResourceKind,
        places: usize,
        home: TileCoord,
        v: &Unit,
        buildings: &[Building],
    ) -> bool {
        let camp = match kind {
            ResourceKind::Wood => BuildingKind::LumberCamp,
            ResourceKind::Food => BuildingKind::Mill,
            _ => BuildingKind::MiningCamp,
        };
        let mut drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == camp && b.complete())
            .map(|b| b.center())
            .collect();
        drops.sort_by_key(|d| (distance_squared(*d, v.tile()), *d));
        drops.push(home);
        let world = turn.world;
        let open = |tile: TileCoord| {
            !world.land_known(v.tile())
                || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                    let beside = TileCoord::new(tile.x + d.0, tile.y + d.1);
                    world.passable(beside) == Some(true) && world.land_reachable(v.tile(), beside)
                })
        };
        for reach in [7, 16, 28] {
            if reach == 28 && kind == ResourceKind::Food {
                break;
            }
            for drop in &drops {
                let mut nodes = turn.world.resources_in(Some(kind), around(*drop, reach));
                nodes.sort_by_key(|n| (distance_squared(n.tile, *drop), n.id));
                let node = nodes.iter().take(80).find(|n| {
                    !self.bad_nodes.contains_key(&n.id)
                        && self.claimed(n.id) < places
                        && !(kind == ResourceKind::Food && world.known_water(n.tile))
                        && open(n.tile)
                });
                if let Some(node) = node {
                    self.claims.insert(v.id(), (node.id, turn.now));
                    let order = Order::Gather {
                        unit: v.id(),
                        resource: node.id,
                    };
                    self.send(turn, order, Ask::Node(v.id(), node.id));
                    return true;
                }
            }
        }
        false
    }

    /// Sheep, then berries, then deer, then farms.
    fn feed(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        v: &Unit,
        villagers: &[Unit],
        buildings: &[Building],
        farms: &mut usize,
    ) -> bool {
        let world = turn.world;
        let me = world.me();
        let now = turn.now;
        let carcass =
            |task: AnimalTask| matches!(task, AnimalTask::Carcass | AnimalTask::Dead);
        let mut game: Vec<_> = world
            .animals()
            .into_iter()
            .filter(|a| {
                let reach = match a.kind {
                    AnimalKind::Sheep | AnimalKind::Boar => 14,
                    AnimalKind::Deer => 17,
                    AnimalKind::Wolf => return false,
                };
                a.food_remaining > 0
                    && (carcass(a.task) || a.kind != AnimalKind::Boar)
                    && a.owner.is_none_or(|o| Some(o) == me)
                    && near(a.position.tile_floor(), home, reach)
                    && !self.bad_targets.contains_key(&a.id)
            })
            .collect();
        // What already lies open rots, so it is eaten first.
        game.sort_by_key(|a| {
            let open = if carcass(a.task) { 300 } else { 0 };
            (distance_squared(a.position.tile_floor(), home) - open, a.id)
        });
        let room = |ai: &Ai, id: EntityId, places: usize| {
            let hunters = villagers
                .iter()
                .filter(|o| {
                    o.state.hunt_target == Some(id)
                        || ai
                            .claims
                            .get(&o.id())
                            .is_some_and(|(n, t)| *n == u64::from(id.0) && now < t + 50)
                })
                .count();
            hunters < places
        };
        let sheep = game
            .iter()
            .find(|a| a.kind != AnimalKind::Deer && room(self, a.id, 5))
            .map(|a| a.id);
        let deer = game
            .iter()
            .find(|a| a.kind == AnimalKind::Deer && room(self, a.id, 3))
            .map(|a| a.id);
        if let Some(animal) = sheep {
            return self.hunt(turn, v, animal);
        }
        let milled = buildings
            .iter()
            .any(|b| b.kind() == BuildingKind::Mill && b.complete());
        if milled
            && !self.berries(turn, home).is_empty()
            && self.gather(turn, ResourceKind::Food, 2, home, v, buildings)
        {
            return true;
        }
        if let Some(animal) = deer {
            return self.hunt(turn, v, animal);
        }
        if !milled {
            return false;
        }
        let free = buildings
            .iter()
            .filter(|b| {
                b.kind() == BuildingKind::Farm
                    && b.complete()
                    && b.state.food_remaining.unwrap_or(0) > 0
                    && !self.bad_nodes.contains_key(&u64::from(b.id().0))
                    && self.claimed(u64::from(b.id().0)) == 0
                    && !villagers.iter().any(|o| {
                        o.state.task == UnitTask::Farming && b.footprint().contains(o.tile())
                    })
            })
            .min_by_key(|b| (distance_squared(b.center(), v.tile()), b.id()));
        if let Some(farm) = free {
            self.claims.insert(v.id(), (u64::from(farm.id().0), now));
            let order = Order::Farm {
                unit: v.id(),
                farm: farm.id(),
            };
            self.send(turn, order, Ask::Node(v.id(), u64::from(farm.id().0)));
            return true;
        }
        // The first camp and mine come before any farm: without them there is no Feudal Age.
        let founded = buildings.iter().any(|b| {
            matches!(
                b.kind(),
                BuildingKind::LumberCamp | BuildingKind::MiningCamp | BuildingKind::Barracks
            )
        });
        if *farms >= 2 || (!founded && turn.bank.wood < 170) {
            return false;
        }
        *farms += 1;
        let mut busy = BTreeSet::new();
        let hand = std::slice::from_ref(v);
        // Farms lie around the drop-off with the fewest of them; when all are full, a new Mill.
        let fields = |at: TileCoord| {
            buildings
                .iter()
                .filter(|b| b.kind() == BuildingKind::Farm && near(b.center(), at, 9))
                .count()
        };
        let best = buildings
            .iter()
            .filter(|b| matches!(b.kind(), BuildingKind::Mill | BuildingKind::TownCenter))
            .map(|b| (fields(b.center()), b.id(), b.center()))
            .min();
        let (crowd, _, at) = best.unwrap_or((0, v.id(), home));
        if crowd >= 7
            && buildings
                .iter()
                .all(|b| b.kind() != BuildingKind::Mill || b.complete())
        {
            return self.build(turn, BuildingKind::Mill, v.tile(), 14, 1, hand, &mut busy);
        }
        self.build(turn, BuildingKind::Farm, at, 12, 1, hand, &mut busy)
    }

    fn hunt(&mut self, turn: &mut Turn<'_>, v: &Unit, animal: EntityId) -> bool {
        self.claims.insert(v.id(), (u64::from(animal.0), turn.now));
        let order = Order::Hunt {
            units: vec![v.id()],
            animal,
        };
        self.send(turn, order, Ask::Animal(animal));
        true
    }

    /// Own sheep walk to the Town Center, so shepherds carry nothing across the town.
    fn herd(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit]) {
        if !self.due("herd", turn.now, 8 * turn.hz) {
            return;
        }
        let me = turn.world.me();
        for a in turn.world.animals() {
            let at = a.position.tile_floor();
            if a.kind == AnimalKind::Sheep
                && a.owner.is_some()
                && a.owner == me
                && a.hp > 0
                && !a.moving
                && !near(at, home, 5)
                && near(at, home, 45)
                && !villagers.iter().any(|v| v.state.hunt_target == Some(a.id))
            {
                let to = self.standable(turn.world, toward(home, at, 4));
                self.send(turn, Order::Move { unit: a.id, to }, Ask::Other("herd"));
            }
        }
    }

    /// Eight Villagers together take a boar; six arriving one by one lost five of them.
    fn boar(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let boars: Vec<_> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| a.kind == AnimalKind::Boar && a.food_remaining > 0)
            .collect();
        if boars
            .iter()
            .any(|b| villagers.iter().any(|v| v.state.hunt_target == Some(b.id)))
        {
            return;
        }
        let mut party: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                (job(v) == Job::Food || v.idle())
                    && v.state.task != UnitTask::Farming
                    && v.state.hp >= 20
                    && !busy.contains(&v.id())
            })
            .collect();
        if party.len() < 10 || !self.due("boar", turn.now, 15 * turn.hz) {
            return;
        }
        let Some(boar) = boars
            .iter()
            .filter(|b| {
                b.hp > 0
                    && near(b.position.tile_floor(), home, 17)
                    && !self.bad_targets.contains_key(&b.id)
            })
            .min_by_key(|b| (distance_squared(b.position.tile_floor(), home), b.id))
        else {
            return;
        };
        let at = boar.position.tile_floor();
        party.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
        let units: Vec<EntityId> = party.iter().take(8).map(|v| v.id()).collect();
        for id in &units {
            busy.insert(*id);
            self.claims.insert(*id, (u64::from(boar.id.0), turn.now));
        }
        let order = Order::Hunt {
            units,
            animal: boar.id,
        };
        self.send(turn, order, Ask::Animal(boar.id));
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
            let extra = match job(v) {
                Job::None => 0,
                Job::Wood => 60,
                Job::Food if v.state.task != UnitTask::Farming => 120,
                Job::Gold => 150,
                _ => 500,
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}
