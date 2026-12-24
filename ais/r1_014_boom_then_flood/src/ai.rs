//! Counter Flood: a Steward economy with several towns, then continuous counter-production.
//! Recently seen enemy units choose every training queue; one sticky campaign finishes realms.
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, CommandResult, EntityId, Event, Formation,
    Order, PlayerId, ResourceKind, Stockpile, Tech, TileCoord, TradeResource, Unit, UnitKind as U,
    UnitTask, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
enum Ask {
    Site(B, TileCoord),
    Target(EntityId),
    Goal(TileCoord),
    Other,
}

#[derive(Clone, Copy)]
struct Known {
    owner: PlayerId,
    kind: B,
    at: TileCoord,
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    asked: BTreeMap<u64, Ask>,
    timers: BTreeMap<&'static str, u64>,
    bad_sites: Vec<(TileCoord, u64)>,
    no_site: BTreeMap<B, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_goals: BTreeMap<TileCoord, u64>,
    known: BTreeMap<EntityId, Known>,
    seen: BTreeMap<U, (u32, u64)>,
    progress: BTreeMap<EntityId, u16>,
    idle_since: BTreeMap<EntityId, u64>,
    front: BTreeSet<EntityId>,
    march_sent: BTreeMap<EntityId, (TileCoord, u64)>,
    victim: Option<PlayerId>,
    target: Option<EntityId>,
    search: usize,
    search_goal: Option<(TileCoord, u64)>,
    home_hit: u64,
    quiet_since: u64,
    belled: bool,
}

pub fn new() -> impl Player {
    Ai::default()
}

pub struct Turn<'a> {
    world: &'a World,
    orders: &'a mut Orders,
    bank: Stockpile,
    now: u64,
    hz: u64,
}

impl Turn<'_> {
    fn pay(&mut self, cost: Stockpile) -> bool {
        let b = self.bank;
        let ok = b.food >= cost.food
            && b.wood >= cost.wood
            && b.gold >= cost.gold
            && b.stone >= cost.stone;
        if ok {
            self.save(cost);
        }
        ok
    }

    fn save(&mut self, c: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(c.food);
        self.bank.wood = self.bank.wood.saturating_sub(c.wood);
        self.bank.gold = self.bank.gold.saturating_sub(c.gold);
        self.bank.stone = self.bank.stone.saturating_sub(c.stone);
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let hz = u64::from(world.tick_hz().max(1));
        let mut turn = Turn {
            world,
            orders,
            bank: eco.stockpile(),
            now: world.tick(),
            hz,
        };
        if let Some(town) = world.town_center() {
            let held = self.home.is_some_and(|h| {
                world
                    .my_buildings(Some(B::TownCenter))
                    .iter()
                    .any(|b| near(b.center(), h, 4))
            });
            if !held {
                self.home = Some(town.center());
            }
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(Unit::tile);
        }
        self.learn(&turn, events);
        self.remember(world);
        for e in world.visible_enemies().iter().filter(|e| e.is_military()) {
            let entry = self.seen.entry(e.kind()).or_insert((0, turn.now));
            entry.0 = entry.0.saturating_add(1).min(200);
            entry.1 = turn.now;
        }
        self.seen.retain(|_, (_, at)| turn.now < *at + 180 * hz);
        self.economy(&mut turn, &eco);
        self.war(&mut turn);
        if self.due("report", turn.now, 60 * hz) {
            let s = eco.stockpile();
            eprintln!(
                "{}m {:?} v{} pop{}/{} f{} w{} g{} s{} tc{} farms{} army{} front{} known{} victim{:?} target{:?} seen{}",
                world.seconds() / 60,
                eco.age(),
                world.my_units(Some(U::Villager)).len(),
                eco.population(),
                eco.population_cap(),
                s.food,
                s.wood,
                s.gold,
                s.stone,
                world.my_buildings(Some(B::TownCenter)).len(),
                world.my_buildings(Some(B::Farm)).len(),
                world.my_units(None).iter().filter(|u| u.is_military()).count(),
                self.front.len(),
                self.known.len(),
                self.victim,
                self.target,
                self.seen.len()
            );
            eprintln!("search {} goal {:?} front center {:?}", self.search, self.search_goal, self.front_center(turn.world));
        }
    }
}

