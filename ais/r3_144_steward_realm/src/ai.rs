//! Crown and Stewards. Stewards do all the gathering, farming, camps and Villager training; the
//! realm only tells them what to gather and whether to train. Its own decisions go into ages,
//! new Town Centers, many Barracks, rams and war. It gives no Gather order while a Steward sits.
mod war;

use aoe_sdk::{
    Age, Building, BuildingKind as B, CommandResult, DiplomaticStance, EntityId, Event, Order,
    ResourceKind as R, Stockpile, Tech, TileCoord, TileRect, TradeResource, Unit, UnitKind as U,
    UnitTask, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub enum Ask {
    Site(B, TileCoord),
    Study(Tech),
    Foe(EntityId),
    Hunt(EntityId),
    Node(u64),
    Other,
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<(TileCoord, u64)>,
    bad_techs: BTreeMap<u8, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_nodes: BTreeMap<u64, u64>,
    timers: BTreeMap<&'static str, u64>,
    hunted: BTreeMap<EntityId, u64>,
    hunters: BTreeMap<EntityId, u64>,
    no_site: BTreeMap<B, u64>,
    pub war: war::War,
    /// Where enemy Town Centers were seen to fall.
    taken: Vec<(TileCoord, u64)>,
    enemy_towns: BTreeMap<EntityId, TileCoord>,
}

pub fn new() -> impl Player {
    Ai::default()
}

pub struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub research: Vec<Tech>,
    pub age: Age,
    pub sent: usize,
    pub now: u64,
    pub hz: u64,
}

impl Turn<'_> {
    pub fn unit_cost(&self, kind: U) -> Stockpile {
        self.world
            .civilisation()
            .map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &self.research))
    }
    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world
            .civilisation()
            .map_or_else(|| rules::tech_cost(tech), |c| c.tech_cost(tech, &self.research))
    }
    pub fn building_cost(&self, kind: B) -> Stockpile {
        self.world
            .civilisation()
            .map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, &self.research))
    }
    pub fn has(&self, c: Stockpile) -> bool {
        let b = self.bank;
        b.food >= c.food && b.wood >= c.wood && b.gold >= c.gold && b.stone >= c.stone
    }
    pub fn save(&mut self, c: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(c.food);
        self.bank.wood = self.bank.wood.saturating_sub(c.wood);
        self.bank.gold = self.bank.gold.saturating_sub(c.gold);
        self.bank.stone = self.bank.stone.saturating_sub(c.stone);
    }
    pub fn pay(&mut self, c: Stockpile) -> bool {
        let ok = self.has(c);
        if ok {
            self.save(c);
        }
        ok
    }
    pub fn done(&self, tech: Tech) -> bool {
        self.research.contains(&tech)
    }
}

pub fn around(t: TileCoord, r: i32) -> TileRect {
    TileRect::new(TileCoord::new(t.x - r, t.y - r), TileCoord::new(t.x + r + 1, t.y + r + 1))
}
pub fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}
pub fn gap(a: TileCoord, b: TileCoord) -> f64 {
    (distance_squared(a, b) as f64).sqrt()
}
pub fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let part = f64::from(steps) / gap(from, to).max(1.0);
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}

/// What the town has this decision.
struct Town {
    buildings: Vec<Building>,
    villagers: Vec<Unit>,
    /// Living Villagers, the sheltered ones too.
    count: usize,
    soldiers: usize,
}

impl Town {
    fn total(&self, k: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == k).count()
    }
    fn complete(&self, k: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == k && b.complete()).count()
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let mut turn = Turn {
            world,
            orders,
            bank: eco.stockpile(),
            research: eco.researched().collect(),
            age: eco.age(),
            sent: 0,
            now: world.tick(),
            hz: u64::from(world.tick_hz().max(1)),
        };
        self.learn(&turn, events);
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let held = self.home.is_some_and(|h| {
            buildings.iter().any(|b| b.kind() == B::TownCenter && near(b.center(), h, 3))
        });
        if !held {
            if let Some(t) = world.town_center() {
                self.home = Some(t.center());
            } else if self.home.is_none() {
                self.home = villagers.first().map(Unit::tile);
            }
        }
        let Some(home) = self.home else { return };
        let soldiers = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && u.kind() != U::Scout)
            .count();
        let count = villagers.len() + hidden;
        let town = Town { buildings, villagers, count, soldiers };
        self.diplomacy(&mut turn);
        self.scouts(&mut turn);
        self.run_war(&mut turn, home, &town.buildings);
        self.hunt(&mut turn, home, &town);
        self.run_town(&mut turn, &eco, home, &town);
    }
}

