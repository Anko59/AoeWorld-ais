//! Lance Relay: a fast Castle Age, continuous heavy-cavalry production, and growing waves
//! which stay on one weak realm until its last trainer is gone.
use aoe_sdk::{
    Age, BuildingKind, CommandResult, EntityId, Event, Formation, Order, ResourceKind,
    Stockpile, Tech, TileCoord, TradeResource, UnitKind, Visibility, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;

const ZERO: Stockpile = Stockpile { food: 0, wood: 0, gold: 0, stone: 0 };
const AGES: [Tech; 3] = [Tech::FeudalAge, Tech::CastleAge, Tech::ImperialAge];

#[derive(Clone, Copy)]
struct Known {
    owner: aoe_sdk::PlayerId,
    kind: BuildingKind,
    at: TileCoord,
}

#[derive(Default)]
pub struct Ai {
    refused_sites: Vec<TileCoord>,
    sites_asked: BTreeMap<u64, TileCoord>,
    techs: Vec<rules::Technology>,
    steward_id: Option<EntityId>,
    steward_sent: Option<[u8; 4]>,
    known: BTreeMap<EntityId, Known>,
    home: Option<TileCoord>,
    next_build_tick: u64,
    next_trade_tick: u64,
    next_wave_tick: u64,
    next_scout_tick: u64,
    next_bell_tick: u64,
    bell_at: u64,
    wave: bool,
    wave_owner: Option<aoe_sdk::PlayerId>,
    launches: usize,
    explore: usize,
    scout: Option<EntityId>,
}

pub fn new() -> impl Player { Ai::default() }

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.learn(world, events);
        let Some(economy) = world.economy() else { return };
        if self.techs.is_empty() { self.techs = rules::technologies(); }
        self.remember(world);
        self.find_home(world);
        let Some(home) = self.home else { return };
        if self.scout.is_none() && world.seconds() < 120 {
            let kind = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
            self.scout = world.my_units(Some(kind)).first().map(|u| u.id());
        }

        self.steward(world, &economy, orders);
        let pending = self.pending_age(world, &economy);
        let age_reserve = pending.map_or(ZERO, |(_, cost)| cost);
        self.research_age(world, &economy, orders, pending);
        self.train_villagers(world, &economy, orders, pending);
        self.build(world, &economy, home, orders);
        self.research(world, &economy, orders, age_reserve);
        self.train(world, &economy, orders, age_reserve);
        self.trade(world, &economy, orders);
        self.idle_hands(world, &economy, orders);
        self.army(world, &economy, home, orders);
    }
}

impl Ai {
    fn find_home(&mut self, world: &World) {
        if let Some(town) = world.town_center() {
            self.home = Some(town.center());
        } else if self.home.is_none() {
            let workers = world.my_units(Some(UnitKind::Villager));
            if let Some(worker) = workers.first() {
                self.home = Some(worker.tile());
            } else {
                let units = world.my_units(None);
                self.home = units.first().map(|u| u.tile());
            }
        }
    }

