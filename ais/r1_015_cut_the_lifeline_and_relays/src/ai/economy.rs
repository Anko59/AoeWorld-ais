use super::*;
use aoe_sdk::{AnimalKind, ResourceKind as R, ResourceNode, TradeResource as Trade, UnitTask};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug)]
enum Request {
    Build(B, TileCoord),
    Research(Tech),
    Hunt(EntityId),
    Gather(u64),
    Other,
}

#[derive(Default)]
pub(super) struct Town {
    pending: BTreeMap<u64, (u64, Request)>,
    blocked_sites: BTreeMap<TileCoord, u64>,
    blocked_kinds: BTreeSet<B>,
    blocked_techs: BTreeMap<Tech, u64>,
    blocked_animals: BTreeMap<EntityId, u64>,
    blocked_nodes: BTreeMap<u64, u64>,
    next_site: BTreeMap<B, u64>,
    foundation_progress: BTreeMap<EntityId, u16>,
    bells: BTreeMap<EntityId, u64>,
    refusals: BTreeMap<String, u32>,
    technologies: Option<Vec<rules::Technology>>,
    school: Option<B>,
    next_work: u64,
    next_hunt: u64,
    next_market: u64,
    next_repair: u64,
}

impl Town {
    fn send(&mut self, turn: &mut Turn<'_>, order: Order, request: Request) {
        self.pending.insert(turn.orders.send(order), (turn.now, request));
    }

    pub(super) fn learn(&mut self, now: u64, events: &[Event]) {
        for event in events {
            let Event::OrderResult { sequence, result } = event else { continue };
            let Some((_, request)) = self.pending.remove(sequence) else { continue };
            if *result == CommandResult::Accepted {
                continue;
            }
            use CommandResult::*;
            match request {
                Request::Build(kind, tile) => {
                    if *result == RejectedNotBuildable {
                        self.blocked_kinds.insert(kind);
                    }
                    if matches!(result, RejectedUnreachable | RejectedInvalidPlacement
                        | RejectedUnexploredPlacement | RejectedInvalidDestination)
                    {
                        self.blocked_sites.insert(tile, now + 240);
                    }
                }
                Request::Research(tech) => { self.blocked_techs.insert(tech, now + 20); }
                Request::Hunt(animal) => { self.blocked_animals.insert(animal, now + 90); }
                Request::Gather(node) => { self.blocked_nodes.insert(node, now + 90); }
                Request::Other => {}
            }
            let key = match request {
                Request::Build(k, _) => format!("{k:?}/{result:?}"),
                Request::Research(t) => format!("{t:?}/{result:?}"),
                Request::Hunt(_) => format!("hunt/{result:?}"),
                Request::Gather(_) => format!("gather/{result:?}"),
                Request::Other => format!("{result:?}"),
            };
            *self.refusals.entry(key).or_default() += 1;
        }
    }

    pub(super) fn report(&mut self) {
        if !self.refusals.is_empty() {
            eprintln!("Order refusals {:?}", self.refusals);
            self.refusals.clear();
        }
    }

    pub(super) fn run(&mut self, turn: &mut Turn<'_>, profiles: &mut BTreeMap<U, UnitProfile>) {
        self.pending.retain(|_, (sent, _)| turn.now < *sent + 30);
        self.blocked_sites.retain(|_, until| turn.now < *until);
        let workers: Vec<_> = turn.units.iter().filter(|u| u.kind() == U::Villager).copied().collect();
        let villagers = turn.count_units(U::Villager).max(workers.len());
        let soldiers = turn.units.iter().filter(|u| u.is_military()).count();
        let age = turn.eco.age();
        let late = age >= Age::Castle;
        let home = turn.home;
        let mut busy = BTreeSet::new();
        let mut places = Vec::new();

        let school = *self.school.get_or_insert_with(|| {
            if turn.options(B::Stable, Age::Castle).iter().any(|k| {
                *k != U::Scout && profile(profiles, turn.world, *k).armed
            }) {
                B::Stable
            } else if turn.world.civilisation().is_none_or(|c| c.building_available(B::ArcheryRange)) {
                B::ArcheryRange
            } else {
                B::Barracks
            }
        });
        let (age_tech, minimum) = match age {
            Age::Dark => (Some(Tech::FeudalAge), 14),
            Age::Feudal => (Some(Tech::CastleAge), 23),
            Age::Castle => (Some(Tech::ImperialAge), 57),
            Age::Imperial => (None, 0),
        };
        let advancing = age_tech.is_some_and(|tech| queued(turn, tech));
        let age_tech = age_tech.filter(|_| age != Age::Castle || soldiers >= 34);
        let age_cost = age_tech.map(|tech| turn.tech_cost(tech)).unwrap_or_default();
        let ready = age_tech.is_some_and(|tech| self.requirements(turn, tech));
        let saving = !advancing && age_tech.is_some()
            && (villagers >= minimum + 6
                || (villagers >= minimum && (ready || turn.bank.food + 150 >= age_cost.food)));

        self.shelter(turn, &workers, &mut busy);
        self.stewards(turn, advancing, saving, villagers);
        self.trade(turn, age_cost, late, villagers);
        let towns: Vec<_> = turn.buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).cloned().collect();
        if ready && !advancing
            && let Some(tech) = age_tech
            && (villagers >= minimum || turn.now > 900)
            && let Some(town) = towns.iter().find(|b| b.idle())
        {
            self.research(turn, town.id(), tech);
        }

