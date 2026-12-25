//! Counter everything. The realm counts the fighters its eyes have seen of each rival, prices
//! every fighter its buildings can train against that count with the public combat table
//! (class bonus, range, cost), and keeps one army for the production of the nearest rival.
//! The army retreats when the counted enemy force near it outweighs it, relaunches when it is
//! strong again, searches the map while no building of any rival is known, and rams take
//! buildings.
use aoe_sdk::{
    Age, Building, BuildingKind as B, CommandResult, EntityId, Event, Formation, Order,
    ResourceKind as R, ResourceNode, Stockpile, Tech, TileCoord, Unit, UnitKind as U, World,
    distance_squared as dist,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;

/// Seconds a sighting of an enemy kind stays in the census.
const MEMORY: u64 = 90;
/// Gather shares of food, wood, gold and stone, in the order of `KINDS`.
const KINDS: [R; 4] = [R::Food, R::Wood, R::Gold, R::Stone];

pub fn new() -> impl Player {
    Counter::default()
}

#[derive(Clone, Copy)]
struct Wave {
    target: TileCoord,
    ordered: u64,
    peak: usize,
}

#[derive(Default)]
pub struct Counter {
    now: u64,
    home: Option<TileCoord>,
    avoid: Vec<TileCoord>,
    sites: BTreeMap<u64, TileCoord>,
    gathers: BTreeMap<u64, u64>,
    held: BTreeMap<u64, u64>,
    last_build: u64,
    last_steward: u64,
    last_construct: u64,
    last_scout: u64,
    last_ram: u64,
    seen: BTreeMap<u16, (U, u32, u64)>,
    wave: Option<Wave>,
    recall_until: u64,
    waypoint: Option<TileCoord>,
    visited: Vec<TileCoord>,
    lost: u32,
}

impl Player for Counter {
    fn decide(&mut self, w: &World, events: &[Event], o: &mut Orders) {
        self.learn(events);
        let Some(e) = w.economy() else { return };
        let now = w.seconds();
        self.now = now;
        let minute = now / 60;
        let researched: Vec<Tech> = e.researched().collect();
        let age = e.age();
        let mut budget = Budget::of(e.stockpile());

        let home_tc = w.town_center();
        if let Some(tc) = &home_tc {
            self.home = Some(tc.center());
        }
        let Some(home) = self.home else { return };
        let all = w.my_buildings(None);
        let villagers = w.my_units(Some(U::Villager));
        let mine: Vec<Unit> = w.my_units(None).into_iter().filter(|u| u.alive()).collect();
        let fighters: Vec<Unit> = mine.iter().copied().filter(|u| fighter(u.kind())).collect();
        let rams: Vec<Unit> = mine.iter().copied().filter(|u| siege(u.kind())).collect();
        let foes_units: Vec<Unit> = w
            .visible_enemies()
            .into_iter()
            .filter(|u| u.alive() && (fighter(u.kind()) || siege(u.kind())))
            .collect();
        self.census(now, &foes_units);
        let foes = self.foes();
        let foe_buildings = w.known_enemy_buildings();

        self.steward(o, home_tc.as_ref(), &e, now);
        let saving = self.research(w, o, &all, &mut budget, &researched, age, villagers.len(), fighters.len(), minute);
        let mut builders: Vec<Unit> = villagers.iter().copied().filter(|v| v.alive()).collect();
        self.build(w, o, &all, &e, &mut builders, home, &mut budget, &researched, age, now);
        self.construct(o, &all, &villagers, now);
        self.train(w, o, &all, &mut budget, &researched, age, villagers.len(), &fighters, &rams, &foes, &foe_buildings, saving, minute);
        self.gather(w, o, &villagers, home, &e);
        self.army(w, o, home, &fighters, &rams, &foes, &foes_units, &foe_buildings, now, minute);
        self.scouts(w, o, now);

        if minute > 0 && now % 300 == 0 {
            eprintln!(
                "t{minute}m vill {} fight {} rams {} foes {:?} lost {} wave {:?}",
                villagers.len(),
                fighters.len(),
                rams.len(),
                foes.iter().map(|(k, c)| (*k as u16, *c)).collect::<Vec<_>>(),
                self.lost,
                self.wave.map(|v| (v.target, v.peak))
            );
        }
    }
}

#[derive(Clone, Copy)]
struct Budget {
    food: i64,
    wood: i64,
    gold: i64,
    stone: i64,
}

impl Budget {
    fn of(s: Stockpile) -> Self {
        Self {
            food: s.food as i64,
            wood: s.wood as i64,
            gold: s.gold as i64,
            stone: s.stone as i64,
        }
    }
    fn afford(&self, p: Stockpile) -> bool {
        self.food >= p.food as i64
            && self.wood >= p.wood as i64
            && self.gold >= p.gold as i64
            && self.stone >= p.stone as i64
    }
    fn pay(&mut self, p: Stockpile) {
        self.food -= p.food as i64;
        self.wood -= p.wood as i64;
        self.gold -= p.gold as i64;
        self.stone -= p.stone as i64;
    }
}

/// Units that fight in a line: armed, not siege, not naval, not a civil or support unit.
fn fighter(kind: U) -> bool {
    let profile = rules::unit_profile(kind);
    profile.armed
        && !profile.siege
        && !profile.naval
        && !matches!(
            kind,
            U::Villager
                | U::Scout
                | U::Steward
                | U::Vassal
                | U::Governor
                | U::Abbot
                | U::Ranger
                | U::Captain
                | U::Merchant
                | U::Pioneer
                | U::Chancellor
                | U::Marshal
                | U::Admiral
                | U::Spymaster
                | U::HighChaplain
                | U::MasterOfCoin
                | U::Spy
                | U::TradeCart
                | U::TradeCog
                | U::FishingShip
                | U::TransportShip
        )
}

fn siege(kind: U) -> bool {
    rules::unit_profile(kind).siege
}

fn is_producer(kind: B) -> bool {
    matches!(
        kind,
        B::TownCenter | B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop | B::Castle
    )
}

fn is_wall(kind: B) -> bool {
    matches!(kind, B::Road | B::Bridge | B::PalisadeWall | B::StoneWall | B::PalisadeGate | B::StoneGate)
}

fn age_rank(age: Age) -> u8 {
    match age {
        Age::Dark => 0,
        Age::Feudal => 1,
        Age::Castle => 2,
        Age::Imperial => 3,
    }
}

fn total(s: Stockpile) -> f64 {
    s.food as f64 + s.wood as f64 + s.gold as f64 + s.stone as f64
}

fn unit_price(w: &World, kind: U, researched: &[Tech]) -> Stockpile {
    match w.civilisation() {
        Some(c) => c.unit_cost(kind, researched),
        None => rules::unit_cost(kind),
    }
}

fn building_price(w: &World, kind: B, researched: &[Tech]) -> Stockpile {
    match w.civilisation() {
        Some(c) => c.building_cost(kind, researched),
        None => rules::building_cost(kind),
    }
}

fn tech_price(w: &World, tech: Tech, researched: &[Tech]) -> Stockpile {
    match w.civilisation() {
        Some(c) => c.tech_cost(tech, researched),
        None => rules::tech_cost(tech),
    }
}

fn options(w: &World, kind: B, age: Age, researched: &[Tech]) -> Vec<U> {
    match w.civilisation() {
        Some(c) => c.training_options(kind, age, researched),
        None => rules::trainable(kind),
    }
}

fn building_available(w: &World, kind: B) -> bool {
    w.civilisation().is_none_or(|c| c.building_available(kind))
}

/// How well `attacker` fights `foe`, from the public class table and the ranges.
/// Class bonus is the exact table value (a Spearman's +15 against cavalry, an Archer's +3
/// against spearmen). A ranged unit shoots a melee foe without an answer; a melee unit
/// closes on bows.
fn eff(attacker: U, foe: U) -> f64 {
    let (pa, pf) = (rules::unit_profile(attacker), rules::unit_profile(foe));
    let mut v = 1.0 + f64::from(rules::unit_counter_bonus(attacker, foe)) / 12.0;
    if pa.range >= 3 && pf.range < 3 {
        v *= 1.3;
    }
    if pa.range < 3 && pf.range >= 3 {
        v *= 1.2;
    }
    v
}

fn kind_index(r: R) -> usize {
    match r {
        R::Food => 0,
        R::Wood => 1,
        R::Gold => 2,
        _ => 3,
    }
}

impl Counter {
    fn learn(&mut self, events: &[Event]) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(site) = self.sites.remove(sequence)
                        && *result != CommandResult::Accepted
                    {
                        self.avoid.push(site);
                    }
                    if let Some(node) = self.gathers.remove(sequence)
                        && *result != CommandResult::Accepted
                    {
                        self.held.insert(node, self.now + 45);
                    }
                }
                Event::UnitDied { mine: true, .. } => self.lost += 1,
                _ => {}
            }
        }
        if self.avoid.len() > 150 {
            self.avoid.drain(..50);
        }
        self.held.retain(|_, until| *until > self.now);
    }

    /// Remember the fighters seen: a kind in view takes its current count, one out of view
    /// keeps its last count for `MEMORY` seconds.
    fn census(&mut self, now: u64, foes: &[Unit]) {
        let mut here: BTreeMap<u16, (U, u32)> = BTreeMap::new();
        for f in foes {
            here.entry(f.kind() as u16).or_insert((f.kind(), 0)).1 += 1;
        }
        for (key, (kind, count)) in here {
            self.seen.insert(key, (kind, count, now));
        }
        self.seen.retain(|_, (_, _, at)| now - *at < MEMORY);
    }

    fn foes(&self) -> Vec<(U, u32)> {
        self.seen.values().map(|(kind, count, _)| (*kind, *count)).collect()
    }

    fn steward(&mut self, o: &mut Orders, tc: Option<&Building>, e: &aoe_sdk::Economy, now: u64) {
        if now < self.last_steward + 20 {
            return;
        }
        let Some(tc) = tc else { return };
        self.last_steward = now;
        let s = e.stockpile();
        let weights: [u8; 4] = if s.food < 150 {
            [70, 20, 5, 5]
        } else if s.wood < 150 {
            [30, 60, 5, 5]
        } else if s.gold > 1500 {
            [50, 40, 0, 10]
        } else {
            [45, 40, 10, 5]
        };
        for g in tc.garrison() {
            if let Some(report) = g.steward
                && report.weights != weights
            {
                o.send(Order::StewardSettings {
                    unit: g.id,
                    weights,
                    cap: 75,
                    training: false,
                });
            }
        }
    }

    /// Research the next age when it is due, else one economic or military tech.
    /// Returns true while an age is wanted and not yet paid for, so units do not eat its price.
    #[allow(clippy::too_many_arguments)]
    fn research(
        &mut self,
        w: &World,
        o: &mut Orders,
        all: &[Building],
        budget: &mut Budget,
        researched: &[Tech],
        age: Age,
        n: usize,
        army: usize,
        _minute: u64,
    ) -> bool {
        let done = |k: B| all.iter().filter(|b| b.kind() == k && b.complete()).count();
        let rank = age_rank(age);
        let next = if rank == 0 && n >= 16 {
            Some(Tech::FeudalAge)
        } else if rank == 1 && n >= 30 && done(B::Barracks) > 0 && done(B::ArcheryRange) > 0 {
            Some(Tech::CastleAge)
        } else if rank == 2 && n >= 70 && army >= 25 {
            Some(Tech::ImperialAge)
        } else {
            None
        };
        let idle = |k: B| {
            all.iter().find(|b| {
                b.kind() == k
                    && b.complete()
                    && b.state.researching().is_none()
                    && b.state.production_queue.is_empty()
            })
        };
        let mut saving = false;
        if let Some(tech) = next {
            // The Town Center keeps a villager in its queue; an age goes behind it.
            let free_tc = all.iter().find(|b| {
                b.kind() == B::TownCenter
                    && b.complete()
                    && b.state.researching().is_none()
                    && b.state.production_queue.len() < 3
            });
            if let Some(tc) = free_tc {
                let price = tech_price(w, tech, researched);
                if budget.afford(price) {
                    o.send(Order::Research { building: tc.id(), tech });
                    budget.pay(price);
                    return false;
                }
            }
            saving = true;
        }
        if saving {
            return true;
        }
        let list: [(B, Tech, u8); 8] = [
            (B::TownCenter, Tech::Loom, 0),
            (B::LumberCamp, Tech::DoubleBitAxe, 0),
            (B::MiningCamp, Tech::GoldMining, 0),
            (B::ArcheryRange, Tech::Fletching, 1),
            (B::Blacksmith, Tech::Forging, 1),
            (B::Blacksmith, Tech::ScaleMailArmor, 1),
            (B::Barracks, Tech::ManAtArms, 1),
            (B::ArcheryRange, Tech::BodkinArrow, 2),
        ];
        for (kind, tech, min_rank) in list {
            if rank < min_rank || researched.contains(&tech) {
                continue;
            }
            let busy = all.iter().any(|b| b.state.researching() == Some(tech));
            if busy {
                continue;
            }
            if let Some(site) = idle(kind) {
                let price = tech_price(w, tech, researched);
                if budget.afford(price) {
                    o.send(Order::Research { building: site.id(), tech });
                    budget.pay(price);
                    break;
                }
            }
        }
        false
    }

    /// Houses, camps, the first Barracks and Range, then the Stable, Market and siege.
    #[allow(clippy::too_many_arguments)]
    fn build(
        &mut self,
        w: &World,
        o: &mut Orders,
        all: &[Building],
        e: &aoe_sdk::Economy,
        builders: &mut Vec<Unit>,
        home: TileCoord,
        budget: &mut Budget,
        researched: &[Tech],
        age: Age,
        now: u64,
    ) {
        if now < self.last_build + 2 {
            return;
        }
        let unfinished = all.iter().filter(|b| !b.complete()).count();
        if unfinished >= 6 {
            return;
        }
        let count = |k: B| all.iter().filter(|b| b.kind() == k).count();
        let n = builders.len();
        let free = e.free_population();
        let house_pending = all.iter().any(|b| b.kind() == B::House && !b.complete());
        let rank = age_rank(age);
        let mut wants: Vec<(B, Anchor, i32)> = Vec::new();
        if free < 8 && !house_pending {
            wants.push((B::House, Anchor::Home, 14));
        }
        if count(B::LumberCamp) == 0 && n >= 2 {
            wants.push((B::LumberCamp, Anchor::Wood, 10));
        }
        if count(B::Mill) == 0 && n >= 6 {
            wants.push((B::Mill, Anchor::Home, 16));
        }
        if count(B::Barracks) == 0 && n >= 8 {
            wants.push((B::Barracks, Anchor::Home, 16));
        }
        if count(B::ArcheryRange) == 0 && n >= 12 {
            wants.push((B::ArcheryRange, Anchor::Home, 16));
        }
        if count(B::MiningCamp) == 0 && n >= 16 {
            wants.push((B::MiningCamp, Anchor::Gold, 12));
        }
        if n >= 20 && count(B::LumberCamp) < (2 + n / 25).min(4) {
            wants.push((B::LumberCamp, Anchor::Wood, 12));
        }
        if n >= 24 && count(B::Barracks) < (1 + n / 25).min(6) {
            wants.push((B::Barracks, Anchor::Home, 18));
        }
        if n >= 24 && count(B::ArcheryRange) < (1 + n / 25).min(6) {
            wants.push((B::ArcheryRange, Anchor::Home, 18));
        }
        if n >= 30 && count(B::Mill) < (1 + n / 45).min(3) {
            wants.push((B::Mill, Anchor::Home, 18));
        }
        if n >= 28 && count(B::MiningCamp) < (1 + n / 40).min(3) {
            wants.push((B::MiningCamp, Anchor::Gold, 12));
        }
        if rank >= 1 && n >= 25 && count(B::Market) == 0 {
            wants.push((B::Market, Anchor::Home, 18));
        }
        if rank >= 1 && n >= 30 && count(B::Blacksmith) == 0 {
            wants.push((B::Blacksmith, Anchor::Home, 16));
        }
        if rank >= 1 && n >= 40 && count(B::Stable) == 0 {
            wants.push((B::Stable, Anchor::Home, 16));
        }
        if rank >= 2 && n >= 40 && count(B::SiegeWorkshop) == 0 {
            wants.push((B::SiegeWorkshop, Anchor::Home, 18));
        }
        if rank >= 2 && n >= 50 && count(B::Castle) == 0 {
            wants.push((B::Castle, Anchor::Home, 20));
        }
        if rank >= 2 && n >= 55 && count(B::TownCenter) < 2 {
            wants.push((B::TownCenter, Anchor::Home, 36));
        }
        for (kind, anchor, radius) in wants {
            if !building_available(w, kind) || rank < age_rank(rules::building_required_age(kind)) {
                continue;
            }
            let price = building_price(w, kind, researched);
            if !budget.afford(price) {
                break;
            }
            let near = match anchor {
                Anchor::Home => home,
                Anchor::Wood => w.nearest_resource(R::Wood, home).map_or(home, |r| r.tile),
                Anchor::Gold => w
                    .nearest_resource(R::Gold, home)
                    .or_else(|| w.nearest_resource(R::Stone, home))
                    .map_or(home, |r| r.tile),
            };
            if self.place(w, o, kind, near, radius, builders) {
                budget.pay(price);
                self.last_build = now;
                break;
            }
        }
    }

    fn place(&mut self, w: &World, o: &mut Orders, kind: B, near: TileCoord, radius: i32, builders: &mut Vec<Unit>) -> bool {
        let gap = if matches!(kind, B::Farm) { 0 } else { 1 };
        let Some(origin) = w.find_build_site(kind, near, radius, gap, &self.avoid) else {
            return false;
        };
        if builders.is_empty() {
            return false;
        }
        builders.sort_by_key(|v| dist(v.tile(), origin));
        let Some(index) = builders
            .iter()
            .take(16)
            .position(|v| w.land_reachable(v.tile(), origin))
        else {
            return false;
        };
        let builder = builders.remove(index);
        let sequence = o.send(Order::Build {
            builders: vec![builder.id()],
            kind,
            origin,
        });
        self.sites.insert(sequence, origin);
        true
    }

    /// One unfinished foundation at a time gets a builder again when none is at work.
    fn construct(&mut self, o: &mut Orders, all: &[Building], villagers: &[Unit], now: u64) {
        if now < self.last_construct + 15 {
            return;
        }
        let Some(site) = all.iter().find(|b| !b.complete()) else { return };
        let busy = villagers.iter().any(|v| v.state.task == aoe_sdk::UnitTask::Building);
        if busy {
            return;
        }
        let Some(builder) = villagers.iter().min_by_key(|v| dist(v.tile(), site.center())) else {
            return;
        };
        o.send(Order::Construct {
            builders: vec![builder.id()],
            building: site.id(),
        });
        self.last_construct = now;
    }

    /// Each producer that is idle takes the fighter with the best counter score it can pay for.
    /// Villagers come from the Town Center until the cap.
    #[allow(clippy::too_many_arguments)]
    fn train(
        &mut self,
        w: &World,
        o: &mut Orders,
        all: &[Building],
        budget: &mut Budget,
        researched: &[Tech],
        age: Age,
        n: usize,
        fighters: &[Unit],
        rams: &[Unit],
        foes: &[(U, u32)],
        foe_buildings: &[Building],
        saving: bool,
        minute: u64,
    ) {
        let cap = (30 + minute as usize * 4).min(120);
        let army = fighters.len() + rams.len();
        // Soldiers are never held back for an age: an age that waits on gold would freeze the army.
        let _ = saving;
        let allow_army = army < 10_000;
        let rich = budget.food > 600 && budget.gold > 200;
        let queue_cap = if rich { 4 } else { 2 };
        let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
        for f in fighters {
            *counts.entry(f.kind() as u16).or_insert(0) += 1;
        }
        let default = [(U::Spearman, 1), (U::Archer, 1), (U::Militia, 1)];
        let foes: &[(U, u32)] = if foes.is_empty() { &default } else { foes };
        let rams_wanted = if foe_buildings.is_empty() { 1 } else { (2 + minute as usize / 6).min(8) };
        let rams_have = rams.len();
        for b in all.iter().filter(|b| b.complete() && b.state.production_queue.len() < queue_cap) {
            match b.kind() {
                B::TownCenter => {
                    let price = unit_price(w, U::Villager, researched);
                    if n < cap && b.state.production_queue.len() < 2 && budget.afford(price) {
                        o.send(Order::Train { building: b.id(), kind: U::Villager });
                        budget.pay(price);
                    }
                }
                B::SiegeWorkshop => {
                    if !allow_army {
                        continue;
                    }
                    let opts = options(w, b.kind(), age, researched);
                    let pick = if rams_have < rams_wanted && opts.contains(&U::BatteringRam) {
                        Some(U::BatteringRam)
                    } else {
                        opts.iter()
                            .copied()
                            .filter(|k| siege(*k) && *k != U::BatteringRam)
                            .filter(|k| budget.afford(unit_price(w, *k, researched)))
                            .max_by(|a, b2| {
                                siege_score(*a, foe_buildings)
                                    .total_cmp(&siege_score(*b2, foe_buildings))
                            })
                    };
                    if let Some(kind) = pick {
                        let price = unit_price(w, kind, researched);
                        if budget.afford(price) {
                            o.send(Order::Train { building: b.id(), kind });
                            budget.pay(price);
                        }
                    }
                }
                B::Barracks | B::ArcheryRange | B::Stable | B::Castle => {
                    if !allow_army {
                        continue;
                    }
                    let opts = options(w, b.kind(), age, researched);
                    let mut best: Option<(U, f64)> = None;
                    for kind in opts {
                        if !fighter(kind) || !budget.afford(unit_price(w, kind, researched)) {
                            continue;
                        }
                        let have = counts.get(&(kind as u16)).copied().unwrap_or(0) as f64;
                        let share = have / army.max(1) as f64;
                        let cost = total(unit_price(w, kind, researched));
                        let score = worth(kind, foes, cost, share);
                        if best.is_none_or(|(_, s)| score > s) {
                            best = Some((kind, score));
                        }
                    }
                    if let Some((kind, _)) = best {
                        let price = unit_price(w, kind, researched);
                        o.send(Order::Train { building: b.id(), kind });
                        budget.pay(price);
                        *counts.entry(kind as u16).or_insert(0) += 1;
                    }
                }
                _ => {}
            }
        }
    }

    /// Idle Villagers take the resource furthest below its share; the Steward handles the rest.
    fn gather(&mut self, w: &World, o: &mut Orders, villagers: &[Unit], home: TileCoord, e: &aoe_sdk::Economy) {
        let s = e.stockpile();
        let age = e.age();
        let shares: [f64; 4] = [
            if s.food > 1500 { 0.25 } else { 0.45 },
            if s.wood > 1200 { 0.15 } else { 0.35 },
            if s.gold > 1200 { 0.05 } else { 0.15 },
            if age_rank(age) >= 2 { 0.10 } else { 0.03 },
        ];
        let mut have = [0usize; 4];
        for v in villagers {
            if let Some(r) = v.state.gathering {
                have[kind_index(r)] += 1;
            }
        }
        let total_workers = villagers.len().max(1) as f64;
        for v in villagers.iter().filter(|v| v.idle()).take(14) {
            let mut best = 0usize;
            let mut best_deficit = f64::MIN;
            for i in 0..4 {
                let deficit = shares[i] * total_workers - have[i] as f64;
                if deficit > best_deficit {
                    best_deficit = deficit;
                    best = i;
                }
            }
            let node = self
                .node(w, KINDS[best], home)
                .map(|id| (best, id))
                .or_else(|| self.node(w, R::Wood, home).map(|id| (1, id)));
            if let Some((index, id)) = node {
                let sequence = o.send(Order::Gather { unit: v.id(), resource: id });
                self.gathers.insert(sequence, id);
                have[index] += 1;
            }
        }
    }

    fn node(&self, w: &World, kind: R, from: TileCoord) -> Option<u64> {
        let free = |r: &ResourceNode| self.held.get(&r.id).is_none_or(|&until| self.now >= until);
        let near = w.nearest_resource(kind, from)?;
        if free(&near) {
            return Some(near.id);
        }
        w.resources(Some(kind))
            .into_iter()
            .filter(|r| free(r))
            .min_by_key(|r| (dist(r.tile, from), r.id))
            .map(|r| r.id)
    }

    /// The army. It launches when counted strength is ready, retreats when a counted enemy
    /// force near it is stronger, and rams go for the nearest building.
    #[allow(clippy::too_many_arguments)]
    fn army(
        &mut self,
        w: &World,
        o: &mut Orders,
        home: TileCoord,
        fighters: &[Unit],
        rams: &[Unit],
        foes: &[(U, u32)],
        foes_units: &[Unit],
        buildings: &[Building],
        now: u64,
        minute: u64,
    ) {
        let n = fighters.len();
        let price = |k: U| total(rules::unit_cost(k));
        let mine_power: f64 = fighters.iter().chain(rams.iter()).map(|u| price(u.kind())).sum();
        let anchor: Vec<&Unit> = if fighters.is_empty() { rams.iter().collect() } else { fighters.iter().collect() };
        let centre = if anchor.is_empty() {
            home
        } else {
            let (sx, sy) = anchor.iter().fold((0i64, 0i64), |(x, y), u| {
                (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
            });
            TileCoord::new((sx / anchor.len() as i64) as i32, (sy / anchor.len() as i64) as i32)
        };
        let near_us = |p: TileCoord| dist(p, centre) <= 900;
        let local_foe: f64 = foes_units.iter().filter(|u| near_us(u.tile())).map(|u| price(u.kind())).sum();
        let local_mine: f64 = fighters.iter().filter(|u| near_us(u.tile())).map(|u| price(u.kind())).sum();
        let foe_power: f64 = foes.iter().map(|(k, c)| price(*k) * f64::from(*c)).sum();
        let launch = (10 + minute as usize).min(45);
        let ids: Vec<EntityId> = fighters.iter().map(|u| u.id()).collect();

        match self.wave {
            Some(wave) => {
                let losing = (n * 2 < wave.peak) || (local_foe > 0.0 && local_foe > 1.5 * local_mine.max(1.0));
                if losing {
                    self.wave = None;
                    self.recall_until = now + 40;
                    if !ids.is_empty() {
                        o.send(Order::FormationMove {
                            units: ids,
                            formation: Formation::Line,
                            to: home,
                            queued: false,
                            attack_move: false,
                        });
                    }
                    o.focus_view(None);
                    return;
                }
                let wave = Wave { peak: wave.peak.max(n), ..wave };
                let refresh = now >= wave.ordered + 8;
                let target = if refresh {
                    self.target(w, centre, buildings, foes_units).unwrap_or(wave.target)
                } else {
                    wave.target
                };
                self.wave = Some(Wave { target, ordered: if refresh { now } else { wave.ordered }, ..wave });
                if refresh && !ids.is_empty() {
                    o.send(Order::FormationMove {
                        units: ids,
                        formation: Formation::Line,
                        to: target,
                        queued: false,
                        attack_move: true,
                    });
                }
                o.focus_view(Some(centre));
            }
            None => {
                let foe_known = foe_power.max(1.0);
                let ready = n >= launch || (minute >= 25 && n >= 12);
                if now >= self.recall_until && ready && mine_power >= 0.8 * foe_known && !ids.is_empty() {
                    if let Some(target) = self.target(w, centre, buildings, foes_units) {
                        self.wave = Some(Wave { target, ordered: now, peak: n });
                        o.send(Order::FormationMove {
                            units: ids,
                            formation: Formation::Line,
                            to: target,
                            queued: false,
                            attack_move: true,
                        });
                    }
                } else if !ids.is_empty()
                    && let Some(intruder) = foes_units.iter().min_by_key(|u| dist(u.tile(), home))
                    && dist(intruder.tile(), home) <= 900
                {
                    o.send(Order::FormationMove {
                        units: ids,
                        formation: Formation::Line,
                        to: intruder.tile(),
                        queued: false,
                        attack_move: true,
                    });
                }
            }
        }

        if self.wave.is_some() && now >= self.last_ram + 5 {
            self.last_ram = now;
            for ram in rams.iter().filter(|r| r.state.attack_target.is_none()) {
                let target = buildings
                    .iter()
                    .filter(|b| !is_wall(b.kind()))
                    .min_by_key(|b| (!is_producer(b.kind()), dist(b.center(), ram.tile())));
                if let Some(b) = target {
                    o.send(Order::Attack { unit: ram.id(), target: b.id() });
                }
            }
        }
    }

    /// The nearest producer of any rival, else any building, else a unit in view, else a
    /// point of the search.
    fn target(&mut self, w: &World, from: TileCoord, buildings: &[Building], foes: &[Unit]) -> Option<TileCoord> {
        let producer = buildings
            .iter()
            .filter(|b| is_producer(b.kind()))
            .min_by_key(|b| dist(b.center(), from));
        if let Some(b) = producer {
            return Some(b.center());
        }
        if let Some(b) = buildings
            .iter()
            .filter(|b| !is_wall(b.kind()))
            .min_by_key(|b| dist(b.center(), from))
        {
            return Some(b.center());
        }
        if let Some(u) = foes.iter().min_by_key(|u| dist(u.tile(), from)) {
            return Some(u.tile());
        }
        Some(self.search(w, from))
    }

    /// Without a known building, walk to the nearest unvisited point of a map sweep.
    fn search(&mut self, w: &World, from: TileCoord) -> TileCoord {
        if let Some(point) = self.waypoint
            && dist(point, from) > 144
        {
            return point;
        }
        if let Some(point) = self.waypoint {
            self.visited.push(point);
        }
        let (width, height) = w.map_size();
        let points = [
            TileCoord::new(width / 4, height / 4),
            TileCoord::new(3 * width / 4, height / 4),
            TileCoord::new(3 * width / 4, 3 * height / 4),
            TileCoord::new(width / 4, 3 * height / 4),
            TileCoord::new(width / 2, height / 2),
        ];
        let mut open: Vec<TileCoord> = points
            .into_iter()
            .filter(|p| !self.visited.iter().any(|v| dist(*v, *p) < 144))
            .collect();
        if open.is_empty() {
            self.visited.clear();
            open = points.to_vec();
        }
        let next = open.into_iter().min_by_key(|p| dist(*p, from)).unwrap_or(from);
        self.waypoint = Some(next);
        next
    }

    fn scouts(&mut self, w: &World, o: &mut Orders, now: u64) {
        if now < self.last_scout + 3 {
            return;
        }
        self.last_scout = now;
        for scout in w.idle_units(Some(U::Scout)) {
            o.send(Order::AutoScout { unit: scout.id(), enabled: true });
        }
    }
}

#[derive(Clone, Copy)]
enum Anchor {
    Home,
    Wood,
    Gold,
}

/// Score of a siege engine against the rival's buildings, from the public building table.
fn siege_score(kind: U, buildings: &[Building]) -> f64 {
    if buildings.is_empty() {
        return 0.0;
    }
    let sum: f64 = buildings
        .iter()
        .map(|b| 1.0 + f64::from(rules::unit_building_bonus(kind, b.kind())) / 30.0)
        .sum();
    sum / buildings.len() as f64 / total(rules::unit_cost(kind)).max(1.0).powf(0.8)
}

/// Counter score: the average effect against the counted enemy fighters, per price, with a
/// penalty for a kind already large in the army so counters are mixed.
fn worth(kind: U, foes: &[(U, u32)], cost: f64, share: f64) -> f64 {
    let mut fight = 0.0;
    let mut count = 0.0;
    for &(foe, n) in foes {
        fight += f64::from(n) * eff(kind, foe);
        count += f64::from(n);
    }
    let fight = if count > 0.0 { fight / count } else { 1.0 };
    fight / cost.max(1.0).powf(0.8) / (1.0 + 2.0 * share)
}
