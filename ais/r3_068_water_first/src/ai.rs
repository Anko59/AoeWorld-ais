//! Tide Lord: a water-first realm. On land it grows a farm-and-archer town into a Knight and ram
//! flood; on water it fishes, builds warships and lands soldiers on shores no land army can reach.
mod water;

use aoe_sdk::{
    Age, BuildingKind as B, Building, CommandResult, Economy, EntityId, Event, Formation, Order,
    ResourceKind as R, Stockpile, Tech, TileCoord, TileRect, Unit, UnitKind as U, UnitTask, World,
    distance_squared, rules,
    program::{Orders, Player},
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 27;

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    timers: BTreeMap<&'static str, u64>,
    bad_sites: Vec<(TileCoord, u64)>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    no_site: BTreeMap<B, u64>,
    asked: BTreeMap<u64, (TileCoord, Option<B>)>,
    progress: BTreeMap<EntityId, u16>,
    probes: BTreeMap<u64, u64>,
    busy: BTreeSet<EntityId>,
    riders: Option<bool>,
    farm_goal: usize,
    searching: usize,
    target: Option<EntityId>,
    target_since: u64,
    enemy_riders: usize,
    enemy_bows: usize,
    water: water::Water,
}

struct Turn<'a> {
    world: &'a World,
    orders: &'a mut Orders,
    bank: Stockpile,
    research: Vec<Tech>,
    now: u64,
    hz: u64,
    sent: u32,
}

impl Turn<'_> {
    fn cost_b(&self, k: B) -> Stockpile {
        self.world.civilisation().map_or_else(
            || rules::building_cost(k),
            |c| c.building_cost(k, &self.research),
        )
    }
    fn cost_u(&self, k: U) -> Stockpile {
        self.world.civilisation().map_or_else(
            || rules::unit_cost(k),
            |c| c.unit_cost(k, &self.research),
        )
    }
    fn cost_t(&self, k: Tech) -> Stockpile {
        self.world.civilisation().map_or_else(
            || rules::tech_cost(k),
            |c| c.tech_cost(k, &self.research),
        )
    }
    fn has(&self, c: Stockpile) -> bool {
        let b = self.bank;
        b.food >= c.food && b.wood >= c.wood && b.gold >= c.gold && b.stone >= c.stone
    }
    fn pay(&mut self, c: Stockpile) -> bool {
        if !self.has(c) { return false; }
        self.bank.food -= c.food;
        self.bank.wood -= c.wood;
        self.bank.gold -= c.gold;
        self.bank.stone -= c.stone;
        true
    }
    fn save(&mut self, c: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(c.food);
        self.bank.wood = self.bank.wood.saturating_sub(c.wood);
        self.bank.gold = self.bank.gold.saturating_sub(c.gold);
        self.bank.stone = self.bank.stone.saturating_sub(c.stone);
    }
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let hz = u64::from(world.tick_hz().max(1));
        if let Some(town) = world.town_center() {
            let held = self.home.is_some_and(|h| {
                world.my_buildings(Some(B::TownCenter)).iter().any(|b| near(b.center(), h, 3))
            });
            if !held { self.home = Some(town.center()); }
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(Unit::tile);
        }
        let mut turn = Turn {
            world,
            orders,
            bank: eco.stockpile(),
            research: eco.researched().collect(),
            now: world.tick(),
            hz,
            sent: 0,
        };
        self.learn(&turn, events);
        self.realm(&mut turn, &eco);
        self.war(&mut turn, &eco);
        self.water.decide(world, orders);
    }
}

