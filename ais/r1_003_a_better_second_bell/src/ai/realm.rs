//! The realm: the Steward's weights, ages, buildings, research, training, shelter.
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TradeResource, Unit, UnitKind, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 17;

/// Research in the order it is wanted: fewest Villagers, fewest soldiers.
const STUDIES: [(Tech, usize, usize); 22] = [
    (Tech::Fletching, 0, 3),
    (Tech::DoubleBitAxe, 16, 0),
    (Tech::Crossbowman, 0, 6),
    (Tech::BodkinArrow, 0, 6),
    (Tech::ManAtArms, 18, 8),
    (Tech::HorseCollar, 22, 6),
    (Tech::GoldMining, 24, 8),
    (Tech::PaddedArcherArmor, 22, 12),
    (Tech::Wheelbarrow, 28, 14),
    (Tech::ScaleMailArmor, 28, 18),
    (Tech::Arbalester, 0, 10),
    (Tech::BowSaw, 30, 14),
    (Tech::LeatherArcherArmor, 28, 20),
    (Tech::LongSwordsman, 30, 20),
    (Tech::GoldShaftMining, 34, 20),
    (Tech::HeavyPlow, 34, 20),
    (Tech::Bracer, 0, 10),
    (Tech::Forging, 34, 24),
    (Tech::HandCart, 40, 24),
    (Tech::ThumbRing, 34, 24),
    (Tech::CappedRam, 0, 20),
    (Tech::RingArcherArmor, 30, 24),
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
        let advancing = dark && studying(Tech::FeudalAge);
        let total = |kind: BuildingKind| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: BuildingKind| {
            buildings
                .iter()
                .filter(|b| b.kind() == kind && b.complete())
                .count()
        };
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();

        self.shelter(turn, home, &buildings);

        // --- The next age, then Villagers without a pause.
        let ready = |tech: Tech| {
            rules::technologies()
                .iter()
                .find(|row| row.tech == tech)
                .is_some_and(|row| {
                    row.building_kinds.iter().filter(|k| done(**k) > 0).count()
                        >= row.building_count
                })
        };
        let next_age = match eco.age() {
            Age::Dark if count >= FEUDAL_AT => Some(Tech::FeudalAge),
            Age::Feudal if count >= 30 && soldiers >= 16 => Some(Tech::CastleAge),
            Age::Castle if count >= 60 && soldiers >= 45 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|tech| {
            ready(*tech) && !studying(*tech) && !self.bad_techs.contains_key(&(*tech as u8))
        });
        let saving = next_age.is_some();
        self.steward(turn, eco, &buildings, advancing, saving, count);

        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == UnitKind::Villager).count())
            .sum();
        let cap = match eco.age() {
            Age::Dark => FEUDAL_AT + 6,
            Age::Feudal => 54,
            _ => 84,
        };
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
                    self.send(turn, order, Ask::Study(tech));
                    continue;
                }
                turn.save(cost);
                // While the price is far off a Villager pays for itself.
                if turn.bank.food < 50 || queue > 0 {
                    continue;
                }
            }
            if queue < 1 + usize::from(turn.bank.food > 150)
                && count + queued < cap
                && turn.pay(rules::unit_cost(UnitKind::Villager))
            {
                let order = Order::Train {
                    building: town.id(),
                    kind: UnitKind::Villager,
                };
                self.send(turn, order, Ask::Other("villager"));
            }
        }

        // --- Buildings the Steward does not plan, the most wanted first.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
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
        let makers = done(BuildingKind::ArcheryRange) + done(BuildingKind::Barracks);
        let margin = 3 + 2 * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 3 {
            self.build(turn, BuildingKind::House, home, 16, 1, &villagers, &mut busy);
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
        // Fallback farm recovery: a bad start with no land food must not freeze the town.
        let farms = total(BuildingKind::Farm);
        let farm_target = (count / 3 + 1).max(2);
        let natural_food = world
            .resources_in(Some(ResourceKind::Food), around(home, 24))
            .into_iter()
            .filter(|n| n.remaining > 0 && !world.known_water(n.tile))
            .count();
        if done(BuildingKind::Mill) > 0
            && farms < farm_target
            && (eco.stockpile().food < 300 || natural_food <= 2)
            && turn.bank.wood >= 60
        {
            let near = buildings
                .iter()
                .find(|b| b.kind() == BuildingKind::Mill && b.complete())
                .map(|b| b.center())
                .unwrap_or(home);
            self.build(turn, BuildingKind::Farm, near, 12, 1, &villagers, &mut busy);
        }
        // Where a camp or Mill found no site, these two open the way to the Feudal Age.
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        if advancing || !dark || stranded {
            if total(BuildingKind::MiningCamp) == 0
                && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, BuildingKind::MiningCamp, gold.tile, 5, 2, &villagers, &mut busy);
            }
            if total(BuildingKind::Barracks) == 0 {
                self.build(turn, BuildingKind::Barracks, home, 20, 3, &villagers, &mut busy);
            }
        }
        if !dark && done(BuildingKind::Barracks) > 0 {
            let ranges = total(BuildingKind::ArcheryRange);
            let wanted = match count {
                0..=19 => 1,
                20..=26 => 2,
                27..=34 => 3,
                _ => 4,
            };
            if ranges < wanted.min(2) {
                self.build(turn, BuildingKind::ArcheryRange, home, 24, 3, &villagers, &mut busy);
            } else if total(BuildingKind::Blacksmith) == 0 && soldiers >= 3 {
                self.build(turn, BuildingKind::Blacksmith, home, 24, 2, &villagers, &mut busy);
            } else if total(BuildingKind::Market) == 0 && soldiers >= 6 {
                self.build(turn, BuildingKind::Market, home, 24, 2, &villagers, &mut busy);
            } else if ranges < wanted && turn.bank.wood >= 250 {
                self.build(turn, BuildingKind::ArcheryRange, home, 26, 2, &villagers, &mut busy);
            }
        }
        if matches!(eco.age(), Age::Castle | Age::Imperial) {
            if total(BuildingKind::SiegeWorkshop) == 0 {
                self.build(turn, BuildingKind::SiegeWorkshop, home, 28, 4, &villagers, &mut busy);
            } else if total(BuildingKind::TownCenter) < 2 && count >= 34 {
                self.build(turn, BuildingKind::TownCenter, home, 34, 4, &villagers, &mut busy);
            }
        }
        if total(BuildingKind::TownCenter) == 0 && !dark {
            self.build(turn, BuildingKind::TownCenter, home, 30, 8, &villagers, &mut busy);
        }

        self.trade(turn, eco, &buildings, saving);
        self.study(turn, eco, &buildings, count, soldiers);
        self.train(turn, eco, &buildings, soldiers, count);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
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
        let weights: [u8; 4] = match eco.age() {
            Age::Dark if advancing => [30, 45, 25, 0],
            Age::Dark if saving => [80, 18, 2, 0],
            Age::Dark if count < 8 => [60, 40, 0, 0],
            Age::Dark => [58, 42, 0, 0],
            _ if saving => [68, 15, 17, 0],
            _ if s.food < 250 => [70, 14, 16, 0],
            _ if s.wood > 600 => [56, 10, 34, 0],
            _ => [55, 21, 24, 0],
        };
        for town in buildings {
            for seat in town.garrison() {
                if let Some(report) = seat.steward
                    && (report.weights != weights || report.training || report.cap != 100)
                    && self.due("steward", turn.now, 2 * turn.hz)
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
        // A Steward put out of a fallen Town Center takes the next seat that is free.
        if let Some(steward) = turn.world.my_units(Some(UnitKind::Steward)).first()
            && steward.idle()
            && let Some(town) = buildings.iter().find(|b| {
                b.kind() == BuildingKind::TownCenter
                    && b.complete()
                    && !b.garrison().iter().any(|g| g.steward.is_some())
            })
            && self.due("seat", turn.now, 5 * turn.hz)
        {
            let order = Order::Garrison {
                unit: steward.id(),
                building: town.id(),
            };
            self.send(turn, order, Ask::Other("seat"));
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
            let inside = town.garrison().iter().any(|g| g.kind == UnitKind::Villager);
            if inside {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            } else {
                self.belled = false;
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
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let building = market.id();
        let floor = if saving { 350 } else { 450 };
        let order = if s.stone >= 100 && prices.stone > 40 {
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if s.wood > 700 && prices.wood > 40 {
            Some(Order::MarketSell { building, resource: TradeResource::Wood })
        } else if s.food > 1400 && prices.food > 40 {
            Some(Order::MarketSell { building, resource: TradeResource::Food })
        } else if s.gold > floor && s.food < 200 && prices.food < 200 {
            Some(Order::MarketBuy { building, resource: TradeResource::Food })
        } else if s.gold > 450 && s.wood < 100 && prices.wood < 200 {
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
        let army = world.my_units(None);
        let mut lines: BTreeMap<u16, usize> = BTreeMap::new();
        for u in army.iter().filter(|u| u.is_military()) {
            *lines.entry(self.profile(u.kind()).line as u16).or_insert(0) += 1;
        }
        let of_line = |line: UnitKind| lines.get(&(line as u16)).copied().unwrap_or(0);
        let foes = world.visible_enemies();
        let riders = foes
            .iter()
            .filter(|e| e.is_military() && rules::unit_counter_bonus(UnitKind::Spearman, e.kind()) > 5)
            .count();
        let swords = of_line(UnitKind::Militia);
        let spears = of_line(UnitKind::Spearman);
        let archers = of_line(UnitKind::Archer);
        let rams = of_line(UnitKind::BatteringRam);
        let raided = self.home_hit > 0 && turn.now < self.home_hit + 20 * turn.hz;
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| {
            let rank = match b.kind() {
                BuildingKind::SiegeWorkshop => 0,
                BuildingKind::ArcheryRange => 1,
                _ => 2,
            };
            (rank, b.state.production_queue.len(), b.id())
        });
        // Every soldier eats one food a minute; a hungry army shoots at half speed.
        let crowded = soldiers > 16 + count * 14 / 10 || eco.state.food_upkeep_shortage;
        for b in makers {
            let queue = b.state.production_queue.len();
            let kind = match b.kind() {
                BuildingKind::SiegeWorkshop if rams < 5 && queue == 0 && soldiers >= 8 => {
                    pick(BuildingKind::SiegeWorkshop, UnitKind::BatteringRam)
                }
                _ if crowded || queue >= 2 => None,
                BuildingKind::ArcheryRange => {
                    if turn.bank.gold < 45 && turn.bank.food > 200 && turn.bank.wood > 120 {
                        pick(BuildingKind::ArcheryRange, UnitKind::Skirmisher)
                    } else {
                        pick(BuildingKind::ArcheryRange, UnitKind::Archer)
                    }
                }
                BuildingKind::Barracks if eco.age() == Age::Dark => {
                    if raided && soldiers < 3 {
                        pick(BuildingKind::Barracks, UnitKind::Militia)
                    } else {
                        None
                    }
                }
                BuildingKind::Barracks if queue == 0 => {
                    if spears < riders.min(12) {
                        pick(BuildingKind::Barracks, UnitKind::Spearman)
                    } else if swords < 2 + archers / 2 && swords < 30 {
                        pick(BuildingKind::Barracks, UnitKind::Militia)
                    } else {
                        None
                    }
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
            } else if b.kind() == BuildingKind::SiegeWorkshop {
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
            let cost = rules::tech_cost(tech);
            if turn.pay(cost) {
                let order = Order::Research {
                    building: place.id(),
                    tech,
                };
                self.send(turn, order, Ask::Study(tech));
            } else if matches!(tech, Tech::Fletching | Tech::Crossbowman | Tech::BodkinArrow) {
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
        kind: BuildingKind,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now) {
            return false;
        }
        let cost = rules::building_cost(kind);
        if !turn.pay(cost) {
            turn.save(cost);
            return false;
        }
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
        if !self.due("idle", turn.now, 15 * turn.hz) {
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
            idle.truncate(3);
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
                    .filter(|n| {
                        n.remaining > 0
                            && !self.bad_nodes.contains_key(&n.id)
                            && !world.known_water(n.tile)
                            && (!world.land_known(from)
                                || world.land_reachable(from, n.tile))
                    })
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
}

impl Ai {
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
