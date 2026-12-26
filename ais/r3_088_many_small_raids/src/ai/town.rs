//! The town: a seated Steward feeds it, we add ages, buildings, spare hands, trade, research and
//! the training of riders.
use super::{Ai, Ask, Turn, around, gap, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Town {
    idle_since: BTreeMap<EntityId, u64>,
    belled: bool,
    /// Villagers sent to build lately: left alone until then.
    busy: BTreeMap<EntityId, u64>,
}

/// Research in the order it is wanted, with the fewest Villagers and soldiers for it.
const STUDIES: [(Tech, usize, usize); 30] = [
    (Tech::HorseCollar, 24, 0),
    (Tech::DoubleBitAxe, 22, 0),
    (Tech::Wheelbarrow, 34, 0),
    (Tech::LightCavalry, 40, 10),
    (Tech::Bloodlines, 36, 8),
    (Tech::BowSaw, 45, 0),
    (Tech::HeavyPlow, 45, 0),
    (Tech::Forging, 40, 12),
    (Tech::ScaleBardingArmor, 40, 10),
    (Tech::Husbandry, 50, 20),
    (Tech::GoldMining, 45, 0),
    (Tech::HandCart, 60, 10),
    (Tech::ChainBardingArmor, 60, 20),
    (Tech::IronCasting, 60, 20),
    (Tech::Hussar, 70, 30),
    (Tech::Cavalier, 90, 30),
    (Tech::PlateBardingArmor, 90, 40),
    (Tech::BlastFurnace, 90, 40),
    (Tech::CropRotation, 80, 0),
    (Tech::TwoManSaw, 90, 0),
    (Tech::Pikeman, 80, 30),
    (Tech::Conscription, 100, 50),
    (Tech::CappedRam, 90, 50),
    (Tech::EliteSkirmisher, 80, 30),
    (Tech::Paladin, 120, 60),
    (Tech::SiegeRam, 110, 70),
    (Tech::Guilds, 120, 70),
    (Tech::Fletching, 90, 40),
    (Tech::GoldShaftMining, 100, 30),
    (Tech::ManAtArms, 100, 60),
];

struct Census {
    villagers: Vec<Unit>,
    buildings: Vec<Building>,
    count: usize,
    soldiers: usize,
}

impl Census {
    fn total(&self, kind: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind).count()
    }
    fn done(&self, kind: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind && b.complete()).count()
    }
}

impl Ai {
    pub fn run_town(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let rider = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let soldiers =
            world.my_units(None).iter().filter(|u| u.is_military() && u.kind() != rider).count();
        let census =
            Census { count: villagers.len() + hidden, villagers, buildings, soldiers };
        let count = census.count;
        let stock = eco.stockpile();
        let age = eco.age();
        self.town.busy.retain(|_, until| *until > turn.now);
        // A hungry army strikes at half speed.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32).min(250));

        self.bell(turn, home, &census);

        // --- The next age.
        let next = match age {
            Age::Dark if count >= 20 => Some(Tech::FeudalAge),
            Age::Feudal if count >= 30 => Some(Tech::CastleAge),
            Age::Castle if count >= 80 && soldiers >= 25 => Some(Tech::ImperialAge),
            _ => None,
        };
        let studying =
            |t: Tech| census.buildings.iter().any(|b| b.state.queued_technologies().any(|q| q == t));
        let next = next.filter(|t| {
            !studying(*t)
                && rules::technologies().iter().find(|row| row.tech == *t).is_some_and(|row| {
                    row.building_kinds.iter().filter(|k| census.done(**k) > 0).count()
                        >= row.building_count
                })
        });
        let mut saving = false;
        if let Some(tech) = next {
            let price = turn.tech_cost(tech);
            let income = eco.state.recent_deliveries;
            let soon = |have: u32, want: u32, rate: u64| {
                want == 0 || u64::from(have) + rate * 3 / 2 >= u64::from(want)
            };
            saving = soon(stock.food, price.food, income[0])
                && soon(stock.gold, price.gold, income[2])
                && !self.bad_techs.contains_key(&(tech as u8));
            if saving {
                let free = census.buildings.iter().find(|b| {
                    b.kind() == B::TownCenter && b.complete() && b.state.production_queue.is_empty()
                });
                if let Some(tc) = free
                    && turn.has(price)
                {
                    eprintln!("{}s {tech:?} with {count} Villagers", world.seconds());
                    let order = Order::Research { building: tc.id(), tech };
                    self.send(turn, order, Ask::Study(tech));
                }
                turn.save(price);
            }
        }

        self.stewards(turn, eco, &census, saving);
        self.villagers(turn, eco, &census, saving);
        self.construct(turn, eco, home, &census);
        self.trade(turn, eco, &census, saving);
        // A few men come before research; research before the mass.
        if soldiers >= 6 || age != Age::Feudal {
            self.study(turn, eco, &census);
        }
        self.train(turn, eco, &census);
        self.hunt(turn, eco, home, &census);
        self.fields(turn, eco, home, &census);
        self.hands(turn, home, &census);
    }