impl Ai {
    fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next { return false; }
        *next = now + wait;
        true
    }

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, site: Option<(TileCoord, Option<B>)>) {
        if turn.sent >= 46 { return; }
        turn.sent += 1;
        let seq = turn.orders.send(order);
        if let Some(s) = site {
            self.asked.insert(seq, s);
        }
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let now = turn.now;
        for event in events {
            if let Event::OrderResult { sequence, result } = event {
                if let Some((site, kind)) = self.asked.remove(sequence)
                    && *result != CommandResult::Accepted
                {
                    if *result == CommandResult::RejectedNotBuildable {
                        if let Some(k) = kind { self.no_site.insert(k, u64::MAX); }
                    } else if *result != CommandResult::RejectedInsufficientResources {
                        self.bad_sites.push((site, now + 180 * turn.hz));
                    }
                }
            }
            if let Event::UnitDied { id, mine: false, .. } = event {
                self.bad_targets.remove(id);
            }
        }
        self.bad_sites.retain(|(_, t)| *t > now);
        self.bad_nodes.retain(|_, t| *t > now);
        self.bad_targets.retain(|_, t| *t > now);
    }

    fn realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers: Vec<Unit> = world.my_units(Some(U::Villager));
        let hidden = buildings.iter().flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager).count();
        let count = villagers.len() + hidden;
        let age = eco.age();
        let dark = age == Age::Dark;
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
        let done = |k: B| buildings.iter().filter(|b| b.kind() == k && b.complete()).count();
        let can = |k: B| world.civilisation().is_none_or(|c| c.building_available(k));
        let stock = eco.stockpile();
        let [fed, logs, ore] = [0, 1, 2].map(|i| eco.state.recent_deliveries[i] as usize);
        let clock = world.seconds();
        let starving = clock > 170 && stock.food < 120 && fed < 8 + count;
        let woodless = count >= 14 && clock > 420 && stock.wood < 130 && logs * 2 < count * 3;
        let riders = *self.riders.get_or_insert_with(|| {
            can(B::Stable) && world.civilisation().is_none_or(|c| {
                c.training_options(B::Stable, Age::Castle, &[]).iter().any(|k| {
                    let p = rules::unit_profile(*k);
                    p.line == U::Knight || (rules::unit_counter_bonus(U::Spearman, *k) > 5 && rules::unit_cost(*k).gold > 0)
                })
            })
        });
        let soldiers = world.my_units(None).iter()
            .filter(|u| u.is_military() && !rules::unit_profile(u.kind()).naval).count();
        let studying = |t: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|x| x == t));
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|r| r.tech == tech).is_some_and(|r| {
                r.building_kinds.iter().filter(|k| done(**k) > 0).count() >= r.building_count
            })
        };

        // Keep the seated Stewards pointed at a sensible mix and away from training.
        self.busy.clear();
        if self.due("steward", turn.now, 10 * turn.hz) {
            let weights: [u8; 4] = if dark {
                if self.start_saving(age, count, stock, eco, turn) { [72, 24, 4, 0] }
                else { [56, 38, 6, 0] }
            } else if castle {
                if stock.food > 1800 { [18, 34, 46, 2] }
                else if stock.wood < 300 { [38, 48, 14, 0] }
                else if stock.gold < 400 { [36, 28, 34, 2] }
                else { [42, 32, 24, 2] }
            } else if stock.wood < 250 || woodless { [32, 52, 16, 0] }
            else { [48, 34, 18, 0] };
            for b in &buildings {
                for g in b.garrison() {
                    if g.steward.is_some() {
                        let order = Order::StewardSettings {
                            unit: g.id, weights, cap: 100, training: false,
                        };
                        self.send(turn, order, None);
                    }
                }
            }
        }

        // --- Villagers: make more of them unless an age is close.
        let cap = match age {
            Age::Dark => FEUDAL_AT + 4,
            Age::Feudal => 62,
            _ => (170 + 35 * done(B::TownCenter).saturating_sub(4)).min(380),
        };
        let queued: usize = buildings.iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count()).sum();
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT => Some((Tech::FeudalAge, 2.4)),
            Age::Feudal if count >= CASTLE_AT || (count >= 21 && stock.food >= 700) => {
                Some((Tech::CastleAge, if count >= 38 { 3.6 } else { 2.3 }))
            }
            Age::Castle if count >= 80 && soldiers >= 35 => Some((Tech::ImperialAge, 3.0)),
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t));
        let saving = next_age.is_some_and(|(t, reach)| {
            let price = turn.cost_t(t);
            let r = eco.state.recent_deliveries;
            let wait = |need: u32, have: u32, inc: f64| f64::from(need.saturating_sub(have)) / inc.max(1.0);
            let far = wait(price.food, stock.food, r[0] as f64)
                .max(wait(price.gold, stock.gold, r[2] as f64));
            far <= reach
        });
        let mut aged = false;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if let Some((tech, _)) = next_age && !aged && saving {
                aged = true;
                let cost = turn.cost_t(tech);
                if queue == 0 && turn.pay(cost) {
                    self.send(turn, Order::Research { building: town.id(), tech }, None);
                    continue;
                }
                if turn.bank.food < cost.food + 40 || queue > 0 {
                    turn.save(cost);
                    continue;
                }
                turn.save(cost);
            }
            // Loom before the first soldiers.
            if dark && queue == 0 && count >= 8 && !eco.has_researched(Tech::Loom)
                && stock.food >= 100 && turn.pay(turn.cost_t(Tech::Loom))
            {
                self.send(turn, Order::Research { building: town.id(), tech: Tech::Loom }, None);
                continue;
            }
            let want_queue = if turn.bank.food > 250 { 2 } else { 1 };
            if queue < want_queue && count + queued < cap
                && turn.pay(turn.cost_u(U::Villager))
            {
                self.send(turn, Order::Train { building: town.id(), kind: U::Villager }, None);
            }
        }

        // --- Houses keep the Town Center working.
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let full = eco.free_population() <= 1 && open_house == 0;
        if full || (eco.free_population() < 4 && open_house == 0 && stock.wood >= 30) {
            self.build(turn, B::House, home, 18, 1, &villagers, 30);
        }

        // --- Foundations left alone by raids and building orders.
        if self.due("found", turn.now, 8 * turn.hz) {
            let mut prog = BTreeMap::new();
            for b in buildings.iter().filter(|b| !b.complete() && b.kind() != B::FishTrap) {
                let p = b.state.progress_permille;
                prog.insert(b.id(), p);
                if self.progress.get(&b.id()) != Some(&p) || turn.sent > 38 { continue; }
                if let Some(v) = free_hand(&villagers, b.center(), &self.busy) {
                    self.send(turn, Order::Construct { builders: vec![v.id()], building: b.id() }, None);
                }
            }
            self.progress = prog;
        }

        // --- The first camp before anything else eats the wood.
        if total(B::LumberCamp) == 0 {
            if let Some(tree) = world.nearest_resource(R::Wood, home) {
                self.build(turn, B::LumberCamp, tree.tile, 6, 2, &villagers, 100);
            }
        }
        // Wood line: another camp when the forest beside ours is thin.
        if count >= 12 && self.due("woodline", turn.now, 5 * turn.hz) {
            let camps: Vec<&Building> = buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
            let open = camps.iter().filter(|b| !b.complete()).count();
            if open == 0 && (camps.is_empty() || (logs < count * 3 && stock.wood < 450 && camps.len() < 2 + count / 45)) {
                if let Some(at) = self.grove(turn, home, count, &camps) {
                    self.build(turn, B::LumberCamp, at, 6, 4, &villagers, 100);
                }
            }
        }
        // Gold line: camps near fresh ore, the income of a grown town is capped by tiles.
        if count >= 22 && self.due("goldline", turn.now, 7 * turn.hz) {
            let camps: Vec<&Building> = buildings.iter().filter(|b| b.kind() == B::MiningCamp).collect();
            let open = camps.iter().filter(|b| !b.complete()).count();
            let want = (count / 16).clamp(1, 12);
            if open == 0 && camps.len() < want && (stock.gold < 900 || ore < count * 4) {
                let node = world.resources_in(Some(R::Gold), box_around(home, 80))
                    .into_iter()
                    .filter(|n| {
                        !self.bad_nodes.contains_key(&n.id)
                            && !camps.iter().any(|c| near(c.center(), n.tile, 8))
                            && !self.bad_sites.iter().any(|(t, _)| near(*t, n.tile, 3))
                    })
                    .min_by_key(|n| (distance_squared(n.tile, home), n.id));
                if let Some(n) = node {
                    self.build(turn, B::MiningCamp, n.tile, 5, 3, &villagers, 100);
                }
            }
        }
        // Mill, then fields.
        if ((count >= 8 && total(B::Mill) == 0) || (count >= 6 && stock.food < 60 && total(B::Mill) == 0))
            && self.due("millwait", turn.now, 3 * turn.hz)
        {
            let at = world.resources_in(Some(R::Food), box_around(home, 16))
                .into_iter()
                .filter(|n| !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, &villagers, 100);
        }
        if done(B::Mill) > 0 {
            let farms = total(B::Farm);
            self.farm_goal = if starving { (count * 2 / 3).max(3) }
                else if count < 12 { 0 }
                else {
                    let share = if dark { 50 } else if castle { 42 } else { 48 };
                    (count * share / 100).max(3) + 2
                };
            if farms < self.farm_goal && stock.wood >= turn.cost_b(B::Farm).wood {
                self.field(turn, home, &villagers, &buildings, 100);
            }
            if self.due("reseed", turn.now, 6 * turn.hz) {
                for m in buildings.iter().filter(|b| b.kind() == B::Mill && b.complete()) {
                    let n = usize::from(m.state.farm_reseeds);
                    if n < 2 && turn.bank.wood >= 60 {
                        let c = turn.cost_b(B::Farm);
                        if turn.bank.wood >= c.wood + 60 {
                            if turn.pay(Stockpile { wood: c.wood, ..Stockpile::default() }) {
                                self.send(turn, Order::FarmReseed { building: m.id(), add: true }, None);
                            }
                        }
                    }
                }
            }
        }

        // --- The ladder of buildings, one debt at a time.
        let gold = world.nearest_resource(R::Gold, home).filter(|g| near(g.tile, home, 50));
        let ranges = total(B::ArcheryRange);
        let stables = total(B::Stable);
        let schools = ranges + stables;
        let town_goal = match count { 0..=27 => 1, 28..=44 => 2, 45..=74 => 3, 75..=129 => 4, _ => 5 };
        let towns = total(B::TownCenter);
        let settle = castle && towns > 0 && towns < town_goal && towns == done(B::TownCenter)
            && soldiers >= if towns >= 3 { count / 5 } else { 5 };
        let price_tc = turn.cost_b(B::TownCenter);
        let want_market = !dark && total(B::Market) == 0 && done(B::Mill) > 0
            && (farmless(turn) || woodless || stock.gold > 450 || !castle);
        let mut road: Vec<B> = Vec::new();
        if towns == 0 { road.push(B::TownCenter); }
        if !dark || count >= 10 { road.push(B::Barracks); }
        if !dark && done(B::Barracks) > 0 && ranges == 0 && total(B::ArcheryRange) == 0 {
            road.push(B::ArcheryRange);
        }
        if want_market && total(B::Market) == 0 { road.push(B::Market); }
        if !dark && done(B::Barracks) > 0 && total(B::Market) == 0 && done(B::Mill) > 0 {
            road.push(B::Market);
        }
        if !dark && ranges > 0 && total(B::Blacksmith) == 0 { road.push(B::Blacksmith); }
        if riders && (castle || studying(Tech::CastleAge)) && stables == 0 { road.push(B::Stable); }
        if castle && count >= 55 && total(B::SiegeWorkshop) == 0 { road.push(B::SiegeWorkshop); }
        if castle && schools < (count / 16).min(9) {
            if riders { road.push(B::Stable); } else { road.push(B::ArcheryRange); }
        }
        if castle && count >= 55 && total(B::Barracks) < 2 { road.push(B::Barracks); }
        if castle && count >= 70 && total(B::University) == 0 && !riders { road.push(B::University); }
        if settle { road.push(B::TownCenter); }
        if castle && count >= 90 && total(B::Blacksmith) < 2 { road.push(B::Blacksmith); }
        if castle && count >= 90 && total(B::ArcheryRange) < 3 && riders { road.push(B::ArcheryRange); }
        for kind in road {
            let c = turn.cost_b(kind);
            // Keep the stone for the next Town Center when one is wanted.
            let need_tc_stone = settle && kind != B::TownCenter && kind != B::Market && stock.stone < price_tc.stone;
            if need_tc_stone { continue; }
            let missing = total(kind) == 0 || (kind == B::Market && total(kind) == 0)
                || (kind == B::Stable && total(kind) < 2 && castle && count / 14 > total(kind))
                || (kind == B::ArcheryRange && total(kind) < 3 && castle && count / 20 > total(kind));
            if !missing || !can(kind) || self.no_site.get(&kind).is_some_and(|t| *t > turn.now) {
                continue;
            }
            // Save the wood for key buildings before farms/Houses take it.
            if self.due("trybuild", turn.now, 2 * turn.hz) {
                if kind == B::TownCenter {
                    let at = home;
                    self.build(turn, kind, at, 22, 6, &villagers, 100);
                } else if kind == B::Market {
                    self.build(turn, kind, home, 26, 3, &villagers, 100);
                } else if kind == B::Barracks {
                    self.build(turn, kind, home, 20, 3, &villagers, 100);
                } else if kind == B::MiningCamp {
                    if let Some(g) = gold { self.build(turn, kind, g.tile, 5, 3, &villagers, 100); }
                } else {
                    self.build(turn, kind, home, 30, 4, &villagers, 100);
                }
                break;
            }
            // Reserve wood in bank for the next attempt.
            if stock.wood < c.wood { turn.save(c); }
            break;
        }
        // Buy stone for a Town Center at the Market.
        if settle && stock.stone < price_tc.stone {
            if let Some(m) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) {
                let g = u32::from(eco.market_prices().stone) * 4 / 3 + 5;
                if turn.bank.gold >= g && self.due("buystone", turn.now, 2 * turn.hz) {
                    if turn.pay(Stockpile { gold: g, ..Stockpile::default() }) {
                        self.send(turn, Order::MarketBuy { building: m.id(), resource: aoe_sdk::TradeResource::Stone }, None);
                    }
                }
            }
        }
        // A town without fields eats from the Market.
        if farmless(turn) || (stock.food < 80 && castle) {
            if let Some(m) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) {
                let p = eco.market_prices().food;
                let g = u32::from(p) * 4 / 3 + 5;
                if turn.bank.gold >= g && turn.bank.food < 300 && self.due("buyfood", turn.now, 2 * turn.hz) {
                    if turn.pay(Stockpile { gold: g, ..Stockpile::default() }) {
                        self.send(turn, Order::MarketBuy { building: m.id(), resource: aoe_sdk::TradeResource::Food }, None);
                    }
                }
                if stock.wood < 250 && stock.gold < 120 && self.due("sellwood", turn.now, 4 * turn.hz) {
                    let _ = p;
                    self.send(turn, Order::MarketSell { building: m.id(), resource: aoe_sdk::TradeResource::Stone }, None);
                }
            }
        }

        // --- Military production.
        let train_ok = !saving || turn.bank.food > 500;
        if !dark && train_ok {
            let want_bows = if castle && riders { (soldiers / 8).clamp(5, 30) } else { usize::MAX };
            let want_rams = if castle { (soldiers / 18 + 1).min(12) } else { 0 };
            let mut bows = 0;
            let mut rams = 0;
            for u in world.my_units(None).iter().filter(|u| u.is_military()) {
                let p = rules::unit_profile(u.kind());
                if p.naval { continue; }
                if p.line == U::Archer || p.line == U::Skirmisher { bows += 1; }
                if p.siege { rams += 1; }
            }
            let limit = if dark { 4 } else if age == Age::Feudal { 12 + count / 2 } else { (20 + count * 2).min(600) };
            let crowded = soldiers >= limit || eco.state.food_upkeep_shortage && soldiers > 30;
            let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
            makers.sort_by_key(|b| {
                let rank = match b.kind() {
                    B::Barracks => 0, B::SiegeWorkshop => 1, B::Stable => 2, B::ArcheryRange => 3, _ => 4,
                };
                (rank, b.state.production_queue.len(), b.id())
            });
            for b in makers {
                if b.state.production_queue.len() >= if turn.bank.food > 1200 { 4 } else { 2 } { continue; }
                let kind: Option<U> = match b.kind() {
                    B::SiegeWorkshop if rams < want_rams && soldiers >= 15 => pick(turn, B::SiegeWorkshop, U::BatteringRam),
                    B::Stable if !crowded => {
                        if riders {
                            let k = pick(turn, B::Stable, U::Knight);
                            if k.is_some() && turn.has(turn.cost_u(k.unwrap())) { k }
                            else if turn.bank.food > 300 {
                                pick(turn, B::Stable, U::Scout).filter(|x| *x != U::Scout)
                                    .or_else(|| pick(turn, B::Stable, U::LightCavalry))
                                    .or(k)
                            } else { None }
                        } else {
                            pick(turn, B::Stable, U::Scout)
                        }
                    }
                    B::ArcheryRange if !crowded => {
                        let broke = turn.bank.gold < 90;
                        if (broke || (self.enemy_bows > self.enemy_riders && self.enemy_bows >= 3))
                            && turn.bank.food > 120 && turn.bank.wood > 40
                        {
                            pick(turn, B::ArcheryRange, U::Skirmisher).or_else(|| pick(turn, B::ArcheryRange, U::Archer))
                        } else if bows < want_bows || turn.bank.gold > 350 {
                            pick(turn, B::ArcheryRange, U::Archer)
                                .or_else(|| pick(turn, B::ArcheryRange, U::Skirmisher))
                        } else if castle && riders {
                            pick(turn, B::ArcheryRange, U::Skirmisher)
                        } else { None }
                    }
                    B::Barracks if age == Age::Dark => {
                        if soldiers < 3 && turn.bank.food > 150 { pick(turn, B::Barracks, U::Militia) } else { None }
                    }
                    B::Barracks if !crowded => {
                        if self.enemy_riders >= 4 || (castle && turn.bank.gold < 80) {
                            pick(turn, B::Barracks, U::Spearman)
                        } else if castle && !riders && soldiers < 60 { pick(turn, B::Barracks, U::Militia) } else { None }
                    }
                    _ => None,
                };
                let Some(kind) = kind else { continue; };
                let c = turn.cost_u(kind);
                if turn.pay(c) {
                    if b.kind() == B::SiegeWorkshop { rams += 1; }
                    self.send(turn, Order::Train { building: b.id(), kind }, None);
                }
            }
        }

        // --- A few useful studies, never blocking the army for long.
        if !dark && self.due("study", turn.now, 3 * turn.hz) {
            let list: &[(Tech, usize, usize)] = if castle {
                &[(Tech::DoubleBitAxe, 20, 0), (Tech::HorseCollar, 20, 0), (Tech::Wheelbarrow, 30, 5),
                  (Tech::Fletching, 0, 4), (Tech::BowSaw, 40, 6), (Tech::Crossbowman, 0, 8),
                  (Tech::Bloodlines, 0, 12), (Tech::GoldMining, 26, 0), (Tech::BodkinArrow, 0, 12),
                  (Tech::Cavalier, 0, 16), (Tech::HandCart, 55, 10), (Tech::Arbalester, 0, 18),
                  (Tech::CappedRam, 0, 20), (Tech::Chemistry, 55, 35), (Tech::GoldShaftMining, 45, 20)]
            } else {
                &[(Tech::HorseCollar, 20, 0), (Tech::DoubleBitAxe, 20, 0),
                  (Tech::Fletching, 0, 4), (Tech::Wheelbarrow, 30, 4),
                  (Tech::GoldMining, 26, 0)]
            };
            for &(tech, v, s) in list {
                if count < v || soldiers < s || eco.has_researched(tech)
                    || self.due_check(tech as u64 + 5000, turn.now, 30 * turn.hz) { continue; }
                if buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech)) { continue; }
                let Some(row) = rules::technologies().into_iter().find(|r| r.tech == tech) else { continue; };
                if row.age > age || row.prerequisite.is_some_and(|p| !eco.has_researched(p)) { continue; }
                if world.civilisation().is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech)) { continue; }
                let Some(place) = buildings.iter().find(|b| {
                    b.kind() == row.building && b.complete() && b.state.production_queue.len() <= 1
                }) else { continue; };
                if place.state.production_queue.len() > 1 { continue; }
                let c = turn.cost_t(tech);
                if turn.pay(c) {
                    self.send(turn, Order::Research { building: place.id(), tech }, None);
                    break;
                }
            }
        }

        // --- Idle hands: put them to the nearest sensible node or an empty farm.
        if self.due("idle", turn.now, 2 * turn.hz) {
            let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
            let idle: Vec<&Unit> = villagers.iter().filter(|v| v.idle() && !self.busy.contains(&v.id())).collect();
            for (i, v) in idle.into_iter().take(12).enumerate() {
                let want = if starving || i % 4 < 2 { R::Food }
                    else if stock.wood < 300 || woodless || i % 4 == 2 { R::Wood } else { R::Gold };
                let from = v.tile();
                let mut chosen = None;
                for kind in [want, R::Wood, R::Food, R::Gold] {
                    let mut nodes = world.resources_in(Some(kind), box_around(from, 45));
                    nodes.retain(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile));
                    nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                    if let Some(n) = nodes.into_iter().find(|n| {
                        world.land_reachable(from, toward(n.tile, from, 2))
                    }) {
                        chosen = Some(n.id);
                        break;
                    }
                }
                if let Some(node) = chosen {
                    self.send(turn, Order::Gather { unit: v.id(), resource: node }, None);
                } else if !seated {
                    // Nothing reachable: a tree inside our own town frees ground.
                    let _ = from;
                }
            }
        }
    }

    fn start_saving(&self, age: Age, count: usize, stock: Stockpile, _eco: &Economy, _turn: &Turn<'_>) -> bool {
        (age == Age::Dark && count >= FEUDAL_AT && stock.food < 520)
            || (age == Age::Feudal && count >= CASTLE_AT && stock.food < 850)
    }

    fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        reserve_wood: u32,
    ) -> bool {
        if self.no_site.get(&kind).is_some_and(|t| *t > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
            || !turn.world.my_buildings(Some(kind)).is_empty()
            && matches!(kind, B::Barracks | B::Mill | B::ArcheryRange | B::Blacksmith | B::SiegeWorkshop | B::LumberCamp | B::MiningCamp)
        {
            return false;
        }
        let c = turn.cost_b(kind);
        if c.wood + reserve_wood > turn.bank.wood && kind != B::House && kind != B::Farm {
            return false;
        }
        if !turn.pay(c) { return false; }
        let site = self.site(turn, kind, at, radius, villagers);
        let Some(origin) = site else {
            self.no_site.insert(kind, turn.now + 8 * turn.hz);
            return false;
        };
        let world = turn.world;
        let sides = land_sides(world, origin);
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = villagers.iter().find(|v| {
                !self.busy.contains(&v.id())
                    && (sides.is_empty() || sides.iter().any(|t| world.land_reachable(v.tile(), *t)))
                    && (v.idle() || !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding))
            }).copied() {
                self.busy.insert(v.id());
                builders.push(v.id());
            }
        }
        if builders.is_empty() { return false; }
        self.send(turn, Order::Build { builders, kind, origin }, Some((origin, Some(kind))));
        true
    }

    fn site(&self, turn: &Turn<'_>, kind: B, at: TileCoord, radius: i32, villagers: &[Unit]) -> Option<TileCoord> {
        let world = turn.world;
        let avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(t, _)| *t).collect();
        let layers: Vec<i32> = match kind {
            B::LumberCamp | B::MiningCamp => vec![radius, radius + 3, radius + 6],
            B::House => vec![radius, radius + 10, radius + 20],
            _ => vec![radius, radius + 10, 45],
        };
        let walker = villagers.iter().min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?.tile();
        for reach in layers {
            if let Some(site) = world.find_build_site(kind, at, reach, 1, &avoid) {
                let sides = land_sides(world, site);
                if sides.is_empty() || sides.iter().any(|t| world.land_reachable(walker, *t)) {
                    return Some(site);
                }
            }
        }
        None
    }

    fn field(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit], buildings: &[Building], _res: u32) {
        let open = buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        if open >= 2 { return; }
        if !self.due("field", turn.now, turn.hz) { return; }
        let mut drops: Vec<TileCoord> = buildings.iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center).collect();
        drops.sort_by_key(|d| (distance_squared(*d, home), *d));
        let plots: Vec<TileCoord> = buildings.iter().filter(|b| b.kind() == B::Farm).map(Building::center).collect();
        let place = drops.iter().find(|d| plots.iter().filter(|p| near(**p, **d, 7)).count() < 8).copied();
        if let Some(at) = place {
            let c = turn.cost_b(B::Farm);
            if turn.bank.wood < c.wood { return; }
            self.build(turn, B::Farm, at, 6, 1, villagers, 0);
        } else if buildings.iter().filter(|b| b.kind() == B::Mill).count() < 8 {
            let towns: Vec<TileCoord> = buildings.iter()
                .filter(|b| b.kind() == B::TownCenter && b.complete()).map(Building::center).collect();
            let tick = (turn.now / (6 * turn.hz)) as usize;
            let ring = [(13, 0), (0, 13), (-13, 0), (0, -13)];
            let d = ring[tick % ring.len()];
            let town = towns.get(tick / ring.len() % towns.len().max(1)).copied().unwrap_or(home);
            self.build(turn, B::Mill, TileCoord::new(town.x + d.0, town.y + d.1), 8, 1, villagers, 0);
        }
    }

    fn grove(&self, turn: &Turn<'_>, home: TileCoord, count: usize, camps: &[&Building]) -> Option<TileCoord> {
        let world = turn.world;
        let dry = count >= 30;
        let reach = if dry { 74 } else { 48 };
        let mut trees: BTreeMap<u64, TileCoord> = BTreeMap::new();
        for t in world.resources_in(Some(R::Wood), box_around(home, reach)) {
            trees.insert(t.id, t.tile);
        }
        let mut cells: BTreeMap<(i32, i32), (usize, i64, TileCoord)> = BTreeMap::new();
        for tile in trees.values() {
            let d = distance_squared(*tile, home);
            let cell = (tile.x.div_euclid(7), tile.y.div_euclid(7));
            let e = cells.entry(cell).or_insert((0, d, *tile));
            e.0 += 1;
            if d < e.1 { e.1 = d; e.2 = *tile; }
        }
        let mut spots: Vec<(i64, TileCoord)> = cells.into_values()
            .filter(|(n, _, at)| {
                *n >= if dry { 3 } else { 5 }
                    && !camps.iter().any(|c| near(c.center(), *at, 9))
            })
            .map(|(_, d, at)| (d, at))
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(16).map(|(_, t)| t)
            .find(|at| world.find_build_site(B::LumberCamp, *at, 5, 1, &[]).is_some())
    }

    fn war(&mut self, turn: &mut Turn<'_>, _eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let rider = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        let mut land: Vec<Unit> = world.my_units(None).into_iter()
            .filter(|u| u.is_military() && !rules::unit_profile(u.kind()).naval && u.kind() != rider)
            .collect();
        let scout = world.my_units(Some(rider)).into_iter().next();
        // Count what foes have shown us.
        if self.due("enemy", turn.now, 2 * turn.hz) {
            let (mut r, mut b) = (0, 0);
            for e in world.visible_enemies() {
                let p = rules::unit_profile(e.kind());
                if p.naval || p.siege { continue; }
                if rules::unit_counter_bonus(U::Spearman, e.kind()) > 5 { r += 1; }
                else if p.range >= 3 { b += 1; }
            }
            if r > 0 || b > 0 { self.enemy_riders = r; self.enemy_bows = b; }
        }
        let enemies: Vec<Unit> = world.visible_enemies().into_iter()
            .filter(|e| !rules::unit_profile(e.kind()).naval).collect();
        let raiders: Vec<&Unit> = enemies.iter().filter(|e| {
            e.is_military() && (near(e.tile(), home, 30)
                || world.my_buildings(None).iter().any(|b| near(b.center(), e.tile(), 12)))
        }).collect();

        // Scout: find the enemy, and keep the camera on him until one is known.
        let known: Vec<Building> = world.known_enemy_buildings();
        let mut focus = home;
        if let Some(s) = scout {
            focus = s.tile();
            if s.idle() && self.due("scout", turn.now, 3 * turn.hz) {
                if known.is_empty() || world.seconds() < 900 {
                    self.send(turn, Order::AutoScout { unit: s.id(), enabled: true }, None);
                }
                // Manual walk if AutoScout is refused or the scout rests.
                let (w, h) = world.map_size();
                let spot = search_spots((w, h), home)[self.searching % 25];
                self.searching += 1;
                if s.idle() {
                    let to = standable(world, spot);
                    self.send(turn, Order::Move { unit: s.id(), to }, Some((to, None)));
                }
            }
        }

        // Target: nearest known trainer to the army, avoid walls and farms.
        let target = known.iter().filter(|b| {
            !b.kind().is_wall() && !matches!(b.kind(), B::Farm | B::Road | B::Bridge)
        }).min_by_key(|b| {
            let trainers = matches!(b.kind(), B::TownCenter | B::Barracks | B::ArcheryRange | B::Stable
                | B::SiegeWorkshop | B::Dock | B::Castle | B::Monastery | B::Market | B::Wonder);
            let d = world.my_units(None).iter()
                .filter(|u| u.is_military() && !rules::unit_profile(u.kind()).naval)
                .map(|u| distance_squared(u.tile(), b.center()))
                .min().unwrap_or_else(|| distance_squared(b.center(), home));
            (usize::from(!trainers), d, b.id())
        });
        if let Some(b) = target {
            let c = b.center();
            let anchor = standable(world, c);
            if world.known_water(anchor) || false { let _ = anchor; }
        }

        // Home defence first.
        if !raiders.is_empty() {
            let e = raiders.iter().min_by_key(|e| (distance_squared(e.tile(), home), e.id())).unwrap();
            let to = e.tile();
            for chunk in land.chunks(40) {
                let ids: Vec<EntityId> = chunk.iter().map(Unit::id).collect();
                if self.due("defend", turn.now, turn.hz) {
                    self.send(turn, Order::FormationMove {
                        units: ids, formation: Formation::Line, to, queued: false, attack_move: true,
                    }, None);
                }
            }
            return;
        }

        // Keep a small reserve at home once the army is large; send the rest.
        let age = _eco.age();
        let launch = if age == Age::Dark { 8 } else if age == Age::Feudal { 13 } else { 28 };
        let reserve = if matches!(age, Age::Castle | Age::Imperial) { (land.len() / 4).min(18) } else { 0 };
        if land.len() >= launch + reserve {
            land.sort_by_key(|u| (distance_squared(u.tile(), home), u.id()));
            let _guard: Vec<Unit> = land.drain(..reserve).collect();
            let goal = if let Some(b) = target {
                standable(world, b.center())
            } else {
                let (w, h) = world.map_size();
                let spots = search_spots((w, h), home);
                let at = spots[self.searching % spots.len()];
                self.searching += 1;
                standable(world, at)
            };
            focus = if let Some(first) = land.first() { first.tile() } else { goal };
            if self.due("march", turn.now, 2 * turn.hz) || self.target != target.map(Building::id) {
                self.target = target.map(Building::id);
                self.target_since = turn.now;
                for chunk in land.chunks(40) {
                    let ids: Vec<EntityId> = chunk.iter().map(Unit::id).collect();
                    self.send(turn, Order::FormationMove {
                        units: ids, formation: Formation::Line, to: goal, queued: false, attack_move: true,
                    }, Some((goal, None)));
                }
            }
        } else if !land.is_empty() && raiders.is_empty() {
            // Gather the army near home so it can answer a raid.
            focus = land[0].tile();
            if self.due("rally", turn.now, 4 * turn.hz) {
                let far: Vec<EntityId> = land.iter()
                    .filter(|u| !near(u.tile(), home, 22) && u.idle())
                    .map(Unit::id).collect();
                if !far.is_empty() {
                    let to = standable(world, home);
                    self.send(turn, Order::FormationMove {
                        units: far, formation: Formation::Line, to, queued: false, attack_move: true,
                    }, Some((to, None)));
                }
            }
        }
        if self.due("camera", turn.now, turn.hz) {
            turn.orders.focus_view(Some(focus));
        }
        let _ = self.target_since;
    }

    fn due_check(&mut self, key: u64, now: u64, wait: u64) -> bool {
        self.probes.retain(|_, until| *until > now);
        if self.probes.contains_key(&key) { return true; }
        self.probes.insert(key, now + wait);
        false
    }
}