impl Ai {
    fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        let seq = turn.orders.send(order);
        self.asked.insert(seq, ask);
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(ask) = self.asked.remove(sequence)
                        && *result != CommandResult::Accepted
                    {
                        match ask {
                            Ask::Site(kind, at) => {
                                if *result == CommandResult::RejectedNotBuildable {
                                    self.no_site.insert(kind, u64::MAX);
                                } else if *result != CommandResult::RejectedInsufficientResources {
                                    self.bad_sites.push((at, turn.now + 90 * turn.hz));
                                    self.no_site.insert(kind, turn.now + 5 * turn.hz);
                                }
                            }
                            Ask::Target(id) => {
                                self.bad_targets.insert(id, turn.now + 30 * turn.hz);
                                if matches!(
                                    result,
                                    CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity
                                ) {
                                    self.known.remove(&id);
                                    if self.target == Some(id) {
                                        self.target = None;
                                    }
                                }
                            }
                            Ask::Goal(at) => {
                                self.bad_goals.insert(at, turn.now + 45 * turn.hz);
                                eprintln!("{}s march refused {:?} at {:?}", turn.world.seconds(), result, at);
                            }
                            Ask::Other => {}
                        }
                    }
                }
                Event::BuildingDestroyed { id, .. } => {
                    self.known.remove(id);
                    if self.target == Some(*id) {
                        self.target = None;
                    }
                }
                Event::UnderAttack { tile, .. } => {
                    if self.home.is_some_and(|h| near(h, *tile, 35)) {
                        self.home_hit = turn.now;
                        self.quiet_since = 0;
                    }
                }
                _ => {}
            }
        }
        self.bad_sites.retain(|(_, until)| *until > turn.now);
        self.bad_targets.retain(|_, until| *until > turn.now);
        self.bad_goals.retain(|_, until| *until > turn.now);
    }

    fn remember(&mut self, world: &World) {
        let mut visible = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            visible.insert(b.id());
            if self.bad_targets.get(&b.id()).is_some_and(|t| *t > world.tick() + 20 * u64::from(world.tick_hz())) {
                continue;
            }
            let f = b.footprint();
            self.known.insert(
                b.id(),
                Known {
                    owner: b.owner(),
                    kind: b.kind(),
                    at: TileCoord::new((f.min.x + f.max.x) / 2, (f.min.y + f.max.y) / 2),
                },
            );
        }
        let mine = world.my_units(None);
        self.known.retain(|id, k| {
            visible.contains(id) || !mine.iter().any(|u| near(u.tile(), k.at, 5))
        });
    }

    fn economy(&mut self, turn: &mut Turn<'_>, eco: &aoe_sdk::Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + hidden;
        let soldiers = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && !rules::unit_profile(u.kind()).naval)
            .count();
        let total = |kind| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let studying = |tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|r| r.tech == tech).is_some_and(|r| {
                r.building_kinds.iter().filter(|k| done(**k) > 0).count() >= r.building_count
            })
        };
        let age_wanted = match eco.age() {
            Age::Dark if count >= 19 => Some(Tech::FeudalAge),
            Age::Feudal if count >= 30 => Some(Tech::CastleAge),
            Age::Castle if count >= 75 && soldiers >= 25 => Some(Tech::ImperialAge),
            _ => None,
        };
        let age_ready = age_wanted.is_some_and(|tech| ready(tech));
        let saving = age_ready && !age_wanted.is_some_and(|tech| studying(tech));
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let mut busy = BTreeSet::new();

        self.stewards(turn, &buildings, saving, count, castle, age_wanted.is_some() && !age_ready);

        // Age money has first claim; only an empty Town Center starts the research.
        if let Some(tech) = age_wanted {
            let cost = rules::tech_cost(tech);
            let mut researched = false;
            if ready(tech) && !studying(tech) {
                for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
                    if town.state.production_queue.is_empty() && turn.pay(cost) {
                        self.send(turn, Order::Research { building: town.id(), tech }, Ask::Other);
                        researched = true;
                        break;
                    }
                }
            }
            if !researched && ready(tech) && !studying(tech) {
                turn.save(cost);
            }
        }

        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap: usize = match eco.age() {
            Age::Dark => 24,
            Age::Feudal => 38,
            _ => 180,
        };
        let mut wanted = cap.saturating_sub(count + queued);
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            if wanted == 0 {
                break;
            }
            let queue = town.state.production_queue.len();
            let reserve = if saving || (castle && count > 45) { 100 } else { 0 };
            let wood_lock = eco.age() == Age::Dark && count >= 12 && total(B::Barracks) == 0 && eco.stockpile().wood < 175;
            if !wood_lock && queue < 2 && turn.bank.food >= 50 + reserve && turn.pay(rules::unit_cost(U::Villager)) {
                self.send(turn, Order::Train { building: town.id(), kind: U::Villager }, Ask::Other);
                wanted -= 1;
            }
        }

        self.research(turn, eco, &buildings, count);

        // One placement per decision keeps the order rate low and never cancels a builder's work.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        // A missing age prerequisite outranks housing: never starve wood while saving for an
        // age that cannot start. These early orders also break a dark-age prerequisite deadlock.
        if eco.age() == Age::Dark && count >= 15 && !ready(Tech::FeudalAge) {
            if total(B::Barracks) == 0 {
                if self.build(turn, B::Barracks, home, 30, 3, &villagers, &mut busy) { return; }
                if eco.stockpile().wood < rules::building_cost(B::Barracks).wood { return; }
            }
            if total(B::MiningCamp) == 0
                && let Some(node) = world.nearest_resource(ResourceKind::Gold, home)
                && self.build(turn, B::MiningCamp, node.tile, 9, 2, &villagers, &mut busy) { return; }
        }
        let open_houses = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let makers = done(B::TownCenter) + done(B::Barracks) + done(B::ArcheryRange) + done(B::Stable);
        if eco.free_population() + 5 * (open_houses as u32) < 3 + 2 * (makers as u32) && open_houses < 5 {
            if self.build(turn, B::House, home, 22, 1, &villagers, &mut busy) { return; }
        }
        if total(B::TownCenter) == 0 {
            if self.build(turn, B::TownCenter, home, 35, 6, &villagers, &mut busy) { return; }
        }
        if total(B::LumberCamp) == 0 {
            if let Some(node) = world.nearest_resource(ResourceKind::Wood, home) {
                if self.build(turn, B::LumberCamp, node.tile, 8, 2, &villagers, &mut busy) { return; }
            }
        }
        if count >= 8 && total(B::Mill) == 0 {
            if self.build(turn, B::Mill, home, 12, 1, &villagers, &mut busy) { return; }
        }
        if (studying(Tech::FeudalAge) || eco.age() != Age::Dark || (count >= 16 && !ready(Tech::FeudalAge)))
            && total(B::MiningCamp) == 0
        {
            if let Some(node) = world.nearest_resource(ResourceKind::Gold, home) {
                if near(node.tile, home, 50) && self.build(turn, B::MiningCamp, node.tile, 7, 2, &villagers, &mut busy) { return; }
            }
        }
        if (studying(Tech::FeudalAge) || eco.age() != Age::Dark || (count >= 16 && !ready(Tech::FeudalAge)))
            && total(B::Barracks) == 0
        {
            if self.build(turn, B::Barracks, home, 26, 3, &villagers, &mut busy) { return; }
        }
        if eco.age() != Age::Dark && done(B::Barracks) > 0 {
            if total(B::ArcheryRange) < 2 {
                if self.build(turn, B::ArcheryRange, home, 28, 3, &villagers, &mut busy) { return; }
            }
            if count >= 20 && total(B::Blacksmith) == 0 {
                if self.build(turn, B::Blacksmith, home, 28, 2, &villagers, &mut busy) { return; }
            }
            if count >= 20 && total(B::Market) == 0 {
                if self.build(turn, B::Market, home, 30, 2, &villagers, &mut busy) { return; }
            }
        }
        if castle {
            if total(B::Stable) == 0 && world.civilisation().is_none_or(|c| c.building_available(B::Stable)) {
                if self.build(turn, B::Stable, home, 28, 3, &villagers, &mut busy) { return; }
            }
            if total(B::SiegeWorkshop) == 0 && soldiers >= 10 {
                if self.build(turn, B::SiegeWorkshop, home, 30, 3, &villagers, &mut busy) { return; }
            }
            if total(B::University) == 0 && count >= 55 {
                if self.build(turn, B::University, home, 32, 3, &villagers, &mut busy) { return; }
            }
            let towns = total(B::TownCenter);
            if towns < if count > 100 { 5 } else { 3 }
                && count >= 32
                && towns == done(B::TownCenter)
                && eco.stockpile().stone >= rules::building_cost(B::TownCenter).stone
            {
                let at = self.expansion(turn, home, &buildings);
                if self.build(turn, B::TownCenter, at, 18, 6, &villagers, &mut busy) { return; }
            }
            let military = total(B::Barracks) + total(B::ArcheryRange) + total(B::Stable);
            let wanted_military = (count / 10).clamp(5, 19);
            if military < wanted_military && turn.bank.wood >= 100 {
                let kinds = [B::ArcheryRange, B::Barracks, B::Stable];
                let kind = kinds[military % kinds.len()];
                if self.build(turn, kind, home, 34, 3, &villagers, &mut busy) { return; }
            }
        }
        // Direct farm backstop for poor starts and civilisations whose Steward neglects fields.
        if eco.age() != Age::Dark
            && eco.stockpile().food < 350
            && total(B::Farm) < count / 3 + 2
            && done(B::Mill) + done(B::TownCenter) > 0
            && world.civilisation().is_none_or(|c| c.building_available(B::Farm))
            && self.due("farmhelp", turn.now, 4 * turn.hz)
        {
            let at = buildings
                .iter()
                .find(|b| b.complete() && matches!(b.kind(), B::Mill | B::TownCenter))
                .map_or(home, Building::center);
            if self.build(turn, B::Farm, at, 12, 1, &villagers, &mut busy) { return; }
        }

        self.trade(turn, eco, &buildings, saving);
        self.train(turn, eco, &buildings, count, soldiers);
        self.hunt(turn, home, &villagers, &buildings, &mut busy);
        self.idle_hands(turn, home, &villagers, &buildings, &busy);
        self.shelter(turn, home, &buildings);
    }

    fn stewards(&mut self, turn: &mut Turn<'_>, buildings: &[Building], saving: bool, count: usize, castle: bool, needs_buildings: bool) {
        let s = turn.world.economy().map(|e| e.stockpile()).unwrap_or(turn.bank);
        let weights = if needs_buildings {
            [38, 54, 8, 0]
        } else if saving {
            [72, 20, 8, 0]
        } else if s.food < 250 && s.gold > 500 {
            [70, 22, 8, 0]
        } else if s.wood < 180 {
            [42, 48, 10, 0]
        } else if s.gold < 300 {
            [42, 25, 31, 2]
        } else {
            [50, 30, 18, 2]
        };
        let towns: Vec<&Building> = buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && count > 45 && count < 170;
                    if (report.weights != weights || report.training != training || report.cap != 100)
                        && self.due("steward_settings", turn.now, 3 * turn.hz)
                    {
                        self.send(turn, Order::StewardSettings { unit: seat.id, weights, cap: 100, training }, Ask::Other);
                    }
                }
            }
        }
        let empty: Vec<&&Building> = towns.iter().filter(|t| !t.garrison().iter().any(|g| g.kind == U::Steward)).collect();
        let roaming = turn.world.my_units(Some(U::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle()) {
            if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), steward.tile())) {
                if self.due("seat", turn.now, 5 * turn.hz) {
                    self.send(turn, Order::Garrison { unit: steward.id(), building: town.id() }, Ask::Other);
                }
            }
        }
        let queued = buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if castle && !empty.is_empty() && roaming.is_empty() && !queued && !saving && count >= 40 {
            let cost = rules::unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    self.send(turn, Order::Train { building: town.id(), kind: U::Steward }, Ask::Other);
                } else {
                    // Trade and military queues below see this reservation and cannot eat it.
                    turn.save(cost);
                }
            }
        }
    }

    fn expansion(&self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) -> TileCoord {
        let towns: Vec<TileCoord> = buildings.iter().filter(|b| b.kind() == B::TownCenter).map(Building::center).collect();
        turn.world
            .resources_in(Some(ResourceKind::Gold), around(home, 50))
            .into_iter()
            .chain(turn.world.resources_in(Some(ResourceKind::Wood), around(home, 36)))
            .filter(|n| towns.iter().all(|t| !near(*t, n.tile, 18)))
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map_or(home, |n| n.tile)
    }

    fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
            || rules::building_required_age(kind) > turn.world.economy().map(|e| e.age()).unwrap_or(Age::Dark)
        {
            return false;
        }
        let cost = rules::building_cost(kind);
        let b = turn.bank;
        if b.food < cost.food || b.wood < cost.wood || b.gold < cost.gold || b.stone < cost.stone {
            turn.save(cost);
            return false;
        }
        let avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(at, _)| *at).collect();
        let mut origin = turn.world.find_build_site(kind, at, radius, 1, &avoid);
        if origin.is_none() && radius < 50 {
            origin = turn.world.find_build_site(kind, at, 60, 0, &avoid);
        }
        let Some(origin) = origin else {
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
        if builders.is_empty() || !turn.pay(cost) {
            return false;
        }
        self.no_site.insert(kind, turn.now + 3 * turn.hz);
        self.send(turn, Order::Build { builders, kind, origin }, Ask::Site(kind, origin));
        true
    }

    fn finish_foundations(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if !self.due("foundations", turn.now, 12 * turn.hz) {
            return;
        }
        let mut progress = BTreeMap::new();
        for b in buildings.iter().filter(|b| !b.complete()) {
            let p = b.state.progress_permille;
            progress.insert(b.id(), p);
            if self.progress.get(&b.id()) != Some(&p) {
                continue;
            }
            let mut builders = Vec::new();
            for _ in 0..if b.kind() == B::TownCenter { 4 } else { 2 } {
                if let Some(v) = free_hand(villagers, b.center(), busy) {
                    busy.insert(v.id());
                    builders.push(v.id());
                }
            }
            if !builders.is_empty() {
                self.send(turn, Order::Construct { builders, building: b.id() }, Ask::Other);
            }
        }
        self.progress = progress;
    }

    fn train(&mut self, turn: &mut Turn<'_>, eco: &aoe_sdk::Economy, buildings: &[Building], count: usize, soldiers: usize) {
        let known: Vec<Tech> = eco.researched().collect();
        let rams = turn.world.my_units(None).iter().filter(|u| rules::unit_profile(u.kind()).siege).count();
        let ram_wanted = (4 + soldiers / 35).min(12);
        let army_cap = (40 + count * 2).min(360);
        if soldiers >= army_cap && !(self.home_hit > 0 && turn.now < self.home_hit + 15 * turn.hz && soldiers < army_cap + 20) {
            return;
        }
        let recent: Vec<(U, u32)> = self.seen.iter().map(|(k, (n, _))| (*k, *n)).collect();
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| {
            b.complete() && matches!(b.kind(), B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop)
        }).collect();
        makers.sort_by_key(|b| (b.state.production_queue.len(), b.id()));
        for b in makers {
            if b.state.production_queue.len() >= 2 {
                continue;
            }
            let options = turn.world.civilisation().map_or_else(
                || rules::training_options(b.kind(), eco.age(), &known),
                |c| c.training_options(b.kind(), eco.age(), &known),
            );
            let mut best: Option<(U, i64)> = None;
            for kind in options {
                let p = rules::unit_profile(kind);
                if p.naval || p.line == U::Scout || (!p.armed && !p.siege) {
                    continue;
                }
                if b.kind() == B::SiegeWorkshop && p.siege && rams >= ram_wanted && kind == U::BatteringRam {
                    continue;
                }
                let mut score = 10_i64;
                for (foe, n) in &recent {
                    score += i64::from(*n) * (1
                        + 4 * i64::from(rules::unit_counter_bonus(kind, *foe))
                        - 3 * i64::from(rules::unit_counter_bonus(*foe, kind)));
                }
                // Without information, retain each building's natural role and add siege value.
                if p.siege {
                    score += if rams < ram_wanted { 80 } else { -30 };
                }
                if best.is_none_or(|(_, old)| score > old) {
                    best = Some((kind, score));
                }
            }
            let Some((kind, _)) = best else { continue };
            let cost = rules::unit_cost(kind);
            if eco.state.food_upkeep_shortage && soldiers > 35 && !rules::unit_profile(kind).siege {
                continue;
            }
            if count < 45 && turn.bank.food < cost.food + 60 {
                continue;
            }
            if turn.pay(cost) {
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other);
            } else if b.kind() == B::SiegeWorkshop {
                turn.save(cost);
            }
        }
    }

    fn research(&mut self, turn: &mut Turn<'_>, eco: &aoe_sdk::Economy, buildings: &[Building], count: usize) {
        const WANTED: &[Tech] = &[
            Tech::DoubleBitAxe, Tech::Fletching, Tech::HorseCollar, Tech::GoldMining,
            Tech::Wheelbarrow, Tech::Forging, Tech::ScaleMailArmor, Tech::PaddedArcherArmor,
            Tech::Crossbowman, Tech::Bloodlines, Tech::BowSaw, Tech::HeavyPlow,
            Tech::BodkinArrow, Tech::IronCasting, Tech::ChainMailArmor, Tech::HandCart,
            Tech::GoldShaftMining, Tech::Arbalester, Tech::Cavalier, Tech::CappedRam,
            Tech::CropRotation, Tech::TwoHandedSwordsman, Tech::Halberdier, Tech::SiegeRam,
        ];
        if eco.age() == Age::Dark || !self.due("research", turn.now, 5 * turn.hz) {
            return;
        }
        let table = rules::technologies();
        for &tech in WANTED {
            if count < 18 || eco.has_researched(tech) || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech)) {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else { continue };
            if row.age > eco.age() || row.prerequisite.is_some_and(|p| !eco.has_researched(p))
                || turn.world.civilisation().is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech))
            {
                continue;
            }
            let Some(place) = buildings.iter().find(|b| b.kind() == row.building && b.complete() && b.state.production_queue.len() < 2) else { continue };
            if turn.pay(rules::tech_cost(tech)) {
                self.send(turn, Order::Research { building: place.id(), tech }, Ask::Other);
                break;
            }
        }
    }

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &aoe_sdk::Economy, buildings: &[Building], saving: bool) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else { return };
        if !self.due("market", turn.now, 2 * turn.hz) {
            return;
        }
        let s = turn.bank;
        let order = if s.gold > 350 && s.food < if saving { 900 } else { 350 } {
            Some(Order::MarketBuy { building: market.id(), resource: TradeResource::Food })
        } else if s.stone > 650 {
            Some(Order::MarketSell { building: market.id(), resource: TradeResource::Stone })
        } else if s.wood > 1100 {
            Some(Order::MarketSell { building: market.id(), resource: TradeResource::Wood })
        } else if s.gold > 700 && s.wood < 180 {
            Some(Order::MarketBuy { building: market.id(), resource: TradeResource::Wood })
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other);
        }
    }

    fn hunt(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if turn.world.seconds() > 1500 || !self.due("hunt", turn.now, 5 * turn.hz) {
            return;
        }
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let animals: Vec<_> = turn.world.animals().into_iter().filter(|a| {
            let at = a.position.tile_floor();
            a.food_remaining > 0 && near(at, home, 20)
                && ((a.kind == AnimalKind::Sheep && (a.owner.is_none() || a.owner == turn.world.me()))
                    || (a.hp == 0 && a.kind != AnimalKind::Wolf)
                    || (matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer) && villagers.len() >= 10))
        }).collect();
        let Some(prey) = animals.iter().min_by_key(|a| (i64::from(a.hp > 0) * 300 + distance_squared(a.position.tile_floor(), home), a.id)) else { return };
        let hunting = villagers.iter().filter(|v| v.state.hunt_target == Some(prey.id)).count();
        let size = if prey.kind == AnimalKind::Boar && prey.hp > 0 { 6 } else if seated { 3 } else { 5 };
        if hunting >= size {
            return;
        }
        let mut party: Vec<&Unit> = villagers.iter().filter(|v| {
            !busy.contains(&v.id()) && v.state.hunt_target.is_none()
                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding | UnitTask::Farming)
                && v.state.gathering != Some(ResourceKind::Wood)
                && v.state.carried.is_none_or(|c| c.amount < 4)
                && near(v.tile(), home, 24)
        }).collect();
        party.sort_by_key(|v| (distance_squared(v.tile(), prey.position.tile_floor()), v.id()));
        let units: Vec<EntityId> = party.into_iter().take(size - hunting).map(Unit::id).collect();
        if !units.is_empty() {
            busy.extend(units.iter().copied());
            self.send(turn, Order::Hunt { units, animal: prey.id }, Ask::Other);
        }
    }

    fn idle_hands(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit], buildings: &[Building], busy: &BTreeSet<EntityId>) {
        if !self.due("idle", turn.now, 8 * turn.hz) {
            return;
        }
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        for v in villagers {
            if v.idle() { self.idle_since.entry(v.id()).or_insert(turn.now); } else { self.idle_since.remove(&v.id()); }
        }
        let patience = if seated { 40 * turn.hz } else { 0 };
        let now = turn.now;
        let idle: Vec<Unit> = villagers.iter().filter(|v| {
            v.idle() && !busy.contains(&v.id()) && self.idle_since.get(&v.id()).is_some_and(|t| now >= *t + patience)
        }).take(10).copied().collect();
        for (i, v) in idle.iter().enumerate() {
            let kind = match i % 4 { 0 | 1 => ResourceKind::Food, 2 => ResourceKind::Wood, _ => ResourceKind::Gold };
            let node = [kind, ResourceKind::Food, ResourceKind::Wood].into_iter().find_map(|kind| {
                turn.world.resources_in(Some(kind), around(v.tile(), 35)).into_iter()
                    .filter(|n| !turn.world.known_water(n.tile))
                    .min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id))
            });
            if let Some(node) = node {
                self.send(turn, Order::Gather { unit: v.id(), resource: node.id }, Ask::Other);
            } else if near(v.tile(), home, 30) {
                let node = turn.world.nearest_resource(ResourceKind::Food, home);
                if let Some(node) = node {
                    self.send(turn, Order::Gather { unit: v.id(), resource: node.id }, Ask::Other);
                }
            }
        }
    }

    fn shelter(&mut self, turn: &mut Turn<'_>, home: TileCoord, buildings: &[Building]) {
        let raiders = turn.world.visible_enemies().iter().filter(|e| e.is_military() && near(e.tile(), home, 18)).count();
        let town = buildings.iter().find(|b| b.kind() == B::TownCenter && b.complete() && near(b.center(), home, 5));
        let Some(town) = town else { return };
        if raiders > 0 {
            self.quiet_since = 0;
            if !self.belled && self.due("bell", turn.now, 8 * turn.hz) {
                self.belled = true;
                self.send(turn, Order::TownBell { building: town.id() }, Ask::Other);
            }
        } else {
            if self.quiet_since == 0 { self.quiet_since = turn.now; }
            if self.belled && turn.now > self.quiet_since + 12 * turn.hz && self.due("work", turn.now, 5 * turn.hz) {
                self.send(turn, Order::BackToWork { building: town.id() }, Ask::Other);
                self.belled = false;
            }
        }
    }

    fn war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let soldiers: Vec<Unit> = world.my_units(None).into_iter().filter(|u| {
            u.is_military() && { let p = rules::unit_profile(u.kind()); !p.naval && p.line != U::Scout }
        }).collect();
        let alive: BTreeSet<EntityId> = soldiers.iter().map(Unit::id).collect();
        self.front.retain(|id| alive.contains(id));
        self.march_sent.retain(|id, _| alive.contains(id));
        let enemies = world.visible_enemies();
        self.scout(turn, home);

        let holdings: Vec<TileCoord> = world.my_buildings(None).iter().map(Building::center).collect();
        let raiders: Vec<Unit> = enemies.iter().filter(|e| {
            e.is_military() && (near(e.tile(), home, 24) || holdings.iter().any(|h| near(e.tile(), *h, 12)))
        }).take(80).copied().collect();
        if !raiders.is_empty() && !soldiers.is_empty() {
            let defenders: Vec<Unit> = soldiers.iter().filter(|u| !self.front.contains(&u.id()) || self.front.is_empty()).copied().collect();
            if !self.front.is_empty() && defenders.len() < raiders.len().saturating_mul(2) {
                self.front.clear();
                self.target = None;
            }
            let defenders: Vec<Unit> = soldiers.iter().filter(|u| !self.front.contains(&u.id()) || self.front.is_empty()).copied().collect();
            self.attack_near(turn, &defenders, &raiders, home);
        }

        let castle = world.economy().is_some_and(|e| matches!(e.age(), Age::Castle | Age::Imperial));
        if self.front.is_empty() {
            let need = 42;
            if castle && (soldiers.len() >= need || (world.seconds() > 3000 && soldiers.len() >= 26)) && raiders.is_empty() {
                let mut sorted = soldiers.clone();
                sorted.sort_by_key(|u| (distance_squared(u.tile(), home), u.id()));
                let guard = (soldiers.len() / 4).clamp(12, 30);
                self.front = sorted.into_iter().skip(guard).map(|u| u.id()).collect();
                self.victim = None;
                self.target = None;
                eprintln!("{}s flood launches with {}", world.seconds(), self.front.len());
            }
        } else {
            // Reinforce with everybody except the twelve nearest home defenders.
            let mut sorted = soldiers.clone();
            sorted.sort_by_key(|u| (distance_squared(u.tile(), home), u.id()));
            self.front.extend(sorted.into_iter().skip(12).map(|u| u.id()));
        }
        let front: Vec<Unit> = soldiers.iter().filter(|u| self.front.contains(&u.id())).copied().collect();
        let reserve: Vec<Unit> = soldiers.iter().filter(|u| !self.front.contains(&u.id())).copied().collect();
        if raiders.is_empty() && !reserve.is_empty() {
            let post = self.standable(world, toward(home, self.goal(home).unwrap_or(home), 8));
            self.march(turn, &reserve, post, 8 * turn.hz);
        }
        if front.len() < 6 && !self.front.is_empty() {
            self.front.clear();
            self.target = None;
            return;
        }
        if front.is_empty() {
            return;
        }
        let center = mean(&front);
        let close: Vec<Unit> = enemies.iter().filter(|e| near(e.tile(), center, 17)).copied().collect();
        if !close.is_empty() {
            self.attack_near(turn, &front, &close, center);
        }
        self.pick_victim(center, home);
        if self.target.is_none() || self.target.is_some_and(|id| !self.known.contains_key(&id) || self.bad_targets.contains_key(&id)) {
            self.target = self.choose(center);
        }
        if let Some(id) = self.target {
            let Some(k) = self.known.get(&id).copied() else { return };
            let shown = world.building(id).is_some_and(|b| b.visible);
            let fighting = close.iter().any(|e| e.is_military());
            if fighting {
                // The attack orders above own the army until the defenders are dead.
            } else if shown && near(center, k.at, 13) {
                if self.due("siege", turn.now, 3 * turn.hz) {
                    self.strike(turn, &front, id);
                }
            } else {
                let destination = self.standable(world, k.at);
                let destination = self.reach(turn, center, destination, k.at);
                self.march(turn, &front, destination, 7 * turn.hz);
            }
        } else {
            self.search(turn, home, &front, center);
        }
        if self.due("look", turn.now, 3 * turn.hz) {
            let scout = world.my_units(None).iter().find(|u| rules::unit_profile(u.kind()).line == U::Scout).map(Unit::tile);
            let view = if world.seconds() % 15 < 6 { scout.unwrap_or(center) } else if world.seconds() % 15 < 10 { home } else { center };
            turn.orders.focus_view(Some(view));
        }
    }

    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known.values().map(|k| k.at).min_by_key(|at| distance_squared(*at, from))
    }

    fn pick_victim(&mut self, from: TileCoord, home: TileCoord) {
        if let Some(v) = self.victim {
            if self.known.iter().any(|(id, k)| {
                k.owner == v && !harmless(k.kind) && !self.bad_targets.contains_key(id)
            }) {
                return;
            }
            self.victim = None;
            self.target = None;
        }
        self.victim = self.known.iter().filter(|(id, k)| !harmless(k.kind) && !self.bad_targets.contains_key(*id))
            .map(|(_, k)| (distance_squared(k.at, from) + distance_squared(k.at, home) / 2, k.owner))
            .min_by_key(|(d, owner)| (*d, *owner)).map(|(_, owner)| owner);
        if self.victim.is_none() {
            self.victim = self.known.values().map(|k| k.owner).min();
        }
    }

    fn choose(&self, from: TileCoord) -> Option<EntityId> {
        self.known.iter().filter(|(id, k)| {
            Some(k.owner) == self.victim && !self.bad_targets.contains_key(*id) && !k.kind.is_wall() && !k.kind.is_gate() && !matches!(k.kind, B::Road | B::Bridge)
        }).min_by_key(|(id, k)| {
            let mut score = distance_squared(k.at, from) as i64;
            score += match k.kind {
                B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop | B::Dock => -100_000,
                B::TownCenter => -120_000,
                B::Castle | B::WatchTower | B::GuardTower | B::Keep => 30_000,
                B::Farm | B::FishTrap => 50_000,
                _ => 0,
            };
            if self.target == Some(**id) { score -= 5000; }
            (score, **id)
        }).map(|(id, _)| *id)
    }

    fn attack_near(&mut self, turn: &mut Turn<'_>, units: &[Unit], enemies: &[Unit], from: TileCoord) {
        if units.is_empty() || enemies.is_empty() || !self.due("fight", turn.now, 3 * turn.hz) {
            return;
        }
        let armed: Vec<Unit> = enemies.iter().filter(|e| e.is_military()).copied().collect();
        let targets = if armed.is_empty() { enemies } else { &armed };
        let Some(target) = targets.iter().min_by_key(|e| {
            (if e.is_military() { 0 } else { 100_000 } + distance_squared(e.tile(), from), e.state.hp, e.id())
        }) else { return };
        self.strike(turn, units, target.id());
    }

    fn strike(&mut self, turn: &mut Turn<'_>, units: &[Unit], target: EntityId) {
        for part in units.chunks(50) {
            let ids: Vec<EntityId> = part.iter().map(Unit::id).collect();
            self.send(turn, Order::AttackSelection { units: ids, target }, Ask::Target(target));
        }
    }

    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, wait: u64) {
        // Cooldowns belong to units, not to the whole AI: a reserve order must never postpone
        // the field army. Only nearby soldiers share a formation and its centroid.
        let mut parties: BTreeMap<(i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, 4) {
                continue;
            }
            let fresh = self.march_sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 3) && turn.now < *at + wait
            });
            if fresh {
                continue;
            }
            self.march_sent.insert(u.id(), (to, turn.now));
            parties.entry((u.tile().x.div_euclid(20), u.tile().y.div_euclid(20))).or_default().push(u.id());
        }
        for ids in parties.into_values().take(16) {
            for part in ids.chunks(50) {
                self.send(turn, Order::FormationMove {
                    units: part.to_vec(), formation: Formation::Box, to,
                    queued: false, attack_move: true,
                }, Ask::Goal(to));
            }
        }
    }

    fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord, goal: TileCoord) -> TileCoord {
        if turn.world.land_known(from) && !turn.world.land_reachable(from, to) {
            if let Some(edge) = turn.world.land_frontier(from, goal) {
                return self.standable(turn.world, edge);
            }
        }
        to
    }

    fn search(&mut self, turn: &mut Turn<'_>, home: TileCoord, units: &[Unit], center: TileCoord) {
        if !self.due("search", turn.now, 12 * turn.hz) {
            return;
        }
        let (w, h) = turn.world.map_size();
        let arrived = self.search_goal.is_some_and(|(at, until)| near(center, at, 14) || turn.now > until);
        if arrived || self.search_goal.is_none() {
            self.search += usize::from(arrived);
            let index = self.search;
            let at = if index == 0 {
                TileCoord::new(w - 1 - home.x, h - 1 - home.y)
            } else {
                let n = (index - 1) as i32;
                TileCoord::new((2 * (n % 5) + 1) * w / 10, (2 * ((n / 5) % 5) + 1) * h / 10)
            };
            let at = self.standable(turn.world, at);
            self.search_goal = Some((at, turn.now + 100 * turn.hz));
            eprintln!("{}s search {} from {:?} to {:?}", turn.world.seconds(), index, center, at);
        }
        if let Some((goal, _)) = self.search_goal {
            let to = self.reach(turn, center, self.standable(turn.world, toward(center, goal, 30)), goal);
            self.march(turn, units, to, 8 * turn.hz);
            turn.orders.focus_view(Some(center));
        }
    }

    fn scout(&mut self, turn: &mut Turn<'_>, _home: TileCoord) {
        if !self.due("scout", turn.now, 8 * turn.hz) {
            return;
        }
        for scout in turn.world.my_units(None).into_iter().filter(|u| {
            let p = rules::unit_profile(u.kind());
            p.line == U::Scout && !p.naval
        }).take(4) {
            if !scout.state.auto_scout {
                self.send(turn, Order::AutoScout { unit: scout.id(), enabled: true }, Ask::Other);
            }
        }
    }

    fn front_center(&self, world: &World) -> Option<TileCoord> {
        let units: Vec<Unit> = world.my_units(None).into_iter().filter(|u| self.front.contains(&u.id())).collect();
        (!units.is_empty()).then(|| mean(&units))
    }

    fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        for ring in 0..8_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs().max(dy.abs()) != ring { continue; }
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if world.passable(at) == Some(true)
                        && !self.bad_goals.keys().any(|b| near(*b, at, 1))
                        && world.resources_in(None, around(at, 0)).is_empty()
                        && !world.my_buildings(None).iter().any(|b| b.footprint().contains(at))
                    {
                        return at;
                    }
                }
            }
        }
        tile
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Road | B::Bridge | B::FishTrap)
}

fn free_hand<'a>(villagers: &'a [Unit], at: TileCoord, busy: &BTreeSet<EntityId>) -> Option<&'a Unit> {
    villagers.iter().filter(|v| !busy.contains(&v.id()) && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding))
        .min_by_key(|v| {
            let extra = if v.idle() { 0 } else if v.state.task == UnitTask::Farming { 600 } else if v.state.gathering == Some(ResourceKind::Wood) { 80 } else { 160 };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| (x + i64::from(u.tile().x), y + i64::from(u.tile().y)));
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

fn around(at: TileCoord, radius: i32) -> aoe_sdk::TileRect {
    aoe_sdk::TileRect::new(TileCoord::new(at.x - radius, at.y - radius), TileCoord::new(at.x + radius + 1, at.y + radius + 1))
}

fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}

fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let d = (distance_squared(from, to) as f64).sqrt().max(1.0);
    let p = f64::from(steps) / d;
    TileCoord::new(from.x + (f64::from(to.x - from.x) * p).round() as i32, from.y + (f64::from(to.y - from.y) * p).round() as i32)
}