    /// Sheep are walked home and eaten there; carcasses and, when there is nothing else, deer.
    /// The Steward does none of this.
    fn hunt(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord, c: &Census) {
        let world = turn.world;
        if eco.stockpile().food > 700 || !self.due("hunt", turn.now, 2 * turn.hz) {
            return;
        }
        let me = world.me();
        let reachable = |to: TileCoord| !world.land_known(home) || world.land_reachable(home, to);
        if eco.age() == Age::Dark && self.due("herd", turn.now, 8 * turn.hz) {
            for a in world.animals() {
                let at = a.position.tile_floor();
                if a.kind == AnimalKind::Sheep
                    && a.hp > 0
                    && me.is_some()
                    && a.owner == me
                    && !near(at, home, 6)
                    && !self.bad_targets.contains_key(&a.id)
                    && reachable(at)
                {
                    let to = self.standable(world, toward(home, at, 3));
                    self.send(turn, Order::Move { unit: a.id, to }, Ask::Target(a.id));
                }
            }
        }
        let poor = eco.stockpile().food < 100 && c.done(B::Farm) < 4;
        let mut herd: Vec<_> = world
            .animals()
            .into_iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                let mine = a.owner.is_none() || a.owner == me;
                a.food_remaining > 0
                    && !self.bad_targets.contains_key(&a.id)
                    && a.kind != AnimalKind::Wolf
                    && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 16))
                        || (a.hp == 0 && near(at, home, 18))
                        || (poor && a.kind == AnimalKind::Deer && near(at, home, 34)))
                    && reachable(at)
            })
            .collect();
        if herd.is_empty() {
            return;
        }
        // Carcasses first, then the nearest sheep: one at a time, or the meat rots.
        herd.sort_by_key(|a| {
            (a.hp > 0, distance_squared(a.position.tile_floor(), home), a.id)
        });
        let wanted = (c.count * 2 / 3).clamp(2, 9);
        let hunting = c.villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
        if hunting >= wanted {
            return;
        }
        let mut free: Vec<&Unit> = c
            .villagers
            .iter()
            .filter(|v| {
                v.state.hunt_target.is_none()
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Farming)
                    && !self.town.busy.contains_key(&v.id())
                    && near(v.tile(), home, 22)
            })
            .collect();
        free.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), home), v.id()));
        let units: Vec<EntityId> =
            free.iter().take(wanted - hunting).map(|v| v.id()).collect();
        if !units.is_empty() {
            let animal = herd[0].id;
            self.send(turn, Order::Hunt { units, animal }, Ask::Target(animal));
        }
    }

    /// Enough fields for the stage, and every field has its farmer.
    fn fields(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord, c: &Census) {
        if c.done(B::Mill) == 0 || !self.due("fields", turn.now, 2 * turn.hz) {
            return;
        }
        let towns = c.total(B::TownCenter);
        let floor = match eco.age() {
            Age::Dark => 4,
            Age::Feudal => (c.count * 2 / 5).min(16),
            _ => (c.count * 2 / 5).min(16 + 14 * towns),
        };
        let food = eco.stockpile().food;
        if c.total(B::Farm) < floor && food < 900 {
            let centres: Vec<TileCoord> = c
                .buildings
                .iter()
                .filter(|b| matches!(b.kind(), B::TownCenter | B::Mill) && b.complete())
                .map(Building::center)
                .collect();
            if let Some(centre) =
                centres.get((turn.now / (2 * turn.hz)) as usize % centres.len().max(1))
            {
                let farmers: Vec<Unit> = c
                    .villagers
                    .iter()
                    .filter(|v| !matches!(v.state.task, UnitTask::Farming | UnitTask::Seeding))
                    .copied()
                    .collect();
                if !self.build(turn, B::Farm, *centre, 1, &farmers) && centres.len() < 2 {
                    self.build(turn, B::Mill, toward(*centre, home, -10), 1, &farmers);
                }
            }
        }
        if food > 500 {
            return;
        }
        let farmers: Vec<TileCoord> = c
            .villagers
            .iter()
            .filter(|v| matches!(v.state.task, UnitTask::Farming | UnitTask::Seeding))
            .map(Unit::tile)
            .collect();
        let empty = c.buildings.iter().filter(|b| {
            b.kind() == B::Farm
                && b.complete()
                && b.state.food_remaining != Some(0)
                && !farmers.iter().any(|t| near(*t, b.center(), 2))
        });
        let mut taken: BTreeSet<EntityId> = BTreeSet::new();
        for farm in empty.take(4) {
            let worker = c
                .villagers
                .iter()
                .filter(|v| {
                    !taken.contains(&v.id())
                        && !self.town.busy.contains_key(&v.id())
                        && v.state.hunt_target.is_none()
                        && !matches!(
                            v.state.task,
                            UnitTask::Building | UnitTask::Farming | UnitTask::Seeding
                        )
                })
                .min_by_key(|v| (!v.idle(), distance_squared(v.tile(), farm.center()), v.id()));
            if let Some(v) = worker {
                taken.insert(v.id());
                self.town.busy.insert(v.id(), turn.now + 15 * turn.hz);
                let order = Order::Farm { unit: v.id(), farm: farm.id() };
                self.send(turn, order, Ask::Other("farm"));
            }
        }
    }

    /// Villagers run into the Town Center when raiders stand there and no guard does.
    fn bell(&mut self, turn: &mut Turn<'_>, home: TileCoord, census: &Census) {
        let Some(tc) = census
            .buildings
            .iter()
            .find(|b| b.kind() == B::TownCenter && b.complete() && near(b.center(), home, 4))
        else {
            return;
        };
        let world = turn.world;
        let raiders = world
            .visible_enemies()
            .iter()
            .filter(|e| {
                e.is_military()
                    && !(e.state.can_auto_scout && world.seconds() < 900)
                    && near(e.tile(), home, 14)
            })
            .count();
        let guards = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && near(u.tile(), home, 22))
            .count();
        let hidden = tc.garrison().iter().any(|g| g.kind == U::Villager);
        let hit = self.home_hit > 0 && turn.now < self.home_hit + 6 * turn.hz;
        if !self.town.belled && hit && raiders >= 3 && guards < raiders {
            if self.due("bell", turn.now, 8 * turn.hz) {
                self.town.belled = true;
                self.send(turn, Order::TownBell { building: tc.id() }, Ask::Other("bell"));
            }
        } else if (raiders < 2 || guards > raiders + 2)
            && hidden
            && self.due("work", turn.now, 5 * turn.hz)
        {
            self.town.belled = false;
            self.send(turn, Order::BackToWork { building: tc.id() }, Ask::Other("back to work"));
        }
    }

    fn weights(&self, eco: &Economy, census: &Census, saving: bool) -> [u8; 4] {
        let s = eco.stockpile();
        let mut w: [u8; 4] = match eco.age() {
            Age::Dark if saving => [78, 22, 0, 0],
            Age::Dark => [62, 38, 0, 0],
            Age::Feudal if saving => [62, 22, 16, 0],
            Age::Feudal => [50, 40, 10, 0],
            _ => [52, 30, 15, 3],
        };
        if eco.age() != Age::Dark {
            if s.wood < 150 && s.food > 250 {
                w = [30, 60, 10, 0];
            } else if s.food < 200 && s.wood > 300 {
                w = [75, 12, 13, 0];
            }
            if s.wood > 900 {
                w[0] += w[1].saturating_sub(10);
                w[1] = w[1].min(10);
            }
            if s.gold > 900 {
                w[0] += w[2].saturating_sub(4);
                w[2] = w[2].min(4);
            }
            if s.food > 2500 && s.wood < 900 {
                w = [20, 48, 30, 2];
            }
        }
        if s.stone > 800 {
            w[0] += w[3];
            w[3] = 0;
        } else if matches!(eco.age(), Age::Castle | Age::Imperial)
            && census.count >= 45
            && census.total(B::Castle) == 0
        {
            w[3] = 8;
        }
        w
    }

    fn stewards(&mut self, turn: &mut Turn<'_>, eco: &Economy, census: &Census, saving: bool) {
        let weights = self.weights(eco, census, saving);
        let towns: Vec<&Building> = census
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .collect();
        let age = eco.age();
        for tc in &towns {
            for seat in tc.garrison() {
                if let Some(report) = seat.steward {
                    let training = !(saving && age != Age::Imperial)
                        && !(age == Age::Dark && census.count >= 22);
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
        // A second Steward for a second town.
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
            if let Some(tc) = empty.iter().min_by_key(|t| distance_squared(t.center(), at)) {
                let order = Order::Garrison { unit: steward.id(), building: tc.id() };
                self.send(turn, order, Ask::Other("seat"));
            }
            return;
        }
        let queued =
            census.buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if matches!(age, Age::Castle | Age::Imperial)
            && roaming.is_empty()
            && !queued
            && census.count >= 100
            && census.soldiers >= 30
        {
            let cost = turn.unit_cost(U::Steward);
            if let Some(tc) = empty.first()
                && turn.pay(cost)
            {
                let order = Order::Train { building: tc.id(), kind: U::Steward };
                self.send(turn, order, Ask::Other("new steward"));
            }
        }
    }

    /// The Steward trains up to a hundred; the Town Centers do the rest themselves.
    fn villagers(&mut self, turn: &mut Turn<'_>, eco: &Economy, census: &Census, saving: bool) {
        let towns = census.done(B::TownCenter);
        let cap = match eco.age() {
            Age::Dark => 22,
            Age::Feudal => 48,
            _ => (80 + towns * 35).min(230),
        };
        let queued: usize = census
            .buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let mut all = census.count + queued;
        for tc in census.buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let stewarded = tc.garrison().iter().any(|g| {
                g.steward.is_some_and(|r| r.training && r.residents < 98)
            });
            if stewarded || (saving && eco.age() != Age::Imperial) {
                continue;
            }
            if tc.state.production_queue.is_empty()
                && all < cap
                && turn.pay(turn.unit_cost(U::Villager))
            {
                all += 1;
                let order = Order::Train { building: tc.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other("villager"));
            }
        }
    }

    /// Places one foundation; returns whether it was ordered.
    pub fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        hands: usize,
        villagers: &[Unit],
    ) -> bool {
        let world = turn.world;
        let cost = turn.building_cost(kind);
        if !turn.has(cost)
            || self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || world.civilisation().is_some_and(|c| !c.building_available(kind))
        {
            return false;
        }
        let avoid: Vec<TileCoord> = self.bad_sites.iter().map(|b| b.0).collect();
        let gap_tiles = i32::from(!matches!(kind, B::Farm));
        let site = [12, 24, 40]
            .iter()
            .find_map(|r| world.find_build_site(kind, at, *r, gap_tiles, &avoid));
        let Some(site) = site else {
            self.no_site.insert(kind, turn.now + 40 * turn.hz);
            return false;
        };
        // Do not found anything where enemy arrows fly.
        if self.known.values().any(|k| {
            matches!(k.kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
                && near(k.at, site, 11)
        }) {
            self.bad_sites.push((site, turn.now + 600 * turn.hz));
            return false;
        }
        let mut free: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !self.town.busy.contains_key(&v.id())
                    && v.state.task != UnitTask::Building
                    && (!world.land_known(v.tile()) || world.land_reachable(v.tile(), at)
                        || world.land_reachable(v.tile(), site))
            })
            .collect();
        if free.is_empty() {
            free = villagers.iter().collect();
        }
        free.sort_by_key(|v| {
            (gap(v.tile(), site) as i64 - if v.idle() { 12 } else { 0 }, v.id())
        });
        let builders: Vec<EntityId> = free.iter().take(hands).map(|v| v.id()).collect();
        if builders.is_empty() {
            return false;
        }
        for id in &builders {
            self.town.busy.insert(*id, turn.now + 25 * turn.hz);
        }
        turn.save(cost);
        self.send(turn, Order::Build { builders, kind, origin: site }, Ask::Site(kind, site));
        true
    }

    fn construct(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord, c: &Census) {
        let world = turn.world;
        if !self.due("construct", turn.now, 2 * turn.hz) {
            return;
        }
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let count = c.count;
        let v = &c.villagers;
        // Foundations nobody works on.
        for site in c.buildings.iter().filter(|b| !b.complete() && b.kind() != B::Bridge) {
            let worked = v.iter().any(|u| {
                u.state.task == UnitTask::Building && near(u.tile(), site.center(), 5)
            });
            if !worked && site.kind() != B::Farm {
                let mut hands: Vec<&Unit> = v
                    .iter()
                    .filter(|u| !self.town.busy.contains_key(&u.id()))
                    .collect();
                hands.sort_by_key(|u| (distance_squared(u.tile(), site.center()), u.id()));
                let builders: Vec<EntityId> = hands.iter().take(2).map(|u| u.id()).collect();
                if !builders.is_empty() {
                    for id in &builders {
                        self.town.busy.insert(*id, turn.now + 20 * turn.hz);
                    }
                    let order = Order::Construct { builders, building: site.id() };
                    self.send(turn, order, Ask::Other("foundation"));
                }
            }
        }
        if c.total(B::TownCenter) == 0 {
            let at = v.first().map_or(home, Unit::tile);
            self.build(turn, B::TownCenter, at, 6, v);
        }
        let open_houses =
            c.buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let makers = c.done(B::Stable) + c.done(B::Barracks) + c.done(B::ArcheryRange);
        let margin = 2 + 2 * makers as u32 + if count > 25 { 4 } else { 0 };
        if eco.free_population() + 5 * open_houses as u32 <= margin
            && open_houses < 1 + makers / 3
        {
            self.build(turn, B::House, home, 1, v);
        }
        let near_node = |kind: R| world.nearest_resource(kind, home).map(|n| n.tile);
        if count >= 7
            && c.total(B::LumberCamp) == 0
            && let Some(tree) = near_node(R::Wood)
        {
            self.build(turn, B::LumberCamp, tree, 2, v);
        }
        if (count >= 10 || age != Age::Dark) && c.total(B::Mill) == 0 {
            let at = near_node(R::Food).filter(|t| near(*t, home, 20)).unwrap_or(home);
            self.build(turn, B::Mill, at, 1, v);
        }
        if age == Age::Dark {
            return;
        }
        let gate = self
            .known
            .values()
            .map(|k| k.at)
            .min_by_key(|k| (distance_squared(*k, home), *k))
            .map_or(home, |foe| toward(home, foe, 9));
        let can = |k: B| world.civilisation().is_none_or(|x| x.building_available(k));
        if c.total(B::MiningCamp) == 0
            && count >= 26
            && let Some(gold) = near_node(R::Gold).filter(|t| near(*t, home, 50))
        {
            self.build(turn, B::MiningCamp, gold, 3, v);
        }
        if c.total(B::Barracks) == 0 {
            if !self.build(turn, B::Barracks, gate, 3, v) {
                turn.save(turn.building_cost(B::Barracks));
            }
            return;
        }
        let school = if can(B::Stable) { B::Stable } else { B::ArcheryRange };
        if c.total(school) == 0 {
            if !self.build(turn, school, gate, 3, v) {
                turn.save(turn.building_cost(school));
            }
            return;
        }
        for (kind, when) in [
            (B::Blacksmith, c.total(B::Blacksmith) == 0 && count >= 27),
            (B::Market, c.total(B::Market) == 0 && c.done(B::Mill) > 0 && count >= 28),
            (B::ArcheryRange, !can(B::Blacksmith) && c.total(B::ArcheryRange) == 0),
        ] {
            if when && can(kind) && self.build(turn, kind, home, 3, v) {
                return;
            }
        }
        if age == Age::Feudal {
            if c.total(school) < 2 && count >= 32 && turn.bank.wood > 300 {
                self.build(turn, school, gate, 3, v);
            }
            return;
        }
        // --- Castle and Imperial Age.
        let towns = c.total(B::TownCenter);
        let town_goal = (1 + count / 35).min(5);
        if towns < town_goal && towns == c.done(B::TownCenter) && c.soldiers >= 10 {
            let price = turn.building_cost(B::TownCenter);
            let at = self.homestead(turn, home, c);
            if turn.has(price) {
                if self.build(turn, B::TownCenter, at, 6, v) {
                    return;
                }
            } else if turn.bank.stone >= price.stone {
                turn.save(price);
            }
        }
        if castle && c.total(B::Castle) < (towns).min(3) && count >= 45 {
            if self.build(turn, B::Castle, toward(home, gate, 7), 8, v) {
                return;
            }
        }
        let schools = (count / 11).clamp(2, 16) + usize::from(turn.bank.food > 1500) * 4;
        let busy = c
            .buildings
            .iter()
            .filter(|b| b.kind() == school && b.complete() && b.idle())
            .count();
        if c.total(school) < schools && busy < 2 && self.build(turn, school, gate, 3, v) {
            return;
        }
        if (c.soldiers >= 30 || count >= 85) && c.total(B::SiegeWorkshop) < 1 + count / 150 {
            if self.build(turn, B::SiegeWorkshop, gate, 3, v) {
                return;
            }
        }
        if count >= 85 && c.total(B::University) == 0 && c.total(B::Castle) == 0 {
            if self.build(turn, B::University, home, 3, v) {
                return;
            }
        }
        if count >= 90 && c.total(B::Barracks) < 2 {
            self.build(turn, B::Barracks, gate, 3, v);
        }
    }

    /// Where the next town stands: by the richest wood between 24 and 55 tiles from home, away
    /// from the enemy.
    fn homestead(&mut self, turn: &Turn<'_>, home: TileCoord, c: &Census) -> TileCoord {
        let world = turn.world;
        let towns: Vec<TileCoord> = c
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let mut best = (i64::MIN, home);
        for (dx, dy) in
            [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)]
        {
            for r in [28, 44] {
                let at = TileCoord::new(home.x + dx * r, home.y + dy * r);
                let (w, h) = world.map_size();
                if at.x < 8
                    || at.y < 8
                    || at.x >= w - 8
                    || at.y >= h - 8
                    || towns.iter().any(|t| near(*t, at, 20))
                    || (world.land_known(at) && !world.land_reachable(home, at))
                    || self.known.values().any(|k| near(k.at, at, 40))
                {
                    continue;
                }
                let wood = world.resources_in(Some(R::Wood), around(at, 14)).len() as i64;
                let gold = world.resources_in(Some(R::Gold), around(at, 14)).len() as i64;
                let score = wood.min(150) + gold.min(8) * 8 - i64::from(r) / 2;
                if score > best.0 {
                    best = (score, at);
                }
            }
        }
        best.1
    }

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, c: &Census, saving: bool) {
        let Some(market) = c.buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let p = eco.market_prices();
        let building = market.id();
        let buy = |resource| Order::MarketBuy { building, resource };
        let sell = |resource| Order::MarketSell { building, resource };
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let order = if s.wood < 120 && s.gold >= cost(p.wood) + 100 {
            Some(buy(TradeResource::Wood))
        } else if !saving && s.food < 150 && s.gold >= cost(p.food) + 250 {
            Some(buy(TradeResource::Food))
        } else if s.stone > 1000 && p.stone > 40 {
            Some(sell(TradeResource::Stone))
        } else if castle
            && c.total(B::TownCenter) < 3
            && s.stone < 100
            && s.gold > 700
            && cost(p.stone) < 400
        {
            Some(buy(TradeResource::Stone))
        } else if s.wood > 1200 && p.wood > 25 {
            Some(sell(TradeResource::Wood))
        } else if !saving && s.food > 1500 && (s.gold < 400 || s.wood < 150) && p.food > 25 {
            Some(sell(TradeResource::Food))
        } else if !saving && s.gold > 1500 && s.food < 600 {
            Some(buy(TradeResource::Food))
        } else if s.gold > 1500 && s.wood < 500 {
            Some(buy(TradeResource::Wood))
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other("trade"));
        }
    }

    fn study(&mut self, turn: &mut Turn<'_>, eco: &Economy, c: &Census) {
        if eco.age() == Age::Dark {
            return;
        }
        if !self.due("study", turn.now, 3 * turn.hz) {
            return;
        }
        let table = rules::technologies();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        for (tech, villagers, army) in STUDIES {
            if c.count < villagers
                || c.soldiers < army
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || c.buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
                || turn
                    .world
                    .civilisation()
                    .is_some_and(|x| !x.technologies().iter().any(|row| row.tech == tech))
            {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else { continue };
            if row.age > eco.age() || row.prerequisite.is_some_and(|p| !eco.has_researched(p)) {
                continue;
            }
            let Some(place) = c
                .buildings
                .iter()
                .filter(|b| b.kind() == row.building && b.complete() && !used.contains(&b.id()))
                .min_by_key(|b| (b.state.production_queue.len(), b.id()))
            else {
                continue;
            };
            if place.state.production_queue.len() > 1 {
                continue;
            }
            if turn.pay(turn.tech_cost(tech)) {
                used.insert(place.id());
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
            }
        }
    }

    /// Riders for food first; Knights when gold lies about; spears against riders; rams.
    fn train(&mut self, turn: &mut Turn<'_>, eco: &Economy, c: &Census) {
        let age = eco.age();
        if age == Age::Dark {
            return;
        }
        let world = turn.world;
        let known: Vec<Tech> = turn.research.clone();
        let options = |b: B| match world.civilisation() {
            Some(x) => x.training_options(b, age, &known),
            None => rules::training_options(b, age, &known),
        };
        let (mut rams, mut spears) = (0usize, 0usize);
        for k in world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military())
            .map(Unit::kind)
            .chain(c.buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            let p = self.profile(k);
            rams += usize::from(p.siege);
            spears += usize::from(p.line == U::Spearman);
        }
        let riders_seen = self.war.riders_seen();
        let limit = match age {
            Age::Feudal => 8 + c.count / 3,
            _ if turn.bank.food > 1500 => 900,
            _ => 30 + c.count * 3,
        };
        let has_stable = c.done(B::Stable) > 0;
        let mut makers: Vec<&Building> = c
            .buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(
                        b.kind(),
                        B::Barracks | B::Stable | B::ArcheryRange | B::SiegeWorkshop | B::Castle
                    )
            })
            .collect();
        makers.sort_by_key(|b| {
            let rank = match b.kind() {
                B::SiegeWorkshop => 0,
                B::Stable => 1,
                _ => 2,
            };
            (rank, b.state.production_queue.len(), b.id())
        });
        let mut soldiers = c.soldiers;
        for b in makers {
            let queue = b.state.production_queue.len();
            let deep = if turn.bank.food > 1500 { 3 } else { 2 };
            if queue >= deep || (queue > 0 && turn.bank.food < 200) {
                continue;
            }
            if soldiers >= limit && b.kind() != B::SiegeWorkshop {
                continue;
            }
            let all = options(b.kind());
            let line = |l: U| all.iter().find(|k| rules::unit_profile(**k).line == l).copied();
            let kind = match b.kind() {
                B::SiegeWorkshop => {
                    if queue > 0 || soldiers < 15 || rams >= (soldiers / 20 + 1).min(10) {
                        continue;
                    }
                    let ram = line(U::BatteringRam).or_else(|| {
                        all.iter().find(|k| rules::unit_profile(**k).range <= 2).copied()
                    });
                    if let Some(ram) = ram
                        && !turn.has(turn.unit_cost(ram))
                        && rams < 2
                        && soldiers >= 30
                    {
                        turn.save(turn.unit_cost(ram));
                        continue;
                    }
                    ram
                }
                B::Stable => {
                    let cheap = all.iter().copied().find(|k| {
                        let x = rules::unit_cost(*k);
                        x.wood == 0 && x.gold == 0 && self.profile(*k).rider
                    });
                    let knight = all.iter().copied().find(|k| {
                        let x = rules::unit_cost(*k);
                        x.gold > 0 && x.food > 0 && self.profile(*k).rider
                    });
                    match (cheap, knight) {
                        (_, Some(k)) if turn.bank.gold > 250 && turn.has(turn.unit_cost(k)) => {
                            Some(k)
                        }
                        (Some(k), _) => Some(k),
                        _ => all.first().copied(),
                    }
                }
                B::Barracks => {
                    let spear = line(U::Spearman);
                    let wanted = (riders_seen * 2 / 3).min(soldiers / 3 + 4).min(80);
                    if spears < wanted && spear.is_some() {
                        spear
                    } else if !has_stable || turn.bank.food > 900 {
                        line(U::Militia)
                            .filter(|k| turn.has(turn.unit_cost(*k)))
                            .or_else(|| spear.filter(|_| turn.bank.wood > 250 || !has_stable))
                    } else {
                        None
                    }
                }
                B::ArcheryRange => {
                    // Wood and gold that riders do not need.
                    let wanted = !has_stable || (turn.bank.wood > 450 && turn.bank.food > 250);
                    if !wanted {
                        continue;
                    }
                    all.iter().copied().find(|k| turn.has(turn.unit_cost(*k)))
                }
                _ => all.iter().copied().find(|k| {
                    !self.profile(*k).siege && turn.bank.gold > 300 && turn.has(turn.unit_cost(*k))
                }),
            };
            let Some(kind) = kind else { continue };
            if turn.pay(turn.unit_cost(kind)) {
                soldiers += 1;
                let p = self.profile(kind);
                rams += usize::from(p.siege);
                spears += usize::from(p.line == U::Spearman);
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("soldier"));
            }
        }
    }

    /// Villagers the Steward does not hold, or holds and leaves idle: empty fields, new fields,
    /// trees and gold.
    fn hands(&mut self, turn: &mut Turn<'_>, home: TileCoord, c: &Census) {
        let world = turn.world;
        if !self.due("hands", turn.now, 2 * turn.hz) {
            return;
        }
        let mut idle: Vec<Unit> = Vec::new();
        let mut since = BTreeMap::new();
        for v in c.villagers.iter().filter(|v| v.idle()) {
            let at = *self.town.idle_since.get(&v.id()).unwrap_or(&turn.now);
            since.insert(v.id(), at);
            // A Steward gets half a minute to find work for his own.
            let wait = if v.managed_by().is_some() { 20 } else { 3 };
            if turn.now >= at + wait * turn.hz && !self.town.busy.contains_key(&v.id()) {
                idle.push(*v);
            }
        }
        self.town.idle_since = since;
        if idle.is_empty() {
            return;
        }
        let farmers: Vec<TileCoord> = c
            .villagers
            .iter()
            .filter(|v| matches!(v.state.task, UnitTask::Farming | UnitTask::Seeding))
            .map(Unit::tile)
            .collect();
        let mut empty: Vec<&Building> = c
            .buildings
            .iter()
            .filter(|b| {
                b.kind() == B::Farm
                    && b.complete()
                    && b.state.food_remaining != Some(0)
                    && !farmers.iter().any(|t| near(*t, b.center(), 2))
            })
            .collect();
        let towns: Vec<TileCoord> = c
            .buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::TownCenter | B::Mill) && b.complete())
            .map(Building::center)
            .collect();
        let s = turn.bank;
        let mut farmed = false;
        let want_farms = (c.count * 2 / 5).min(90);
        for (i, v) in idle.iter().take(10).enumerate() {
            let at = v.tile();
            if let Some(best) = (0..empty.len())
                .min_by_key(|j| distance_squared(empty[*j].center(), at))
                .filter(|_| s.food < 1500)
            {
                let farm = empty.swap_remove(best);
                let order = Order::Farm { unit: v.id(), farm: farm.id() };
                self.send(turn, order, Ask::Other("farm"));
                continue;
            }
            if !farmed
                && s.food < 900
                && c.total(B::Farm) < want_farms
                && c.done(B::Mill) > 0
                && let Some(centre) = towns.get((turn.now / (4 * turn.hz)) as usize % towns.len().max(1))
            {
                farmed = true;
                if self.build(turn, B::Farm, *centre, 1, std::slice::from_ref(v)) {
                    continue;
                }
            }
            let kind = if s.wood < 600 && (i % 3 != 2 || s.gold > 600) { R::Wood } else { R::Gold };
            if !self.gather(turn, v, kind, home) {
                let other = if kind == R::Wood { R::Gold } else { R::Wood };
                self.gather(turn, v, other, home);
            }
        }
    }

    /// Sends a Villager to the nearest node he can walk to, near a drop-off where possible.
    fn gather(&mut self, turn: &mut Turn<'_>, v: &Unit, kind: R, home: TileCoord) -> bool {
        let world = turn.world;
        let at = v.tile();
        let camp = if kind == R::Wood { B::LumberCamp } else { B::MiningCamp };
        let drops: Vec<TileCoord> = world
            .my_complete_buildings(None)
            .iter()
            .filter(|b| b.kind() == camp || b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let reachable = |tile: TileCoord| {
            !world.land_known(at)
                || [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|(x, y)| world.land_reachable(at, TileCoord::new(tile.x + x, tile.y + y)))
        };
        let pick = |from: TileCoord, radius: i32| {
            let mut nodes = world.resources_in(Some(kind), around(from, radius));
            nodes.retain(|n| !self.bad_nodes.contains_key(&n.id));
            nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
            nodes.into_iter().take(12).find(|n| reachable(n.tile))
        };
        let mut order_of = drops.clone();
        order_of.sort_by_key(|d| distance_squared(*d, at));
        let node = order_of
            .iter()
            .take(6)
            .find_map(|d| pick(*d, 12))
            .or_else(|| pick(home, 50))
            .or_else(|| pick(home, 100));
        let Some(node) = node else { return false };
        if !drops.iter().any(|d| near(*d, node.tile, 14))
            && !world.my_buildings(Some(camp)).iter().any(|b| near(b.center(), node.tile, 10))
            && turn.bank.wood >= turn.building_cost(camp).wood
            && self.due("camp", turn.now, 20 * turn.hz)
        {
            return self.build(turn, camp, node.tile, 1, std::slice::from_ref(v));
        }
        let order = Order::Gather { unit: v.id(), resource: node.id };
        self.send(turn, order, Ask::Node(node.id));
        true
    }
}