        let target_villagers = match age {
            Age::Dark => 23,
            Age::Feudal => 35,
            Age::Castle | Age::Imperial => 83,
        };
        let mut queued_workers: usize = towns.iter().map(|b| b.state.queued_units().count()).sum();
        for town in &towns {
            let queue = town.state.production_queue.len();
            // Idle TC when the next age is nearly paid; otherwise keep adding income.
            let keep_food = if saving && !late {
                if villagers >= minimum + 4 || turn.bank.food > age_cost.food * 2 / 3 {
                    age_cost.food
                } else {
                    25
                }
            } else if late && soldiers < 12 && villagers >= 30 && towns.len() > 1 {
                65
            } else {
                0
            };
            let cost = turn.unit_cost(U::Villager);
            if queue == 0 && villagers + queued_workers < target_villagers
                && turn.bank.food >= keep_food + cost.food
                && !self.pending.values().any(|(when, request)| {
                    *when == turn.now && matches!(request, Request::Research(t) if Some(*t) == age_tech)
                })
                && self.train(turn, town.id(), U::Villager, cost)
            {
                queued_workers += 1;
            }
        }

        let mut build = |planner: &mut Self, turn: &mut Turn<'_>, kind, at, hands| {
            planner.build(turn, kind, at, hands, &workers, &mut busy, &mut places)
        };
        let open_houses = pending_buildings(turn, B::House) as u32;
        let wanted_housing = if late { (turn.count(school) as u32 + 3).min(11) } else { 2 };
        if turn.eco.free_population() + open_houses * u32::from(rules::population_per_house()) < wanted_housing
            && open_houses < 3
        {
            build(self, turn, B::House, home, 1);
        }
        let no_town = turn.count(B::TownCenter) == 0;
        if no_town && late {
            let at = workers.first().map_or(home, Unit::tile);
            build(self, turn, B::TownCenter, at, 7);
        }

        if turn.count(B::LumberCamp) == 0
            && let Some(node) = self.resource(turn, R::Wood, home, 32)
        {
            build(self, turn, B::LumberCamp, node.tile, 2);
        }
        if turn.count(B::Mill) == 0 && (villagers >= 6 || turn.now > 100) {
            let at = self.resource(turn, R::Food, home, 19).map_or(home, |node| node.tile);
            build(self, turn, B::Mill, at, 2);
        }

        let markets = turn.count(B::Market);
        let farms = turn.count(B::Farm);
        let food_income = turn.eco.state.recent_deliveries[0];
        let farms_available = turn.world.civilisation().is_none_or(|c| c.building_available(B::Farm));
        let weak_food = turn.now > 180 && turn.bank.food < 235
            && food_income < (villagers as u64 * 8).max(85);
        let lead_build = if age == Age::Dark {
            if advancing || (villagers >= 13 && !ready && turn.count(B::Mill) + turn.count(B::LumberCamp) < 2) {
                Some(B::Barracks)
            } else { None }
        } else if !late && markets == 0 && (!farms_available || weak_food || turn.count(B::Barracks) == 0) {
            Some(B::Market)
        } else if turn.count(B::Barracks) == 0 {
            Some(B::Barracks)
        } else if turn.count(school) == 0 && complete(turn, B::Barracks) {
            Some(school)
        } else if !late && markets == 0 {
            Some(B::Market)
        } else if turn.count(B::Blacksmith) == 0 && (late || !ready) {
            Some(B::Blacksmith)
        } else { None };
        if let Some(kind) = lead_build
            && turn.count(kind) == 0
        {
            build(self, turn, kind, home, 3);
        }

        if turn.count(B::MiningCamp) == 0
            && (advancing || age > Age::Dark || (villagers >= 13 && !ready))
            && let Some(node) = self.resource(turn, R::Gold, home, 42)
        {
            build(self, turn, B::MiningCamp, node.tile, 2);
        }

        if late {
            let schools = turn.count(school);
            let desired_schools = if advancing { 2 } else { (villagers / 12).clamp(2, 8) };
            let has_school_work = pending_buildings(turn, school) != 0;
            if schools < desired_schools && !has_school_work && complete(turn, B::Barracks) {
                build(self, turn, school, home, 3);
            }
            if turn.count(B::SiegeWorkshop) == 0 && (soldiers >= 6 || schools >= 3) {
                build(self, turn, B::SiegeWorkshop, home, 4);
            }
            if markets == 0 && schools >= 2 {
                build(self, turn, B::Market, home, 3);
            }
            if turn.count(B::TownCenter) < if villagers >= 46 { 3 } else { 2 }
                && pending_buildings(turn, B::TownCenter) == 0 && villagers >= 23
                && (schools >= 2 || turn.bank.wood >= 525) && (villagers < 66 || turn.bank.food >= 300)
            {
                let at = self.expansion(turn);
                build(self, turn, B::TownCenter, at, 6);
            }
            if turn.count(B::Monastery) == 0 && soldiers >= 22 && turn.bank.wood >= 340 {
                build(self, turn, B::Monastery, home, 3);
            }
            if age == Age::Castle && soldiers >= 25 && turn.count(B::University) == 0
                && turn.bank.wood >= 330
            {
                build(self, turn, B::University, home, 3);
            }
        }

        // Re-seed in place so the farmer and the original walk to the Mill are retained.
        let mills: Vec<_> = turn.buildings.iter().filter(|b| b.kind() == B::Mill && b.complete()).cloned().collect();
        if farms_available && farms >= 5 && turn.now.is_multiple_of(8) {
            for mill in &mills {
                let plots = turn.buildings.iter().filter(|b| b.kind() == B::Farm && near(b.center(), mill.center(), 13)).count();
                if (mill.state.farm_reseeds as usize) < (plots / 3).min(5)
                    && turn.bank.wood >= if late { 130 } else { 190 }
                    && turn.pay(turn.building_cost(B::Farm))
                {
                    self.send(turn, Order::FarmReseed { building: mill.id(), add: true }, Request::Other);
                }
            }
        }
        if farms_available && !mills.is_empty() && weak_food && farms < (villagers / 2 + 2).min(46)
            && pending_buildings(turn, B::Farm) < 2
            && (turn.bank.wood >= 105 || turn.bank.food < 60)
        {
            let at = mills.iter().min_by_key(|m| turn.buildings.iter()
                .filter(|b| b.kind() == B::Farm && near(b.center(), m.center(), 10)).count())
                .map_or(home, Building::center);
            self.build(turn, B::Farm, at, 1, &workers, &mut busy, &mut places);
        }

        if late {
            let reserve = if saving { age_cost.food.min(turn.bank.food.saturating_sub(280)) } else { 0 };
            self.military(turn, school, soldiers, villagers, reserve, profiles);
        }
        self.upgrades(turn, school, villagers, soldiers, advancing);
        self.finish(turn, &workers, &mut busy);
        self.hunt(turn, &workers, &mut busy);
        self.idle_work(turn, &workers, &busy, weak_food);
    }

    fn requirements(&mut self, turn: &Turn<'_>, tech: Tech) -> bool {
        let table = self.technologies.get_or_insert_with(rules::technologies);
        table.iter().find(|row| row.tech == tech).is_some_and(|row| {
            row.building_kinds.iter().filter(|&&kind| complete(turn, kind)).count() >= row.building_count
        })
    }

    fn research(&mut self, turn: &mut Turn<'_>, building: EntityId, tech: Tech) -> bool {
        if self.blocked_techs.get(&tech).is_some_and(|&until| turn.now < until)
            || !turn.pay(turn.tech_cost(tech))
        {
            return false;
        }
        self.send(turn, Order::Research { building, tech }, Request::Research(tech));
        eprintln!("{}s researching {tech:?}", turn.now);
        true
    }

    fn train(&mut self, turn: &mut Turn<'_>, building: EntityId, kind: U, cost: Stockpile) -> bool {
        if turn.population == 0 || !turn.pay(cost) {
            return false;
        }
        turn.population -= 1;
        self.send(turn, Order::Train { building, kind }, Request::Other);
        true
    }

    fn stewards(&mut self, turn: &mut Turn<'_>, advancing: bool, saving: bool, villagers: usize) {
        let bank = turn.eco.stockpile();
        let weights = match turn.eco.age() {
            Age::Dark if advancing => [38, 52, 10, 0],
            Age::Dark if saving => [80, 20, 0, 0],
            Age::Dark => [62, 38, 0, 0],
            Age::Feudal if advancing => [50, 26, 24, 0],
            Age::Feudal if bank.gold < 200 => [57, 25, 18, 0],
            Age::Feudal => [67, 30, 3, 0],
            _ if bank.food < 130 && bank.gold > 300 => [75, 20, 5, 0],
            _ if bank.wood < 100 => [50, 36, 12, 2],
            _ if bank.gold < 180 => [54, 18, 28, 0],
            _ if bank.stone < 100 && villagers >= 38 => [55, 24, 19, 2],
            _ => [61, 22, 17, 0],
        };
        let mut seats = Vec::new();
        let mut empty = None;
        for town in turn.buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let mut active = false;
            for g in town.garrison() {
                if let Some(report) = g.steward {
                    active = true;
                    if report.weights != weights || report.training || report.cap != 100 {
                        seats.push(g.id);
                    }
                }
            }
            if !active {
                empty = Some(town.id());
            }
        }
        for unit in seats {
            self.send(turn, Order::StewardSettings { unit, weights, cap: 100, training: false }, Request::Other);
        }
        if let Some(building) = empty
            && let Some(unit) = turn.units.iter().find(|u| u.kind() == U::Steward && u.idle()).map(Unit::id)
        {
            self.send(turn, Order::Garrison { unit, building }, Request::Other);
        }
    }

    fn trade(&mut self, turn: &mut Turn<'_>, age_cost: Stockpile, late: bool, villagers: usize) {
        if turn.now < self.next_market {
            return;
        }
        let Some(building) = turn.buildings.iter().find(|b| b.kind() == B::Market && b.complete()).map(Building::id) else { return };
        self.next_market = turn.now + 5;
        let prices = turn.eco.market_prices();
        let bank = turn.bank;
        let gold_floor = if late { 240 } else { age_cost.gold };
        let food_target = if !late && villagers >= 22 { age_cost.food } else { 230 };
        let buy_food = rules::market_quote(prices.food, true);
        let buy_wood = rules::market_quote(prices.wood, true);
        let trade = if bank.food + 65 < food_target && bank.gold >= gold_floor + buy_food
            && (prices.food < 235 || bank.gold > 850)
        {
            Some(Order::MarketBuy { building, resource: Trade::Food })
        } else if bank.wood < 95 && bank.gold >= gold_floor + buy_wood + 100 {
            Some(Order::MarketBuy { building, resource: Trade::Wood })
        } else if bank.gold < gold_floor + 120 && bank.wood > if late { 720 } else { 450 } {
            turn.bank.wood -= 100;
            Some(Order::MarketSell { building, resource: Trade::Wood })
        } else if bank.gold < gold_floor + 120 && bank.stone >= 100
            && (bank.stone >= 300 || (!late && bank.food >= 430 && bank.gold < age_cost.gold))
        {
            turn.bank.stone -= 100;
            Some(Order::MarketSell { building, resource: Trade::Stone })
        } else if late && bank.food >= 1400 && bank.gold < 180 {
            turn.bank.food -= 100;
            Some(Order::MarketSell { building, resource: Trade::Food })
        } else { None };
        if let Some(order) = trade {
            match &order {
                Order::MarketBuy { resource: Trade::Food, .. } => turn.bank.gold -= buy_food,
                Order::MarketBuy { resource: Trade::Wood, .. } => turn.bank.gold -= buy_wood,
                _ => {}
            }
            self.send(turn, order, Request::Other);
        }
    }

    fn shelter(&mut self, turn: &mut Turn<'_>, workers: &[Unit], busy: &mut BTreeSet<EntityId>) {
        let mut orders = Vec::new();
        for town in turn.buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let at = town.center();
            let raiders = turn.enemies.iter()
                .filter(|u| (u.is_military() || u.kind() == U::Scout) && near(u.tile(), at, 16))
                .filter(|u| turn.world.land_reachable(u.tile(), at))
                .count();
            let guards = turn.units.iter().filter(|u| u.is_military() && near(u.tile(), at, 18)).count();
            if raiders >= 2 && raiders > guards + 1 {
                if let Some(last) = self.bells.get_mut(&town.id()) {
                    *last = turn.now;
                } else {
                    self.bells.insert(town.id(), turn.now);
                    busy.extend(workers.iter().filter(|u| near(u.tile(), at, 25)).map(Unit::id));
                    orders.push(Order::TownBell { building: town.id() });
                }
            } else if self.bells.get(&town.id()).is_some_and(|&last| turn.now >= last + 12) {
                self.bells.remove(&town.id());
                orders.push(Order::BackToWork { building: town.id() });
            }
        }
        for order in orders {
            self.send(turn, order, Request::Other);
        }
    }

    fn expansion(&self, turn: &Turn<'_>) -> TileCoord {
        let home = turn.home;
        let mut gold = turn.world.resources_in(Some(R::Gold), around(home, 48));
        gold.retain(|n| !turn.world.known_water(n.tile) && turn.buildings.iter()
            .filter(|b| b.kind() == B::TownCenter).all(|b| !near(b.center(), n.tile, 17)));
        gold.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
        gold.into_iter().take(12).find(|n| node_reachable(turn.world, home, n.tile))
            .map_or_else(|| offset(home, TileCoord::new(turn.world.map_size().0 / 2, turn.world.map_size().1 / 2), 20.0), |n| n.tile)
    }

    fn resource(&self, turn: &Turn<'_>, kind: R, from: TileCoord, radius: i32) -> Option<ResourceNode> {
        let mut nodes = turn.world.resources_in(Some(kind), around(from, radius));
        nodes.retain(|n| !turn.world.known_water(n.tile)
            && !self.blocked_nodes.get(&n.id).is_some_and(|&until| turn.now < until));
        nodes.sort_unstable_by_key(|n| (distance_squared(n.tile, from), n.id));
        nodes.into_iter().take(22).find(|n| {
            !turn.world.land_known(from) || node_reachable(turn.world, from, n.tile)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        &mut self, turn: &mut Turn<'_>, kind: B, at: TileCoord, hands: usize,
        workers: &[Unit], busy: &mut BTreeSet<EntityId>, places: &mut Vec<TileRect>,
    ) -> bool {
        let cost = turn.building_cost(kind);
        if self.next_site.get(&kind).is_some_and(|&next| turn.now < next)
            || self.blocked_kinds.contains(&kind)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
            || rules::building_required_age(kind) > turn.eco.age()
            || rules::building_requires(kind).is_some_and(|b| !complete(turn, b))
            || turn.bank.wood < cost.wood || turn.bank.stone < cost.stone
        {
            return false;
        }
        let mut builders: Vec<&Unit> = workers.iter().filter(|v| available(v, busy)).collect();
        builders.sort_unstable_by_key(|v| worker_key(v, at));
        let Some(first) = builders.first() else { return false };
        let radii = match kind {
            B::LumberCamp | B::MiningCamp => [(9, 0), (18, 0), (33, 0)],
            B::Farm => [(13, 0), (23, 0), (32, 0)],
            _ => [(16, 1), (32, 0), (55, 0)],
        };
        let mut avoid: Vec<_> = self.blocked_sites.keys().copied().collect();
        let mut site = None;
        'search: for (radius, gap) in radii {
            for _ in 0..5 {
                let Some(tile) = turn.world.find_build_site(kind, at, radius, gap, &avoid) else { break };
                let rect = TileRect::from_xywh(tile.x, tile.y, kind.side(), kind.depth());
                let overlap = places.iter().any(|r| r.min.x < rect.max.x && rect.min.x < r.max.x
                    && r.min.y < rect.max.y && rect.min.y < r.max.y);
                if !overlap && (!turn.world.land_known(first.tile()) || footprint_reachable(turn.world, first.tile(), rect)) {
                    site = Some((tile, rect));
                    break 'search;
                }
                let radius = if overlap { 2 } else { 3 };
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        avoid.push(TileCoord::new(tile.x + dx, tile.y + dy));
                    }
                }
            }
        }
        let Some((origin, rect)) = site else {
            self.next_site.insert(kind, turn.now + 9);
            return false;
        };
        let builders: Vec<_> = builders.into_iter().take(hands + 5)
            .filter(|v| !turn.world.land_known(v.tile()) || footprint_reachable(turn.world, v.tile(), rect))
            .take(hands).map(Unit::id).collect();
        if builders.is_empty() || !turn.pay(cost) {
            return false;
        }
        places.push(rect);
        busy.extend(builders.iter().copied());
        self.next_site.insert(kind, turn.now + 3);
        self.send(turn, Order::Build { builders, kind, origin }, Request::Build(kind, origin));
        true
    }

    fn finish(&mut self, turn: &mut Turn<'_>, workers: &[Unit], busy: &mut BTreeSet<EntityId>) {
        if turn.now < self.next_repair {
            return;
        }
        self.next_repair = turn.now + 14;
        let mut progress = BTreeMap::new();
        let mut jobs = Vec::new();
        for b in turn.buildings.iter().filter(|b| !b.complete()).take(24) {
            let mark = b.state.progress_permille;
            progress.insert(b.id(), mark);
            if self.foundation_progress.get(&b.id()) != Some(&mark) {
                continue;
            }
            if let Some(v) = workers.iter().filter(|v| available(v, busy))
                .filter(|v| near(v.tile(), b.center(), 40))
                .min_by_key(|v| worker_key(v, b.center()))
                && footprint_reachable(turn.world, v.tile(), b.footprint())
            {
                busy.insert(v.id());
                jobs.push(Order::Construct { builders: vec![v.id()], building: b.id() });
            }
        }
        self.foundation_progress = progress;
        for order in jobs {
            self.send(turn, order, Request::Other);
        }
    }

    fn hunt(&mut self, turn: &mut Turn<'_>, workers: &[Unit], busy: &mut BTreeSet<EntityId>) {
        if turn.now < self.next_hunt || turn.now > 1700 {
            return;
        }
        self.next_hunt = turn.now + 5;
        let count = workers.iter().filter(|v| v.state.hunt_target.is_some()).count();
        let wanted = match workers.len() { 0..=4 => 2, 5..=9 => 4, _ => 7 };
        if count >= wanted {
            return;
        }
        let mut herd: Vec<_> = turn.world.animals().into_iter()
            .filter(|a| a.food_remaining > 0 && near(a.position.tile_floor(), turn.home, 29))
            .filter(|a| !self.blocked_animals.get(&a.id).is_some_and(|&until| turn.now < until))
            .filter(|a| {
                a.hp == 0 || (a.kind == AnimalKind::Sheep && (a.owner.is_none() || a.owner == turn.world.me()))
                    || (a.kind == AnimalKind::Deer && workers.len() >= 10)
            })
            .collect();
        herd.sort_by_key(|a| {
            let at = a.position.tile_floor();
            let live_deer = i64::from(a.hp > 0 && a.kind == AnimalKind::Deer) * 145;
            (distance_squared(at, turn.home) + live_deer, a.id)
        });
        for a in herd.into_iter().take(5) {
            let at = a.position.tile_floor();
            let already = workers.iter().filter(|v| v.state.hunt_target == Some(a.id)).count();
            let limit = if a.kind == AnimalKind::Sheep { 4 } else { 5 };
            if already >= limit {
                continue;
            }
            let mut candidates: Vec<_> = workers.iter().filter(|v| available(v, busy)
                && v.state.hunt_target.is_none() && v.state.task != UnitTask::Farming
                && v.state.gathering != Some(R::Wood)
                && v.state.carried.is_none_or(|cargo| cargo.amount <= 4) && near(v.tile(), at, 25))
                .collect();
            candidates.sort_unstable_by_key(|v| worker_key(v, at));
            let ids: Vec<_> = candidates.into_iter().take(9)
                .filter(|v| node_reachable(turn.world, v.tile(), at))
                .take((wanted - count).min(limit - already)).map(Unit::id).collect();
            if ids.is_empty() {
                continue;
            }
            busy.extend(ids.iter().copied());
            self.send(turn, Order::Hunt { units: ids, animal: a.id }, Request::Hunt(a.id));
            break;
        }
    }

    fn idle_work(&mut self, turn: &mut Turn<'_>, workers: &[Unit], busy: &BTreeSet<EntityId>, weak_food: bool) {
        if turn.now < self.next_work {
            return;
        }
        self.next_work = turn.now + 12;
        let steward = turn.buildings.iter().any(|b| b.garrison().iter().any(|u| u.steward.is_some()));
        let mut idle: Vec<_> = workers.iter().filter(|v| v.idle() && !busy.contains(&v.id())
            && !turn.buildings.iter().any(|b| self.bells.contains_key(&b.id()) && near(b.center(), v.tile(), 21)))
            .collect();
        idle.truncate(if steward { 5 } else { 16 });
        if idle.is_empty() {
            return;
        }
        let wood = self.resource(turn, R::Wood, turn.home, 59);
        let gold = self.resource(turn, R::Gold, turn.home, 59);
        let food = self.resource(turn, R::Food, turn.home, 39);
        let mut groups: BTreeMap<u64, Vec<EntityId>> = BTreeMap::new();
        for (i, v) in idle.into_iter().enumerate() {
            let choices = if turn.eco.age() > Age::Dark && turn.bank.gold < 220 && i % 3 == 0 {
                [gold, wood, food]
            } else if weak_food || i % 2 == 0 {
                [food, wood, gold]
            } else {
                [wood, food, gold]
            };
            if let Some(n) = choices.into_iter().flatten().find(|n| node_reachable(turn.world, v.tile(), n.tile)) {
                groups.entry(n.id).or_default().push(v.id());
            }
        }
        for (resource, units) in groups {
            self.send(turn, Order::GatherSelection { units, resource }, Request::Gather(resource));
        }
    }

    fn military(
        &mut self, turn: &mut Turn<'_>, school: B, soldiers: usize, villagers: usize,
        reserve: u32, profiles: &mut BTreeMap<U, UnitProfile>,
    ) {
        let age = turn.eco.age();
        let riders = turn.options(school, age);
        let main = riders.into_iter().filter_map(|k| {
            let p = profile(profiles, turn.world, k);
            p.armed.then_some((k, p))
        }).min_by_key(|&(k, p)| {
                match p.line {
                    U::Knight => 0,
                    U::Archer if school != B::Stable => 1,
                    U::CamelRider => 2,
                    U::Scout if k != U::Scout => 3,
                    U::Scout => 6,
                    U::Spearman | U::Skirmisher => 7,
                    _ => if p.age >= Age::Castle { 4 } else { 5 },
                }
            }).map(|(kind, _)| kind);
        let ram = turn.options(B::SiegeWorkshop, age).into_iter()
            .find(|&k| profile(profiles, turn.world, k).line == U::BatteringRam);
        let mut rams = turn.units.iter().filter(|u| profile(profiles, turn.world, u.kind()).line == U::BatteringRam).count();
        rams += turn.buildings.iter().flat_map(|b| b.state.queued_units())
            .filter(|&k| profile(profiles, turn.world, k).line == U::BatteringRam).count();
        let mut monks = turn.count_units(U::Monk);
        let makers: Vec<_> = turn.buildings.iter().filter(|b| b.idle() && (b.kind() == school
            || matches!(b.kind(), B::SiegeWorkshop | B::Monastery)))
            .map(|b| (b.kind(), b.id())).collect();
        let mut makers = makers;
        makers.sort_unstable_by_key(|&(k, id)| (k != B::SiegeWorkshop, k != school, id));
        let mut new_soldiers = 0;
        let income = turn.eco.state.recent_deliveries[0];
        let upkeep = u64::from(turn.eco.state.food_upkeep_per_minute);
        for (kind, building) in makers {
            let recruit = if kind == B::SiegeWorkshop && rams < (2 + soldiers / 14).min(7) && soldiers >= 5 {
                ram
            } else if kind == school && soldiers + new_soldiers < (villagers * 2).clamp(20, 175)
                && (income >= upkeep || turn.bank.food >= 120 || soldiers < 10)
            {
                main
            } else if kind == B::Monastery && monks < (soldiers / 14).min(6) && turn.bank.gold >= 190 {
                turn.options(B::Monastery, age).into_iter().find(|k| *k == U::Monk)
            } else { None };
            if let Some(k) = recruit {
                let cost = turn.unit_cost(k);
                if turn.bank.food >= reserve + cost.food && self.train(turn, building, k, cost) {
                    rams += usize::from(kind == B::SiegeWorkshop);
                    monks += usize::from(kind == B::Monastery);
                    new_soldiers += 1;
                }
            }
        }
    }

    fn upgrades(&mut self, turn: &mut Turn<'_>, school: B, villagers: usize, soldiers: usize, advancing: bool) {
        use Tech::*;
        let plans = [
            (Loom, 9, 0), (DoubleBitAxe, 16, 0), (HorseCollar, 17, 0),
            (LightCavalry, 23, 4), (Crossbowman, 23, 4),
            (ScaleBardingArmor, 24, 5), (Bloodlines, 24, 6), (Fletching, 24, 6),
            (BodkinArrow, 25, 9), (HeavyPlow, 28, 9), (BowSaw, 28, 9),
            (ChainBardingArmor, 26, 11), (Forging, 26, 11), (IronCasting, 31, 16),
            (Wheelbarrow, 36, 16), (GoldMining, 30, 18), (Husbandry, 35, 18),
            (Cavalier, 36, 15), (Arbalester, 36, 15), (Bracer, 36, 16),
            (PlateBardingArmor, 40, 20), (CappedRam, 40, 24),
            (BlastFurnace, 43, 29), (Paladin, 55, 34),
        ];
        let age = turn.eco.age();
        for (tech, count, army) in plans {
            let horse = matches!(tech, LightCavalry | ScaleBardingArmor | ChainBardingArmor | PlateBardingArmor | Bloodlines | Husbandry | Cavalier | Paladin);
            let bow = matches!(tech, Fletching | BodkinArrow | Bracer | Crossbowman | Arbalester);
            if villagers < count || soldiers < army || turn.eco.has_researched(tech)
                || queued(turn, tech) || (horse && school != B::Stable)
                || (bow && school != B::ArcheryRange) || (!advancing && age < Age::Castle && tech != Loom)
            {
                continue;
            }
            if tech == Loom && !(turn.now >= 240 && (turn.bank.gold >= 100 || !turn.enemies.is_empty())) {
                continue;
            }
            if tech == LightCavalry && turn.options(B::Stable, age).contains(&U::Knight) {
                continue;
            }
            let Some(row) = turn.world.civilisation().map_or_else(
                || self.technologies.get_or_insert_with(rules::technologies).iter().find(|r| r.tech == tech),
                |c| c.technologies().iter().find(|r| r.tech == tech),
            ) else { continue };
            if row.age > age || !turn.world.civilisation().map_or_else(
                || row.prerequisite.is_none_or(|need| turn.eco.has_researched(need)),
                |c| c.meets_technology_prerequisite(row, &turn.techs),
            ) {
                continue;
            }
            let Some(id) = turn.buildings.iter().find(|b| b.kind() == row.building && b.idle()).map(Building::id) else { continue };
            let cost = turn.tech_cost(tech);
            if turn.bank.food >= cost.food + if soldiers < 15 { 25 } else { 55 }
                && self.research(turn, id, tech)
            {
                return;
            }
        }
    }
}