impl Ai {
    pub fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        if turn.sent >= 45 {
            return;
        }
        turn.sent += 1;
        let n = turn.orders.send(order);
        self.asked.insert(n, ask);
    }

    pub fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    pub fn bad_target(&self, id: EntityId) -> bool {
        self.bad_targets.contains_key(&id)
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
        for e in events {
            match e {
                Event::OrderResult { sequence, result } => {
                    let Some(ask) = self.asked.remove(sequence) else { continue };
                    if *result == CommandResult::Accepted {
                        continue;
                    }
                    match ask {
                        Ask::Site(_, t) => {
                            if *result != CommandResult::RejectedInsufficientResources {
                                self.bad_sites.push((t, now + 400 * hz));
                            }
                        }
                        Ask::Study(t) => {
                            self.bad_techs.insert(t as u8, now + 40 * hz);
                        }
                        Ask::Foe(id) => {
                            self.bad_targets.insert(id, now + 45 * hz);
                        }
                        Ask::Hunt(id) => {
                            self.hunted.insert(id, now + 120 * hz);
                        }
                        Ask::Node(n) => {
                            self.bad_nodes.insert(n, now + 600 * hz);
                        }
                        Ask::Other => {}
                    }
                }
                Event::BuildingDestroyed { id, mine: false, .. } => {
                    if let Some(at) = self.enemy_towns.remove(id) {
                        self.taken.push((at, now));
                    }
                    self.war.forget(*id);
                }
                _ => {}
            }
        }
        self.bad_sites.retain(|(_, until)| *until > now);
        self.bad_techs.retain(|_, until| *until > now);
        self.bad_targets.retain(|_, until| *until > now);
        self.bad_nodes.retain(|_, until| *until > now);
        self.taken.retain(|(_, at)| now < *at + 1500 * hz);
    }

    /// Whoever drifts to Neutral or Ally is not seen as an enemy: declare war again.
    fn diplomacy(&mut self, turn: &mut Turn<'_>) {
        if !self.due("war", turn.now, 5 * turn.hz) {
            return;
        }
        let Some(view) = turn.world.diplomacy() else { return };
        let soft: Vec<_> = view
            .seats
            .iter()
            .filter(|s| s.stance != DiplomaticStance::Enemy && Some(s.player) != turn.world.me())
            .map(|s| s.player)
            .collect();
        for player in soft {
            let order = Order::Diplomacy { player, stance: DiplomaticStance::Enemy };
            self.send(turn, order, Ask::Other);
        }
    }

    fn scouts(&mut self, turn: &mut Turn<'_>) {
        if !self.due("scout", turn.now, 8 * turn.hz) {
            return;
        }
        let world = turn.world;
        let kind = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        let scouts: Vec<Unit> = world.idle_units(Some(kind));
        let Some(scout) = scouts.first() else { return };
        if scout.state.can_auto_scout {
            let order = Order::AutoScout { unit: scout.id(), enabled: true };
            self.send(turn, order, Ask::Other);
        } else if let Some(to) = self.unexplored(world, scout.tile()) {
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Other);
        }
    }

    /// The nearest unexplored point of a coarse grid; it moves on with time.
    pub fn unexplored(&self, world: &World, from: TileCoord) -> Option<TileCoord> {
        let (w, h) = world.map_size();
        let mut spots = Vec::new();
        for y in (12..h).step_by(24) {
            for x in (12..w).step_by(24) {
                let t = TileCoord::new(x, y);
                if world.visibility(t) == aoe_sdk::Visibility::Unexplored {
                    spots.push(t);
                }
            }
        }
        spots.sort_by_key(|t| (distance_squared(*t, from), *t));
        let skip = (world.seconds() / 90) as usize % 4;
        spots.get(skip).or(spots.first()).copied()
    }

    /// Stewards never hunt: sheep and deer near a town are worth a few hands early on.
    fn hunt(&mut self, turn: &mut Turn<'_>, home: TileCoord, town: &Town) {
        if turn.now > 600 * turn.hz || !self.due("hunt", turn.now, 8 * turn.hz) {
            return;
        }
        // A few hands only: more stand about round one sheep and bring nothing home.
        self.hunters.retain(|_, until| *until > turn.now);
        let free = 4usize.saturating_sub(self.hunters.len()).min(town.count / 2);
        if free == 0 {
            return;
        }
        let me = turn.world.me();
        let prey = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, aoe_sdk::AnimalKind::Sheep | aoe_sdk::AnimalKind::Deer)
                    && (a.owner.is_none() || a.owner == me)
                    && near(a.position.tile_floor(), home, if a.owner == me { 24 } else { 14 })
                    && self.hunted.get(&a.id).is_none_or(|t| *t <= turn.now)
            })
            .min_by_key(|a| (distance_squared(a.position.tile_floor(), home), a.id));
        let Some(prey) = prey else { return };
        let at = prey.position.tile_floor();
        let mut hands: Vec<&Unit> = town
            .villagers
            .iter()
            .filter(|v| !matches!(v.state.task, UnitTask::Building | UnitTask::Hunting))
            .collect();
        hands.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
        let units: Vec<EntityId> = hands.iter().take(free).map(|v| v.id()).collect();
        if !units.is_empty() {
            self.hunted.insert(prey.id, turn.now + 90 * turn.hz);
            for id in &units {
                self.hunters.insert(*id, turn.now + 75 * turn.hz);
            }
            self.send(turn, Order::Hunt { units, animal: prey.id }, Ask::Hunt(prey.id));
        }
    }

    /// Place one building near `at`. True if the order was given.
    fn build(&mut self, turn: &mut Turn<'_>, kind: B, at: TileCoord, radius: i32, town: &Town) -> bool {
        let world = turn.world;
        if world.civilisation().is_some_and(|c| !c.building_available(kind))
            || self.no_site.get(&kind).is_some_and(|t| *t > turn.now)
        {
            return false;
        }
        let cost = turn.building_cost(kind);
        if !turn.has(cost) {
            return false;
        }
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(t, _)| *t).collect();
        let mut site = None;
        for gap in [1, 0] {
            for _ in 0..8 {
                let Some(s) = world.find_build_site(kind, at, radius, gap, &avoid) else { break };
                // Fords look like ground and are refused.
                let side = kind.side();
                let wet = (0..side).any(|dy| {
                    (0..side).any(|dx| world.known_water(TileCoord::new(s.x + dx, s.y + dy)))
                });
                if !wet {
                    site = Some(s);
                    break;
                }
                avoid.push(s);
            }
            if site.is_some() {
                break;
            }
        }
        let Some(site) = site else {
            self.no_site.insert(kind, turn.now + 20 * turn.hz);
            return false;
        };
        let want = match kind {
            B::TownCenter | B::Castle => 8,
            B::House => 2,
            _ => 3,
        };
        let mut hands: Vec<&Unit> = town
            .villagers
            .iter()
            .filter(|v| v.state.task != UnitTask::Building)
            .collect();
        hands.sort_by_key(|v| (distance_squared(v.tile(), site), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(want).map(|v| v.id()).collect();
        if builders.is_empty() {
            return false;
        }
        turn.save(cost);
        self.send(turn, Order::Build { builders, kind, origin: site }, Ask::Site(kind, site));
        true
    }

    /// Foundations that nobody works on.
    fn finish(&mut self, turn: &mut Turn<'_>, town: &Town) {
        if !self.due("finish", turn.now, 9 * turn.hz) {
            return;
        }
        let open: Vec<&Building> = town
            .buildings
            .iter()
            .filter(|b| !b.complete() && !matches!(b.kind(), B::Farm | B::FishTrap | B::Bridge))
            .collect();
        for site in open {
            let at = site.center();
            let working = town
                .villagers
                .iter()
                .filter(|v| v.state.task == UnitTask::Building && near(v.tile(), at, 6))
                .count();
            let want = if matches!(site.kind(), B::TownCenter | B::Castle) { 8 } else { 2 };
            if working >= want {
                continue;
            }
            let mut hands: Vec<&Unit> = town
                .villagers
                .iter()
                .filter(|v| v.state.task != UnitTask::Building && near(v.tile(), at, 40))
                .collect();
            hands.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            let builders: Vec<EntityId> =
                hands.iter().take(want - working).map(|v| v.id()).collect();
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: site.id() };
                self.send(turn, order, Ask::Other);
            }
        }
    }

    /// Research `tech` if its building is free. Returns false if it is still to be paid.
    fn study(&mut self, turn: &mut Turn<'_>, tech: Tech, town: &Town, keep: bool) {
        let world = turn.world;
        if turn.done(tech) || self.bad_techs.contains_key(&(tech as u8)) {
            return;
        }
        let Some(civ) = world.civilisation() else { return };
        let Some(row) = civ.technologies().iter().find(|r| r.tech == tech) else { return };
        let age_tech = matches!(tech, Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge);
        if (!age_tech && row.age > turn.age) || !civ.meets_technology_prerequisite(row, &turn.research)
        {
            return;
        }
        if town.buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech)) {
            return;
        }
        let Some(at) = town
            .buildings
            .iter()
            .find(|b| b.kind() == row.building && b.complete() && b.state.production_queue.is_empty())
        else {
            return;
        };
        let cost = turn.tech_cost(tech);
        if turn.pay(cost) {
            let order = Order::Research { building: at.id(), tech };
            self.send(turn, order, Ask::Study(tech));
        } else if keep {
            turn.save(cost);
        }
    }

    fn run_town(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &aoe_sdk::Economy,
        home: TileCoord,
        town: &Town,
    ) {
        let world = turn.world;
        let age = turn.age;
        let (count, soldiers) = (town.count, town.soldiers);
        let castle = age >= Age::Castle;
        let (w, h) = world.map_size();
        let middle = TileCoord::new(w / 2, h / 2);
        let front = toward(home, middle, 9);
        let s = eco.stockpile();
        let pressed = self.war.threat > 3 && self.war.threat * 2 > soldiers;
        self.finish(turn, town);

        // --- The next age.
        let next = match age {
            Age::Dark if count >= 20 => Some(Tech::FeudalAge),
            Age::Feudal if count >= 27 => Some(Tech::CastleAge),
            Age::Castle if count >= 85 && (soldiers >= 24 || s.food > 1500) => {
                Some(Tech::ImperialAge)
            }
            _ => None,
        };
        let studying = next.is_some_and(|t| {
            town.buildings.iter().any(|b| b.state.queued_technologies().any(|q| q == t))
        });
        // The buildings the next age asks for.
        let ready = next.is_some_and(|t| {
            world.civilisation().and_then(|c| c.technologies().iter().find(|r| r.tech == t)).is_some_and(
                |row| {
                    row.building_kinds.iter().filter(|k| town.complete(**k) > 0).count()
                        >= row.building_count
                },
            )
        });
        // Save only what a few minutes of harvest can bring.
        let saving = !studying
            && !pressed
            && ready
            && next.is_some_and(|t| {
                let c = turn.tech_cost(t);
                let d = eco.state.recent_deliveries;
                u64::from(s.food) + 3 * d[0] >= u64::from(c.food)
                    && u64::from(s.gold) + 3 * d[2] >= u64::from(c.gold)
            });
        if saving && let Some(t) = next {
            self.study(turn, t, town, true);
        }

        // --- Stewards.
        self.stewards(turn, eco, town, saving, next);

        // --- Houses: the Stewards build them too, but armies grow faster than they think.
        let cap = eco.population_cap();
        let coming = town.total(B::House) > town.complete(B::House);
        if eco.free_population() < if castle { 16 } else { 3 }
            && !coming
            && cap < 1800
            && self.due("house", turn.now, 4 * turn.hz)
        {
            let at = toward(home, middle, -8);
            if !self.build(turn, B::House, at, 30, town) {
                self.build(turn, B::House, front, 45, town);
            }
        }

        // --- Buildings in the order the town needs them.
        if self.due("builds", turn.now, 3 * turn.hz) {
            self.buildings(turn, eco, home, front, town);
        }

        // --- Economy research.
        use Tech as T;
        if age >= Age::Feudal {
            let mut list = vec![T::DoubleBitAxe, T::HorseCollar];
            if castle {
                list.extend([T::Wheelbarrow, T::GoldMining, T::BowSaw, T::HeavyPlow]);
            }
            if count >= 90 {
                list.extend([T::HandCart, T::GoldShaftMining, T::TwoManSaw, T::CropRotation]);
            }
            for t in list {
                self.study(turn, t, town, false);
            }
        }
        // --- Steel.
        if age >= Age::Feudal && soldiers >= 6 {
            for (t, min, keep) in [
                (T::ManAtArms, 6, false),
                (T::LongSwordsman, 6, true),
                (T::TwoHandedSwordsman, 15, true),
                (T::Champion, 20, true),
                (T::Forging, 12, false),
                (T::ScaleMailArmor, 12, false),
                (T::Squires, 25, false),
                (T::Arson, 25, false),
                (T::IronCasting, 25, true),
                (T::ChainMailArmor, 25, true),
                (T::BlastFurnace, 45, true),
                (T::PlateMailArmor, 45, true),
                (T::Gambesons, 45, false),
                (T::Pikeman, 30, false),
                (T::Halberdier, 80, false),
                (T::CappedRam, 40, false),
                (T::SiegeRam, 80, false),
                (T::Conscription, 70, false),
            ] {
                if soldiers >= min {
                    self.study(turn, t, town, keep && !pressed);
                }
            }
        }
        self.trade(turn, eco, town, next.filter(|_| ready && !studying));
        self.train(turn, town, pressed);
    }

    fn stewards(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &aoe_sdk::Economy,
        town: &Town,
        saving: bool,
        next: Option<Tech>,
    ) {
        let s = eco.stockpile();
        let age = turn.age;
        let count = town.count;
        let castle = age >= Age::Castle;
        let towns: Vec<&Building> = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .collect();
        // What each store should hold, and the base share of hands.
        let mut want: [(u32, u32); 4] = match age {
            Age::Dark => [(400, 62), (250, 38), (50, 0), (0, 0)],
            Age::Feudal => [(800, 52), (350, 34), (220, 14), (0, 0)],
            Age::Castle => [(900, 46), (550, 30), (600, 22), (400, 2)],
            Age::Imperial => [(1500, 46), (700, 24), (1200, 28), (500, 2)],
        };
        if castle && town.total(B::Castle) == 0 && s.stone < 650 && count >= 45 {
            want[3] = (650, 8);
        }
        if castle && towns.len() < 3 && s.stone < 150 {
            want[3] = (150, want[3].1.max(6));
        }
        if saving && let Some(t) = next {
            let c = turn.tech_cost(t);
            want[0].0 = want[0].0.max(c.food);
            want[2].0 = want[2].0.max(c.gold);
            if c.gold > s.gold {
                want[2].1 = want[2].1.max(18);
            }
        }
        // Steady shares: every change sends busy hands walking. Only a store that is
        // overflowing or a clear shortage moves them.
        let stock = [s.food, s.wood, s.gold, s.stone];
        let mut weights = [0u8; 4];
        for i in 0..4 {
            let (goal, base) = want[i];
            weights[i] = if stock[i] > 2 * goal + 300 {
                (base / 3) as u8
            } else {
                base as u8
            };
        }
        let limit = match age {
            Age::Dark => 24,
            Age::Feudal => 32,
            Age::Castle => 160,
            Age::Imperial => 220,
        };
        // A small town never stops growing, whatever it saves for.
        let floor = if age == Age::Dark { 20 } else { 29 };
        let training = (!saving || count < floor)
            && count < limit
            && !(castle && town.soldiers < count / 6 && s.food < 300);
        let tell = self.due("steward", turn.now, 4 * turn.hz);
        let reshare = self.due("reshare", turn.now, 30 * turn.hz);
        let mut seated = 0;
        for t in &towns {
            for seat in t.garrison() {
                let Some(report) = seat.steward else { continue };
                seated += 1;
                let shares = if reshare { weights } else { report.weights };
                if tell && (report.weights != shares || report.training != training || report.cap != 100)
                {
                    let order = Order::StewardSettings {
                        unit: seat.id,
                        weights: shares,
                        cap: 100,
                        training,
                    };
                    self.send(turn, order, Ask::Other);
                }
            }
        }
        let empty: Vec<&&Building> = towns
            .iter()
            .filter(|t| !t.garrison().iter().any(|g| g.kind == U::Steward))
            .collect();
        let roaming = turn.world.my_units(Some(U::Steward));
        if let Some(st) = roaming.iter().find(|u| u.idle())
            && self.due("seat", turn.now, 5 * turn.hz)
        {
            let at = st.tile();
            if let Some(t) = empty.iter().min_by_key(|t| distance_squared(t.center(), at)) {
                let order = Order::Garrison { unit: st.id(), building: t.id() };
                self.send(turn, order, Ask::Other);
            }
        }
        // More Stewards: at once when none sits, for far towns, and for a big rich realm.
        let queued = town.buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if castle && roaming.is_empty() && !queued && !saving {
            let sat: Vec<TileCoord> = towns
                .iter()
                .filter(|t| t.garrison().iter().any(|g| g.steward.is_some()))
                .map(|t| t.center())
                .collect();
            let lonely = empty.iter().find(|t| sat.iter().all(|c| !near(*c, t.center(), 70)));
            let rich = s.food > 2000 && s.gold > 1500 && seated < towns.len().min(1 + count / 90);
            if let Some(t) = lonely.or(empty.first().filter(|_| seated == 0 || rich)) {
                let cost = turn.unit_cost(U::Steward);
                if t.state.production_queue.len() < 2 && turn.pay(cost) {
                    let order = Order::Train { building: t.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other);
                }
            }
        }
        // Without a Steward the realm has to do it by hand.
        if seated == 0 {
            for t in &towns {
                if !saving && count < limit.min(90) && t.idle() && turn.pay(turn.unit_cost(U::Villager)) {
                    let order = Order::Train { building: t.id(), kind: U::Villager };
                    self.send(turn, order, Ask::Other);
                }
            }
            if self.due("hands", turn.now, 6 * turn.hz) {
                self.by_hand(turn, town);
            }
        }
    }

    /// Only while no Steward sits: idle hands go to what is scarcest.
    fn by_hand(&mut self, turn: &mut Turn<'_>, town: &Town) {
        let s = turn.bank;
        let idle: Vec<&Unit> = town.villagers.iter().filter(|v| v.idle()).take(8).collect();
        for (i, v) in idle.iter().enumerate() {
            let kind = match i % 3 {
                0 => R::Food,
                1 => R::Wood,
                _ if s.gold < s.food => R::Gold,
                _ => R::Wood,
            };
            let node = turn
                .world
                .resources_in(Some(kind), around(v.tile(), 20))
                .into_iter()
                .filter(|n| !self.bad_nodes.contains_key(&n.id))
                .min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id));
            if let Some(n) = node {
                self.send(turn, Order::Gather { unit: v.id(), resource: n.id }, Ask::Node(n.id));
            }
        }
    }

    fn buildings(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &aoe_sdk::Economy,
        home: TileCoord,
        front: TileCoord,
        town: &Town,
    ) {
        let world = turn.world;
        let age = turn.age;
        let count = town.count;
        let castle = age >= Age::Castle;
        let s = eco.stockpile();
        let have = |k: B| town.total(k);
        let open = |k: B| town.buildings.iter().any(|b| b.kind() == k && !b.complete());
        // The Feudal Age asks for two Dark Age buildings; the Steward may be slow with them.
        if age == Age::Dark && count >= 17 && have(B::Mill) == 0 {
            self.build(turn, B::Mill, home, 20, town);
        }
        if count >= 13 && have(B::Barracks) == 0 {
            if !self.build(turn, B::Barracks, front, 25, town) {
                turn.save(turn.building_cost(B::Barracks));
            }
        }
        if age >= Age::Feudal {
            for k in [B::Market, B::Blacksmith] {
                if have(k) == 0 && world.civilisation().is_none_or(|c| c.building_available(k)) {
                    if !self.build(turn, k, home, 30, town) {
                        turn.save(turn.building_cost(k));
                    }
                }
            }
        }
        if !castle {
            if age == Age::Feudal && have(B::Barracks) < 2 && s.wood > 350 {
                self.build(turn, B::Barracks, front, 25, town);
            }
            return;
        }
        // New Town Centers: more Villagers, more room, more seats for Stewards.
        let towns: Vec<TileCoord> = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let wanted = if count >= 100 { 5 } else if count >= 50 { 4 } else { 3 };
        if !open(B::TownCenter) && self.war.threat < 8 {
            if let Some((at, _)) = self.taken.last().copied()
                && town.soldiers > 50
                && towns.iter().all(|t| !near(*t, at, 30))
                && self.build(turn, B::TownCenter, at, 14, town)
            {
                self.taken.pop();
            } else if towns.len() < wanted {
                let mut spot = None;
                // Beside a forest or gold that no town of ours holds yet, on the safe side.
                for kind in [R::Gold, R::Wood] {
                    let order = if towns.len() % 2 == 0 { kind } else if kind == R::Gold { R::Wood } else { R::Gold };
                    spot = world
                        .resources_in(Some(order), around(home, 45))
                        .into_iter()
                        .filter(|n| {
                            towns.iter().all(|t| !near(*t, n.tile, 14))
                                && self.war.safe(n.tile, 24)
                        })
                        .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                        .map(|n| toward(n.tile, home, 5));
                    if spot.is_some() {
                        break;
                    }
                }
                let at = spot.unwrap_or(home);
                if !self.build(turn, B::TownCenter, at, 12, town)
                    && !self.build(turn, B::TownCenter, home, 30, town)
                    && towns.len() < 3
                    && s.stone >= 100
                {
                    let c = turn.building_cost(B::TownCenter);
                    turn.save(Stockpile { food: 0, wood: c.wood, gold: 0, stone: c.stone });
                }
            }
        }
        // Castles hold the town.
        let castles = if age == Age::Imperial { 3 } else { 1 };
        if count >= 45 && have(B::Castle) < castles && !open(B::Castle) {
            let at = if have(B::Castle) == 0 {
                toward(home, front, 6)
            } else {
                towns.get(have(B::Castle)).copied().unwrap_or(home)
            };
            self.build(turn, B::Castle, at, 16, town);
        }
        // Barracks: as many as the harvest can keep busy.
        let idle = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::Barracks && b.idle())
            .count();
        let most = if age == Age::Imperial { 20 } else { 10 };
        let base = (count / 14).clamp(3, 9);
        let flooded = s.food > 900 && s.wood > 400 && idle == 0;
        let barracks = have(B::Barracks);
        if (barracks < base || (flooded && barracks < most)) && !open(B::Barracks) {
            let at = if barracks >= 10 { toward(home, front, 18) } else { front };
            self.build(turn, B::Barracks, at, 40, town);
        }
        let shops = if age == Age::Imperial && s.wood > 800 { 3 } else { 1 + usize::from(count >= 90) };
        if count >= 45 && have(B::SiegeWorkshop) < shops && !open(B::SiegeWorkshop) {
            if !self.build(turn, B::SiegeWorkshop, front, 40, town) && have(B::SiegeWorkshop) == 0 {
                turn.save(turn.building_cost(B::SiegeWorkshop));
            }
        }
        if count >= 75 && have(B::University) == 0 {
            self.build(turn, B::University, home, 35, town);
        }
    }

    fn trade(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &aoe_sdk::Economy,
        town: &Town,
        next: Option<Tech>,
    ) {
        let Some(market) = town.buildings.iter().find(|b| b.kind() == B::Market && b.complete())
        else {
            return;
        };
        if !self.due("market", turn.now, 2 * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let p = eco.market_prices();
        let building = market.id();
        let cost = next.map(|t| turn.tech_cost(t)).unwrap_or_default();
        let price = |b: u16| u32::from(b) * 130 / 100;
        let sell = |r| Order::MarketSell { building, resource: r };
        let buy = |r| Order::MarketBuy { building, resource: r };
        let castle = turn.age >= Age::Castle;
        let order = if cost.gold > s.gold && s.food >= cost.food + 100 && cost.food > 0 {
            if s.wood > 250 {
                sell(TradeResource::Wood)
            } else if s.stone >= 200 {
                sell(TradeResource::Stone)
            } else if s.food >= cost.food + 200 {
                sell(TradeResource::Food)
            } else {
                return;
            }
        } else if castle && s.wood > 1200 && p.wood > 25 {
            sell(TradeResource::Wood)
        } else if castle && s.food > 2500 && s.gold < 500 && p.food > 25 {
            sell(TradeResource::Food)
        } else if castle && s.stone > 900 {
            sell(TradeResource::Stone)
        } else if s.gold < 150 && castle && s.wood > 450 {
            sell(TradeResource::Wood)
        } else if castle && s.gold > 700 + price(p.food) && s.food < 250 {
            buy(TradeResource::Food)
        } else if castle && s.gold > 900 + price(p.wood) && s.wood < 150 {
            buy(TradeResource::Wood)
        } else {
            return;
        };
        self.send(turn, order, Ask::Other);
    }

    /// Swords from every Barracks, pikes against riders, rams from the workshops, the Castle's men.
    fn train(&mut self, turn: &mut Turn<'_>, town: &Town, pressed: bool) {
        let world = turn.world;
        let Some(civ) = world.civilisation() else { return };
        let army = world.my_units(None);
        let line = |k: U| civ.unit_profile(k).map_or(k, |p| p.line);
        let rams = army.iter().filter(|u| line(u.kind()) == U::BatteringRam).count();
        let pikes = army.iter().filter(|u| line(u.kind()) == U::Spearman).count();
        let blades = army.iter().filter(|u| line(u.kind()) == U::Militia).count();
        let riders = self.war.riders;
        let cap = match turn.age {
            Age::Dark => 0,
            Age::Feudal => {
                if pressed || self.war.threat > 0 {
                    24
                } else {
                    6
                }
            }
            _ => 900,
        };
        let mut queued_rams = town
            .buildings
            .iter()
            .flat_map(|b| b.state.queued_units())
            .filter(|k| line(*k) == U::BatteringRam)
            .count();
        let mut total = town.soldiers;
        // Rams first: their price is put aside before the swords take it.
        let ram_goal = (town.soldiers / 18 + 2).min(14);
        for b in &town.buildings {
            if !b.complete() || b.state.production_queue.len() > 1 {
                continue;
            }
            if b.kind() == B::SiegeWorkshop && rams + queued_rams < ram_goal && town.soldiers >= 10 {
                let options = civ.training_options(B::SiegeWorkshop, turn.age, &turn.research);
                if let Some(kind) = options.into_iter().find(|k| line(*k) == U::BatteringRam) {
                    let cost = turn.unit_cost(kind);
                    if turn.pay(cost) {
                        queued_rams += 1;
                        self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other);
                    } else {
                        turn.save(cost);
                    }
                }
            }
        }
        let want_pikes = riders >= 4 && pikes < (riders * 3 / 2).min(blades / 2 + 12);
        for b in &town.buildings {
            if !b.complete() || !b.state.production_queue.is_empty() || total >= cap {
                continue;
            }
            if !matches!(b.kind(), B::Barracks | B::Castle) {
                continue;
            }
            let options = civ.training_options(b.kind(), turn.age, &turn.research);
            let pick = if b.kind() == B::Castle {
                options.into_iter().find(|k| {
                    civ.is_castle_unit(*k)
                        && civ.unit_profile(*k).is_some_and(|p| p.armed && !p.siege && !p.naval)
                })
            } else {
                let sword = options.iter().copied().find(|k| line(*k) == U::Militia);
                let spear = options.iter().copied().find(|k| line(*k) == U::Spearman);
                let gold_short = sword.is_some_and(|k| turn.bank.gold < turn.unit_cost(k).gold);
                if (want_pikes && spear.is_some()) || (gold_short && (riders > 0 || turn.bank.food > 500))
                {
                    spear.or(sword)
                } else {
                    sword.or(spear)
                }
            };
            let Some(kind) = pick else { continue };
            if turn.pay(turn.unit_cost(kind)) {
                total += 1;
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other);
            }
        }
    }
}
