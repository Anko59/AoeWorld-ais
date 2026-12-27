//! Early Conqueror: a plain, busy town that turns everything into ONE mixed host with rams, and
//! from the middle game marches it from neighbour to neighbour, nearest and weakest first.
use aoe_sdk::{
    AnimalKind, Age, Building, BuildingKind as B, CommandResult, EntityId, Event, Order,
    ResourceKind as R, ResourceNode, Stockpile, Tech, TileCoord, TileRect, TradeResource, Unit,
    UnitKind as U, UnitTask, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

mod war;

#[derive(Clone, Copy)]
pub enum Ask {
    Site(B, TileCoord),
    Node(u64),
    Animal(EntityId),
    Study(Tech),
    Other,
}

#[derive(Default)]
pub struct Ai {
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<(B, TileCoord, u64)>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_animals: BTreeMap<EntityId, u64>,
    bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    home: Option<TileCoord>,
    spy: Option<EntityId>,
    war: war::War,
}

pub fn new() -> impl Player {
    Ai::default()
}

/// What one decision shares.
pub struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub now: u64,
    pub hz: u64,
    pub bank: Stockpile,
}

pub fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}

pub fn gap(a: TileCoord, b: TileCoord) -> f64 {
    (distance_squared(a, b) as f64).sqrt()
}

pub fn around(t: TileCoord, r: i32) -> TileRect {
    TileRect::new(TileCoord::new(t.x - r, t.y - r), TileCoord::new(t.x + r + 1, t.y + r + 1))
}

fn covers(have: Stockpile, cost: Stockpile) -> bool {
    have.food >= cost.food
        && have.wood >= cost.wood
        && have.gold >= cost.gold
        && have.stone >= cost.stone
}

fn take(have: &mut Stockpile, cost: Stockpile) {
    have.food = have.food.saturating_sub(cost.food);
    have.wood = have.wood.saturating_sub(cost.wood);
    have.gold = have.gold.saturating_sub(cost.gold);
    have.stone = have.stone.saturating_sub(cost.stone);
}

impl<'a> Turn<'a> {
    pub fn pay(&mut self, cost: Stockpile) -> bool {
        if !covers(self.bank, cost) {
            return false;
        }
        take(&mut self.bank, cost);
        true
    }
    /// Put a price aside so that nothing later in this decision spends it.
    pub fn save(&mut self, cost: Stockpile) {
        take(&mut self.bank, cost);
    }
    pub fn unit_cost(&self, kind: U) -> Stockpile {
        match (self.world.civilisation(), self.world.economy()) {
            (Some(c), Some(e)) => c.unit_cost(kind, &e.researched().collect::<Vec<_>>()),
            _ => rules::unit_cost(kind),
        }
    }
    pub fn building_cost(&self, kind: B) -> Stockpile {
        match (self.world.civilisation(), self.world.economy()) {
            (Some(c), Some(e)) => c.building_cost(kind, &e.researched().collect::<Vec<_>>()),
            _ => rules::building_cost(kind),
        }
    }
}

struct Town {
    buildings: Vec<Building>,
    villagers: Vec<Unit>,
    army: Vec<Unit>,
    busy: BTreeSet<EntityId>,
}

impl Town {
    fn count(&self, kind: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind).count()
    }
    fn done(&self, kind: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind && b.complete()).count()
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event {
                if let Some(ask) = self.asked.remove(sequence) {
                    if *result != CommandResult::Accepted {
                        self.refused(world, ask, *result);
                    }
                }
            }
        }
        let Some(eco) = world.economy() else { return };
        let mine = world.my_units(None);
        let buildings = world.my_buildings(None);
        let tc = buildings.iter().find(|b| b.kind() == B::TownCenter);
        if self.home.is_none() {
            self.home = tc.map(Building::center).or_else(|| mine.first().map(Unit::tile));
        }
        let Some(mut home) = self.home else { return };
        if let Some(t) = tc {
            if !buildings.iter().any(|b| b.kind() == B::TownCenter && near(b.center(), home, 3)) {
                home = t.center();
                self.home = Some(home);
            }
        }
        if self.spy.is_none() && world.seconds() < 30 {
            self.spy = mine.iter().find(|u| u.state.can_auto_scout).map(Unit::id);
            if let Some(id) = self.spy {
                orders.send(Order::AutoScout { unit: id, enabled: true });
            }
        }
        let villagers: Vec<Unit> =
            mine.iter().filter(|u| u.kind() == U::Villager).copied().collect();
        let army: Vec<Unit> = mine
            .iter()
            .filter(|u| u.is_military() && u.kind() != U::Villager && Some(u.id()) != self.spy)
            .copied()
            .collect();
        let mut town = Town { buildings, villagers, army, busy: BTreeSet::new() };
        let hz = u64::from(world.tick_hz().max(1));
        let mut turn =
            Turn { world, orders, now: world.tick(), hz, bank: eco.stockpile() };

        self.shelter(&mut turn, &mut town);
        self.stewards(&mut turn, &mut town, &eco);
        let age = eco.age();
        self.ages(&mut turn, &mut town, age);
        self.houses(&mut turn, &mut town, &eco);
        self.people(&mut turn, &mut town, &eco, age);
        // In Feudal the army only comes first when somebody is at the gate.
        self.schools(&mut turn, &mut town, age, home);
        self.study(&mut turn, &mut town, &eco);
        self.arm(&mut turn, &mut town, &eco);
        self.towns(&mut turn, &mut town, home);
        self.market(&mut turn, &town, &eco);
        self.foundations(&mut turn, &mut town);
        self.work(&mut turn, &mut town, age, home);
        let enemy_seen = world.visible_enemies();
        self.war.run(&mut turn, home, &town.army, &town.buildings, &enemy_seen);
    }
}

