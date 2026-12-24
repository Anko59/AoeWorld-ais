//! The town: Stewards do the daily work; this buys ages, buildings, soldiers and new land, hunts
//! what the Stewards will not, and trades what lies idle.
use super::{Ai, Ask, Turn, around, gap, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind,
    Stockpile, Tech, TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared,
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Eco {
    progress: BTreeMap<EntityId, u16>,
    /// Since when no food comes in while the larder is empty.
    hungry_since: Option<u64>,
}

const STUDIES: [Tech; 28] = [
    Tech::Loom,
    Tech::DoubleBitAxe,
    Tech::HorseCollar,
    Tech::Fletching,
    Tech::Wheelbarrow,
    Tech::GoldMining,
    Tech::ManAtArms,
    Tech::Crossbowman,
    Tech::BodkinArrow,
    Tech::BowSaw,
    Tech::Forging,
    Tech::ScaleBardingArmor,
    Tech::PaddedArcherArmor,
    Tech::HeavyPlow,
    Tech::HandCart,
    Tech::Bloodlines,
    Tech::IronCasting,
    Tech::ChainBardingArmor,
    Tech::LeatherArcherArmor,
    Tech::GoldShaftMining,
    Tech::Arbalester,
    Tech::Bracer,
    Tech::Cavalier,
    Tech::Husbandry,
    Tech::BlastFurnace,
    Tech::PlateBardingArmor,
    Tech::RingArcherArmor,
    Tech::Paladin,
];

fn stock(food: u32, wood: u32, gold: u32, stone: u32) -> Stockpile {
    Stockpile { food, wood, gold, stone }
}

impl Ai {
    pub fn run_eco(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let inside: usize = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + inside;
        let mut busy = BTreeSet::new();
        let age = eco.age();
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
        let done = |k: B| buildings.iter().any(|b| b.kind() == k && b.complete());
        let queued_tech = |t: Tech| {
            buildings.iter().any(|b| b.state.queued_technologies().any(|q| q == t))
        };
        let army = world.my_units(None).iter().filter(|u| u.is_military()).count();
        let threatened = self.home_hit > 0 && turn.now < self.home_hit + 20 * turn.hz;

        self.wildlife(turn, home, &villagers, &mut busy);
        self.shelter(turn, &villagers, &buildings, &mut busy);

        // --- Ages.
        let next = match age {
            Age::Dark if count >= 22 => Some(Tech::FeudalAge),
            Age::Feudal if count >= 30 && (army >= 8 || count >= 45) => Some(Tech::CastleAge),
            Age::Castle if count >= 75 && army >= 25 => Some(Tech::ImperialAge),
            _ => None,
        };
        let mut saving_age = false;
        if let Some(tech) = next
            && !queued_tech(tech)
            && !self.bad_techs.contains_key(&(tech as u8))
        {
            let table = rules::technologies();
            let row = table.iter().find(|r| r.tech == tech);
            let ready = row.is_some_and(|r| {
                r.building_kinds.iter().filter(|k| done(**k)).count() >= r.building_count
            });
            if ready {
                saving_age = !threatened;
                let cost = turn.tech_cost(tech);
                let town = buildings
                    .iter()
                    .filter(|b| b.kind() == B::TownCenter && b.complete())
                    .min_by_key(|b| b.state.production_queue.len());
                if let Some(town) = town {
                    if town.state.production_queue.len() <= 1 && turn.pay(cost) {
                        let order = Order::Research { building: town.id(), tech };
                        self.send(turn, order, Ask::Study(tech));
                    } else if saving_age {
                        turn.save(cost);
                    }
                }
            } else if age == Age::Dark {
                for kind in [B::Mill, B::LumberCamp, B::Barracks] {
                    if total(kind) == 0 {
                        self.build(turn, kind, home, 24, 2, &villagers, &mut busy);
                        break;
                    }
                }
            }
        }

        // --- Town Centers: by hand only where no Steward sits.
        let cap = match age {
            Age::Dark => 24,
            Age::Feudal => 55,
            _ => 100,
        };
        let seated = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Steward)
            .count();
        let weights = self.weights(turn, eco, count, total(B::TownCenter));
        let pause = saving_age && u64::from(turn.bank.food) < 100;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = !pause && count < cap * seated.max(1);
                    let wanted_cap = cap.min(100) as u8;
                    if (report.weights != weights
                        || report.training != training
                        || report.cap != wanted_cap)
                        && self.due("steward", turn.now, 4 * turn.hz)
                    {
                        let order = Order::StewardSettings {
                            unit: seat.id,
                            weights,
                            cap: wanted_cap,
                            training,
                        };
                        self.send(turn, order, Ask::Other);
                    }
                }
            }
            if seated == 0
                && town.state.production_queue.is_empty()
                && !pause
                && count < cap + 20
                && turn.pay(turn.unit_cost(U::Villager))
            {
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other);
            }
        }
        self.seat_stewards(turn, &buildings, count, seated);

        // --- Foundations nobody works on.
        if self.due("foundations", turn.now, 15 * turn.hz) {
            let mut progress = BTreeMap::new();
            for b in buildings.iter().filter(|b| !b.complete() && b.kind() != B::Farm) {
                let at = b.state.progress_permille;
                progress.insert(b.id(), at);
                if self.eco.progress.get(&b.id()) == Some(&at)
                    && let Some(v) = free_hand(&villagers, b.center(), &busy)
                {
                    busy.insert(v);
                    let order = Order::Construct { builders: vec![v], building: b.id() };
                    self.send(turn, order, Ask::Other);
                }
            }
            self.eco.progress = progress;
        }

        if eco.free_population() < 4
            && buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count() < 2
            && eco.population_cap() < 2000
            && count > 8
            && self.due("house", turn.now, 6 * turn.hz)
        {
            self.build(turn, B::House, home, 30, 1, &villagers, &mut busy);
        }

        self.military_buildings(turn, eco, home, count, army, &villagers, &buildings, &mut busy);
        self.trade(turn, eco, &buildings);
        if !saving_age {
            self.study(turn, eco, &buildings, count);
        }
        self.train(turn, eco, &buildings, army, count);
        if age >= Age::Castle {
            self.expand(turn, home, count, &villagers, &buildings, &mut busy);
        }
    }

    /// The Stewards work towards these shares: more of what the realm lacks.
    fn weights(&mut self, turn: &Turn<'_>, eco: &Economy, count: usize, towns: usize) -> [u8; 4] {
        let s = eco.stockpile();
        let now = turn.now;
        // Food nobody can walk to: cut wood so that fields can be laid.
        if s.food < 100 && eco.state.recent_deliveries[0] < 30 && turn.world.seconds() > 150 {
            self.eco.hungry_since.get_or_insert(now);
        } else {
            self.eco.hungry_since = None;
        }
        if self.eco.hungry_since.is_some_and(|t| now > t + 40 * turn.hz) && s.wood < 200 {
            return [30, 70, 0, 0];
        }
        let base: [f64; 4] = match eco.age() {
            Age::Dark => return if count < 10 { [85, 15, 0, 0] } else { [66, 34, 0, 0] },
            Age::Feudal => [48.0, 32.0, 20.0, 0.0],
            _ => [42.0, 28.0, 26.0, 4.0],
        };
        let stone_wanted = if eco.age() >= Age::Castle && towns < 4 { 300.0 } else { 0.0 };
        let target = [900.0, 600.0, 600.0, stone_wanted];
        let have = [s.food, s.wood, s.gold, s.stone];
        let mut out = [0_u8; 4];
        for i in 0..4 {
            let need = (target[i] / (f64::from(have[i]) + 150.0)).clamp(0.25, 2.2);
            let part = if i == 3 && f64::from(s.stone) >= stone_wanted { 0.0 } else { base[i] };
            // Coarse steps, so that the Steward is not told something new all the time.
            out[i] = ((part * need / 5.0).round() * 5.0).clamp(0.0, 100.0) as u8;
        }
        out
    }

    /// A Steward leads a hundred Villagers: a rich realm buys another for each further town.
    fn seat_stewards(&mut self, turn: &mut Turn<'_>, buildings: &[Building], count: usize, seated: usize) {
        let empty: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                b.kind() == B::TownCenter
                    && b.complete()
                    && !b.garrison().iter().any(|g| g.kind == U::Steward)
            })
            .collect();
        if empty.is_empty() {
            return;
        }
        let roaming = turn.world.my_units(Some(U::Steward));
        if let Some(steward) = roaming.first() {
            if steward.idle() && self.due("seat", turn.now, 6 * turn.hz) {
                let at = steward.tile();
                if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), at)) {
                    let order = Order::Garrison { unit: steward.id(), building: town.id() };
                    self.send(turn, order, Ask::Other);
                }
            }
            return;
        }
        let queued = buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if queued || (seated > 0 && count < 90) {
            return;
        }
        if turn.world.economy().is_some_and(|e| e.age() >= Age::Castle)
            && let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len())
            && turn.pay(turn.unit_cost(U::Steward))
        {
            let order = Order::Train { building: town.id(), kind: U::Steward };
            self.send(turn, order, Ask::Other);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn military_buildings(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        army: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let age = eco.age();
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
        let done = |k: B| buildings.iter().any(|b| b.kind() == k && b.complete());
        if total(B::Barracks) == 0 {
            if age >= Age::Feudal || count >= 20 {
                self.build(turn, B::Barracks, home, 24, 2, villagers, busy);
            }
            return;
        }
        if age < Age::Feudal || !done(B::Barracks) {
            return;
        }
        let knights = turn.available(B::Stable);
        // A new school only while the others are all at work and there is something to spend.
        let resting = buildings
            .iter()
            .filter(|b| {
                matches!(b.kind(), B::ArcheryRange | B::Stable | B::Barracks) && b.idle()
            })
            .count();
        let rich = turn.bank.food > 500 && turn.bank.wood > 250 && resting < 2;
        let schools = (count / 14).min(14);
        let mut wish: Vec<B> = Vec::new();
        if total(B::ArcheryRange) < 1 {
            wish.push(B::ArcheryRange);
        }
        if total(B::Market) == 0 {
            wish.push(B::Market);
        }
        if total(B::Blacksmith) == 0 {
            wish.push(B::Blacksmith);
        }
        if total(B::ArcheryRange) < 2 {
            wish.push(B::ArcheryRange);
        }
        if age >= Age::Castle {
            if total(B::SiegeWorkshop) < 1 + usize::from(count > 110) {
                wish.push(B::SiegeWorkshop);
            }
            if knights && total(B::Stable) < 2 {
                wish.push(B::Stable);
            }
            if turn.bank.stone >= 650 && total(B::Castle) < 2 {
                wish.push(B::Castle);
            }
            if rich && knights && total(B::Stable) < schools / 2 + 1 {
                wish.push(B::Stable);
            }
            if rich && total(B::ArcheryRange) < schools / 2 + 1 {
                wish.push(B::ArcheryRange);
            }
            if rich && !knights && total(B::Barracks) < schools / 3 {
                wish.push(B::Barracks);
            }
            if age == Age::Imperial && total(B::University) == 0 && army > 40 {
                wish.push(B::University);
            }
        }
        let wish = wish
            .into_iter()
            .find(|k| turn.available(*k) && self.no_site.get(k).is_none_or(|t| *t <= turn.now));
        if let Some(kind) = wish
            && self.due("school", turn.now, 4 * turn.hz)
        {
            self.build(turn, kind, home, 30, 3, villagers, busy);
        } else if let Some(kind) = wish {
            // Keep the price until the next look, or fields and soldiers eat it.
            let cost = turn.building_cost(kind);
            turn.save(stock(0, cost.wood, 0, cost.stone));
        }
    }

    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        army: usize,
        count: usize,
    ) {
        let world = turn.world;
        let known = turn.research.clone();
        let options = |k: B| match world.civilisation() {
            Some(c) => c.training_options(k, eco.age(), &known),
            None => rules::training_options(k, eco.age(), &known),
        };
        let pick = |k: B, line: U| {
            options(k).into_iter().find(|u| rules::unit_profile(*u).line == line)
        };
        let mine = world.my_units(None);
        let of_line =
            |line: U| mine.iter().filter(|u| rules::unit_profile(u.kind()).line == line).count();
        let rams = mine
            .iter()
            .filter(|u| u.is_military() && rules::unit_profile(u.kind()).siege)
            .count();
        let riders = self
            .foes
            .values()
            .filter(|f| f.1 > 1.4)
            .count();
        let screen = of_line(U::Spearman) + of_line(U::Militia);
        // Every soldier eats: without income the Villagers come first.
        let fed = eco.state.recent_deliveries[0] > 250 || eco.stockpile().food > 300;
        if (!fed && army > count / 3) || army > 260 {
            return;
        }
        let dark = eco.age() == Age::Dark;
        let mut makers: Vec<&Building> =
            buildings.iter().filter(|b| b.complete() && b.kind() != B::TownCenter).collect();
        makers.sort_by_key(|b| {
            (
                match b.kind() {
                    B::SiegeWorkshop => 0,
                    B::Stable => 1,
                    B::Castle => 2,
                    B::ArcheryRange => 3,
                    _ => 4,
                },
                b.id(),
            )
        });
        for b in makers {
            let queue = b.state.production_queue.len();
            if queue >= 1 + usize::from(turn.bank.food > 1500 && turn.bank.gold > 800) * 3 {
                continue;
            }
            let kind = match b.kind() {
                B::SiegeWorkshop if rams < 3 + army / 18 && queue == 0 && army >= 8 => {
                    pick(B::SiegeWorkshop, U::BatteringRam).or_else(|| {
                        options(B::SiegeWorkshop)
                            .into_iter()
                            .find(|u| rules::unit_profile(*u).siege)
                    })
                }
                B::Stable => pick(B::Stable, U::Knight)
                    .filter(|k| turn.bank.gold >= turn.unit_cost(*k).gold)
                    .or_else(|| {
                        options(B::Stable)
                            .into_iter()
                            .find(|_| turn.bank.food > 700)
                    }),
                B::ArcheryRange => {
                    if turn.bank.gold < 60 && turn.bank.food > 200 {
                        pick(B::ArcheryRange, U::Skirmisher)
                    } else {
                        pick(B::ArcheryRange, U::Archer)
                    }
                }
                B::Castle if turn.bank.food > 600 => {
                    options(B::Castle).into_iter().find(|u| rules::unit_profile(*u).range < 8)
                }
                B::Barracks if !dark => {
                    let wanted = 3 + riders.min(20) + if eco.age() >= Age::Castle { 0 } else { 3 };
                    if turn.bank.gold < 80 && turn.bank.food > 400 {
                        pick(B::Barracks, U::Spearman)
                    } else if screen >= wanted && turn.bank.food < 900 {
                        None
                    } else if riders >= 4 {
                        pick(B::Barracks, U::Spearman)
                    } else {
                        pick(B::Barracks, U::Militia).or_else(|| pick(B::Barracks, U::Spearman))
                    }
                }
                _ => None,
            };
            let Some(kind) = kind else { continue };
            let cost = turn.unit_cost(kind);
            if turn.pay(cost) {
                let order = Order::Train { building: b.id(), kind };
                self.send(turn, order, Ask::Other);
            } else if b.kind() == B::SiegeWorkshop {
                turn.save(cost);
            }
        }
    }

    fn study(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], count: usize) {
        let table = rules::technologies();
        let mut started = 0;
        for tech in STUDIES {
            if started >= 2
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
            {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else { continue };
            if row.age > eco.age()
                || row.prerequisite.is_some_and(|p| !eco.has_researched(p))
                || (tech == Tech::Loom && count < 12)
            {
                continue;
            }
            let Some(place) = buildings.iter().find(|b| {
                b.kind() == row.building && b.complete() && b.state.production_queue.len() <= 1
            }) else {
                continue;
            };
            let cost = turn.tech_cost(tech);
            // Cheap studies at once; dear ones when the price is really spare.
            let spare = eco.age() >= Age::Castle || count >= 26 || cost.food + cost.wood < 200;
            if spare && turn.pay(cost) {
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
                started += 1;
            }
        }
    }

    /// Whatever lies idle becomes whatever is missing.
    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building]) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, 2 * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let p = eco.market_prices();
        let castle = eco.age() >= Age::Castle;
        let sell = if s.wood > 1500 {
            Some(TradeResource::Wood)
        } else if s.food > 1800 {
            Some(TradeResource::Food)
        } else if s.stone > 900 {
            Some(TradeResource::Stone)
        } else if s.gold < 100 && s.wood > 700 {
            Some(TradeResource::Wood)
        } else {
            None
        };
        if let Some(resource) = sell {
            let order = Order::MarketSell { building: market.id(), resource };
            self.send(turn, order, Ask::Other);
            return;
        }
        let buy = if s.wood < 150 && s.gold > 350 && p.wood < 250 {
            Some(TradeResource::Wood)
        } else if s.food < 200 && s.gold > 350 && p.food < 250 {
            Some(TradeResource::Food)
        } else if castle && s.stone < 100 && s.gold > 900 && p.stone < 250 {
            Some(TradeResource::Stone)
        } else {
            None
        };
        if let Some(resource) = buy {
            let order = Order::MarketBuy { building: market.id(), resource };
            self.send(turn, order, Ask::Other);
        }
    }

    /// Take land: a Town Center where an enemy one fell, else one beyond our own fields.
    fn expand(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let towns: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter).map(Building::center).collect();
        let none = towns.is_empty();
        if (!none && (towns.len() >= 6 || count < 45)) || !self.due("expand", turn.now, 20 * turn.hz) {
            return;
        }
        if buildings.iter().any(|b| b.kind() == B::TownCenter && !b.complete()) {
            return;
        }
        let cost = turn.building_cost(B::TownCenter);
        if !turn.has(cost) {
            return;
        }
        let taken = self
            .fallen_towns
            .iter()
            .copied()
            .filter(|t| towns.iter().all(|m| !near(*m, *t, 30)))
            .filter(|t| !self.foes.values().any(|f| near(f.2, *t, 22)))
            .filter(|t| !self.known.values().any(|k| near(k.at, *t, 18)))
            .min_by_key(|t| (distance_squared(*t, home), *t));
        if let Some(site) = taken {
            let hands: Vec<&Unit> = villagers.iter().collect();
            if hands.iter().any(|v| turn.world.land_reachable(v.tile(), site))
                && self.build(turn, B::TownCenter, site, 14, 8, villagers, busy)
            {
                eprintln!("{}s taking their land at {site:?}", turn.world.seconds());
                return;
            }
            self.fallen_towns.retain(|t| !near(*t, site, 8));
        }
        // The home ground: beside wood, away from the other towns.
        let trees = turn.world.resources_in(Some(ResourceKind::Wood), around(home, 45));
        let spot = trees
            .iter()
            .step_by(7)
            .filter(|t| towns.iter().all(|m| !near(*m, t.tile, 18)))
            .filter(|t| !self.foes.values().any(|f| near(f.2, t.tile, 20)))
            .min_by_key(|t| (distance_squared(t.tile, home), t.id))
            .map_or(home, |t| t.tile);
        self.build(turn, B::TownCenter, spot, 14, 5, villagers, busy);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        if !turn.available(kind) || self.no_site.get(&kind).is_some_and(|t| *t > turn.now) {
            return false;
        }
        let cost = turn.building_cost(kind);
        let before = turn.bank;
        if !turn.pay(cost) {
            turn.save(cost);
            return false;
        }
        let world = turn.world;
        let avoid: Vec<TileCoord> = self.bad_sites.iter().map(|s| s.0).collect();
        let gap_tiles = i32::from(!matches!(kind, B::TownCenter));
        let site = world
            .find_build_site(kind, at, radius, gap_tiles, &avoid)
            .or_else(|| world.find_build_site(kind, at, radius + 25, 0, &avoid));
        let Some(origin) = site else {
            self.no_site.insert(kind, turn.now + 20 * turn.hz);
            turn.bank = before;
            return false;
        };
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(villagers, origin, busy) {
                busy.insert(v);
                builders.push(v);
            }
        }
        if builders.is_empty() {
            turn.bank = before;
            return false;
        }
        let order = Order::Build { builders, kind, origin };
        self.send(turn, order, Ask::Site(kind, origin));
        true
    }

    /// The Stewards never hunt, and nobody else fights wolves.
    fn wildlife(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("hunt", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let me = world.me();
        let animals = world.animals();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        // A wolf near our people, or a roused boar: the nearest eight strike together.
        for a in &animals {
            let at = a.position.tile_floor();
            let danger = a.hp > 0
                && match a.kind {
                    AnimalKind::Wolf => villagers.iter().any(|v| near(v.tile(), at, 6)),
                    AnimalKind::Boar => a.target.is_some() && near(at, home, 30),
                    _ => false,
                };
            if danger && !self.bad_targets.contains_key(&a.id) {
                let mut hands: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| near(v.tile(), at, 13) && !used.contains(&v.id()))
                    .collect();
                hands.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
                let units: Vec<EntityId> = hands.iter().take(8).map(|v| v.id()).collect();
                if !units.is_empty() {
                    used.extend(units.iter().copied());
                    let order = Order::Hunt { units, animal: a.id };
                    self.send(turn, order, Ask::Animal(a.id));
                }
            }
        }
        busy.extend(used.iter().copied());
        if world.seconds() > 1500 {
            return;
        }
        let hunting = |id: EntityId| {
            villagers.iter().filter(|v| v.state.hunt_target == Some(id)).count()
        };
        let mut game: Vec<_> = animals
            .iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                a.food_remaining > 0
                    && a.kind != AnimalKind::Wolf
                    && a.owner.is_none_or(|o| Some(o) == me)
                    && near(at, home, if a.kind == AnimalKind::Deer { 18 } else { 16 })
                    && !self.bad_targets.contains_key(&a.id)
            })
            .collect();
        game.sort_by_key(|a| (a.kind != AnimalKind::Sheep, distance_squared(a.position.tile_floor(), home), a.id));
        let hunters = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
        if hunters >= villagers.len() / 2 {
            return;
        }
        // One animal at a time, so that nothing rots.
        let Some(a) = game.first() else { return };
        let wanted: usize = match a.kind {
            AnimalKind::Sheep => 6,
            AnimalKind::Boar => 9,
            _ => 4,
        };
        let have = hunting(a.id);
        if have >= wanted.min(villagers.len() / 2) || (a.kind == AnimalKind::Boar && have == 0 && villagers.len() < 12) {
            return;
        }
        let at = a.position.tile_floor();
        let mut free: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.state.hunt_target.is_none()
                    && !busy.contains(&v.id())
                    && v.state.task != UnitTask::Building
                    && v.state.hp >= 20
                    && gap(v.tile(), at) < 30.0
            })
            .collect();
        free.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
        let units: Vec<EntityId> = free.iter().take(wanted - have).map(|v| v.id()).collect();
        if !units.is_empty() {
            busy.extend(units.iter().copied());
            let order = Order::Hunt { units, animal: a.id };
            self.send(turn, order, Ask::Animal(a.id));
        }
    }

    /// Villagers hide from blades they cannot beat.
    fn shelter(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("shelter", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let enemies: Vec<Unit> =
            world.visible_enemies().into_iter().filter(|e| e.is_military()).collect();
        let soldiers: Vec<Unit> =
            world.my_units(None).into_iter().filter(|u| u.is_military()).collect();
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let at = town.center();
            let raiders = enemies.iter().filter(|e| near(e.tile(), at, 16)).count();
            let guards = soldiers.iter().filter(|u| near(u.tile(), at, 20)).count();
            let hidden = town.garrison().iter().filter(|g| g.kind == U::Villager).count();
            if raiders >= 3 && guards < raiders {
                let room = (raiders * 3).min(14).saturating_sub(hidden);
                let near_by = villagers
                    .iter()
                    .filter(|v| near(v.tile(), at, 14))
                    .take(room);
                for v in near_by {
                    busy.insert(v.id());
                    let order = Order::Garrison { unit: v.id(), building: town.id() };
                    self.send(turn, order, Ask::Other);
                }
            } else if raiders == 0 && hidden > 0 {
                for g in town.garrison().iter().filter(|g| g.kind == U::Villager) {
                    let order = Order::Ungarrison { building: town.id(), unit: Some(g.id) };
                    self.send(turn, order, Ask::Other);
                }
            }
        }
    }
}

/// The nearest Villager who is not already building.
fn free_hand(villagers: &[Unit], at: TileCoord, busy: &BTreeSet<EntityId>) -> Option<EntityId> {
    villagers
        .iter()
        .filter(|v| {
            !busy.contains(&v.id())
                && !matches!(v.state.task, UnitTask::Building)
                && v.state.hunt_target.is_none()
        })
        .min_by_key(|v| {
            let extra = if v.idle() { 0 } else { 40 };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
        .map(Unit::id)
}
