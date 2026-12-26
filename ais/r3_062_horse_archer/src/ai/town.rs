//! The town: who works where, what is built next, what is trained and studied.
use super::{Ai, Ask, around, gap, near, toward};
use aoe_sdk::{
    Age, Animal, AnimalKind, Building, BuildingKind as B, EntityId, Order, ResourceKind as R,
    Stockpile, Tech, TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, World,
    distance_squared, program::Orders, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const KINDS: [R; 4] = [R::Food, R::Wood, R::Gold, R::Stone];

#[derive(Clone, Copy, PartialEq)]
enum Job {
    Gather(usize, u64),
    Hunt(EntityId),
    Farm(EntityId),
}

impl Job {
    fn res(self) -> usize {
        match self {
            Job::Gather(r, _) => r,
            _ => 0,
        }
    }
}

#[derive(Default)]
pub struct Town {
    pub refused: Vec<TileCoord>,
    pub banned: BTreeMap<u64, u64>,
    pub spurned: BTreeMap<EntityId, u64>,
    jobs: BTreeMap<EntityId, (Job, u64)>,
    idle_since: BTreeMap<EntityId, u64>,
    builders: BTreeMap<EntityId, (EntityId, u64)>,
    hiding: BTreeSet<EntityId>,
    /// Resources that want a drop-off near the given tile.
    camp_wanted: [Option<TileCoord>; 4],
    want_farms: usize,
    next_jobs: u64,
    next_build: u64,
    next_shift: u64,
    next_train: u64,
    next_shelter: u64,
    next_trade: u64,
    next_steward: u64,
    pub villagers: usize,
    pub towns: usize,
    age: Option<Age>,
}

impl Town {
    pub fn describe(&self) -> String {
        format!("vill {} towns {} age {:?}", self.villagers, self.towns, self.age)
    }
}

/// Money for this decision: a wish takes its price even when it cannot be paid yet, so that
/// nothing cheaper spends it first.
struct Bank([i64; 4]);

impl Bank {
    fn of(c: Stockpile) -> [i64; 4] {
        [c.food.into(), c.wood.into(), c.gold.into(), c.stone.into()]
    }
    fn has(&self, c: Stockpile) -> bool {
        Self::of(c).iter().zip(self.0).all(|(c, s)| *c == 0 || *c <= s)
    }
    fn take(&mut self, c: Stockpile) {
        for (s, c) in self.0.iter_mut().zip(Self::of(c)) {
            *s -= c;
        }
    }
    fn pay(&mut self, c: Stockpile) -> bool {
        if !self.has(c) {
            return false;
        }
        self.take(c);
        true
    }
}

fn price(world: &World, kind: B, done: &[Tech]) -> Stockpile {
    world.civilisation().map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, done))
}

impl Ai {
    pub fn run_town(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        let Some(eco) = world.economy() else { return };
        let (now, hz) = (self.now, self.hz);
        let stock = eco.stockpile();
        let age = eco.age();
        let done: Vec<Tech> = eco.researched().collect();
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        self.town.villagers = villagers.len();
        self.town.age = Some(age);
        self.town.towns =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).count();
        self.town.banned.retain(|_, until| now < *until);
        self.town.spurned.retain(|_, until| now < *until);
        let alive: BTreeSet<EntityId> = villagers.iter().map(Unit::id).collect();
        self.town.jobs.retain(|id, _| alive.contains(id));
        self.town.builders.retain(|id, _| alive.contains(id));

        let mut busy: BTreeSet<EntityId> = BTreeSet::new();
        self.shelter(world, orders, &villagers, &buildings, &mut busy);