fn complete(turn: &Turn<'_>, kind: B) -> bool {
    turn.buildings.iter().any(|b| b.kind() == kind && b.complete())
}

fn pending_buildings(turn: &Turn<'_>, kind: B) -> usize {
    turn.buildings.iter().filter(|b| b.kind() == kind && !b.complete()).count()
}

fn queued(turn: &Turn<'_>, tech: Tech) -> bool {
    turn.buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
}

fn available(v: &Unit, busy: &BTreeSet<EntityId>) -> bool {
    !busy.contains(&v.id()) && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
}

fn worker_key(v: &Unit, at: TileCoord) -> (i64, EntityId) {
    let interrupt = match v.state.task {
        UnitTask::Idle => 0,
        UnitTask::Farming | UnitTask::Hunting | UnitTask::Shepherding => 675,
        _ => 100,
    };
    (distance_squared(v.tile(), at) + interrupt
        + i64::from(v.state.carried.map_or(0, |cargo| cargo.amount)) * 14, v.id())
}

fn node_reachable(world: &World, from: TileCoord, at: TileCoord) -> bool {
    world.land_reachable(from, at) || [(1, 0), (-1, 0), (0, 1), (0, -1)].into_iter().any(|(x, y)| {
        world.land_reachable(from, TileCoord::new(at.x + x, at.y + y))
    })
}

fn footprint_reachable(world: &World, from: TileCoord, r: TileRect) -> bool {
    (r.min.x..r.max.x).any(|x| [r.min.y - 1, r.max.y].into_iter()
        .any(|y| world.land_reachable(from, TileCoord::new(x, y))))
        || (r.min.y..r.max.y).any(|y| [r.min.x - 1, r.max.x].into_iter()
            .any(|x| world.land_reachable(from, TileCoord::new(x, y))))
}