    fn learn(&mut self, world: &World, events: &[Event]) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(site) = self.sites_asked.remove(sequence)
                        && *result != CommandResult::Accepted
                        && *result != CommandResult::RejectedInsufficientResources
                    {
                        self.refused_sites.push(site);
                    }
                }
                Event::BuildingDestroyed { id, .. } => { self.known.remove(id); }
                _ => {}
            }
        }
        // A very long list makes site search slower and cannot help on a changing map.
        if self.refused_sites.len() > 500 {
            let keep = self.refused_sites.split_off(self.refused_sites.len() - 350);
            self.refused_sites = keep;
        }
        let _ = world;
    }

    fn remember(&mut self, world: &World) {
        let mut seen = std::collections::BTreeSet::new();
        for b in world.known_enemy_buildings() {
            seen.insert(b.id());
            self.known.insert(b.id(), Known { owner: b.owner(), kind: b.kind(), at: b.center() });
        }
        self.known.retain(|id, k| seen.contains(id) || world.visibility(k.at) != Visibility::Visible);
    }

    fn steward(&mut self, world: &World, economy: &aoe_sdk::Economy, orders: &mut Orders) {
        if let Some(steward) = world.my_units(Some(UnitKind::Steward)).first() {
            self.steward_id = Some(steward.id());
        }
        let Some(unit) = self.steward_id else { return };
        let s = economy.stockpile();
        let weights = if economy.age() == Age::Dark {
            [62, 38, 0, 0]
        } else if s.wood < 180 {
            [35, 50, 15, 0]
        } else if s.food > 1800 && s.gold < 700 {
            [15, 30, 53, 2]
        } else if s.gold < 250 {
            [40, 30, 28, 2]
        } else {
            [48, 30, 20, 2]
        };
        if self.steward_sent != Some(weights) {
            self.steward_sent = Some(weights);
            orders.send(Order::StewardSettings { unit, weights, cap: 100, training: false });
        }
    }

    fn pending_age(&self, world: &World, economy: &aoe_sdk::Economy) -> Option<(Tech, Stockpile)> {
        let tech = AGES.into_iter().find(|t| !economy.has_researched(*t))?;
        let row = self.techs.iter().find(|r| r.tech == tech)?;
        if !ready(world, economy, row) { return None; }
        let villagers = world.my_units(Some(UnitKind::Villager)).len();
        let soldiers = world.my_units(None).iter().filter(|u| u.is_military()).count();
        let wanted = match tech {
            Tech::FeudalAge => villagers >= 20 || (villagers >= 10 && economy.stockpile().food >= 650),
            Tech::CastleAge => villagers >= 24 || (villagers >= 16 && economy.stockpile().food >= 800),
            Tech::ImperialAge => villagers >= 70 && soldiers >= 35,
            _ => false,
        };
        wanted.then(|| (tech, rules::tech_cost(tech)))
    }

    fn research_age(&self, world: &World, economy: &aoe_sdk::Economy, orders: &mut Orders,
                    pending: Option<(Tech, Stockpile)>) {
        let Some((tech, cost)) = pending else { return };
        if !covers(economy.stockpile(), cost, ZERO) { return; }
        if let Some(town) = world.my_complete_buildings(Some(BuildingKind::TownCenter)).into_iter()
            .find(|b| b.state.production_queue.is_empty())
        {
            orders.send(Order::Research { building: town.id(), tech });
        }
    }

    fn train_villagers(&self, world: &World, economy: &aoe_sdk::Economy, orders: &mut Orders,
                       pending: Option<(Tech, Stockpile)>) {
        let stock = economy.stockpile();
        let click_now = pending.is_some_and(|(_, cost)| covers(stock, cost, ZERO));
        if click_now || !economy.can_afford(rules::unit_cost(UnitKind::Villager)) { return; }
        let towns = world.my_complete_buildings(Some(BuildingKind::TownCenter));
        let villagers = world.my_units(Some(UnitKind::Villager)).len();
        let cap = match economy.age() {
            Age::Dark => 25,
            Age::Feudal => 48,
            Age::Castle => 150 + 25 * towns.len().saturating_sub(1),
            Age::Imperial => 230 + 35 * towns.len().saturating_sub(2),
        };
        if villagers >= cap { return; }
        if let Some(town) = towns.into_iter().filter(|b| b.state.production_queue.len() < 2)
            .min_by_key(|b| b.state.production_queue.len())
        {
            orders.send(Order::Train { building: town.id(), kind: UnitKind::Villager });
        }
    }

    fn build(&mut self, world: &World, economy: &aoe_sdk::Economy, home: TileCoord, orders: &mut Orders) {
        let tick = world.tick();
        if tick < self.next_build_tick || world.unfinished_buildings().len() >= 5 { return; }
        self.next_build_tick = tick + u64::from(world.tick_hz()) / 2;
        let age = rank(economy.age());
        let villagers = world.my_units(Some(UnitKind::Villager)).len();
        let count = |kind| world.my_buildings(Some(kind)).len();
        let open_houses = world.my_buildings(Some(BuildingKind::House)).iter().filter(|b| !b.complete()).count();
        if economy.free_population() < 5 && open_houses < 2 {
            if !economy.can_afford(rules::building_cost(BuildingKind::House)) { return; }
            if self.place(world, BuildingKind::House, home, 22, orders) { return; }
        }

        // The first unaffordable essential building holds the list: fields can never eat its wood.
        let mut wants = vec![
            (BuildingKind::LumberCamp, 1),
            (BuildingKind::Mill, 1),
            (BuildingKind::Market, 1),
            (BuildingKind::Barracks, 1),
            (BuildingKind::MiningCamp, 1),
        ];
        if age >= 1 {
            wants.push((BuildingKind::ArcheryRange, 1));
            wants.push((BuildingKind::Blacksmith, 1));
        }
        if age >= 2 {
            wants.push((BuildingKind::Stable, 1));
            wants.push((BuildingKind::SiegeWorkshop, 1));
            wants.push((BuildingKind::ArcheryRange, 2));
            wants.push((BuildingKind::Stable, (2 + villagers / 45).min(7)));
            wants.push((BuildingKind::TownCenter, if villagers >= 45 { 2 } else { 1 }));
            wants.push((BuildingKind::TownCenter, if villagers >= 90 { 3 } else { 2 }));
            wants.push((BuildingKind::TownCenter, if villagers >= 145 { 4 } else { 3 }));
            wants.push((BuildingKind::Castle, 1));
        }
        // Farms come after the Castle Age shopping list, not before it.
        wants.push((BuildingKind::Farm, (8 + villagers / 3).min(55)));
        if age >= 3 {
            wants.push((BuildingKind::University, 1));
            wants.push((BuildingKind::Stable, (4 + villagers / 40).min(10)));
            wants.push((BuildingKind::SiegeWorkshop, 2));
        }

        for (kind, desired) in wants {
            if count(kind) >= desired || !rules::building_buildable(kind)
                || rank(rules::building_required_age(kind)) > age
                || world.civilisation().is_some_and(|c| !c.building_available(kind))
            { continue; }
            if let Some(required) = rules::building_requires(kind)
                && world.my_complete_buildings(Some(required)).is_empty()
            { continue; }
            if !economy.can_afford(rules::building_cost(kind)) { return; }
            let anchor = match kind {
                BuildingKind::LumberCamp => world.nearest_resource(ResourceKind::Wood, home).map(|n| n.tile),
                BuildingKind::MiningCamp => world.nearest_resource(ResourceKind::Gold, home)
                    .or_else(|| world.nearest_resource(ResourceKind::Stone, home)).map(|n| n.tile),
                BuildingKind::Farm => world.my_complete_buildings(Some(BuildingKind::Mill)).first()
                    .map(|b| b.center()).or(Some(home)),
                BuildingKind::TownCenter if count(kind) > 1 => self.colony_site(world, home),
                _ => Some(home),
            };
            let Some(anchor) = anchor else { continue };
            if self.place(world, kind, anchor, if kind == BuildingKind::Farm { 10 } else { 24 }, orders) {
                return;
            }
        }
    }

    fn colony_site(&self, world: &World, home: TileCoord) -> Option<TileCoord> {
        world.resources_in(Some(ResourceKind::Gold), aoe_sdk::TileRect::new(
            TileCoord::new(home.x - 55, home.y - 55), TileCoord::new(home.x + 55, home.y + 55)))
            .into_iter()
            .filter(|n| distance_squared(n.tile, home) > 22 * 22 && world.land_reachable(home, n.tile))
            .min_by_key(|n| distance_squared(n.tile, home)).map(|n| n.tile)
            .or_else(|| Some(TileCoord::new(home.x + 20, home.y)))
    }

    fn place(&mut self, world: &World, kind: BuildingKind, near: TileCoord, radius: i32,
             orders: &mut Orders) -> bool {
        let Some(builder) = world.my_units(Some(UnitKind::Villager)).into_iter()
            .filter(|v| world.land_reachable(v.tile(), near))
            .min_by_key(|unit| distance_squared(unit.tile(), near))
        else { return false };
        let Some(site) = world.find_build_site(kind, near, radius, 1, &self.refused_sites) else {
            return false;
        };
        let sequence = orders.send(Order::Build { builders: vec![builder.id()], kind, origin: site });
        self.sites_asked.insert(sequence, site);
        true
    }

    fn research(&self, world: &World, economy: &aoe_sdk::Economy, orders: &mut Orders, reserve: Stockpile) {
        const WANTED: &[Tech] = &[
            Tech::Loom, Tech::DoubleBitAxe, Tech::HorseCollar, Tech::Fletching,
            Tech::Crossbowman, Tech::Bloodlines, Tech::Husbandry, Tech::Forging,
            Tech::ScaleBardingArmor, Tech::Cavalier, Tech::GoldMining, Tech::BowSaw,
            Tech::ChainBardingArmor, Tech::PlateBardingArmor, Tech::Arbalester,
            Tech::Bracer, Tech::Ballistics, Tech::Chemistry, Tech::Paladin,
            Tech::HeavyPlow, Tech::Wheelbarrow, Tech::HandCart, Tech::TwoManSaw,
            Tech::CappedRam, Tech::SiegeRam,
        ];
        let stock = economy.stockpile();
        for tech in WANTED {
            if economy.has_researched(*tech) { continue; }
            let Some(row) = self.techs.iter().find(|r| r.tech == *tech) else { continue };
            if !ready(world, economy, row) { continue; }
            let Some(building) = world.my_complete_buildings(Some(row.building)).into_iter()
                .find(|b| b.state.production_queue.is_empty() && b.state.queued_technologies().all(|t| t != *tech))
            else { continue };
            let cost = rules::tech_cost(*tech);
            if covers(stock, cost, reserve) {
                orders.send(Order::Research { building: building.id(), tech: *tech });
                return;
            }
        }
    }

    fn train(&self, world: &World, economy: &aoe_sdk::Economy, orders: &mut Orders, reserve: Stockpile) {
        let researched: Vec<Tech> = economy.researched().collect();
        let mut budget = minus(economy.stockpile(), reserve);
        let soldiers: Vec<_> = world.my_units(None).into_iter().filter(|u| u.is_military()).collect();
        let knights = soldiers.iter().filter(|u| rules::unit_profile(u.kind()).line == UnitKind::Knight).count();
        let bows = soldiers.iter().filter(|u| rules::unit_profile(u.kind()).line == UnitKind::Archer).count();
        let rams = soldiers.iter().filter(|u| rules::unit_profile(u.kind()).line == UnitKind::BatteringRam).count();
        let cavalry_threat = world.visible_enemies().iter().filter(|u| u.is_military()
            && rules::unit_counter_bonus(UnitKind::Spearman, u.kind()) > 5).count();
        let mut room = economy.free_population() as usize;
        let producers = [
            BuildingKind::Stable, BuildingKind::ArcheryRange,
            BuildingKind::SiegeWorkshop, BuildingKind::Barracks,
        ];
        for kind in producers {
            let options = world.civilisation().map_or_else(
                || rules::training_options(kind, economy.age(), &researched),
                |c| c.training_options(kind, economy.age(), &researched),
            );
            for building in world.my_complete_buildings(Some(kind)) {
                if room == 0 || building.state.production_queue.len() >= 3 { continue; }
                let choice = match kind {
                    BuildingKind::Stable => preferred(&options, &[UnitKind::Paladin, UnitKind::Cavalier,
                        UnitKind::Knight, UnitKind::LightCavalry]),
                    BuildingKind::ArcheryRange if bows < (8 + soldiers.len() / 5).min(45) =>
                        preferred(&options, &[UnitKind::Arbalester, UnitKind::Crossbowman, UnitKind::Archer]),
                    BuildingKind::ArcheryRange if budget.gold < 80 =>
                        preferred(&options, &[UnitKind::EliteSkirmisher, UnitKind::Skirmisher]),
                    BuildingKind::SiegeWorkshop if rams < 2 + soldiers.len() / 18 =>
                        preferred(&options, &[UnitKind::SiegeRam, UnitKind::CappedRam, UnitKind::BatteringRam]),
                    BuildingKind::Barracks if cavalry_threat > 2 || economy.stockpile().food > 2200 =>
                        preferred(&options, &[UnitKind::Halberdier, UnitKind::Pikeman, UnitKind::Spearman,
                            UnitKind::Champion, UnitKind::LongSwordsman, UnitKind::ManAtArms]),
                    _ => None,
                };
                // A civilisation without Knights still gets a real army, never a population of Scouts.
                let choice = choice.or_else(|| if kind == BuildingKind::Stable && knights == 0 {
                    options.iter().copied().find(|u| *u != UnitKind::Scout && rules::unit_profile(*u).armed)
                } else { None });
                let Some(unit) = choice else { continue };
                let cost = rules::unit_cost(unit);
                if !covers(budget, cost, ZERO) { continue; }
                budget = take(budget, cost);
                room -= 1;
                orders.send(Order::Train { building: building.id(), kind: unit });
            }
        }
    }

    fn trade(&mut self, world: &World, economy: &aoe_sdk::Economy, orders: &mut Orders) {
        if world.tick() < self.next_trade_tick { return; }
        self.next_trade_tick = world.tick() + 2 * u64::from(world.tick_hz());
        let markets = world.my_complete_buildings(Some(BuildingKind::Market));
        let Some(market) = markets.first() else { return };
        let s = economy.stockpile();
        let order = if s.wood < 170 && s.gold >= 280 {
            Some(Order::MarketBuy { building: market.id(), resource: TradeResource::Wood })
        } else if s.food < 180 && s.gold >= 400 {
            Some(Order::MarketBuy { building: market.id(), resource: TradeResource::Food })
        } else if economy.age() >= Age::Castle && s.stone < 180 && s.gold >= 750 {
            Some(Order::MarketBuy { building: market.id(), resource: TradeResource::Stone })
        } else if s.food > 1800 && s.gold < 650 {
            Some(Order::MarketSell { building: market.id(), resource: TradeResource::Food })
        } else if s.wood > 1000 && s.gold < 400 {
            Some(Order::MarketSell { building: market.id(), resource: TradeResource::Wood })
        } else { None };
        if let Some(order) = order { orders.send(order); }
    }

    fn idle_hands(&self, world: &World, economy: &aoe_sdk::Economy, orders: &mut Orders) {
        let s = economy.stockpile();
        let resource = if s.food < 250 { ResourceKind::Food }
            else if s.wood < 250 { ResourceKind::Wood }
            else if s.gold < 350 { ResourceKind::Gold } else { ResourceKind::Food };
        for villager in world.idle_units(Some(UnitKind::Villager)).into_iter().take(8) {
            if let Some(node) = world.nearest_resource(resource, villager.tile()) {
                orders.send(Order::Gather { unit: villager.id(), resource: node.id });
            }
        }
    }

    fn army(&mut self, world: &World, economy: &aoe_sdk::Economy, home: TileCoord, orders: &mut Orders) {
        let tick = world.tick();
        let hz = u64::from(world.tick_hz());
        let mut army: Vec<_> = world.my_units(None).into_iter()
            .filter(|u| u.is_military() && !rules::unit_profile(u.kind()).naval).collect();
        if army.is_empty() { self.wave = false; self.wave_owner = None; return; }
        army.sort_by_key(|u| (distance_squared(u.tile(), home), u.id()));

        let raiders: Vec<_> = world.visible_enemies().into_iter()
            .filter(|u| u.is_military() && distance_squared(u.tile(), home) <= 24 * 24).collect();
        if !raiders.is_empty() {
            let guards = army.iter().filter(|u| distance_squared(u.tile(), home) <= 30 * 30).count();
            if guards < raiders.len() + 3 || economy.age() < Age::Castle {
                if tick >= self.next_wave_tick {
                    self.next_wave_tick = tick + 5 * hz;
                    let ids = army.iter().map(|u| u.id()).collect();
                    let target = raiders.iter().min_by_key(|u| distance_squared(u.tile(), home)).unwrap().tile();
                    orders.send(Order::FormationMove { units: ids, formation: Formation::Line,
                        to: self.standable(world, target, home), queued: false, attack_move: true });
                }
            }
            if raiders.len() >= 3 && tick >= self.next_bell_tick {
                self.next_bell_tick = tick + 30 * hz;
                self.bell_at = tick;
                if let Some(town) = world.my_complete_buildings(Some(BuildingKind::TownCenter)).first() {
                    orders.send(Order::TownBell { building: town.id() });
                }
            }
        } else if self.bell_at > 0 && tick > self.bell_at + 12 * hz {
            self.bell_at = 0;
            for town in world.my_complete_buildings(Some(BuildingKind::TownCenter)) {
                orders.send(Order::BackToWork { building: town.id() });
            }
        }

        if economy.age() < Age::Castle {
            orders.focus_view(None);
            self.scout(world, home, orders);
            return;
        }
        let reserve = if self.wave { (army.len() / 5).max(8) } else { army.len() };
        let attack: Vec<_> = army.iter().skip(reserve).map(|u| u.id()).collect();
        let need = (20 + 6 * self.launches).min(56);
        if !self.wave && attack.len() >= need && tick >= self.next_wave_tick {
            self.wave = true;
            self.wave_owner = None;
            self.launches += 1;
            self.next_wave_tick = tick;
        }
        if self.wave && army.len() < 12 {
            self.wave = false;
            self.wave_owner = None;
            self.next_wave_tick = tick + 25 * hz;
        }

        if self.wave {
            if tick >= self.next_wave_tick {
                self.next_wave_tick = tick + 12 * hz;
                let target = self.choose_target(world, home);
                if let Some((owner, at)) = target {
                    self.wave_owner = Some(owner);
                    let ids: Vec<_> = army.iter().skip((army.len() / 5).max(8)).map(|u| u.id()).collect();
                    if !ids.is_empty() {
                        let to = self.standable(world, at, home);
                        orders.send(Order::FormationMove { units: ids.clone(), formation: Formation::Line,
                            to, queued: false, attack_move: true });
                        let centroid = army.iter().skip((army.len() / 5).max(8))
                            .fold((0i64, 0i64, 0usize), |(x, y, n), u| {
                                (x + i64::from(u.tile().x), y + i64::from(u.tile().y), n + 1)
                            });
                        if centroid.2 > 0 {
                            orders.focus_view(Some(TileCoord::new((centroid.0 / centroid.2 as i64) as i32,
                                (centroid.1 / centroid.2 as i64) as i32)));
                        }
                    }
                } else {
                    self.wave = false;
                    self.wave_owner = None;
                }
            }
        } else {
            orders.focus_view(None);
            self.scout(world, home, orders);
        }
        let _ = attack;
    }

    fn choose_target(&mut self, world: &World, home: TileCoord) -> Option<(aoe_sdk::PlayerId, TileCoord)> {
        // Finish the current owner before opening another front.
        if let Some(owner) = self.wave_owner {
            if let Some(k) = self.known.iter().filter(|(_, k)| k.owner == owner)
                .min_by_key(|(id, k)| (target_rank(k.kind), distance_squared(k.at, home), **id))
            {
                let at = self.standable(world, k.1.at, home);
                if world.land_reachable(home, at) { return Some((owner, k.1.at)); }
            }
            self.wave_owner = None;
        }
        let mut owners = std::collections::BTreeMap::<aoe_sdk::PlayerId, (usize, usize, i64)>::new();
        for k in self.known.values() {
            let row = owners.entry(k.owner).or_default();
            row.0 += 1;
            row.1 += usize::from(rules::trainable(k.kind).len() > 0);
            row.2 = row.2.min(distance_squared(k.at, home));
        }
        owners.into_iter().filter_map(|(owner, (buildings, trainers, dist))| {
            let k = self.known.iter().filter(|(_, k)| k.owner == owner)
                .min_by_key(|(id, k)| (target_rank(k.kind), distance_squared(k.at, home), **id))?;
            let at = self.standable(world, k.1.at, home);
            world.land_reachable(home, at).then_some((owner, k.1.at, buildings, trainers, dist))
        }).min_by_key(|(_, _, buildings, trainers, dist)| {
            (trainers * 30 + buildings * 2, *dist)
        }).map(|(owner, at, _, _, _)| (owner, at))
    }

    fn standable(&self, world: &World, at: TileCoord, from: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        for ring in 1..12_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs().max(dy.abs()) != ring { continue; }
                    let p = TileCoord::new((at.x + dx).clamp(1, w - 2), (at.y + dy).clamp(1, h - 2));
                    if world.passable(p) == Some(true) && world.land_reachable(from, p) { return p; }
                }
            }
        }
        at
    }

    fn scout(&mut self, world: &World, home: TileCoord, orders: &mut Orders) {
        if !self.known.is_empty() { return; }
        let Some(unit) = self.scout.and_then(|id| world.unit(id)) else { return };
        if world.tick() < self.next_scout_tick { return; }
        self.next_scout_tick = world.tick() + 12 * u64::from(world.tick_hz());
        let (w, h) = world.map_size();
        let points = [
            (w / 2, h / 6), (5 * w / 6, h / 2), (w / 2, 5 * h / 6),
            (w / 6, h / 2), (w / 6, h / 6), (5 * w / 6, h / 6),
            (5 * w / 6, 5 * h / 6), (w / 6, 5 * h / 6),
        ];
        let (x, y) = points[self.explore % points.len()];
        self.explore += 1;
        let to = self.standable(world, TileCoord::new(x, y), unit.tile());
        orders.send(Order::Move { unit: unit.id(), to });
        orders.focus_view(Some(to));
        let _ = home;
    }
}