        self.stewards(world, orders, stock, age, villagers.len());
        let mut bank = Bank(Bank::of(stock));
        self.spend(world, orders, home, &mut bank, &buildings, &villagers, &done, age, &mut busy);
        if now >= self.town.next_jobs {
            self.town.next_jobs = now + 2 * hz;
            self.assign(world, orders, home, &buildings, &villagers, &busy, stock, age);
        }
        self.trade(world, orders, stock, age, &buildings);
    }

    /// The seated Stewards run their own towns' hands: we tell them what to gather, and to stop
    /// training while an age is being saved for.
    fn stewards(&mut self, world: &World, orders: &mut Orders, stock: Stockpile, age: Age, count: usize) {
        if self.now < self.town.next_steward {
            return;
        }
        self.town.next_steward = self.now + 10 * self.hz;
        let ageing = world
            .my_buildings(Some(B::TownCenter))
            .iter()
            .any(|b| b.state.queued_technologies().any(|t| matches!(t, Tech::FeudalAge | Tech::CastleAge)));
        let saving = !ageing
            && (age == Age::Dark && count >= 23 && stock.food < 500
                || age == Age::Feudal && count >= 31 && (stock.food < 800 || stock.gold < 200));
        let mut w: [u32; 4] = match age {
            Age::Dark if count < 10 => [80, 20, 0, 0],
            Age::Dark if count >= 20 => [78, 22, 0, 0],
            Age::Dark => [62, 38, 0, 0],
            Age::Feudal => [52, 30, 18, 0],
            _ => [42, 34, 20, 6],
        };
        if stock.wood < 120 && age != Age::Dark {
            w[1] += 20;
        }
        for (i, (held, high)) in
            [(stock.food, 900), (stock.wood, 700), (stock.gold, 900), (stock.stone, 600)].into_iter().enumerate()
        {
            if held > high {
                w[i] /= 2;
            }
            if held > 3 * high {
                w[i] /= 3;
            }
        }
        if age >= Age::Castle && self.town.towns < 3 && stock.stone < 100 {
            w[3] = 14;
        }
        let weights = w.map(|x| x.min(100) as u8);
        for s in world.my_units(Some(U::Steward)) {
            self.send(
                orders,
                Order::StewardSettings { unit: s.id(), weights, cap: 100, training: !saving },
                Ask::Other("steward"),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spend(
        &mut self,
        world: &World,
        orders: &mut Orders,
        home: TileCoord,
        bank: &mut Bank,
        buildings: &[Building],
        villagers: &[Unit],
        done: &[Tech],
        age: Age,
        busy: &mut BTreeSet<EntityId>,
    ) {
        let (now, hz) = (self.now, self.hz);
        if now < self.town.next_train {
            return;
        }
        self.town.next_train = now + hz;
        let count = villagers.len();
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
        let complete = |k: B| buildings.iter().filter(|b| b.kind() == k && b.complete()).count();
        let pending = |k: B| total(k) - complete(k);
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        let Some(eco) = world.economy() else { return };
        let civ = world.civilisation();
        let threatened = self.war.home_threat > 3.0;

        // Unfinished foundations first.
        self.finish(world, orders, buildings, villagers, busy);

        // Houses come before everything: a full town trains nobody.
        let producers = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::TownCenter | B::ArcheryRange | B::Stable))
            .count();
        let room = eco.population_cap() + 5 * pending(B::House) as u32;
        if room < eco.population() + 3 + 2 * producers as u32 {
            let cost = price(world, B::House, done);
            if bank.has(cost) {
                bank.take(cost);
                let near_to = towns.first().map_or(home, |t| t.center());
                let at = toward(near_to, self.war.enemy_side(world, near_to), -6);
                self.build(world, orders, B::House, at, 30, 1, villagers, busy);
            }
        }

        // The ages.
        let next_age = match age {
            Age::Dark if count >= 22 => Some(Tech::FeudalAge),
            Age::Feudal if count >= 31 && total(B::Stable) > 0 => Some(Tech::CastleAge),
            Age::Castle if count >= 110 && self.town.towns >= 3 => Some(Tech::ImperialAge),
            _ => None,
        };
        if let Some(tech) = next_age
            && !towns.iter().any(|t| t.state.queued_technologies().any(|q| q == tech))
        {
            let cost = civ.map_or_else(|| rules::tech_cost(tech), |c| c.tech_cost(tech, done));
            if bank.has(cost)
                && let Some(tc) = towns.iter().min_by_key(|t| t.state.production_queue.len())
            {
                self.send(orders, Order::Research { building: tc.id(), tech }, Ask::Other("age"));
            }
            if tech != Tech::ImperialAge || self.war.army >= 45 {
                bank.take(cost);
            }
        }

        // More Town Centers: the whole plan rests on them.
        let goal = if age < Age::Castle {
            1
        } else if count < 45 {
            2
        } else if count < 70 {
            3
        } else if count < 110 {
            4
        } else {
            5
        };
        if age >= Age::Castle && total(B::TownCenter) < goal && pending(B::TownCenter) == 0 {
            let cost = price(world, B::TownCenter, done);
            if bank.has(cost) {
                bank.take(cost);
                let at = self.new_town_spot(world, home, buildings);
                self.build(world, orders, B::TownCenter, at, 18, 2, villagers, busy);
            } else if total(B::TownCenter) < 3 && !threatened {
                bank.take(cost);
            }
        }

        // Villagers.
        let cap = (65 * self.town.towns.max(1)).min(190);
        let mut queued: usize = towns.iter().map(|t| t.state.production_queue.len()).sum();
        let vcost = rules::unit_cost(U::Villager);
        for tc in &towns {
            if count + queued < cap && tc.state.production_queue.is_empty() && bank.pay(vcost) {
                self.send(
                    orders,
                    Order::Train { building: tc.id(), kind: U::Villager },
                    Ask::Other("villager"),
                );
                queued += 1;
            }
        }
        if count < 4 && towns.is_empty() {
            return;
        }

        // Buildings by age.
        let mut wants: Vec<(B, usize)> = Vec::new();
        if count >= 8 {
            wants.push((B::Mill, 1));
        }
        if count >= 18 || (threatened && count >= 10) {
            wants.push((B::Barracks, 1));
        }
        if age >= Age::Feudal {
            wants.push((B::Stable, 1));
            wants.push((B::Blacksmith, 1));
            wants.push((B::Market, 1));
            if threatened || age >= Age::Castle {
                wants.push((B::ArcheryRange, 1));
            }
        }
        if age >= Age::Castle {
            wants.push((B::ArcheryRange, 2));
            wants.push((B::Stable, 2));
            if count >= 55 {
                wants.push((B::SiegeWorkshop, 1));
                wants.push((B::ArcheryRange, 3));
                wants.push((B::Stable, 5));
            }
            let rich = bank.0[0] > 700 && bank.0[1] > 500;
            if rich && count >= 70 {
                wants.push((B::Stable, 10));
                wants.push((B::ArcheryRange, 6));
                wants.push((B::SiegeWorkshop, 2));
            }
            if count >= 75 {
                wants.push((B::University, 1));
                wants.push((B::Castle, 1 + usize::from(bank.0[3] > 1300)));
            }
        }
        for (kind, n) in wants {
            if total(kind) >= n || pending(kind) > 0 {
                continue;
            }
            if let Some(c) = civ
                && !c.building_available(kind)
            {
                continue;
            }
            let cost = price(world, kind, done);
            if !bank.has(cost) {
                // Save for the first one of the things the army hangs on.
                if total(kind) == 0 && matches!(kind, B::Barracks | B::Stable | B::Market) {
                    bank.take(cost);
                }
                continue;
            }
            bank.take(cost);
            let at = match kind {
                B::Mill => world
                    .resources_in(Some(R::Food), around(home, 22))
                    .iter()
                    .filter(|r| !world.known_water(r.tile))
                    .min_by_key(|r| (distance_squared(r.tile, home), r.id))
                    .map_or_else(|| toward(home, self.war.enemy_side(world, home), -7), |r| r.tile),
                B::Castle => toward(home, self.war.enemy_side(world, home), 8),
                _ => toward(home, self.war.enemy_side(world, home), 7),
            };
            self.build(world, orders, kind, at, 30, 1, villagers, busy);
            break;
        }

        // Camps the workers asked for.
        for r in [1, 2, 3, 0] {
            let Some(at) = self.town.camp_wanted[r] else { continue };
            let kind = match r {
                0 => B::Mill,
                1 => B::LumberCamp,
                _ => B::MiningCamp,
            };
            if pending(kind) > 0 {
                continue;
            }
            if bank.pay(price(world, kind, done)) {
                self.build(world, orders, kind, at, 7, 0, villagers, busy);
                self.town.camp_wanted[r] = None;
            } else if r == 1 {
                bank.take(price(world, kind, done));
            }
        }

        // Fields.
        if self.town.want_farms > 0 {
            let cost = price(world, B::Farm, done);
            let centres: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| matches!(b.kind(), B::TownCenter | B::Mill) && b.complete())
                .map(Building::center)
                .collect();
            let mut start = (now / hz) as usize;
            for _ in 0..self.town.want_farms.min(4) {
                if !bank.pay(cost) {
                    break;
                }
                let mut placed = false;
                for _ in 0..centres.len() {
                    let c = centres[start % centres.len()];
                    start += 1;
                    if self.build(world, orders, B::Farm, c, 9, 0, villagers, busy) {
                        placed = true;
                        break;
                    }
                }
                if !placed {
                    // No room round any centre: another Mill opens new ground.
                    if pending(B::Mill) == 0 && bank.pay(price(world, B::Mill, done)) {
                        let at = toward(home, self.war.enemy_side(world, home), -14);
                        self.build(world, orders, B::Mill, at, 24, 3, villagers, busy);
                    }
                    break;
                }
                self.town.want_farms -= 1;
            }
        }
        // Prepaid reseeds keep the fields without new foundations.
        if bank.0[1] > 500 {
            for m in buildings.iter().filter(|b| b.kind() == B::Mill && b.complete()) {
                if m.state.farm_reseeds < 3 && bank.0[1] > 300 {
                    bank.0[1] -= 60;
                    self.send(
                        orders,
                        Order::FarmReseed { building: m.id(), add: true },
                        Ask::Other("reseed"),
                    );
                }
            }
        }

        self.study(world, orders, bank, buildings, done, age);
        self.train_army(world, orders, bank, buildings, done, age);
    }

    fn study(
        &mut self,
        world: &World,
        orders: &mut Orders,
        bank: &mut Bank,
        buildings: &[Building],
        done: &[Tech],
        age: Age,
    ) {
        use Tech as T;
        let Some(civ) = world.civilisation() else { return };
        let count = self.town.villagers;
        let army = self.war.army;
        // (tech, villagers needed, soldiers needed)
        let list = [
            (T::Loom, 12, 0),
            (T::DoubleBitAxe, 24, 0),
            (T::HorseCollar, 28, 0),
            (T::Wheelbarrow, 40, 0),
            (T::GoldMining, 45, 0),
            (T::BowSaw, 45, 0),
            (T::Bloodlines, 35, 6),
            (T::Fletching, 30, 6),
            (T::ScaleBardingArmor, 30, 8),
            (T::Forging, 30, 8),
            (T::PaddedArcherArmor, 40, 10),
            (T::BodkinArrow, 45, 10),
            (T::Husbandry, 50, 12),
            (T::ChainBardingArmor, 55, 15),
            (T::IronCasting, 55, 15),
            (T::LightCavalry, 50, 10),
            (T::LeatherArcherArmor, 60, 15),
            (T::ThumbRing, 60, 12),
            (T::HeavyPlow, 60, 0),
            (T::HandCart, 70, 0),
            (T::Ballistics, 70, 20),
            (T::HeavyCavalryArcher, 90, 15),
            (T::Cavalier, 90, 20),
            (T::Hussar, 90, 20),
            (T::Bracer, 90, 25),
            (T::BlastFurnace, 90, 25),
            (T::PlateBardingArmor, 90, 25),
            (T::RingArcherArmor, 90, 25),
            (T::ParthianTactics, 90, 25),
            (T::CappedRam, 90, 25),
            (T::Paladin, 130, 50),
            (T::Conscription, 100, 30),
        ];
        let mut bought = 0;
        for (tech, v, s) in list {
            if done.contains(&tech) || count < v || army < s {
                continue;
            }
            let Some(row) = civ.technologies().iter().find(|r| r.tech == tech) else { continue };
            if row.age > age || !civ.meets_technology_prerequisite(row, done) {
                continue;
            }
            if buildings.iter().any(|b| b.state.queued_technologies().any(|q| q == tech)) {
                continue;
            }
            let Some(at) = buildings
                .iter()
                .find(|b| b.kind() == row.building && b.complete() && b.state.production_queue.is_empty())
            else {
                continue;
            };
            if bank.pay(civ.tech_cost(tech, done)) {
                self.send(orders, Order::Research { building: at.id(), tech }, Ask::Other("study"));
                bought += 1;
                if bought == 2 {
                    break;
                }
            }
        }
    }

    fn train_army(
        &mut self,
        world: &World,
        orders: &mut Orders,
        bank: &mut Bank,
        buildings: &[Building],
        done: &[Tech],
        age: Age,
    ) {
        let Some(civ) = world.civilisation() else { return };
        let count = self.town.villagers;
        let threat = self.war.home_threat;
        // Before the Castle Age only a small guard, unless someone is at the door.
        let soldiers = self.war.army;
        let limit = match age {
            Age::Dark => {
                if threat > 1.0 { 6 } else { 0 }
            }
            Age::Feudal => {
                if threat > 1.0 { 30 } else { 7 }
            }
            _ => {
                if count < 50 && threat < 1.0 { 25 } else { 400 }
            }
        };
        if soldiers >= limit {
            return;
        }
        let foot = self.war.foe_foot;
        let bows = self.war.foe_bows;
        let riders = self.war.foe_riders;
        let option = |b: B, line: U| {
            civ.training_options(b, age, done)
                .into_iter()
                .find(|k| civ.unit_profile(*k).is_some_and(|p| p.line == line))
        };
        let knight_line = rules::unit_profile(U::Knight).line;
        let scout_line = rules::unit_profile(U::Scout).line;
        let horse = option(B::ArcheryRange, rules::unit_profile(U::CavalryArcher).line);
        let mut ready: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.complete() && b.state.production_queue.is_empty())
            .filter(|b| {
                matches!(b.kind(), B::Stable | B::ArcheryRange | B::Barracks | B::SiegeWorkshop | B::Castle)
            })
            .collect();
        // Rams first, then horses: they are what wins.
        ready.sort_by_key(|b| match b.kind() {
            B::SiegeWorkshop => 0,
            B::Stable => 1,
            B::Castle => 2,
            B::ArcheryRange => 3,
            _ => 4,
        });
        for b in ready {
            let kind = match b.kind() {
                B::SiegeWorkshop => {
                    let rams = self.war.rams;
                    if rams < 3 + soldiers / 12 && soldiers >= 12 {
                        option(B::SiegeWorkshop, rules::unit_profile(U::BatteringRam).line)
                    } else {
                        None
                    }
                }
                B::Stable => {
                    let knight = option(B::Stable, knight_line);
                    let light = option(B::Stable, scout_line);
                    // Lancers while gold lasts; the food-only rider when it does not, and
                    // against bows.
                    match knight {
                        Some(k)
                            if bank.has(civ.unit_cost(k, done))
                                && (riders + foot >= bows || bank.0[2] > 600) =>
                        {
                            Some(k)
                        }
                        _ if age >= Age::Castle || threat > 1.0 => light,
                        _ => None,
                    }
                }
                B::ArcheryRange => {
                    let skirm = option(B::ArcheryRange, rules::unit_profile(U::Skirmisher).line);
                    let archer = option(B::ArcheryRange, rules::unit_profile(U::Archer).line);
                    let want_skirm = bows > 6 && bows > 2 * self.war.skirms;
                    match horse {
                        Some(h) if bank.has(civ.unit_cost(h, done)) && !want_skirm => Some(h),
                        _ if want_skirm => skirm,
                        _ if horse.is_some() && bank.0[2] > 150 => None,
                        // Foot bows stay the smaller part: the army is a mounted one.
                        _ if self.war.archers < 8 + self.war.riders / 2 => {
                            archer.filter(|k| bank.has(civ.unit_cost(*k, done))).or(skirm)
                        }
                        _ => None,
                    }
                }
                B::Barracks => {
                    if riders > 4 && riders > 2 * self.war.spears || age < Age::Castle && threat > 1.0 {
                        option(B::Barracks, rules::unit_profile(U::Spearman).line)
                    } else {
                        None
                    }
                }
                _ => civ
                    .training_options(B::Castle, age, done)
                    .into_iter()
                    .find(|k| civ.unit_profile(*k).is_some_and(|p| !p.siege && p.range >= 3)),
            };
            let Some(kind) = kind else { continue };
            if bank.pay(civ.unit_cost(kind, done)) {
                self.send(orders, Order::Train { building: b.id(), kind }, Ask::Other("soldier"));
            }
        }
    }

    fn trade(
        &mut self,
        world: &World,
        orders: &mut Orders,
        stock: Stockpile,
        age: Age,
        buildings: &[Building],
    ) {
        if self.now < self.town.next_trade {
            return;
        }
        self.town.next_trade = self.now + 3 * self.hz;
        let Some(m) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let _ = world;
        let order = if stock.wood < 120 && stock.gold > 200 {
            Some((TradeResource::Wood, true))
        } else if age >= Age::Castle && stock.stone < 100 && self.town.towns < 4 && stock.gold > 350 {
            Some((TradeResource::Stone, true))
        } else if stock.food < 100 && stock.gold > 500 {
            Some((TradeResource::Food, true))
        } else if stock.gold < 150 && stock.food > 900 {
            Some((TradeResource::Food, false))
        } else if stock.gold < 150 && stock.wood > 700 {
            Some((TradeResource::Wood, false))
        } else if stock.stone > 900 {
            Some((TradeResource::Stone, false))
        } else if stock.food > 2500 {
            Some((TradeResource::Food, false))
        } else if stock.wood > 2500 {
            Some((TradeResource::Wood, false))
        } else {
            None
        };
        if let Some((resource, buy)) = order {
            let order = if buy {
                Order::MarketBuy { building: m.id(), resource }
            } else {
                Order::MarketSell { building: m.id(), resource }
            };
            self.send(orders, order, Ask::Other("trade"));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build(
        &mut self,
        world: &World,
        orders: &mut Orders,
        kind: B,
        near_to: TileCoord,
        radius: i32,
        gap_tiles: i32,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        if self.now < self.town.next_build && kind != B::Farm && kind != B::House {
            return false;
        }
        let Some(site) =
            world.find_build_site(kind, near_to, radius, gap_tiles, &self.town.refused)
        else {
            return false;
        };
        let builder = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !self.town.builders.contains_key(&v.id())
                    && v.state.task != UnitTask::Building
                    && world.land_reachable(v.tile(), site)
            })
            .min_by_key(|v| (distance_squared(v.tile(), site), v.id()))
            .map(Unit::id);
        let Some(builder) = builder else {
            self.town.refused.push(site);
            return false;
        };
        busy.insert(builder);
        self.town.jobs.remove(&builder);
        self.town.builders.insert(builder, (builder, self.now + 8 * self.hz));
        // The same place is not asked for twice.
        self.town.refused.push(site);
        if self.town.refused.len() > 300 {
            self.town.refused.drain(..100);
        }
        self.send(orders, Order::Build { builders: vec![builder], kind, origin: site }, Ask::Site(site));
        true
    }

    fn finish(
        &mut self,
        world: &World,
        orders: &mut Orders,
        buildings: &[Building],
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let now = self.now;
        self.town.builders.retain(|_, (_, until)| now < *until);
        let open: Vec<&Building> = buildings.iter().filter(|b| !b.complete()).collect();
        if open.is_empty() {
            return;
        }
        let working: Vec<TileCoord> = villagers
            .iter()
            .filter(|v| v.state.task == UnitTask::Building || v.state.task == UnitTask::Seeding)
            .map(Unit::tile)
            .collect();
        let mut sent = 0;
        for b in open {
            let hands = match b.kind() {
                B::TownCenter | B::Castle => 5,
                B::Farm | B::House => 1,
                _ => 2,
            };
            // Those already sent count too, or new ones leave their work every second.
            let coming = self.town.builders.values().filter(|x| x.0 == b.id()).count();
            let there = working.iter().filter(|w| near(**w, b.center(), 4)).count().max(coming);
            if there >= hands {
                continue;
            }
            let mut free: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && !self.town.builders.contains_key(&v.id())
                        && v.state.task != UnitTask::Building
                        && near(v.tile(), b.center(), 30)
                })
                .collect();
            free.sort_by_key(|v| (distance_squared(v.tile(), b.center()), v.id()));
            for v in free.into_iter().take(hands - there) {
                busy.insert(v.id());
                self.town.jobs.remove(&v.id());
                self.town.builders.insert(v.id(), (b.id(), now + 8 * self.hz));
                self.send(
                    orders,
                    Order::Construct { builders: vec![v.id()], building: b.id() },
                    Ask::Other("construct"),
                );
                sent += 1;
            }
            let _ = world;
            if sent > 8 {
                break;
            }
        }
    }

    fn new_town_spot(&self, world: &World, home: TileCoord, buildings: &[Building]) -> TileCoord {
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let mut best = (f64::MIN, toward(home, self.war.enemy_side(world, home), -14));
        for ring in [20, 30, 42] {
            for turn in 0..12 {
                let a = f64::from(turn) * std::f64::consts::TAU / 12.0;
                let at = TileCoord::new(
                    home.x + (a.cos() * f64::from(ring)) as i32,
                    home.y + (a.sin() * f64::from(ring)) as i32,
                );
                if world.passable(at) != Some(true)
                    || !world.land_reachable(home, at)
                    || towns.iter().any(|t| near(*t, at, 16))
                    || self.war.near_enemy_building(at, 30)
                {
                    continue;
                }
                let rich = |k: R| world.resources_in(Some(k), around(at, 9)).len() as f64;
                let score = rich(R::Wood).min(50.0) + rich(R::Gold) * 4.0 + rich(R::Stone) * 2.0
                    - f64::from(ring)
                    + self.war.enemy_distance(at).min(80.0) * 0.3;
                if score > best.0 {
                    best = (score, at);
                }
            }
        }
        best.1
    }

    fn shelter(
        &mut self,
        world: &World,
        orders: &mut Orders,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        busy.extend(self.town.hiding.iter().copied());
        if self.now < self.town.next_shelter {
            return;
        }
        self.town.next_shelter = self.now + self.hz;
        busy.clear();
        self.town.hiding.clear();
        let blades: Vec<TileCoord> = self.war.blades.clone();
        let roofs: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower))
            .collect();
        let mut room: Vec<usize> = roofs
            .iter()
            .map(|b| (if b.kind() == B::WatchTower { 5usize } else { 15 }).saturating_sub(b.garrison().len()))
            .collect();
        for v in villagers {
            if !blades.iter().any(|b| near(*b, v.tile(), 7)) {
                continue;
            }
            busy.insert(v.id());
            self.town.hiding.insert(v.id());
            self.town.jobs.remove(&v.id());
            let roof = roofs
                .iter()
                .enumerate()
                .filter(|(i, b)| room[*i] > 0 && near(b.center(), v.tile(), 18))
                .min_by_key(|(_, b)| (distance_squared(b.center(), v.tile()), b.id()));
            if let Some((i, b)) = roof {
                room[i] -= 1;
                self.send(orders, Order::Garrison { unit: v.id(), building: b.id() }, Ask::Other("garrison"));
            } else if let Some(t) = blades.iter().min_by_key(|b| distance_squared(**b, v.tile())) {
                let at = v.tile();
                let away = TileCoord::new(at.x * 2 - t.x, at.y * 2 - t.y);
                let to = self.standable(world, toward(at, away, 7));
                self.send(orders, Order::Move { unit: v.id(), to }, Ask::Other("flee"));
            }
        }
        for b in roofs {
            if b.garrison().iter().any(|g| g.kind == U::Villager) &&!blades.iter().any(|t| near(*t, b.center(), 11)) {
                self.send(orders, Order::BackToWork { building: b.id() }, Ask::Other("back"));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn assign(
        &mut self,
        world: &World,
        orders: &mut Orders,
        home: TileCoord,
        buildings: &[Building],
        villagers: &[Unit],
        busy: &BTreeSet<EntityId>,
        stock: Stockpile,
        age: Age,
    ) {
        let (now, hz) = (self.now, self.hz);
        let count = villagers.len();
        let mut share: [f64; 4] = match age {
            Age::Dark if count < 9 => [90.0, 10.0, 0.0, 0.0],
            Age::Dark => [62.0, 38.0, 0.0, 0.0],
            Age::Feudal => [52.0, 30.0, 18.0, 0.0],
            _ => [44.0, 33.0, 19.0, 4.0],
        };
        if age >= Age::Castle && self.town.towns < 4 && stock.stone < 250 {
            share[3] = 9.0;
        }
        if stock.wood < 100 && age != Age::Dark {
            share[1] += 12.0;
        }
        let held = [stock.food, stock.wood, stock.gold, stock.stone];
        for (i, high) in [900, 700, 900, 600].into_iter().enumerate() {
            if held[i] > high {
                share[i] *= 0.6;
            }
            if held[i] > high * 3 {
                share[i] *= 0.4;
            }
        }
        let sum: f64 = share.iter().sum();

        // Standing workers, and the jobs still being done.
        let mut idle: Vec<&Unit> = Vec::new();
        let mut at_work = [0usize; 4];
        let mut load: BTreeMap<u64, u32> = BTreeMap::new();
        let mut hunters: BTreeMap<EntityId, u32> = BTreeMap::new();
        let mut farmed: BTreeSet<EntityId> = BTreeSet::new();
        for v in villagers {
            if busy.contains(&v.id())
                || self.town.builders.contains_key(&v.id())
                || v.state.task == UnitTask::Building
            {
                continue;
            }
            // The Steward's people are his, unless he leaves them standing.
            if v.managed_by().is_some() && !v.idle() {
                self.town.idle_since.remove(&v.id());
                self.town.jobs.remove(&v.id());
                continue;
            }
            if v.idle() {
                let since = *self.town.idle_since.entry(v.id()).or_insert(now);
                let patience = if v.managed_by().is_some() { 8 * hz } else { hz };
                if now >= since + patience {
                    if let Some((job, at)) = self.town.jobs.get(&v.id()).copied()
                        && now < at + 6 * hz
                    {
                        // An order that left him standing: that place is no good.
                        if let Job::Gather(_, node) = job {
                            self.town.banned.insert(node, now + 45 * hz);
                        }
                    }
                    self.town.jobs.remove(&v.id());
                    idle.push(v);
                }
                continue;
            }
            self.town.idle_since.remove(&v.id());
            if let Some((job, _)) = self.town.jobs.get(&v.id()).copied() {
                at_work[job.res()] += 1;
                match job {
                    Job::Gather(_, n) => *load.entry(n).or_insert(0) += 1,
                    Job::Hunt(a) => *hunters.entry(a).or_insert(0) += 1,
                    Job::Farm(f) => {
                        farmed.insert(f);
                    }
                }
            } else if matches!(v.state.task, UnitTask::Farming | UnitTask::Seeding) {
                at_work[0] += 1;
                // A builder who stayed on his field: it is taken.
                if let Some(f) = buildings
                    .iter()
                    .filter(|b| b.kind() == B::Farm && near(b.center(), v.tile(), 2))
                    .min_by_key(|b| distance_squared(b.center(), v.tile()))
                {
                    farmed.insert(f.id());
                    self.town.jobs.insert(v.id(), (Job::Farm(f.id()), now));
                }
            }
        }

        // Once in a while a few hands move from where there are too many to where too few.
        if now >= self.town.next_shift && count > 10 {
            self.town.next_shift = now + 6 * hz;
            let off = |i: usize| at_work[i] as f64 - share[i] / sum * count as f64;
            let over = (0..4).max_by(|a, b| off(*a).total_cmp(&off(*b))).unwrap_or(0);
            let under = (0..4).min_by(|a, b| off(*a).total_cmp(&off(*b))).unwrap_or(0);
            if off(over) > 2.5 && off(under) < -2.5 {
                let n = ((off(over).min(-off(under)) / 2.0) as usize).clamp(1, 6);
                let movers: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| {
                        v.cargo_count() < 4
                            && self.town.jobs.get(&v.id()).is_some_and(|(j, _)| j.res() == over)
                    })
                    .take(n)
                    .collect();
                for v in movers {
                    self.town.jobs.remove(&v.id());
                    idle.push(v);
                }
            }
        }

        let animals: Vec<Animal> = world.animals();
        let drops = |kinds: &[B]| -> Vec<TileCoord> {
            buildings
                .iter()
                .filter(|b| b.complete() && kinds.contains(&b.kind()))
                .map(Building::center)
                .collect()
        };
        let drop = [
            drops(&[B::TownCenter, B::Mill]),
            drops(&[B::TownCenter, B::LumberCamp]),
            drops(&[B::TownCenter, B::MiningCamp]),
            drops(&[B::TownCenter, B::MiningCamp]),
        ];
        // Open places near a drop-off for each resource, best first.
        let mut spots: [Vec<(i64, u64, TileCoord)>; 4] = Default::default();
        for r in 0..4 {
            let mut seen = BTreeSet::new();
            for d in &drop[r] {
                for n in world.resources_in(Some(KINDS[r]), around(*d, 10)) {
                    if !seen.insert(n.id)
                        || self.town.banned.contains_key(&n.id)
                        || world.known_water(n.tile)
                        || self.war.near_enemy_fort(n.tile)
                    {
                        continue;
                    }
                    // A tree shut in by other trees cannot be reached.
                    let t = n.tile;
                    let open = [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|(dx, dy)| {
                        let s = TileCoord::new(t.x + dx, t.y + dy);
                        world.passable(s) == Some(true) && world.land_reachable(*d, s)
                    });
                    if open {
                        spots[r].push((distance_squared(*d, t), n.id, t));
                    }
                }
            }
            spots[r].sort_unstable();
        }

        self.town.camp_wanted = [None; 4];
        self.town.want_farms = 0;
        let room_on = |r: usize| if r >= 2 { 5 } else { 2 };
        for v in idle {
            let mut order: Vec<usize> = (0..4).filter(|i| share[*i] > 0.0).collect();
            let need = |i: usize| share[i] / sum * count as f64 - at_work[i] as f64;
            order.sort_by(|a, b| need(*b).total_cmp(&need(*a)));
            let mut given = false;
            for r in order {
                if r == 0 {
                    if let Some(job) = self.food_job(world, v, &animals, &drop[0], &spots[0], &mut load, &mut hunters, &mut farmed, buildings) {
                        self.work(orders, v.id(), job);
                        at_work[0] += 1;
                        given = true;
                        break;
                    }
                    self.town.want_farms += 1;
                    continue;
                }
                let pick = spots[r]
                    .iter()
                    .filter(|s| load.get(&s.1).copied().unwrap_or(0) < room_on(r))
                    .min_by_key(|s| {
                        (s.0 + distance_squared(v.tile(), s.2) / 4 + 30 * i64::from(load.get(&s.1).copied().unwrap_or(0)), s.1)
                    })
                    .map(|s| s.1);
                if let Some(node) = pick {
                    *load.entry(node).or_insert(0) += 1;
                    at_work[r] += 1;
                    self.work(orders, v.id(), Job::Gather(r, node));
                    given = true;
                    break;
                }
                // No room by any drop-off: ask for a camp at the next deposit.
                if self.town.camp_wanted[r].is_none() {
                    self.town.camp_wanted[r] = self.next_deposit(world, home, KINDS[r], &drop[r]);
                }
            }
            if !given {
                // Anything is better than standing.
                if let Some(node) = world
                    .resources_in(Some(R::Wood), around(v.tile(), 40))
                    .iter()
                    .filter(|n| !self.town.banned.contains_key(&n.id) && !self.war.near_enemy_fort(n.tile))
                    .min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id))
                {
                    self.work(orders, v.id(), Job::Gather(1, node.id));
                }
            }
        }
        // A camp far from its work is asked for again.
        for r in 1..4 {
            if share[r] > 0.0 && self.town.camp_wanted[r].is_none() {
                let free: usize = spots[r]
                    .iter()
                    .filter(|s| s.0 <= 49)
                    .map(|s| room_on(r).saturating_sub(load.get(&s.1).copied().unwrap_or(0)) as usize)
                    .sum();
                let wanted = (share[r] / sum * count as f64) as usize;
                if free < 2 && (at_work[r] < wanted || at_work[r] == 0) && count >= 9 {
                    self.town.camp_wanted[r] = self.next_deposit(world, home, KINDS[r], &drop[r]);
                }
            }
        }
    }

    /// The nearest deposit that no drop-off serves yet and that no enemy holds.
    fn next_deposit(&self, world: &World, home: TileCoord, kind: R, served: &[TileCoord]) -> Option<TileCoord> {
        for reach in [32, 64, 120] {
            let mut nodes: Vec<(i64, u64, TileCoord)> = world
                .resources_in(Some(kind), around(home, reach))
                .iter()
                .filter(|n| {
                    !world.known_water(n.tile)
                        && !served.iter().any(|d| near(*d, n.tile, 7))
                        && !self.war.near_enemy_building(n.tile, 22)
                })
                .map(|n| (distance_squared(n.tile, home), n.id, n.tile))
                .collect();
            nodes.sort_unstable();
            let found = nodes.iter().step_by(3).take(30).find(|n| {
                [(2, 0), (-2, 0), (0, 2), (0, -2), (1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|(dx, dy)| world.land_reachable(home, TileCoord::new(n.2.x + dx, n.2.y + dy)))
            });
            if let Some(n) = found {
                return Some(n.2);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn food_job(
        &self,
        world: &World,
        v: &Unit,
        animals: &[Animal],
        drops: &[TileCoord],
        berries: &[(i64, u64, TileCoord)],
        load: &mut BTreeMap<u64, u32>,
        hunters: &mut BTreeMap<EntityId, u32>,
        farmed: &mut BTreeSet<EntityId>,
        buildings: &[Building],
    ) -> Option<Job> {
        let me = world.me();
        let game = animals
            .iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                let crew = match a.kind {
                    AnimalKind::Sheep => 4,
                    AnimalKind::Deer => 3,
                    AnimalKind::Boar => 8,
                    AnimalKind::Wolf => 0,
                };
                a.food_remaining > 0
                    && (a.owner.is_none() || a.owner == me)
                    && !self.town.spurned.contains_key(&a.id)
                    && hunters.get(&a.id).copied().unwrap_or(0) < crew
                    && (a.kind != AnimalKind::Boar || (self.town.villagers >= 12 && self.now < 600 * self.hz))
                    && drops.iter().any(|d| near(*d, at, 14))
                    && world.land_reachable(v.tile(), at)
            })
            .min_by_key(|a| (distance_squared(a.position.tile_floor(), v.tile()), a.id))
            .map(|a| a.id);
        if let Some(a) = game {
            *hunters.entry(a).or_insert(0) += 1;
            return Some(Job::Hunt(a));
        }
        if let Some(s) = berries
            .iter()
            .filter(|s| load.get(&s.1).copied().unwrap_or(0) < 2 && s.0 <= 100)
            .min_by_key(|s| (distance_squared(v.tile(), s.2), s.1))
        {
            *load.entry(s.1).or_insert(0) += 1;
            return Some(Job::Gather(0, s.1));
        }
        let farm = buildings
            .iter()
            .filter(|b| {
                b.kind() == B::Farm
                    && b.complete()
                    && b.state.food_remaining != Some(0)
                    && !farmed.contains(&b.id())
                    && !self.town.spurned.contains_key(&b.id())
            })
            .min_by_key(|b| (distance_squared(b.center(), v.tile()), b.id()))
            .map(Building::id)?;
        farmed.insert(farm);
        Some(Job::Farm(farm))
    }

    fn work(&mut self, orders: &mut Orders, id: EntityId, job: Job) {
        let now = self.now;
        self.town.jobs.insert(id, (job, now));
        self.town.idle_since.remove(&id);
        match job {
            Job::Gather(_, node) => {
                self.send(orders, Order::Gather { unit: id, resource: node }, Ask::Node(node));
            }
            Job::Hunt(a) => {
                self.send(orders, Order::Hunt { units: vec![id], animal: a }, Ask::Animal(a));
            }
            Job::Farm(f) => {
                self.send(orders, Order::Farm { unit: id, farm: f }, Ask::Farm(f));
            }
        }
    }

    /// Distance helper for other modules.
    pub fn home_gap(&self, at: TileCoord) -> f64 {
        self.home.map_or(0.0, |h| gap(h, at))
    }
}