fn free_hand<'a>(villagers: &'a [Unit], near_at: TileCoord, busy: &BTreeSet<EntityId>) -> Option<&'a Unit> {
    villagers.iter().filter(|v| {
        !busy.contains(&v.id())
            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
            && v.state.carried.is_none_or(|c| c.amount < 4)
    }).min_by_key(|v| (!v.idle(), distance_squared(v.tile(), near_at), v.id()))
}

fn farmless(turn: &Turn<'_>) -> bool {
    turn.world.civilisation().is_some_and(|c| !c.building_available(B::Farm))
}

fn pick(turn: &Turn<'_>, building: B, line: U) -> Option<U> {
    let options = match turn.world.civilisation() {
        Some(c) => c.training_options(building, turn.world.economy()?.age(), &turn.research),
        None => rules::training_options(building, turn.world.economy()?.age(), &turn.research),
    };
    options.into_iter().find(|k| {
        let p = rules::unit_profile(*k);
        if line == U::BatteringRam && building == B::SiegeWorkshop {
            p.siege && p.range <= 2
        } else {
            p.line == line
        }
    })
}

fn standable(world: &World, tile: TileCoord) -> TileCoord {
    let (w, h) = world.map_size();
    let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
    for ring in 0..9_i32 {
        for dy in -ring..=ring {
            for dx in -ring..=ring {
                if dx.abs().max(dy.abs()) != ring { continue; }
                let at = TileCoord::new(tile.x + dx, tile.y + dy);
                if world.passable(at) == Some(true) && world.land_known(at) {
                    return at;
                }
            }
        }
    }
    tile
}

