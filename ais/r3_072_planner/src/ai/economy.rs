//! Execution of the agenda: reservations, builders, production, Steward shares and trade.
use super::plan::{Act, Goal};
use super::{Ai, Pending, Turn, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind,
    Tech, TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq)]
enum Step { Bought, Waiting, Skip }

pub(crate) fn area(at: TileCoord, radius: i32) -> aoe_sdk::TileRect {
    aoe_sdk::TileRect::new(
        TileCoord::new(at.x - radius, at.y - radius),
        TileCoord::new(at.x + radius + 1, at.y + radius + 1),
    )
}

impl Ai {
    pub(crate) fn run_economy(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let Some(home) = self.home else { return };
        let buildings = turn.world.my_buildings(None);
        let villagers = turn.world.my_units(Some(U::Villager));
        let hidden = buildings.iter().flat_map(|b| b.garrison()).filter(|g| g.kind == U::Villager).count();
        let soldiers = turn.world.my_units(None).iter().filter(|u| u.is_military()).count();
        self.survey(turn, eco, home, villagers.len() + hidden, soldiers);
        self.shelter(turn, home, &buildings);
        self.steward(turn, eco, &buildings, villagers.len());
        let mut busy = BTreeSet::new();
        self.recover_farms(turn, &villagers, &buildings, &mut busy);
        self.assign_idle(turn, eco, home, &villagers, &buildings, &mut busy);
        let count = villagers.len() + hidden;
        let goals = self.agenda(turn, eco, home, &buildings, count, soldiers);
        self.execute(turn, eco, home, &buildings, &villagers, goals, &mut busy);
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        self.trade(turn, eco, &buildings);
        self.rebalance(turn, eco, home, &villagers);
        self.herd_sheep(turn, home);
    }

    /// Walk the agenda in priority/deadline order. A goal which merely lacks resources
    /// reserves its whole price; an impossible goal reserves nothing and does not deadlock the town.
    fn execute(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord,
               buildings: &[Building], villagers: &[Unit], goals: Vec<Goal>, busy: &mut BTreeSet<EntityId>) {
        let age_goal = goals.iter().find(|g| matches!(g.act, Act::Age(_)));
        let age_queue_busy = age_goal.is_some() && buildings.iter().any(|b| b.kind() == B::TownCenter && !b.state.production_queue.is_empty());
        let age_near = age_goal.is_some_and(|g| match g.act {
            Act::Age(Tech::FeudalAge) => eco.stockpile().food >= 400,
            Act::Age(Tech::CastleAge) => eco.stockpile().food >= 650,
            _ => eco.stockpile().food >= 700,
        });
        let age_pending = age_goal.is_some() && (age_queue_busy || age_near);
        for goal in goals {
            let step = match goal.act {
                Act::Villagers if age_pending => Step::Skip,
                Act::Villagers => self.raise_villagers(turn, eco, buildings),
                Act::Army => self.train_army(turn, eco, buildings),
                Act::Age(tech) => self.research(turn, buildings, tech),
                Act::Study(tech) => self.research(turn, buildings, tech),
                Act::Build { kind, at, reach, hands } => self.build(turn, eco, kind, at, reach, hands, villagers, busy),
                Act::Field => {
                    let drops: Vec<_> = buildings.iter().filter(|b| b.complete() && matches!(b.kind(), B::Mill | B::TownCenter)).collect();
                    if drops.is_empty() { Step::Skip } else {
                        let at = drops[(turn.world.seconds() as usize / 7) % drops.len()].center();
                        self.build(turn, eco, B::Farm, at, 10, 1, villagers, busy)
                    }
                }
                Act::Boat => self.launch_boat(turn, buildings),
                Act::Steward => self.hire_steward(turn, buildings),
            };
            match step {
                Step::Bought | Step::Skip => {}
                Step::Waiting => turn.save(goal.cost),
            }
        }
        let _ = home;
    }