impl Ai {
    fn refused(&mut self, world: &World, ask: Ask, result: CommandResult) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        match ask {
            Ask::Site(kind, at) => {
                if !matches!(result, CommandResult::RejectedInsufficientResources) {
                    self.bad_sites.push((kind, at, now + 180 * hz));
                }
            }
            Ask::Node(n) => {
                self.bad_nodes.insert(n, now + 120 * hz);
            }
            Ask::Animal(a) => {
                self.bad_animals.insert(a, now + 90 * hz);
            }
            Ask::Study(t) => {
                self.bad_techs.insert(t as u8, now + 45 * hz);
            }
            Ask::Other => {}
        }
    }

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        let seq = turn.orders.send(order);
        self.asked.insert(seq, ask);
        while self.asked.len() > 600 {
            self.asked.pop_first();
        }
    }

    fn due(&mut self, key: &'static str, now: u64, every: u64) -> bool {
        let next = self.timers.entry(key).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + every;
        true
    }

    fn build(
        &mut self,
        turn: &mut Turn<'_>,
        town: &mut Town,
        kind: B,
        at: TileCoord,
        radius: i32,
        gap_tiles: i32,
        crew: usize,
    ) -> bool {
        if turn.world.civilisation().is_some_and(|c| !c.building_available(kind)) {
            return false;
        }
        let cost = turn.building_cost(kind);
        if !covers(turn.bank, cost) {
            return false;
        }
        let now = turn.now;
        self.bad_sites.retain(|s| s.2 > now);
        let avoid: Vec<TileCoord> =
            self.bad_sites.iter().filter(|s| s.0 == kind).map(|s| s.1).collect();
        let Some(origin) = turn
            .world
            .find_build_site(kind, at, radius, gap_tiles, &avoid)
            .or_else(|| turn.world.find_build_site(kind, at, radius + 6, 0, &avoid))
        else {
            return false;
        };
        let mut hands: Vec<&Unit> = town
            .villagers
            .iter()
            .filter(|v| !town.busy.contains(&v.id()) && v.state.task != UnitTask::Building)
            .collect();
        hands.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), origin), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(crew).map(|v| v.id()).collect();
        if builders.is_empty() {
            return false;
        }
        town.busy.extend(builders.iter().copied());
        turn.pay(cost);
        self.send(turn, Order::Build { builders, kind, origin }, Ask::Site(kind, origin));
        true
    }

    /// Seated Stewards run fields, camps and most hands; we only tell them what the stores lack.
    fn stewards(&mut self, turn: &mut Turn<'_>, town: &mut Town, eco: &aoe_sdk::Economy) {
        if !self.due("steward", turn.now, 5 * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let age = eco.age();
        let weights: [u8; 4] = match age {
            Age::Dark if town.villagers.len() < 10 => [75, 25, 0, 0],
            Age::Dark => [58, 42, 0, 0],
            _ if s.wood < 200 && s.food > 250 => [30, 56, 14, 0],
            _ if s.food < 200 && s.wood > 400 => [70, 15, 15, 0],
            Age::Feudal => [50, 34, 16, 0],
            _ if s.food > 1500 && s.gold < 500 => [30, 26, 40, 4],
            _ if s.wood > 1200 => [55, 10, 30, 5],
            _ if s.gold > 1200 => [60, 30, 8, 2],
            _ => [46, 30, 20, 4],
        };
        let seats: Vec<(EntityId, bool)> = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .flat_map(|b| b.garrison())
            .filter_map(|g| {
                g.steward.map(|r| (g.id, r.weights != weights || r.cap != 100 || r.training))
            })
            .collect();
        for (unit, stale) in seats {
            if stale {
                let order = Order::StewardSettings { unit, weights, cap: 100, training: false };
                self.send(turn, order, Ask::Other);
            }
        }
        // An empty Town Center gets a Steward of its own.
        let Some(empty) = town.buildings.iter().find(|b| {
            b.kind() == B::TownCenter
                && b.complete()
                && !b.garrison().iter().any(|g| g.kind == U::Steward)
        }) else {
            return;
        };
        let roaming = turn.world.my_units(Some(U::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle()) {
            let order = Order::Garrison { unit: steward.id(), building: empty.id() };
            self.send(turn, order, Ask::Other);
        } else if roaming.is_empty()
            && town.villagers.len() >= 45
            && !town.buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward))
        {
            let cost = turn.unit_cost(U::Steward);
            if turn.pay(cost) {
                let order = Order::Train { building: empty.id(), kind: U::Steward };
                self.send(turn, order, Ask::Other);
            }
        }
    }

    /// Villagers run under the Town Center's roof from a real raid and come out after it.
    fn shelter(&mut self, turn: &mut Turn<'_>, town: &mut Town) {
        if !self.due("bell", turn.now, 5 * turn.hz) {
            return;
        }
        let foes: Vec<TileCoord> = turn
            .world
            .visible_enemies()
            .iter()
            .filter(|u| u.is_military() && u.kind() != U::Villager)
            .map(Unit::tile)
            .collect();
        for tc in town.buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let close = foes.iter().filter(|f| near(**f, tc.center(), 11)).count();
            let guards =
                town.army.iter().filter(|a| near(a.tile(), tc.center(), 14)).count();
            if close >= 3 && close * 2 > guards {
                let room = usize::from(tc.garrison_capacity()).saturating_sub(tc.garrison().len());
                let mut near_v: Vec<&Unit> = town
                    .villagers
                    .iter()
                    .filter(|v| near(v.tile(), tc.center(), 16))
                    .collect();
                near_v.sort_by_key(|v| distance_squared(v.tile(), tc.center()));
                let units: Vec<EntityId> = near_v.iter().take(room).map(|v| v.id()).collect();
                if !units.is_empty() {
                    town.busy.extend(units.iter().copied());
                    self.send(
                        turn,
                        Order::GarrisonSelection { units, building: tc.id() },
                        Ask::Other,
                    );
                }
            } else if close == 0 && !tc.garrison().is_empty() {
                self.send(turn, Order::BackToWork { building: tc.id() }, Ask::Other);
            }
        }
    }

    fn ready_tech(&self, turn: &Turn<'_>, town: &Town, tech: Tech) -> Option<(Stockpile, EntityId)> {
        let eco = turn.world.economy()?;
        if eco.has_researched(tech) || self.bad_techs.get(&(tech as u8)).is_some_and(|t| *t > turn.now)
        {
            return None;
        }
        let civ = turn.world.civilisation()?;
        let row = civ.technologies().iter().find(|r| r.tech == tech)?;
        let done: Vec<Tech> = eco.researched().collect();
        let is_age = matches!(tech, Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge);
        if !is_age && (row.age > eco.age() || !civ.meets_technology_prerequisite(row, &done)) {
            return None;
        }
        if is_age && row.building_kinds.iter().filter(|k| town.done(**k) > 0).count() < row.building_count
        {
            return None;
        }
        if town.buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech)) {
            return None;
        }
        let at = town
            .buildings
            .iter()
            .filter(|b| b.kind() == row.building && b.complete())
            .min_by_key(|b| b.state.production_queue.len())?;
        Some((civ.tech_cost(tech, &done), at.id()))
    }

    fn ages(&mut self, turn: &mut Turn<'_>, town: &mut Town, age: Age) {
        let villagers = town.villagers.len();
        let (tech, need) = match age {
            Age::Dark => (Tech::FeudalAge, 21),
            Age::Feudal => (Tech::CastleAge, 30),
            Age::Castle => (Tech::ImperialAge, 80),
            Age::Imperial => return,
        };
        if villagers < need || (tech == Tech::ImperialAge && town.army.len() < 30) {
            return;
        }
        let Some((cost, building)) = self.ready_tech(turn, town, tech) else { return };
        let queued = town
            .buildings
            .iter()
            .find(|b| b.id() == building)
            .map_or(0, |b| b.state.production_queue.len());
        if turn.pay(cost) {
            if queued <= 1 {
                self.send(turn, Order::Research { building, tech }, Ask::Study(tech));
            }
        } else {
            turn.save(cost);
        }
    }

    fn houses(&mut self, turn: &mut Turn<'_>, town: &mut Town, eco: &aoe_sdk::Economy) {
        let schools = town
            .buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::Barracks | B::ArcheryRange | B::Stable))
            .count() as u32;
        let spare = 5 + schools * 2 + town.count(B::TownCenter) as u32 * 2;
        let coming = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::House && !b.complete())
            .count() as u32;
        if eco.free_population() + coming * 5 >= spare
            || eco.population_cap() >= 1500
            || coming >= 4
            || !self.due("house", turn.now, 4 * turn.hz)
        {
            return;
        }
        let Some(home) = self.home else { return };
        // Houses stand a little way out, so that they do not wall the Town Center in.
        let k = town.count(B::House) as i32;
        let (dx, dy) = [(-9, -9), (9, -9), (-9, 9), (9, 9), (0, -13), (0, 13), (-13, 0), (13, 0)]
            [(k / 3).rem_euclid(8) as usize];
        let at = TileCoord::new(home.x + dx, home.y + dy);
        if !self.build(turn, town, B::House, at, 10, 1, 1) {
            self.build(turn, town, B::House, home, 30, 0, 1);
        }
    }

    fn people(&mut self, turn: &mut Turn<'_>, town: &mut Town, eco: &aoe_sdk::Economy, age: Age) {
        let cap = (110 + 40 * town.done(B::TownCenter)).min(230);
        let mut count = town.villagers.len()
            + town
                .buildings
                .iter()
                .map(|b| b.state.queued_units().filter(|u| *u == U::Villager).count())
                .sum::<usize>();
        let mut room = eco.free_population();
        let tcs: Vec<(EntityId, usize)> = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(|b| (b.id(), b.state.production_queue.len()))
            .collect();
        let _ = age;
        for (id, queue) in tcs {
            if count >= cap || room == 0 || queue >= 1 {
                continue;
            }
            let cost = turn.unit_cost(U::Villager);
            if !turn.pay(cost) {
                break;
            }
            count += 1;
            room -= 1;
            self.send(turn, Order::Train { building: id, kind: U::Villager }, Ask::Other);
        }
    }

    fn schools(&mut self, turn: &mut Turn<'_>, town: &mut Town, age: Age, home: TileCoord) {
        if !self.due("school", turn.now, 3 * turn.hz) {
            return;
        }
        let v = town.villagers.len();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let rich = turn.bank.wood > 600;
        let enemy = self.war.nearest_enemy(home);
        // The schools face the neighbour, a short walk out of the town.
        let front = enemy.map_or(home, |e| war::toward(home, e, 10));
        let barracks = if v < 14 {
            0
        } else if age == Age::Dark {
            1
        } else if !castle {
            2
        } else {
            (v / 22 + usize::from(rich) * 3).clamp(3, 12)
        };
        // The two buildings the Castle Age asks for come before any second school.
        let mut wishes: Vec<(B, usize)> = vec![
            (B::LumberCamp, usize::from(v >= 10)),
            (B::Barracks, barracks.min(1)),
            (B::Blacksmith, usize::from(age != Age::Dark)),
            (B::Market, usize::from(age != Age::Dark)),
            (B::Barracks, barracks),
        ];
        if age != Age::Dark {
            wishes.push((B::ArcheryRange, if castle { 1 + v / 70 } else { usize::from(v >= 34) }));
        }
        if castle {
            wishes.push((B::Stable, 1 + usize::from(v > 80) + usize::from(rich && v > 100)));
            wishes.push((B::SiegeWorkshop, 1 + usize::from(v > 110)));
            wishes.push((B::University, usize::from(v >= 60)));
            wishes.push((B::Monastery, usize::from(v >= 75)));
        }
        for (kind, want) in wishes {
            if town.count(kind) >= want {
                continue;
            }
            if town.buildings.iter().filter(|b| b.kind() == kind && !b.complete()).count() >= 2 {
                continue;
            }
            if turn.world.civilisation().is_some_and(|c| !c.building_available(kind)) {
                continue;
            }
            let cost = turn.building_cost(kind);
            if !covers(turn.bank, cost) {
                // The next school is owed: nothing below may eat its timber.
                if matches!(
                    kind,
                    B::Barracks | B::SiegeWorkshop | B::Blacksmith | B::Market | B::LumberCamp
                ) {
                    turn.save(Stockpile { wood: cost.wood, food: 0, gold: 0, stone: 0 });
                }
                continue;
            }
            if kind == B::LumberCamp {
                let mut trees = turn.world.resources_in(Some(R::Wood), around(home, 30));
                trees.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
                let at = trees
                    .iter()
                    .find(|n| trees.iter().filter(|m| near(m.tile, n.tile, 4)).take(8).count() >= 8)
                    .map(|n| n.tile);
                if at.is_some_and(|at| self.build(turn, town, kind, at, 5, 0, 2)) {
                    return;
                }
                continue;
            }
            if self.build(turn, town, kind, front, 22, 1, 2) {
                return;
            }
            if self.build(turn, town, kind, home, 34, 0, 2) {
                return;
            }
        }
    }

    fn study(&mut self, turn: &mut Turn<'_>, town: &mut Town, eco: &aoe_sdk::Economy) {
        use Tech as T;
        if !self.due("study", turn.now, 3 * turn.hz) || eco.age() == Age::Dark {
            if eco.age() == Age::Dark {
                if town.villagers.len() >= 9 {
                    if let Some((cost, building)) = self.ready_tech(turn, town, T::Loom) {
                        if turn.pay(cost) {
                            self.send(
                                turn,
                                Order::Research { building, tech: T::Loom },
                                Ask::Study(T::Loom),
                            );
                        }
                    }
                }
            }
            return;
        }
        // (technology, soldiers it asks for)
        const LIST: [(Tech, usize); 40] = [
            (T::DoubleBitAxe, 0),
            (T::HorseCollar, 0),
            (T::GoldMining, 0),
            (T::Wheelbarrow, 0),
            (T::ManAtArms, 4),
            (T::LongSwordsman, 8),
            (T::Crossbowman, 8),
            (T::Fletching, 8),
            (T::Forging, 10),
            (T::ScaleMailArmor, 10),
            (T::BowSaw, 0),
            (T::HeavyPlow, 0),
            (T::Pikeman, 15),
            (T::BodkinArrow, 20),
            (T::ChainMailArmor, 20),
            (T::IronCasting, 25),
            (T::TwoHandedSwordsman, 15),
            (T::Champion, 25),
            (T::Arbalester, 25),
            (T::HandCart, 0),
            (T::PaddedArcherArmor, 25),
            (T::ScaleBardingArmor, 25),
            (T::Squires, 25),
            (T::Arson, 25),
            (T::CappedRam, 30),
            (T::PlateMailArmor, 40),
            (T::BlastFurnace, 40),
            (T::Bracer, 40),
            (T::LeatherArcherArmor, 40),
            (T::ChainBardingArmor, 40),
            (T::LightCavalry, 20),
            (T::Cavalier, 40),
            (T::Halberdier, 50),
            (T::EliteSkirmisher, 40),
            (T::Conscription, 60),
            (T::GoldShaftMining, 40),
            (T::TwoManSaw, 40),
            (T::CropRotation, 40),
            (T::SiegeRam, 60),
            (T::Paladin, 80),
        ];
        let soldiers = town.army.len();
        let mut started = 0;
        for (tech, need) in LIST {
            if soldiers < need {
                continue;
            }
            let Some((cost, building)) = self.ready_tech(turn, town, tech) else { continue };
            if turn.pay(cost) {
                self.send(turn, Order::Research { building, tech }, Ask::Study(tech));
                started += 1;
                if started >= 2 {
                    break;
                }
            }
        }
    }

    /// The mixed host: swords the body, spears against riders, bows behind, riders on the wing,
    /// rams for the walls.
    fn arm(&mut self, turn: &mut Turn<'_>, town: &mut Town, eco: &aoe_sdk::Economy) {
        let Some(civ) = turn.world.civilisation() else { return };
        let age = eco.age();
        let done: Vec<Tech> = eco.researched().collect();
        let mut room = eco.free_population();
        let mut have = [0usize; 5]; // swords, spears, bows, riders, rams
        let role = |k: U| {
            let p = civ.unit_profile(k)?;
            Some(if p.line == U::BatteringRam {
                4
            } else if p.line == U::Spearman {
                1
            } else if p.range >= 3 {
                2
            } else {
                0
            })
        };
        let riders: BTreeSet<U> =
            civ.training_options(B::Stable, age, &done).into_iter().collect();
        for u in &town.army {
            let k = u.kind();
            let r = if riders.contains(&k) { Some(3) } else { role(k) };
            have[r.unwrap_or(0)] += 1;
        }
        for b in &town.buildings {
            for k in b.state.queued_units() {
                let r = if riders.contains(&k) { Some(3) } else { role(k) };
                if k != U::Villager {
                    have[r.unwrap_or(0)] += 1;
                }
            }
        }
        let foe = self.war.foe_mix();
        let total: usize = have.iter().sum();
        // A Feudal town without a raid keeps only a small screen, so that the age comes early.
        let limit = match age {
            Age::Dark => 0,
            Age::Feudal => {
                if self.war.alarm > 0 {
                    40
                } else {
                    8
                }
            }
            _ => 900,
        };
        if total >= limit {
            return;
        }
        let spear_share = (12 + foe.riders * 40 / (foe.all + 1)).min(40);
        let bow_share = if age >= Age::Castle { 22 + foe.foot * 15 / (foe.all + 1) } else { 15 };
        let shares = [100usize.saturating_sub(spear_share + bow_share + 14), spear_share, bow_share, 14];
        let want_rams = if age >= Age::Castle { (2 + total / 25).min(10) } else { 0 };

        // Rams are paid before the men.
        let order_of = [B::SiegeWorkshop, B::Barracks, B::ArcheryRange, B::Stable, B::Castle];
        for kind in order_of {
            let options = civ.training_options(kind, age, &done);
            let schools: Vec<(EntityId, usize)> = town
                .buildings
                .iter()
                .filter(|b| b.kind() == kind && b.complete())
                .map(|b| (b.id(), b.state.production_queue.len()))
                .collect();
            for (id, queue) in schools {
                if queue >= 1 || room == 0 {
                    continue;
                }
                let pick: Option<U> = match kind {
                    B::SiegeWorkshop => options
                        .iter()
                        .copied()
                        .find(|k| role(*k) == Some(4))
                        .filter(|_| have[4] < want_rams),
                    B::Barracks => {
                        let sword = options.iter().copied().find(|k| role(*k) == Some(0));
                        let spear = options.iter().copied().find(|k| role(*k) == Some(1));
                        let short = |i: usize| have[i] * 100 / (total + 1);
                        match (sword, spear) {
                            (Some(s), Some(p)) => {
                                if short(1) < shares[1] && short(1) * shares[0] <= short(0) * shares[1]
                                {
                                    Some(p)
                                } else if turn.bank.gold >= turn.unit_cost(s).gold {
                                    Some(s)
                                } else {
                                    Some(p)
                                }
                            }
                            (s, p) => s.or(p),
                        }
                    }
                    B::ArcheryRange => {
                        let skirm = foe.bows * 2 > foe.all && foe.all > 10;
                        options
                            .iter()
                            .copied()
                            .filter(|k| role(*k) == Some(2))
                            .min_by_key(|k| {
                                let gold = turn.unit_cost(*k).gold;
                                if skirm || turn.bank.gold < 100 { gold } else { 1000 - gold.min(999) }
                            })
                            .filter(|_| have[2] * 100 <= (total + 4) * (shares[2] + 8))
                    }
                    B::Stable => options
                        .iter()
                        .copied()
                        .max_by_key(|k| {
                            let c = turn.unit_cost(*k);
                            if covers(turn.bank, c) { c.food + c.gold } else { 0 }
                        })
                        .filter(|_| have[3] * 100 <= (total + 6) * (shares[3] + 6)),
                    _ => options.first().copied(),
                };
                let Some(unit) = pick else { continue };
                let cost = turn.unit_cost(unit);
                if !turn.pay(cost) {
                    if kind == B::SiegeWorkshop {
                        turn.save(cost);
                    }
                    continue;
                }
                room -= 1;
                have[if kind == B::Stable { 3 } else { role(unit).unwrap_or(0) }] += 1;
                self.send(turn, Order::Train { building: id, kind: unit }, Ask::Other);
            }
        }
    }

    /// Further Town Centers: on rich ground early, and on the ground of the fallen later.
    fn towns(&mut self, turn: &mut Turn<'_>, town: &mut Town, home: TileCoord) {
        let v = town.villagers.len();
        let have = town.count(B::TownCenter);
        let want = if have == 0 {
            1
        } else if turn.world.economy().is_none_or(|e| e.age() < Age::Castle) {
            1
        } else {
            (1 + v / 35).min(5) + self.war.fallen.len().min(3)
        };
        if have >= want
            || town.buildings.iter().any(|b| b.kind() == B::TownCenter && !b.complete())
            || !self.due("town", turn.now, 15 * turn.hz)
        {
            return;
        }
        let cost = turn.building_cost(B::TownCenter);
        if !covers(turn.bank, cost) {
            turn.save(Stockpile { wood: cost.wood.min(turn.bank.wood), food: 0, gold: 0, stone: cost.stone });
            return;
        }
        let centres: Vec<TileCoord> = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let foes = self.war.enemy_spots();
        let free = |t: &TileCoord| {
            !centres.iter().any(|c| near(*c, *t, 18)) && !foes.iter().any(|f| near(*f, *t, 28))
        };
        let mut spot = self.war.fallen.iter().copied().find(|t| free(t));
        if spot.is_none() {
            let mut trees = turn.world.resources_in(Some(R::Wood), around(home, 60));
            trees.retain(|n| free(&n.tile));
            trees.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
            spot = trees
                .iter()
                .step_by(12)
                .find(|n| {
                    trees.iter().filter(|m| near(m.tile, n.tile, 6)).take(20).count() >= 20
                })
                .map(|n| n.tile);
        }
        let at = spot.unwrap_or(TileCoord::new(home.x + 20, home.y + 8));
        if centres.is_empty() {
            self.build(turn, town, B::TownCenter, home, 30, 0, 8);
        } else {
            self.build(turn, town, B::TownCenter, at, 16, 1, 6);
        }
    }

    fn market(&mut self, turn: &mut Turn<'_>, town: &Town, eco: &aoe_sdk::Economy) {
        if !self.due("market", turn.now, 3 * turn.hz) {
            return;
        }
        let Some(m) = town.buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let s = eco.stockpile();
        let price = eco.market_prices();
        let trade = if s.food > 1400 && s.gold < 500 {
            Some((TradeResource::Food, false))
        } else if s.wood > 1600 && s.gold < 500 {
            Some((TradeResource::Wood, false))
        } else if s.stone > 800 {
            Some((TradeResource::Stone, false))
        } else if s.gold > 700 && s.wood < 150 && price.wood < 250 {
            Some((TradeResource::Wood, true))
        } else if s.gold > 700 && s.food < 150 && price.food < 250 {
            Some((TradeResource::Food, true))
        } else {
            None
        };
        if let Some((resource, buy)) = trade {
            self.send(
                turn,
                Order::MarketTrade { building: m.id(), resource, buy, lots: 2 },
                Ask::Other,
            );
        }
    }

    fn foundations(&mut self, turn: &mut Turn<'_>, town: &mut Town) {
        if !self.due("finish", turn.now, 6 * turn.hz) {
            return;
        }
        let open: Vec<(EntityId, TileCoord, B)> = town
            .buildings
            .iter()
            .filter(|b| !b.complete())
            .map(|b| (b.id(), b.center(), b.kind()))
            .collect();
        for (id, at, kind) in open {
            let workers = town
                .villagers
                .iter()
                .filter(|v| v.state.task == UnitTask::Building && near(v.tile(), at, 5))
                .count();
            let want = if kind == B::TownCenter { 6 } else { 1 };
            if workers >= want {
                continue;
            }
            let mut hands: Vec<&Unit> = town
                .villagers
                .iter()
                .filter(|v| !town.busy.contains(&v.id()) && v.state.task != UnitTask::Building)
                .collect();
            hands.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), at), v.id()));
            let builders: Vec<EntityId> =
                hands.iter().take(want - workers).map(|v| v.id()).collect();
            if !builders.is_empty() {
                town.busy.extend(builders.iter().copied());
                self.send(turn, Order::Construct { builders, building: id }, Ask::Other);
            }
        }
    }

    /// Every hand to the resource the stores lack; idle ones at once, a few others now and then.
    fn work(&mut self, turn: &mut Turn<'_>, town: &mut Town, age: Age, home: TileCoord) {
        let now = turn.now;
        self.bad_nodes.retain(|_, t| *t > now);
        self.bad_animals.retain(|_, t| *t > now);
        let n = town.villagers.len();
        let s = turn.world.economy().map(|e| e.stockpile()).unwrap_or_default();
        let mut weight: [u32; 4] = match age {
            Age::Dark => [62, 38, 0, 0],
            Age::Feudal => [50, 36, 14, 0],
            Age::Castle => [42, 34, 19, 5],
            Age::Imperial => [40, 32, 24, 4],
        };
        if age == Age::Dark && n < 8 {
            weight = [85, 15, 0, 0];
        }
        let stock = [s.food, s.wood, s.gold, s.stone];
        for i in 0..4 {
            if stock[i] > 1800 {
                weight[i] /= 3;
            } else if stock[i] > 900 {
                weight[i] = weight[i] * 2 / 3;
            }
        }
        if s.stone > 500 {
            weight[3] = 0;
        }
        let total = weight.iter().sum::<u32>().max(1);
        let want: [usize; 4] = std::array::from_fn(|i| n * weight[i] as usize / total as usize);
        let mut on = [0usize; 4];
        let index = |r: R| match r {
            R::Food => 0,
            R::Wood => 1,
            R::Gold => 2,
            R::Stone => 3,
        };
        for v in &town.villagers {
            if v.state.task != UnitTask::Idle {
                if let Some(r) = v.state.gathering {
                    on[index(r)] += 1;
                }
            }
        }
        let mut free: Vec<Unit> = town
            .villagers
            .iter()
            .filter(|v| v.idle() && !town.busy.contains(&v.id()) && v.managed_by().is_none())
            .copied()
            .collect();
        free.truncate(14);
        if self.due("shift", turn.now, 8 * turn.hz) {
            // Move a few from the fattest job to the thinnest.
            let over = (0..4).max_by_key(|i| on[*i] as i64 - want[*i] as i64).unwrap_or(0);
            let under = (0..4).min_by_key(|i| on[*i] as i64 - want[*i] as i64).unwrap_or(0);
            if on[over] > want[over] + 2 && on[under] + 2 < want[under] {
                let moved: Vec<Unit> = town
                    .villagers
                    .iter()
                    .filter(|v| {
                        !town.busy.contains(&v.id())
                            && v.managed_by().is_none()
                            && v.state.gathering.map(index) == Some(over)
                            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                            && v.state.carried.is_none_or(|c| c.amount <= 3)
                    })
                    .take(1 + n / 40)
                    .copied()
                    .collect();
                on[over] -= moved.len();
                free.extend(moved);
            }
        }
        if free.is_empty() {
            return;
        }

        let drops: Vec<(TileCoord, B)> = town
            .buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(b.kind(), B::TownCenter | B::Mill | B::LumberCamp | B::MiningCamp)
            })
            .map(|b| (b.center(), b.kind()))
            .collect();
        let fed = |t: TileCoord| drops.iter().any(|(d, k)| {
            matches!(k, B::TownCenter | B::Mill) && near(*d, t, 13)
        }) || near(home, t, 13);
        let animals: Vec<aoe_sdk::Animal> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Sheep | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && a.owner.is_none_or(|p| Some(p) == turn.world.me())
                    && !self.bad_animals.contains_key(&a.id)
                    && (near(home, a.position.tile_floor(), 24) || a.owner.is_some() && fed(a.position.tile_floor()))
            })
            .collect();
        // Wild food and trees or ore near each drop-off, found once.
        let mut nodes: [Vec<ResourceNode>; 4] = Default::default();
        for (i, kind) in [R::Food, R::Wood, R::Gold, R::Stone].into_iter().enumerate() {
            let need = free.len() > 0 && (on[i] < want[i] || i < 2);
            if !need {
                continue;
            }
            let mut seen = BTreeSet::new();
            for (d, k) in &drops {
                let fits = match k {
                    B::TownCenter => true,
                    B::Mill => i == 0,
                    B::LumberCamp => i == 1,
                    B::MiningCamp => i >= 2,
                    _ => false,
                };
                if !fits {
                    continue;
                }
                for node in turn.world.resources_in(Some(kind), around(*d, 9)) {
                    if !self.bad_nodes.contains_key(&node.id)
                        && !turn.world.known_water(node.tile)
                        && seen.insert(node.id)
                    {
                        nodes[i].push(node);
                    }
                }
            }
        }
        let farms: Vec<(EntityId, TileCoord, Option<u16>)> = town
            .buildings
            .iter()
            .filter(|b| {
                b.kind() == B::Farm && b.complete() && !self.bad_animals.contains_key(&b.id())
            })
            .map(|b| (b.id(), b.center(), b.state.food_remaining))
            .collect();
        let mut tended: BTreeSet<EntityId> = BTreeSet::new();
        for (id, at, _) in &farms {
            if town.villagers.iter().any(|v| {
                v.state.gathering == Some(R::Food)
                    && v.state.task != UnitTask::Idle
                    && near(v.tile(), *at, 2)
            }) {
                tended.insert(*id);
            }
        }
        let mut hunters: BTreeMap<EntityId, usize> = BTreeMap::new();
        let mut taken: BTreeMap<u64, usize> = BTreeMap::new();
        let mut camps_wanted: [Option<TileCoord>; 4] = [None; 4];
        let mut farm_wanted = 0;
        for v in free {
            let mut ranking: Vec<usize> = (0..4).collect();
            ranking.sort_by_key(|i| on[*i] as i64 * 100 / (want[*i] as i64).max(1) + i64::from(want[*i] == 0) * 10_000);
            let from = v.tile();
            let mut placed = false;
            for i in ranking {
                if want[i] == 0 && i >= 2 {
                    continue;
                }
                if i == 0 {
                    let prey = animals
                        .iter()
                        .filter(|a| hunters.get(&a.id).copied().unwrap_or(0) < 6)
                        .min_by_key(|a| distance_squared(a.position.tile_floor(), from));
                    if let Some(a) = prey {
                        *hunters.entry(a.id).or_insert(0) += 1;
                        let order = Order::Hunt { units: vec![v.id()], animal: a.id };
                        self.send(turn, order, Ask::Animal(a.id));
                        placed = true;
                    }
                }
                if !placed {
                    let pick = nodes[i]
                        .iter()
                        .filter(|r| taken.get(&r.id).copied().unwrap_or(0) < 2)
                        .min_by_key(|r| {
                            let crowd = taken.get(&r.id).copied().unwrap_or(0) as i64;
                            (distance_squared(r.tile, from) + crowd * 20, r.id)
                        });
                    if let Some(r) = pick {
                        *taken.entry(r.id).or_insert(0) += 1;
                        let order = Order::Gather { unit: v.id(), resource: r.id };
                        self.send(turn, order, Ask::Node(r.id));
                        placed = true;
                    } else if i > 0 {
                        camps_wanted[i] = Some(from);
                    }
                }
                if !placed && i == 0 {
                    let farm = farms
                        .iter()
                        .filter(|(id, _, food)| !tended.contains(id) && *food != Some(0))
                        .min_by_key(|(_, at, _)| distance_squared(*at, from));
                    if let Some((farm, _, _)) = farm {
                        tended.insert(*farm);
                        self.send(turn, Order::Farm { unit: v.id(), farm: *farm }, Ask::Animal(*farm));
                        placed = true;
                    } else {
                        farm_wanted += 1;
                    }
                }
                if placed {
                    on[i] += 1;
                    break;
                }
            }
        }
        self.camps(turn, town, home, camps_wanted, want);
        if farm_wanted > 0 && town.count(B::House) > 0 {
            let waiting = town
                .buildings
                .iter()
                .filter(|b| b.kind() == B::Farm && !b.complete())
                .count();
            let centres: Vec<TileCoord> = drops
                .iter()
                .filter(|(_, k)| matches!(k, B::TownCenter | B::Mill))
                .map(|(d, _)| *d)
                .collect();
            let mut more = farm_wanted.min(3).min(5usize.saturating_sub(waiting));
            for c in &centres {
                while more > 0 && self.build(turn, town, B::Farm, *c, 9, 0, 1) {
                    more = 0;
                }
            }
            // No room left beside the drop-offs: another Mill opens new ground.
            if more > 0 && self.due("mill", turn.now, 40 * turn.hz) {
                let k = town.count(B::Mill) as i32;
                let (dx, dy) = [(14, 0), (0, 14), (-14, 0), (0, -14), (14, 14), (-14, -14)]
                    [k.rem_euclid(6) as usize];
                let at = TileCoord::new(home.x + dx, home.y + dy);
                self.build(turn, town, B::Mill, at, 8, 1, 2);
            }
        }
        // Spent fields make room for new ones.
        if self.due("spent", turn.now, 10 * turn.hz) {
            for (id, _, food) in &farms {
                if *food == Some(0) {
                    self.send(turn, Order::Delete { entities: vec![*id] }, Ask::Other);
                }
            }
        }
    }

    /// A new camp beside the nearest thick patch when the old ones are used up.
    fn camps(
        &mut self,
        turn: &mut Turn<'_>,
        town: &mut Town,
        home: TileCoord,
        wanted: [Option<TileCoord>; 4],
        want: [usize; 4],
    ) {
        for (i, kind, camp) in
            [(1, R::Wood, B::LumberCamp), (2, R::Gold, B::MiningCamp), (3, R::Stone, B::MiningCamp)]
        {
            if wanted[i].is_none() || want[i] == 0 {
                continue;
            }
            if town.buildings.iter().any(|b| b.kind() == camp && !b.complete()) {
                continue;
            }
            let key = ["", "camp1", "camp2", "camp3"][i];
            if !self.due(key, turn.now, 12 * turn.hz) {
                continue;
            }
            let drops: Vec<TileCoord> = town
                .buildings
                .iter()
                .filter(|b| b.kind() == camp || b.kind() == B::TownCenter)
                .map(Building::center)
                .collect();
            let foes = self.war.enemy_spots();
            let mut found = None;
            for radius in [28, 55, 90] {
                let mut list = turn.world.resources_in(Some(kind), around(home, radius));
                list.retain(|r| {
                    !self.bad_nodes.contains_key(&r.id)
                        && !drops.iter().any(|d| near(*d, r.tile, 8))
                        && !foes.iter().any(|f| near(*f, r.tile, 22))
                });
                list.sort_by_key(|r| (distance_squared(r.tile, home), r.id));
                let need = if kind == R::Wood { 8 } else { 2 };
                found = list
                    .iter()
                    .step_by(if kind == R::Wood { 5 } else { 1 })
                    .take(60)
                    .find(|r| {
                        list.iter().filter(|m| near(m.tile, r.tile, 4)).take(need).count() >= need
                    })
                    .map(|r| r.tile);
                if found.is_some() {
                    break;
                }
            }
            if let Some(at) = found {
                self.build(turn, town, camp, at, 5, 0, 2);
            }
        }
    }
}