fn search_spots((w, h): (i32, i32), home: TileCoord) -> Vec<TileCoord> {
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    let (dx, dy) = (f64::from(home.x) - cx, f64::from(home.y) - cy);
    let mut spots = Vec::new();
    for turns in [4, 2, 6, 3, 5, 1, 7] {
        let a = f64::from(turns) * std::f64::consts::FRAC_PI_4;
        spots.push(TileCoord::new(
            ((cx + dx * a.cos() - dy * a.sin()) as i32).clamp(6, w - 7),
            ((cy + dx * a.sin() + dy * a.cos()) as i32).clamp(6, h - 7),
        ));
    }
    spots.push(TileCoord::new(w / 2, h / 2));
    for y in 0..5 {
        for x in 0..5 {
            let x = if y % 2 == 0 { x } else { 4 - x };
            spots.push(TileCoord::new((2 * x + 1) * w / 10, (2 * y + 1) * h / 10));
        }
    }
    spots
}

fn land_sides(world: &World, origin: TileCoord) -> Vec<TileCoord> {
    let mut out = Vec::new();
    for dy in -2..=2 {
        for dx in -2..=2 {
            let at = TileCoord::new(origin.x + dx, origin.y + dy);
            if world.passable(at) == Some(true) && !out.contains(&at) {
                out.push(at);
            }
        }
    }
    out
}

fn box_around(tile: TileCoord, r: i32) -> TileRect {
    TileRect::new(TileCoord::new(tile.x - r, tile.y - r), TileCoord::new(tile.x + r + 1, tile.y + r + 1))
}

fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let d = ((dx * dx + dy * dy) as f64).sqrt().max(1.0);
    let t = (f64::from(steps) / d).min(1.0);
    TileCoord::new(from.x + (f64::from(dx) * t).round() as i32, from.y + (f64::from(dy) * t).round() as i32)
}

fn near(a: TileCoord, b: TileCoord, r: i32) -> bool {
    distance_squared(a, b) <= i64::from(r) * i64::from(r)
}