    fn raise_villagers(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building]) -> Step {
        let mut any = false;
        let mut waiting = false;
        let mut room = eco.free_population() as usize;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            let deep = usize::from(turn.bank.food > 350);
            if queue > deep { continue; }
            any = true;
            if room == 0 { return Step::Skip; }
            let cost = turn.unit_cost(U::Villager);
            if turn.pay(cost) {
                room -= 1;
                self.send(turn, Order::Train { building: town.id(), kind: U::Villager }, Pending::Other);
            } else {
                waiting = true;
            }
        }
        if waiting { Step::Waiting } else if any { Step::Bought } else { Step::Skip }
    }

    fn research(&mut self, turn: &mut Turn<'_>, buildings: &[Building], tech: Tech) -> Step {
        let table = turn.world.civilisation().map_or_else(rules::technologies, |c| c.technologies().to_vec());
        let Some(row) = table.iter().find(|r| r.tech == tech) else { return Step::Skip };
        let Some(building) = buildings.iter().filter(|b| b.complete() && b.kind() == row.building)
            .min_by_key(|b| b.state.production_queue.len()) else { return Step::Skip };
        let allowed = usize::from(building.kind() != B::TownCenter);
        if building.state.production_queue.len() > allowed { return Step::Skip; }
        let cost = turn.tech_cost(tech);
        if !turn.pay(cost) { return Step::Waiting; }
        self.send(turn, Order::Research { building: building.id(), tech }, Pending::Study(tech));
        Step::Bought
    }

    #[allow(clippy::too_many_arguments)]
    fn build(&mut self, turn: &mut Turn<'_>, eco: &Economy, kind: B, at: TileCoord,
             reach: i32, hands: usize, villagers: &[Unit], busy: &mut BTreeSet<EntityId>) -> Step {
        if rules::building_required_age(kind) > eco.age()
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
            || rules::building_requires(kind).is_some_and(|req| !turn.world.my_complete_buildings(Some(req)).iter().any(|b| b.complete()))
        {
            return Step::Skip;
        }
        if self.pending.values().any(|p| matches!(p, Pending::Site(k, _) if *k == kind))
            || turn.world.my_buildings(Some(kind)).iter().any(|b| !b.complete() && near(b.center(), at, reach.max(12)))
        {
            return Step::Skip;
        }
        let cost = turn.building_cost(kind);
        if !turn.has(cost) { return Step::Waiting; }
        let avoided: Vec<_> = self.refused_sites.iter().map(|(at, _)| *at).collect();
        let Some(site) = [reach, reach + 10, reach + 22].into_iter()
            .find_map(|r| turn.world.find_build_site(kind, at, r, 1, &avoided)) else { return Step::Skip };
        let mut candidates: Vec<_> = villagers.iter().filter(|v| {
            !busy.contains(&v.id()) && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                && self.worker_next.get(&v.id()).is_none_or(|next| *next <= turn.now)
        }).collect();
        candidates.sort_by_key(|v| (distance_squared(v.tile(), site), v.id()));
        let wanted = hands.min(villagers.len().saturating_sub(1)).max(1);
        let builders: Vec<_> = candidates.into_iter().take(wanted).map(Unit::id).collect();
        if builders.is_empty() { return Step::Skip; }
        if !turn.pay(cost) { return Step::Waiting; }
        busy.extend(builders.iter().copied());
        for id in &builders { self.worker_next.insert(*id, turn.now + 20 * turn.hz); }
        self.send(turn, Order::Build { builders: builders.clone(), kind, origin: site }, Pending::Site(kind, site));
        Step::Bought
    }

    fn launch_boat(&mut self, turn: &mut Turn<'_>, buildings: &[Building]) -> Step {
        let mut waiting = false;
        let mut any = false;
        for dock in buildings.iter().filter(|b| b.kind() == B::Dock && b.complete() && b.state.production_queue.is_empty()) {
            any = true;
            let cost = turn.unit_cost(U::FishingShip);
            if turn.pay(cost) {
                self.send(turn, Order::Train { building: dock.id(), kind: U::FishingShip }, Pending::Other);
            } else {
                waiting = true;
            }
        }
        if waiting { Step::Waiting } else if any { Step::Bought } else { Step::Skip }
    }

    fn hire_steward(&mut self, turn: &mut Turn<'_>, buildings: &[Building]) -> Step {
        let Some(town) = buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()
            && !b.garrison().iter().any(|g| g.kind == U::Steward))
            .min_by_key(|b| b.state.production_queue.len()) else { return Step::Skip };
        if !town.state.production_queue.is_empty() { return Step::Skip; }
        let cost = turn.unit_cost(U::Steward);
        if !turn.pay(cost) { return Step::Waiting; }
        self.send(turn, Order::Train { building: town.id(), kind: U::Steward }, Pending::Other);
        Step::Bought
    }

    fn options(&self, turn: &Turn<'_>, building: B, age: Age) -> Vec<U> {
        turn.world.civilisation().map_or_else(
            || rules::training_options(building, age, &turn.researched),
            |c| c.training_options(building, age, &turn.researched),
        )
    }

    fn train_army(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building]) -> Step {
        let world = turn.world;
        let age = eco.age();
        let stock = eco.stockpile();
        let mut lines = BTreeMap::<u16, usize>::new();
        let mut soldiers = 0;
        for kind in world.my_units(None).iter().filter(|u| u.is_military()).map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()).filter(|k| !matches!(*k, U::Villager | U::Steward)))
        {
            soldiers += 1;
            *lines.entry(rules::unit_profile(kind).line as u16).or_default() += 1;
        }
        if soldiers >= self.plan.army_goal && stock.food < 1500 { return Step::Skip; }
        let of = |lines: &BTreeMap<u16, usize>, line: U| lines.get(&(line as u16)).copied().unwrap_or(0);
        let mounted = self.known.values().any(|k| k.kind == B::Stable && self.home.is_some_and(|h| near(k.at, h, 85)))
            || world.visible_enemies().iter().any(|e| e.is_military() && matches!(rules::unit_profile(e.kind()).line, U::Knight | U::Scout));
        let mut makers: Vec<_> = buildings.iter().filter(|b| b.complete() && matches!(b.kind(),
            B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop)).collect();
        makers.sort_by_key(|b| (b.state.production_queue.len(), if mounted && b.kind() == B::Barracks { 0 } else { 1 }, b.id()));
        // Standing soldiers eat before new orders spend the last of the larder.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(250));
        let mut room = eco.free_population() as usize;
        let mut any = false;
        let mut waiting = false;
        for b in makers {
            let queue = b.state.production_queue.len();
            let deep = if turn.bank.food > 1400 && turn.bank.gold > 700 { 4 } else { 1 };
            if queue > deep || room == 0 { continue; }
            let options = self.options(turn, b.kind(), age);
            let pick = |line: U| options.iter().copied().find(|k| rules::unit_profile(*k).line == line);
            let kind = match b.kind() {
                B::SiegeWorkshop if of(&lines, U::BatteringRam) < (soldiers / 25 + 1).min(6) && soldiers >= 16 => {
                    pick(U::BatteringRam).or_else(|| options.iter().copied().find(|k| rules::unit_profile(*k).siege))
                }
                B::Stable => pick(U::Knight).or_else(|| options.iter().copied().find(|k| {
                    *k != U::Scout && rules::unit_profile(*k).armed && turn.unit_cost(*k).gold == 0
                })),
                B::ArcheryRange if turn.bank.gold < 45 => pick(U::Skirmisher).or_else(|| pick(U::Archer)),
                B::ArcheryRange => pick(U::Archer).or_else(|| pick(U::Skirmisher)),
                B::Barracks if mounted && of(&lines, U::Spearman) < (soldiers / 3 + 5).min(40) => pick(U::Spearman).or_else(|| pick(U::Militia)),
                B::Barracks if age >= Age::Castle && of(&lines, U::Spearman) + of(&lines, U::Militia) < soldiers / 4 => {
                    if mounted { pick(U::Spearman).or_else(|| pick(U::Militia)) } else { pick(U::Militia).or_else(|| pick(U::Spearman)) }
                }
                B::Barracks if stock.food > 1800 || self.plan.threat >= 3 => pick(U::Militia).or_else(|| pick(U::Spearman)),
                _ => None,
            };
            let Some(kind) = kind else { continue };
            any = true;
            let cost = turn.unit_cost(kind);
            if turn.pay(cost) {
                room -= 1;
                *lines.entry(rules::unit_profile(kind).line as u16).or_default() += 1;
                soldiers += 1;
                self.send(turn, Order::Train { building: b.id(), kind }, Pending::Other);
            } else {
                waiting = true;
            }
        }
        if waiting { Step::Waiting } else if any { Step::Bought } else { Step::Skip }
    }

    fn steward(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], workers: usize) {
        if !self.due("steward settings", turn.now, 4 * turn.hz) { return; }
        let s = eco.stockpile();
        let mut weights = match eco.age() {
            Age::Dark => [62, 38, 0, 0],
            Age::Feudal => [42, 32, 21, 5],
            _ => [34, 30, 31, 5],
        };
        if s.food > 2200 { weights[0] = 12; weights[2] += 20; }
        if s.food < 160 || (s.food < 500 && eco.state.recent_deliveries[0] < workers as u64 * 2) {
            weights = [68, 27, 5, 0];
        } else if s.wood < 180 && eco.state.recent_deliveries[1] < workers as u64 * 2 {
            weights = [30, 65, 5, 0];
        }
        if s.gold > 1800 { weights[2] = 8; weights[0] += 12; weights[1] += 10; }
        if s.stone > 350 { weights[3] = 0; weights[1] += 5; }
        let total = |kind| buildings.iter().filter(|b| b.kind() == kind).count();
        let producer_missing = (eco.age() == Age::Dark && workers >= 13 && total(B::Barracks) == 0)
            || (eco.age() >= Age::Feudal && total(B::ArcheryRange) == 0)
            || (eco.age() == Age::Feudal && workers >= 32 && total(B::ArcheryRange) < 2)
            || (eco.age() == Age::Feudal && total(B::ArcheryRange) > 0 && total(B::Market) == 0)
            || (eco.age() >= Age::Castle && total(B::Stable) == 0);
        if producer_missing && s.wood < 220 {
            // The Steward spends the real stock, not Turn.bank. Stop his fields while a
            // producer is owed; direct agenda orders still place that producer first.
            weights = [4, 92, 4, 0];
        }
        let sum: u8 = weights.iter().sum();
        if sum != 100 {
            let scale = |x: u8| ((u16::from(x) * 100) / u16::from(sum)) as u8;
            weights = weights.map(scale);
            weights[1] = weights[1].saturating_add(100_u8.saturating_sub(weights.iter().sum()));
        }
        self.weights = weights;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            for seat in town.garrison().iter().filter(|g| g.kind == U::Steward) {
                let cap = self.plan.worker_goal.clamp(1, 100) as u8;
                self.send(turn, Order::StewardSettings { unit: seat.id, weights, cap, training: false }, Pending::Other);
            }
        }
        // A roaming Steward takes the first empty seat.
        if self.due("seat steward", turn.now, 8 * turn.hz) {
            for steward in turn.world.my_units(Some(U::Steward)).iter().filter(|u| u.idle()) {
                if let Some(town) = buildings.iter().find(|b| b.kind() == B::TownCenter && b.complete()
                    && !b.garrison().iter().any(|g| g.kind == U::Steward) && near(b.center(), steward.tile(), 30))
                {
                    self.send(turn, Order::Garrison { unit: steward.id(), building: town.id() }, Pending::Other);
                }
            }
        }
    }

    fn recover_farms(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if !self.due("farm recovery", turn.now, 4 * turn.hz) { return; }
        let hunger = turn.world.economy().is_some_and(|e| e.stockpile().food < 180);
        let mut assigned = 0;
        for farm in buildings.iter().filter(|b| b.kind() == B::Farm && b.complete()) {
            if villagers.iter().any(|v| v.state.task == UnitTask::Farming && near(v.tile(), farm.center(), 12)) { continue; }
            let worker = villagers.iter().filter(|v| !busy.contains(&v.id())
                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding))
                .filter(|v| v.idle() || hunger && v.state.gathering == Some(ResourceKind::Food)
                    && v.state.carried.is_none_or(|c| c.amount <= 3))
                .min_by_key(|v| (distance_squared(v.tile(), farm.center()), v.id()));
            if let Some(v) = worker {
                busy.insert(v.id());
                self.send(turn, Order::Farm { unit: v.id(), farm: farm.id() }, Pending::Other);
                assigned += 1;
                if assigned == 10 { break; }
            }
        }
    }

    fn assign_idle(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord,
                   villagers: &[Unit], _buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        let mut counts = [0_usize; 4];
        for v in villagers {
            if let Some(kind) = v.state.gathering { counts[slot(kind)] += 1; }
            else if v.state.task == UnitTask::Farming || v.state.hunt_target.is_some() { counts[0] += 1; }
        }
        let mut assigned = 0;
        let idle: Vec<_> = villagers.iter().filter(|v| v.idle() && !busy.contains(&v.id())).collect();
        for v in idle {
            let total = counts.iter().sum::<usize>() + 1;
            let mut choices: Vec<_> = (0..4).filter(|r| self.weights[*r] > 0)
                .map(|r| (self.weights[r] as usize * total / 100, r)).collect();
            choices.sort_by_key(|(want, r)| (want.saturating_sub(counts[*r]), std::cmp::Reverse(*r)));
            let mut placed = false;
            for (_, r) in choices.into_iter().rev() {
                if self.gather(turn, v, r, home) {
                    counts[r] += 1;
                    busy.insert(v.id());
                    placed = true;
                    break;
                }
            }
            if placed { assigned += 1; }
            if assigned >= 10 || turn.sent >= 40 { break; }
        }
        let _ = eco;
    }

    fn gather(&mut self, turn: &mut Turn<'_>, villager: &Unit, resource: usize, home: TileCoord) -> bool {
        if self.worker_next.get(&villager.id()).is_some_and(|next| *next > turn.now) {
            return false;
        }
        let kind = match resource { 0 => ResourceKind::Food, 1 => ResourceKind::Wood, 2 => ResourceKind::Gold, _ => ResourceKind::Stone };
        if resource == 0 {
            let workers = turn.world.my_units(Some(U::Villager));
            let shepherds = workers.iter().filter(|v| v.state.hunt_target.is_some()).count();
            let flock_at_door = turn.world.animals().iter().any(|a| a.kind == AnimalKind::Sheep
                && a.owner == turn.world.me() && a.food_remaining > 0 && near(a.position.tile_floor(), home, 12));
            let animal = turn.world.animals().into_iter().filter(|a| {
                let at = a.position.tile_floor();
                let wanted = match a.kind {
                    AnimalKind::Sheep => a.owner == turn.world.me() && near(at, home, 12),
                    AnimalKind::Deer => workers.len() >= 14 && !flock_at_door && near(at, home, 28),
                    _ => false,
                };
                wanted && a.food_remaining > 0 && shepherds < if workers.len() < 6 { 3 } else { 5 }
                    && turn.world.land_reachable(villager.tile(), at)
            }).min_by_key(|a| distance_squared(a.position.tile_floor(), villager.tile()));
            if let Some(a) = animal {
                self.worker_next.insert(villager.id(), turn.now + 20 * turn.hz);
                self.send(turn, Order::Hunt { units: vec![villager.id()], animal: a.id }, Pending::Other);
                return true;
            }
        }
        let mut nodes = turn.world.resources(Some(kind));
        nodes.retain(|n| !self.bad_nodes.contains_key(&n.id));
        nodes.sort_by_key(|n| (distance_squared(n.tile, villager.tile()), n.id));
        for node in nodes.into_iter().take(12) {
            let approach = super::toward(node.tile, villager.tile(), 2);
            if !turn.world.land_reachable(villager.tile(), approach) { continue; }
            self.worker_next.insert(villager.id(), turn.now + 12 * turn.hz);
            self.send(turn, Order::Gather { unit: villager.id(), resource: node.id }, Pending::Other);
            return true;
        }
        false
    }

    fn rebalance(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord, villagers: &[Unit]) {
        if villagers.len() < 10 || !self.due("rebalance", turn.now, 9 * turn.hz) { return; }
        let s = eco.stockpile();
        let resource = if s.wood < 140 && eco.state.recent_deliveries[1] < villagers.len() as u64 * 3 {
            Some(1)
        } else if s.food < 100 && eco.state.recent_deliveries[0] < villagers.len() as u64 * 3 {
            Some(0)
        } else { None };
        let Some(to) = resource else { return };
        let from = if to == 1 { 0 } else { 1 };
        let kind = if from == 0 { ResourceKind::Food } else { ResourceKind::Wood };
        let mut moved = 0;
        for v in villagers.iter().filter(|v| v.state.gathering == Some(kind)
            && v.state.carried.is_none_or(|c| c.amount <= 3)
            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding | UnitTask::Farming)) {
            if self.gather(turn, v, to, home) {
                moved += 1;
                if moved == 2 { break; }
            }
        }
    }

    fn finish_foundations(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if !self.due("foundations", turn.now, 7 * turn.hz) { return; }
        for b in buildings.iter().filter(|b| !b.complete()) {
            let helped = villagers.iter().any(|v| v.state.task == UnitTask::Building && near(v.tile(), b.center(), 8));
            if helped { continue; }
            if let Some(v) = villagers.iter().filter(|v| v.idle() && !busy.contains(&v.id()))
                .min_by_key(|v| distance_squared(v.tile(), b.center()))
            {
                busy.insert(v.id());
                self.send(turn, Order::Construct { builders: vec![v.id()], building: b.id() }, Pending::Other);
            }
        }
    }

    fn shelter(&mut self, turn: &mut Turn<'_>, home: TileCoord, buildings: &[Building]) {
        let enemies = turn.world.visible_enemies();
        let raiders = enemies.iter().filter(|e| e.is_military() && near(e.tile(), home, 24)).count();
        let soldiers = turn.world.my_units(None).iter().filter(|u| u.is_military() && near(u.tile(), home, 35)).count();
        if raiders >= 3 && self.due("bell", turn.now, 30 * turn.hz) {
            for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete() && near(b.center(), home, 40)) {
                self.send(turn, Order::TownBell { building: town.id() }, Pending::Other);
            }
        } else if raiders == 0 && turn.now > self.plan.alarm + 25 * turn.hz && self.due("back to work", turn.now, 12 * turn.hz) {
            for b in buildings.iter().filter(|b| b.garrison().iter().any(|g| g.kind == U::Villager)) {
                self.send(turn, Order::BackToWork { building: b.id() }, Pending::Other);
            }
        }
    }

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building]) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else { return };
        if !self.due("market", turn.now, 3 * turn.hz) { return; }
        let s = turn.bank;
        let p = eco.market_prices();
        let gold_floor = if eco.age() == Age::Feudal { 180 } else { 80 };
        let buy = if s.wood < 140 && s.gold > gold_floor + 150 {
            Some((TradeResource::Wood, rules::market_quote(p.wood, true)))
        } else if s.food < 130 && s.gold > gold_floor + 180 {
            Some((TradeResource::Food, rules::market_quote(p.food, true)))
        } else if eco.age() >= Age::Castle && s.stone < 140 && s.gold > gold_floor + 250 {
            Some((TradeResource::Stone, rules::market_quote(p.stone, true)))
        } else { None };
        if let Some((resource, cost)) = buy {
            if turn.pay(aoe_sdk::Stockpile { food: 0, wood: 0, gold: cost, stone: 0 }) {
                self.send(turn, Order::MarketBuy { building: market.id(), resource }, Pending::Other);
            }
            return;
        }
        let sell = if s.food > 1800 && s.gold < 600 {
            Some((TradeResource::Food, rules::market_quote(p.food, false)))
        } else if s.wood > 750 && s.gold < 400 && p.wood > 25 {
            Some((TradeResource::Wood, rules::market_quote(p.wood, false)))
        } else if s.stone > 300 && s.gold < 500 {
            Some((TradeResource::Stone, rules::market_quote(p.stone, false)))
        } else { None };
        if let Some((resource, proceeds)) = sell {
            let cost = match resource { TradeResource::Food => aoe_sdk::Stockpile { food: 100, wood: 0, gold: 0, stone: 0 },
                TradeResource::Wood => aoe_sdk::Stockpile { food: 0, wood: 100, gold: 0, stone: 0 },
                _ => aoe_sdk::Stockpile { food: 0, wood: 0, gold: 0, stone: 100 } };
            if turn.pay(cost) {
                turn.bank.gold = turn.bank.gold.saturating_add(proceeds);
                self.send(turn, Order::MarketSell { building: market.id(), resource }, Pending::Other);
            }
        }
    }

    fn herd_sheep(&mut self, turn: &mut Turn<'_>, home: TileCoord) {
        if turn.world.seconds() > 600 || !self.due("sheep", turn.now, 12 * turn.hz) { return; }
        let me = turn.world.me();
        let buildings = turn.world.my_buildings(None);
        let nodes = turn.world.resources_in(None, area(home, 36));
        let villagers = turn.world.my_units(Some(U::Villager));
        for sheep in turn.world.animals().into_iter().filter(|a| a.kind == AnimalKind::Sheep
            && a.owner == me && a.owner.is_some() && a.food_remaining > 0 && near(a.position.tile_floor(), home, 30) && !near(a.position.tile_floor(), home, 5)
            && !villagers.iter().any(|v| v.state.hunt_target == Some(a.id))).take(4)
        {
            let at = sheep.position.tile_floor();
            let desired = super::toward(home, at, 4);
            let mut to = desired;
            for radius in 0..6_i32 {
                let mut found = false;
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        let candidate = TileCoord::new(desired.x + dx, desired.y + dy);
                        if dx.abs().max(dy.abs()) == radius && turn.world.passable(candidate) == Some(true)
                            && !buildings.iter().any(|b| b.footprint().contains(candidate))
                            && !nodes.iter().any(|n| n.tile == candidate)
                        {
                            to = candidate;
                            found = true;
                            break;
                        }
                    }
                    if found { break; }
                }
                if found { break; }
            }
            self.send(turn, Order::Move { unit: sheep.id, to }, Pending::Other);
        }
    }
}

fn slot(kind: ResourceKind) -> usize {
    match kind { ResourceKind::Food => 0, ResourceKind::Wood => 1, ResourceKind::Gold => 2, ResourceKind::Stone => 3 }
}
