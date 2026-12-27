//! The part the generic build order proved too slow to provide: a real army before the first
//! raid, and workers released after that raid has gone away.
use aoe_sdk::{
    Age, BuildingKind as B, CommandResult, EntityId, Event, Order, ResourceKind as R, Stockpile,
    Tech, TileCoord, TileRect, UnitKind as U, World, distance_squared, rules, program::Orders,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Opening {
    next_build: u64,
    next_train: u64,
    next_release: u64,
    asked_sites: BTreeMap<u64, TileCoord>,
    bad_sites: BTreeMap<TileCoord, u64>,
    clearing: Option<u64>,
}

impl Opening {
    pub fn learn(&mut self, events: &[Event], now: u64) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(site) = self.asked_sites.remove(sequence)
                && *result != CommandResult::Accepted
            {
                self.bad_sites.insert(site, now + 600);
                self.next_build = now + 20;
            }
        }
        self.bad_sites.retain(|_, until| *until > now);
    }

    /// Place the first Barracks with the starting timber, before Houses and camps can consume
    /// it. A second follows only in Feudal and only when the realm can pay without help.
    pub fn build(&mut self, world: &World, orders: &mut Orders) -> Option<Stockpile> {
        let now = world.tick();
        if now < self.next_build { return None; }
        let eco = world.economy()?;
        let home = world.town_center().map(|t| t.center())
            .or_else(|| world.my_units(None).first().map(|u| u.tile()))?;
        let villagers = world.my_units(Some(U::Villager));
        let barracks = world.my_buildings(Some(B::Barracks));
        let first = barracks.is_empty() && (world.seconds() < 3 || villagers.len() >= 6);
        let second = false;
        if !first && !second { return None; }
        let researched: Vec<Tech> = eco.researched().collect();
        let cost = world.civilisation().map_or_else(|| rules::building_cost(B::Barracks),
            |c| c.building_cost(B::Barracks, &researched));
        let avoid: Vec<_> = self.bad_sites.keys().copied().collect();
        for radius in [18, 28, 40] {
            if eco.stockpile().wood < cost.wood { break; }
            let Some(site) = world.find_build_site(B::Barracks, home, radius, 0, &avoid) else {
                continue;
            };
            let sides = sides(world, site);
            let mut crew: Vec<_> = villagers.iter().filter(|v| {
                sides.iter().any(|t| world.land_reachable(v.tile(), *t))
            }).collect();
            crew.sort_by_key(|v| (distance_squared(v.tile(), site), v.id()));
            let builders: Vec<_> = crew.iter().take(if first { 2 } else { 3 })
                .map(|v| v.id()).collect();
            if builders.is_empty() {
                self.bad_sites.insert(site, now + 600);
                continue;
            }
            let sequence = orders.send(Order::Build {
                builders, kind: B::Barracks, origin: site,
            });
            self.asked_sites.insert(sequence, site);
            self.next_build = now + 50;
            return Some(cost);
        }
        // A start can be ringed by trees: no amount of waiting makes a legal footprint appear.
        // Put two hands on each nearest tree once, both for timber and to open the Barracks site.
        if barracks.is_empty() {
            let area = TileRect::new(
                TileCoord::new(home.x - 18, home.y - 18),
                TileCoord::new(home.x + 19, home.y + 19),
            );
            let tree = world.resources_in(Some(R::Wood), area).into_iter()
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(tree) = tree && self.clearing != Some(tree.id) {
                self.clearing = Some(tree.id);
                let mut crew: Vec<_> = villagers.iter().collect();
                crew.sort_by_key(|v| (distance_squared(v.tile(), tree.tile), v.id()));
                for villager in crew.into_iter().take(2) {
                    orders.send(Order::Gather { unit: villager.id(), resource: tree.id });
                }
            }
        }
        self.next_build = now + 10;
        None
    }

    /// A seated Steward otherwise trains both Villagers and Fishing Ships behind our backs.
    /// Keep its useful resource weights and work assignment, but make every training queue an
    /// explicit decision here: boom, pause at the exact age threshold, then army and fleet.
    pub fn town(
        &mut self,
        world: &World,
        orders: &mut Orders,
        already_trained: &BTreeSet<EntityId>,
        bank: &mut Stockpile,
    ) {
        let Some(eco) = world.economy() else { return };
        let buildings = world.my_buildings(None);
        for building in &buildings {
            for g in building.garrison() {
                if let Some(report) = g.steward && report.training {
                    orders.send(Order::StewardSettings {
                        unit: g.id,
                        weights: report.weights,
                        cap: 100,
                        training: false,
                    });
                }
            }
        }
        let hidden = buildings.iter().flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager).count();
        let count = world.my_units(Some(U::Villager)).len() + hidden;
        let towns: Vec<_> = buildings.iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        let queued: usize = towns.iter().map(|b| {
            b.state.queued_units().filter(|k| *k == U::Villager).count()
        }).sum();
        let hold = match eco.age() {
            Age::Dark => count >= 21,
            Age::Feudal => count >= 32,
            Age::Castle => count >= 65,
            Age::Imperial => false,
        };
        let cap = match eco.age() {
            Age::Dark => 22,
            Age::Feudal => 60,
            Age::Castle => 140,
            Age::Imperial => (240 + 40 * towns.len().saturating_sub(1)).min(400),
        };
        if hold || count + queued >= cap { return; }
        let researched: Vec<Tech> = eco.researched().collect();
        let cost = world.civilisation().map_or_else(|| rules::unit_cost(U::Villager),
            |c| c.unit_cost(U::Villager, &researched));
        for town in towns {
            if !town.idle() || already_trained.contains(&town.id()) { continue; }
            if bank.food < cost.food || bank.wood < cost.wood
                || bank.gold < cost.gold || bank.stone < cost.stone
            {
                return;
            }
            charge(bank, cost);
            orders.send(Order::Train { building: town.id(), kind: U::Villager });
        }
    }

    /// Supplement, rather than duplicate, the generic producers. The adjusted bank already
    /// contains every order issued earlier in this decision.
    pub fn train(
        &mut self,
        world: &World,
        orders: &mut Orders,
        already_trained: &BTreeSet<EntityId>,
        bank: &mut Stockpile,
    ) {
        let now = world.tick();
        if now < self.next_train { return; }
        let Some(eco) = world.economy() else { return };
        let soldiers = world.my_units(None).into_iter().filter(|u| {
            u.is_military() && u.id() != world.primary_unit_id()
                && !rules::unit_profile(u.kind()).naval
        }).count();
        let villagers = world.my_units(Some(U::Villager)).len();
        let goal = match eco.age() {
            Age::Dark if villagers < 18 && world.seconds() < 720 => 4,
            Age::Dark => 0,
            Age::Feudal if villagers < 28 => 16,
            Age::Feudal => 0,
            Age::Castle if villagers < 60 => 24 + villagers / 4,
            Age::Castle => 0,
            Age::Imperial => 40 + villagers / 3,
        };
        if soldiers >= goal { return; }
        let researched: Vec<Tech> = eco.researched().collect();
        let producers: Vec<_> = world.my_complete_buildings(None).into_iter().filter(|b| {
            matches!(b.kind(), B::Barracks | B::ArcheryRange | B::Stable | B::Castle)
                && b.idle() && !already_trained.contains(&b.id())
        }).collect();
        for building in producers {
            let options = world.civilisation().map_or_else(
                || rules::training_options(building.kind(), eco.age(), &researched),
                |c| c.training_options(building.kind(), eco.age(), &researched),
            );
            let choice = options.into_iter().filter(|k| {
                let p = rules::unit_profile(*k);
                p.armed && !p.naval && !p.siege && *k != U::Scout
            }).filter(|k| {
                let c = unit_cost(world, &researched, *k);
                bank.food >= c.food + if eco.age() == Age::Dark { 20 } else { 100 }
                    && bank.wood >= c.wood && bank.gold >= c.gold && bank.stone >= c.stone
            }).max_by_key(|k| {
                let p = rules::unit_profile(*k);
                let c = unit_cost(world, &researched, *k);
                (p.range >= 3, c.food + c.wood + c.gold)
            });
            if let Some(kind) = choice {
                let cost = unit_cost(world, &researched, kind);
                charge(bank, cost);
                orders.send(Order::Train { building: building.id(), kind });
                self.next_train = now + u64::from(world.tick_hz().max(1));
                return;
            }
        }
    }

    /// BackToWork restores the former gather/farm/building job; unlike a bare Ungarrison it
    /// does not turn a whole sheltered economy into idle villagers. Soldiers stay inside.
    pub fn release(&mut self, world: &World, orders: &mut Orders) {
        let now = world.tick();
        if now < self.next_release { return; }
        self.next_release = now + 40;
        let enemies = world.visible_enemies();
        let mut sent = 0;
        for building in world.my_complete_buildings(None) {
            if !building.garrison().iter().any(|g| g.kind == U::Villager) { continue; }
            let threatened = enemies.iter().any(|e| {
                e.is_military() && distance_squared(e.tile(), building.center()) <= 25 * 25
            });
            if !threatened {
                orders.send(Order::BackToWork { building: building.id() });
                sent += 1;
                if sent == 4 { break; }
            }
        }
    }
}

fn sides(world: &World, site: TileCoord) -> Vec<TileCoord> {
    let mut out = Vec::new();
    for dy in -2..=2 {
        for dx in -2..=2 {
            let at = TileCoord::new(site.x + dx, site.y + dy);
            if world.passable(at) == Some(true) { out.push(at); }
        }
    }
    out
}

fn unit_cost(world: &World, researched: &[Tech], kind: U) -> Stockpile {
    world.civilisation().map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, researched))
}

fn charge(bank: &mut Stockpile, cost: Stockpile) {
    bank.food = bank.food.saturating_sub(cost.food);
    bank.wood = bank.wood.saturating_sub(cost.wood);
    bank.gold = bank.gold.saturating_sub(cost.gold);
    bank.stone = bank.stone.saturating_sub(cost.stone);
}