fn preferred(options: &[UnitKind], wanted: &[UnitKind]) -> Option<UnitKind> {
    wanted.iter().copied().find(|u| options.contains(u))
}

fn target_rank(kind: BuildingKind) -> usize {
    if rules::trainable(kind).len() > 0 { 0 }
    else if matches!(kind, BuildingKind::TownCenter | BuildingKind::Castle) { 1 } else { 2 }
}

fn rank(age: Age) -> u8 {
    match age { Age::Dark => 0, Age::Feudal => 1, Age::Castle => 2, Age::Imperial => 3 }
}

fn ready(world: &World, economy: &aoe_sdk::Economy, t: &rules::Technology) -> bool {
    if economy.has_researched(t.tech) || t.prerequisite.is_some_and(|p| !economy.has_researched(p))
        || rank(t.age) > rank(economy.age())
    { return false; }
    if t.building_count > 0 {
        let done = t.building_kinds.iter()
            .filter(|kind| !world.my_complete_buildings(Some(**kind)).is_empty()).count();
        if done < t.building_count { return false; }
    }
    true
}

fn covers(stock: Stockpile, cost: Stockpile, keep: Stockpile) -> bool {
    stock.food >= cost.food.saturating_add(keep.food)
        && stock.wood >= cost.wood.saturating_add(keep.wood)
        && stock.gold >= cost.gold.saturating_add(keep.gold)
        && stock.stone >= cost.stone.saturating_add(keep.stone)
}

fn take(stock: Stockpile, cost: Stockpile) -> Stockpile {
    Stockpile { food: stock.food.saturating_sub(cost.food), wood: stock.wood.saturating_sub(cost.wood),
        gold: stock.gold.saturating_sub(cost.gold), stone: stock.stone.saturating_sub(cost.stone) }
}

fn minus(stock: Stockpile, reserve: Stockpile) -> Stockpile { take(stock, reserve) }
