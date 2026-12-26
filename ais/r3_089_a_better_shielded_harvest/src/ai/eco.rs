//! Villagers, buildings, research and training.
use super::{Asked, Wallet, age_rank, ask};
use aoe_sdk::{
    Building, BuildingKind as B, CommandResult, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TileRect, TradeResource, Unit, UnitKind as U, UnitTask, World, distance_squared,
    program::Orders,
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Food,
    Wood,
    Gold,
    Stone,
}

fn kind_of(role: Role) -> ResourceKind {
    match role {
        Role::Food => ResourceKind::Food,
        Role::Wood => ResourceKind::Wood,
        Role::Gold => ResourceKind::Gold,
        Role::Stone => ResourceKind::Stone,
    }
}

#[derive(Clone, Copy)]
struct Worker {
    role: Role,
    node: Option<u64>,
    /// Tick of the last order given to this worker.
    ordered: u64,
    fails: u8,
    building: Option<EntityId>,
    /// A Build order is on its way for this site.
    placing: Option<(B, u64)>,
    /// A food worker chopping wood because there was no food to be had.
    stopgap: bool,
}

#[derive(Default)]
pub struct Eco {
    workers: BTreeMap<EntityId, Worker>,
    bad_sites: BTreeSet<(i32, i32)>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_animals: BTreeSet<EntityId>,
    /// Foundations: first seen tick and the progress then.
    foundations: BTreeMap<EntityId, (u64, u16)>,
    /// Kinds ordered and not yet seen as a foundation: tick of the order.
    pending: BTreeMap<u8, (u64, usize)>,
    cleared_tick: u64,
    last_threat: u64,
    last_balance: u64,
    home: Option<TileCoord>,
    farm_fail: u64,
    /// No room for another farm around any mill or Town Center.
    crowded: bool,
    last_retry: u64,
}

struct Ctx<'a> {
    world: &'a World,
    now: u64,
    hz: u64,
    home: TileCoord,
    /// A walkable tile of my town, to ask what can be reached from there.
    ground: TileCoord,
    buildings: Vec<Building>,
}

impl Ctx<'_> {
    fn count(&self, kind: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind).count()
    }
    fn done(&self, kind: B) -> usize {
        self.buildings
            .iter()
            .filter(|b| b.kind() == kind && b.complete())
            .count()
    }
}

impl Eco {
    pub fn refused_site(&mut self, kind: B, tile: TileCoord, result: CommandResult) {
        use CommandResult::*;
        if matches!(
            result,
            RejectedInvalidPlacement
                | RejectedUnexploredPlacement
                | RejectedUnreachable
                | RejectedInvalidDestination
        ) {
            self.bad_sites.insert((tile.x, tile.y));
        }
        self.pending.remove(&(kind as u8));
    }
    pub fn refused_node(&mut self, node: u64, now: u64) {
        self.bad_nodes.insert(node, now);
    }
    pub fn refused_animal(&mut self, animal: EntityId) {
        self.bad_animals.insert(animal);
    }

    pub fn run(
        &mut self,
        world: &World,
        economy: &Economy,
        wallet: &mut Wallet,
        threats: &[Unit],
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) {
        let buildings = world.my_buildings(None);
        let towns: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .collect();
        let villagers = world.my_units(Some(U::Villager));
        if let Some(t) = towns.first() {
            self.home = Some(t.center());
        }
        let Some(home) = self.home.or_else(|| villagers.first().map(Unit::tile)) else {
            return;
        };
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        let ctx = Ctx {
            world,
            now,
            hz,
            home,
            ground: villagers
                .iter()
                .map(Unit::tile)
                .filter(|t| world.land_reachable(*t, *t))
                .min_by_key(|t| distance_squared(*t, home))
                .unwrap_or(home),
            buildings: buildings.clone(),
        };
        if now > self.cleared_tick + 150 * hz {
            self.cleared_tick = now;
            self.bad_sites.clear();
            self.bad_animals.clear();
        }
        self.bad_nodes.retain(|_, t| now < *t + 400 * hz);
        self.pending.retain(|k, (tick, before)| {
            let have = buildings.iter().filter(|b| b.kind() as u8 == *k).count();
            have <= *before && now < *tick + 8 * hz
        });

        // Register the living.
        let alive: BTreeSet<EntityId> = villagers.iter().map(Unit::id).collect();
        self.workers.retain(|id, _| alive.contains(id));
        for v in &villagers {
            if !self.workers.contains_key(&v.id()) {
                let role = self.neediest(economy, villagers.len());
                self.workers.insert(
                    v.id(),
                    Worker {
                        role,
                        node: None,
                        ordered: 0,
                        fails: 0,
                        building: None,
                        placing: None,
                        stopgap: false,
                    },
                );
            }
        }

        let hiding = self.shelter(&ctx, &villagers, threats, orders);
        // Farms have the first claim on wood, or buildings eat it all and food stops.
        let mut farm_money = *wallet;
        if economy.free_population() < 3 {
            farm_money.reserve(rules::building_cost(B::House));
        }
        let before = farm_money.0.wood;
        self.work(&ctx, &mut farm_money, &villagers, &hiding, asked, orders);
        wallet.0.wood = wallet.0.wood.saturating_sub(before - farm_money.0.wood);
        self.spend(&ctx, economy, wallet, &villagers, threats, asked, orders);
        self.foundations_need_hands(&ctx, &villagers, orders);
        self.balance(&ctx, economy, villagers.len(), &villagers, orders);
    }

    // ---- villagers ----

    fn shares(&self, economy: &Economy, count: usize) -> [usize; 4] {
        let age = age_rank(economy.age());
        let s = economy.stockpile();
        // food, wood, gold, stone in percent
        let advancing = count >= 20;
        let mut p: [i32; 4] = match age {
            0 if count < 9 => [75, 25, 0, 0],
            0 if !advancing => [64, 36, 0, 0],
            0 => [50, 38, 12, 0],
            1 => [64, 14, 16, 6],
            _ => [44, 18, 24, 14],
        };
        if age >= 2 {
            if s.stone >= 300 {
                p[0] += p[3];
                p[3] = 0;
            }
            if s.wood > 600 {
                p[1] = if s.wood > 2000 { 5 } else { 12 };
            }
            if s.food > 800 && s.gold < s.food {
                p[0] -= if s.food > 2000 { 25 } else { 14 };
                p[2] += 16;
            }
            if s.gold > 800 && s.food < s.gold {
                p[2] -= if s.gold > 2000 { 22 } else { 12 };
                p[0] += 16;
            }
        }
        let total: i32 = p.iter().sum();
        let mut out = [0; 4];
        for i in 0..4 {
            out[i] = (count as i32 * p[i] / total.max(1)) as usize;
        }
        let used: usize = out.iter().sum();
        out[0] += count - used;
        out
    }

    fn counts(&self) -> [usize; 4] {
        let mut have = [0; 4];
        for w in self.workers.values() {
            have[w.role as usize] += 1;
        }
        have
    }

    fn neediest(&self, economy: &Economy, count: usize) -> Role {
        let want = self.shares(economy, count);
        let have = self.counts();
        let roles = [Role::Food, Role::Wood, Role::Gold, Role::Stone];
        *roles
            .iter()
            .max_by_key(|r| want[**r as usize] as i64 - have[**r as usize] as i64)
            .unwrap_or(&Role::Food)
    }

    fn balance(
        &mut self,
        ctx: &Ctx,
        economy: &Economy,
        count: usize,
        villagers: &[Unit],
        orders: &mut Orders,
    ) {
        if ctx.now < self.last_balance + 6 * ctx.hz {
            return;
        }
        self.last_balance = ctx.now;
        let want = self.shares(economy, count);
        let mut have = self.counts();
        let roles = [Role::Food, Role::Wood, Role::Gold, Role::Stone];
        for _ in 0..4 {
            let over = *roles
                .iter()
                .max_by_key(|r| have[**r as usize] as i64 - want[**r as usize] as i64)
                .unwrap_or(&Role::Food);
            let under = *roles
                .iter()
                .max_by_key(|r| want[**r as usize] as i64 - have[**r as usize] as i64)
                .unwrap_or(&Role::Food);
            if have[over as usize] <= want[over as usize] + 1
                || have[under as usize] >= want[under as usize]
            {
                break;
            }
            let moved = villagers.iter().find(|v| {
                self.workers
                    .get(&v.id())
                    .is_some_and(|w| w.role == over && w.building.is_none() && w.placing.is_none())
            });
            let Some(v) = moved else { break };
            if let Some(w) = self.workers.get_mut(&v.id()) {
                w.role = under;
                w.node = None;
                w.ordered = 0;
                orders.send(Order::Stop { unit: v.id() });
            }
            have[over as usize] -= 1;
            have[under as usize] += 1;
        }
    }

    fn shelter(
        &mut self,
        ctx: &Ctx,
        villagers: &[Unit],
        threats: &[Unit],
        orders: &mut Orders,
    ) -> BTreeSet<EntityId> {
        let mut hiding = BTreeSet::new();
        let towns: Vec<&Building> = ctx
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .collect();
        if !threats.is_empty() {
            let mut room: Vec<i32> = towns.iter().map(|t| 15 - t.garrison().len() as i32).collect();
            for v in villagers {
                let near = threats
                    .iter()
                    .any(|e| distance_squared(e.tile(), v.tile()) <= 36);
                if !near {
                    continue;
                }
                self.last_threat = ctx.now;
                let town = towns
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| {
                        room[*i] > 0 && distance_squared(t.center(), v.tile()) <= 24 * 24
                    })
                    .min_by_key(|(_, t)| distance_squared(t.center(), v.tile()));
                if let Some((i, t)) = town {
                    room[i] -= 1;
                    hiding.insert(v.id());
                    if let Some(w) = self.workers.get_mut(&v.id())
                        && ctx.now > w.ordered + 4 * ctx.hz
                    {
                        w.ordered = ctx.now;
                        w.building = None;
                        orders.send(Order::Garrison {
                            unit: v.id(),
                            building: t.id(),
                        });
                    }
                }
            }
        }
        // A seated Steward spends the stockpile on its own ideas (docks, say): put it out.
        for t in &towns {
            for g in t.garrison().iter().filter(|g| g.kind == U::Steward) {
                if ctx.now % (10 * ctx.hz) < ctx.hz / 2 {
                    orders.send(Order::Ungarrison {
                        building: t.id(),
                        unit: Some(g.id),
                    });
                }
            }
        }
        if ctx.now > self.last_threat + 8 * ctx.hz {
            for t in &towns {
                if !t.garrison().is_empty() {
                    orders.send(Order::Ungarrison {
                        building: t.id(),
                        unit: None,
                    });
                }
            }
        }
        hiding
    }

    fn drop_offs(ctx: &Ctx, role: Role) -> Vec<TileCoord> {
        ctx.buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && (b.kind() == B::TownCenter
                        || match role {
                            Role::Food => b.kind() == B::Mill,
                            Role::Wood => b.kind() == B::LumberCamp,
                            Role::Gold | Role::Stone => b.kind() == B::MiningCamp,
                        })
            })
            .map(Building::center)
            .collect()
    }

    /// The free node of a resource that lies closest to one of my drop-off sites.
    fn best_node(
        &self,
        ctx: &Ctx,
        role: Role,
        from: TileCoord,
        used: &BTreeMap<u64, u8>,
    ) -> Option<(u64, i64)> {
        let drops = Self::drop_offs(ctx, role);
        let limit = match role {
            Role::Wood => 2,
            Role::Gold => 5,
            Role::Food | Role::Stone => 6,
        };
        let mut anchors = drops.clone();
        anchors.sort_by_key(|d| distance_squared(*d, from));
        anchors.truncate(4);
        if anchors.is_empty() {
            anchors.push(ctx.home);
        }
        // Trees across a river are no use: the node needs a walkable way beside it.
        let walkable = |t: TileCoord| {
            [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                ctx.world
                    .land_reachable(ctx.ground, TileCoord::new(t.x + d.0, t.y + d.1))
            })
        };
        let mut fallback = None;
        for radius in [10, 24, 48] {
            let mut found: Vec<(i64, u64, i64, TileCoord)> = Vec::new();
            for a in &anchors {
                let area = TileRect::new(
                    TileCoord::new(a.x - radius, a.y - radius),
                    TileCoord::new(a.x + radius + 1, a.y + radius + 1),
                );
                for n in ctx.world.resources_in(Some(kind_of(role)), area) {
                    if self.bad_nodes.contains_key(&n.id)
                        || used.get(&n.id).copied().unwrap_or(0) >= limit
                    {
                        continue;
                    }
                    let to_drop = distance_squared(n.tile, *a);
                    let score = to_drop * 4 + distance_squared(n.tile, from);
                    found.push((score, n.id, to_drop, n.tile));
                }
            }
            found.sort_unstable_by_key(|f| (f.0, f.1));
            found.dedup_by_key(|f| f.1);
            if fallback.is_none() {
                fallback = found.first().map(|f| (f.1, f.2));
            }
            if let Some(f) = found.iter().take(300).find(|f| walkable(f.3)) {
                return Some((f.1, f.2));
            }
        }
        fallback
    }

    fn work(
        &mut self,
        ctx: &Ctx,
        wallet: &mut Wallet,
        villagers: &[Unit],
        hiding: &BTreeSet<EntityId>,
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) {
        let mut used: BTreeMap<u64, u8> = BTreeMap::new();
        for w in self.workers.values() {
            if let Some(n) = w.node {
                *used.entry(n).or_default() += 1;
            }
        }
        let mut farmed: Vec<TileRect> = Vec::new();
        for v in villagers {
            if !v.idle() {
                for b in &ctx.buildings {
                    if b.kind() == B::Farm && b.footprint().contains(v.tile()) {
                        farmed.push(b.footprint());
                    }
                }
            }
        }
        // Send stand-in woodcutters back to look for food.
        if ctx.now > self.last_retry + 20 * ctx.hz && wallet.has(rules::building_cost(B::Farm)) {
            self.last_retry = ctx.now;
            let mut left = 8;
            for v in villagers {
                if left == 0 {
                    break;
                }
                if let Some(w) = self.workers.get_mut(&v.id())
                    && w.stopgap
                    && w.role == Role::Food
                {
                    left -= 1;
                    w.stopgap = false;
                    w.node = None;
                    w.ordered = 0;
                    orders.send(Order::Stop { unit: v.id() });
                }
            }
        }
        let mut budget = 20;
        for v in villagers {
            if budget == 0 {
                break;
            }
            if !v.idle() || hiding.contains(&v.id()) {
                continue;
            }
            let Some(mut w) = self.workers.get(&v.id()).copied() else {
                continue;
            };
            if ctx.now < w.ordered + 2 * ctx.hz {
                continue;
            }
            // Idle right after a gather order: the node does not work.
            if ctx.now < w.ordered + 5 * ctx.hz && w.node.is_some() {
                w.fails += 1;
                if w.fails >= 3 {
                    if let Some(n) = w.node {
                        self.bad_nodes.insert(n, ctx.now);
                    }
                    w.fails = 0;
                }
            }
            w.node = None;
            w.building = None;
            w.placing = None;
            w.ordered = ctx.now;
            budget -= 1;
            let role = w.role;
            w.stopgap = role == Role::Food;
            if role == Role::Food {
                if self.feed(ctx, v, &mut w, &mut used, &farmed, wallet, asked, orders) {
                    w.stopgap = false;
                    self.workers.insert(v.id(), w);
                    continue;
                }
            }
            let order_role = if role == Role::Food { Role::Wood } else { role };
            let found = self
                .best_node(ctx, order_role, v.tile(), &used)
                .or_else(|| self.best_node(ctx, Role::Wood, v.tile(), &used));
            if let Some((node, _)) = found {
                *used.entry(node).or_default() += 1;
                w.node = Some(node);
                ask(
                    orders,
                    asked,
                    Order::Gather {
                        unit: v.id(),
                        resource: node,
                    },
                    Asked::Node(node),
                );
            } else if ctx.world.land_reachable(v.tile(), v.tile()) {
                // Nothing known: walk outwards to look.
                let (width, height) = ctx.world.map_size();
                let a = (v.id().to_bits_like() + ctx.now / (20 * ctx.hz)) % 8;
                let dirs = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
                let d = dirs[a as usize];
                let to = TileCoord::new(
                    (ctx.home.x + d.0 * 18).clamp(2, width - 3),
                    (ctx.home.y + d.1 * 18).clamp(2, height - 3),
                );
                orders.send(Order::Move { unit: v.id(), to });
            }
            self.workers.insert(v.id(), w);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn feed(
        &mut self,
        ctx: &Ctx,
        v: &Unit,
        w: &mut Worker,
        used: &mut BTreeMap<u64, u8>,
        farmed: &[TileRect],
        wallet: &mut Wallet,
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) -> bool {
        // Animals close to a place that takes food.
        let drops = Self::drop_offs(ctx, Role::Food);
        let animal = ctx
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                use aoe_sdk::AnimalKind as K;
                let tile = a.position.tile_floor();
                !self.bad_animals.contains(&a.id)
                    && a.food_remaining > 0
                    && a.kind != K::Wolf
                    && (a.owner.is_none() || a.owner == ctx.world.me())
                    // Living boar kill farmers and living deer run away.
                    && (a.kind == K::Sheep || a.hp == 0)
                    && drops.iter().any(|d| distance_squared(*d, tile) <= 14 * 14)
            })
            .min_by_key(|a| {
                // Carcasses rot: finish them first. Then sheep, then the rest.
                let class = if a.hp == 0 {
                    0
                } else if a.kind == aoe_sdk::AnimalKind::Sheep {
                    1
                } else {
                    2
                };
                (class, distance_squared(a.position.tile_floor(), ctx.home))
            });
        if let Some(a) = animal {
            ask(
                orders,
                asked,
                Order::Hunt {
                    units: vec![v.id()],
                    animal: a.id,
                },
                Asked::Animal(a.id),
            );
            return true;
        }
        // A farm nobody works.
        let farm = ctx
            .buildings
            .iter()
            .filter(|b| {
                b.kind() == B::Farm
                    && b.complete()
                    && b.state.food_remaining != Some(0)
                    && !farmed.contains(&b.footprint())
                    && !self.workers.values().any(|o| o.building == Some(b.id()))
            })
            .min_by_key(|b| distance_squared(b.center(), v.tile()));
        if let Some(f) = farm {
            w.building = Some(f.id());
            orders.send(Order::Farm {
                unit: v.id(),
                farm: f.id(),
            });
            return true;
        }
        // Berries.
        if let Some((node, to_drop)) = self.best_node(ctx, Role::Food, v.tile(), used)
            && to_drop <= 14 * 14
        {
            *used.entry(node).or_default() += 1;
            w.node = Some(node);
            ask(
                orders,
                asked,
                Order::Gather {
                    unit: v.id(),
                    resource: node,
                },
                Asked::Node(node),
            );
            return true;
        }
        // Plough a new farm.
        if ctx.done(B::Mill) > 0 && ctx.now >= self.farm_fail {
            if wallet.take(rules::building_cost(B::Farm)) {
                let mut anchors: Vec<TileCoord> = drops.clone();
                anchors.sort_by_key(|d| distance_squared(*d, v.tile()));
                for a in anchors {
                    if let Some(site) = self.site(ctx, B::Farm, a, 11, 0) {
                        let id = v.id();
                        ask(
                            orders,
                            asked,
                            Order::Build {
                                builders: vec![id],
                                kind: B::Farm,
                                origin: site,
                            },
                            Asked::Site(B::Farm, site),
                        );
                        // Do not offer the same ground to the next farmer.
                        self.bad_sites.insert((site.x, site.y));
                        for dx in -3..=3 {
                            for dy in -3..=3 {
                                self.bad_sites.insert((site.x + dx, site.y + dy));
                            }
                        }
                        w.placing = Some((B::Farm, ctx.now));
                        return true;
                    }
                }
                self.farm_fail = ctx.now + 5 * ctx.hz;
                self.crowded = true;
            }
        }
        false
    }

    // ---- building ----

    fn site(
        &self,
        ctx: &Ctx,
        kind: B,
        near: TileCoord,
        radius: i32,
        gap: i32,
    ) -> Option<TileCoord> {
        let avoid: Vec<TileCoord> = self
            .bad_sites
            .iter()
            .map(|&(x, y)| TileCoord::new(x, y))
            .collect();
        ctx.world.find_build_site(kind, near, radius, gap, &avoid)
    }

    /// Place one building if it can be paid. True when the money is spoken for.
    #[allow(clippy::too_many_arguments)]
    fn place(
        &mut self,
        ctx: &Ctx,
        wallet: &mut Wallet,
        kind: B,
        near: TileCoord,
        builders: usize,
        villagers: &[Unit],
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) -> bool {
        if self.pending.contains_key(&(kind as u8)) {
            return true;
        }
        let cost = rules::building_cost(kind);
        if !wallet.has(cost) {
            wallet.reserve(cost);
            return true;
        }
        let gap = i32::from(!matches!(kind, B::LumberCamp | B::MiningCamp | B::Mill));
        let site = self
            .site(ctx, kind, near, 14, gap)
            .or_else(|| self.site(ctx, kind, near, 30, 0))
            .or_else(|| self.site(ctx, kind, ctx.home, 60, 0));
        let Some(site) = site else {
            return false;
        };
        let mut chosen: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                self.workers
                    .get(&v.id())
                    .is_some_and(|w| w.placing.is_none())
            })
            .collect();
        chosen.sort_by_key(|v| {
            let w = &self.workers[&v.id()];
            let busy = i64::from(v.state.task == UnitTask::Building) * 100_000;
            busy + i64::from(w.role == Role::Gold) * 200 + distance_squared(v.tile(), site)
        });
        chosen.truncate(builders);
        if chosen.is_empty() {
            return false;
        }
        let ids: Vec<EntityId> = chosen.iter().map(|v| v.id()).collect();
        for id in &ids {
            if let Some(w) = self.workers.get_mut(id) {
                w.node = None;
                w.building = None;
                w.ordered = ctx.now;
                w.placing = Some((kind, ctx.now));
            }
        }
        wallet.reserve(cost);
        self.pending
            .insert(kind as u8, (ctx.now, ctx.count(kind)));
        ask(
            orders,
            asked,
            Order::Build {
                builders: ids,
                kind,
                origin: site,
            },
            Asked::Site(kind, site),
        );
        true
    }

    fn foundations_need_hands(&mut self, ctx: &Ctx, villagers: &[Unit], orders: &mut Orders) {
        let open: Vec<&Building> = ctx.buildings.iter().filter(|b| !b.complete()).collect();
        let ids: BTreeSet<EntityId> = open.iter().map(|b| b.id()).collect();
        self.foundations.retain(|id, _| ids.contains(id));
        for b in open {
            let progress = b.state.progress_permille;
            let entry = *self
                .foundations
                .entry(b.id())
                .or_insert((ctx.now, progress));
            if ctx.now < entry.0 + 6 * ctx.hz {
                continue;
            }
            if progress > entry.1 {
                self.foundations.insert(b.id(), (ctx.now, progress));
                continue;
            }
            // Stuck: give up on a site nobody can reach, else send someone.
            if progress == 0 && ctx.now > entry.0 + 60 * ctx.hz {
                let f = b.footprint();
                self.bad_sites.insert((f.min.x, f.min.y));
                orders.send(Order::CancelConstruction { building: b.id() });
                self.foundations.remove(&b.id());
                continue;
            }
            if (ctx.now - entry.0) % (15 * ctx.hz) >= ctx.hz / 2 + 6 * ctx.hz {
                continue;
            }
            let builder = villagers
                .iter()
                .filter(|v| v.state.task != UnitTask::Building)
                .min_by_key(|v| distance_squared(v.tile(), b.center()));
            if let Some(v) = builder {
                if let Some(w) = self.workers.get_mut(&v.id()) {
                    w.ordered = ctx.now;
                    w.node = None;
                    w.building = Some(b.id());
                }
                orders.send(Order::Construct {
                    builders: vec![v.id()],
                    building: b.id(),
                });
            }
        }
    }

    /// Where the next camp goes: beside resources that are far from any drop-off.
    fn camp_spot(&self, ctx: &Ctx, role: Role, far: i64) -> Option<TileCoord> {
        let none = BTreeMap::new();
        let (node, to_drop) = self.best_node(ctx, role, ctx.home, &none)?;
        if to_drop <= far * far {
            return None;
        }
        let drops = Self::drop_offs(ctx, role);
        let anchor = drops.first().copied().unwrap_or(ctx.home);
        let area = TileRect::new(
            TileCoord::new(anchor.x - 48, anchor.y - 48),
            TileCoord::new(anchor.x + 49, anchor.y + 49),
        );
        ctx.world
            .resources_in(Some(kind_of(role)), area)
            .into_iter()
            .find(|n| n.id == node)
            .map(|n| n.tile)
    }

    #[allow(clippy::too_many_arguments)]
    fn spend(
        &mut self,
        ctx: &Ctx,
        economy: &Economy,
        wallet: &mut Wallet,
        villagers: &[Unit],
        threats: &[Unit],
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) {
        let age = age_rank(economy.age());
        let n = villagers.len();
        let towns: Vec<&Building> = ctx
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .collect();
        let researching = |t: Tech| {
            ctx.buildings
                .iter()
                .any(|b| b.state.queued_technologies().any(|q| q == t))
        };
        let advancing = researching(Tech::FeudalAge)
            || researching(Tech::CastleAge)
            || researching(Tech::ImperialAge);

        // Houses.
        let producers = ctx.done(B::Stable) + towns.len() + ctx.done(B::Barracks);
        let headroom = 2 + 2 * producers as u32;
        let coming: u32 = ctx
            .buildings
            .iter()
            .filter(|b| !b.complete() && matches!(b.kind(), B::House | B::TownCenter))
            .count() as u32
            * 5;
        if economy.free_population() + coming < headroom && economy.population_cap() < 350 {
            let toward = TileCoord::new(ctx.home.x, ctx.home.y);
            let spread = (ctx.count(B::House) as i32 / 8) * 4;
            self.place(
                ctx,
                wallet,
                B::House,
                TileCoord::new(toward.x - 6 - spread, toward.y - 6),
                1,
                villagers,
                asked,
                orders,
            );
        }

        // The road to the Castle Age.
        let feudal_ready = n >= 22;
        if age == 0 && !advancing && feudal_ready && !towns.is_empty() {
            let cost = rules::tech_cost(Tech::FeudalAge);
            if wallet.take(cost) {
                if let Some(t) = towns.iter().find(|t| t.idle()) {
                    orders.send(Order::Research {
                        building: t.id(),
                        tech: Tech::FeudalAge,
                    });
                }
            } else {
                wallet.reserve(cost);
            }
        }

        // Fresh ground for farms.
        if self.crowded && ctx.done(B::Mill) == ctx.count(B::Mill) && ctx.count(B::Mill) < 9 {
            let ring = [(14, 0), (-14, 0), (0, 14), (0, -14), (14, 14), (-14, -14), (14, -14), (-14, 14)];
            let (width, height) = ctx.world.map_size();
            let spot = (0..ring.len())
                .filter_map(|i| {
                    let d = ring[(i + ctx.count(B::Mill)) % ring.len()];
                    let near = TileCoord::new(
                        (ctx.home.x + d.0).clamp(4, width - 8),
                        (ctx.home.y + d.1).clamp(4, height - 8),
                    );
                    self.site(ctx, B::Mill, near, 9, 4)
                })
                .next()
                .or_else(|| self.site(ctx, B::Mill, ctx.home, 45, 4));
            if let Some(spot) = spot
                && self.place(ctx, wallet, B::Mill, spot, 1, villagers, asked, orders)
            {
                self.crowded = false;
            }
        }

        // Camps and the mill.
        if ctx.count(B::Mill) == 0 && n >= 7 {
            let spot = self.camp_spot(ctx, Role::Food, 7).unwrap_or(ctx.home);
            self.place(ctx, wallet, B::Mill, spot, 1, villagers, asked, orders);
        }
        if n >= 8 {
            // Few camps: each costs as much as a farm and a half.
            let camps = ctx.count(B::LumberCamp);
            let most = (1 + self.counts()[Role::Wood as usize] / 9).min(5);
            let far = if camps == 0 { 7 } else { 11 };
            if let Some(spot) = self.camp_spot(ctx, Role::Wood, far)
                && ctx.done(B::LumberCamp) == camps
                && camps < most
            {
                self.place(ctx, wallet, B::LumberCamp, spot, 1, villagers, asked, orders);
            } else if camps == 0 {
                self.place(ctx, wallet, B::LumberCamp, ctx.home, 1, villagers, asked, orders);
            }
        }
        if (age >= 1 || researching(Tech::FeudalAge))
            && let Some(spot) = self.camp_spot(ctx, Role::Gold, 7)
            && ctx.done(B::MiningCamp) == ctx.count(B::MiningCamp)
            && ctx.count(B::MiningCamp) < (1 + self.counts()[Role::Gold as usize] / 10).min(8)
        {
            self.place(ctx, wallet, B::MiningCamp, spot, 1, villagers, asked, orders);
        }
        // Castles, Town Centers and Knights need stone and gold that a 4-camp cap starved.
        if age >= 1
            && economy.stockpile().stone < 400
            && self.counts()[Role::Stone as usize] > 0
            && let Some(spot) = self.camp_spot(ctx, Role::Stone, 7)
            && ctx.done(B::MiningCamp) == ctx.count(B::MiningCamp)
            && ctx.count(B::MiningCamp) < 8
        {
            self.place(ctx, wallet, B::MiningCamp, spot, 1, villagers, asked, orders);
        }

        // Where war buildings go: a little toward the middle of the map.
        let (width, height) = ctx.world.map_size();
        let front = TileCoord::new(
            ctx.home.x + (width / 2 - ctx.home.x).signum() * 9,
            ctx.home.y + (height / 2 - ctx.home.y).signum() * 9,
        );

        if ctx.count(B::Barracks) == 0 && (n >= 19 || advancing && age == 0) && ctx.done(B::Mill) > 0 {
            self.place(ctx, wallet, B::Barracks, front, 1, villagers, asked, orders);
        }
        if age >= 1 && ctx.done(B::Barracks) > 0 {
            if ctx.count(B::Stable) == 0 {
                self.place(ctx, wallet, B::Stable, front, 2, villagers, asked, orders);
            }
            if ctx.count(B::Blacksmith) == 0 {
                self.place(ctx, wallet, B::Blacksmith, front, 2, villagers, asked, orders);
            }
        }

        if age == 1 && !advancing && n >= 25 {
            let cost = rules::tech_cost(Tech::CastleAge);
            let two = ctx.done(B::Stable).min(1) + ctx.done(B::Blacksmith).min(1) >= 2;
            if two && wallet.has(cost) {
                if let Some(t) = towns.iter().find(|t| t.idle()) {
                    orders.send(Order::Research {
                        building: t.id(),
                        tech: Tech::CastleAge,
                    });
                }
            }
            wallet.reserve(cost);
        }

        // More Town Centers, then more Stables.
        let castle_coming = age >= 2;
        if castle_coming && ctx.count(B::TownCenter) < 3 && (n >= 26 || towns.is_empty()) {
            let near = self
                .camp_spot(ctx, Role::Gold, 7)
                .unwrap_or(TileCoord::new(ctx.home.x + 8, ctx.home.y + 8));
            self.place(ctx, wallet, B::TownCenter, near, 4, villagers, asked, orders);
        }

        // Villagers.
        // Below the Castle Age the Town Center must come free for the research.
        let goal = match age {
            0 if researching(Tech::FeudalAge) => 26,
            0 => 22,
            1 if researching(Tech::CastleAge) => 34,
            1 => 27,
            _ => 90,
        };
        let queued: usize = towns.iter().map(|t| t.state.queued_units().count()).sum();
        let mut total = n + queued;
        for t in &towns {
            if t.state.production_queue.len() < 1
                && total < goal
                && wallet.take(rules::unit_cost(U::Villager))
            {
                orders.send(Order::Train {
                    building: t.id(),
                    kind: U::Villager,
                });
                total += 1;
            }
        }

        // Spears if somebody comes before the knights do.
        let soldiers = ctx
            .world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military())
            .count();
        let early = !threats.is_empty() && soldiers < threats.len() + 2 && age < 3;
        if early {
            for b in ctx.buildings.iter().filter(|b| b.kind() == B::Barracks && b.idle()) {
                let kind = if economy.has_researched(Tech::Pikeman) {
                    U::Pikeman
                } else if age >= 1 {
                    U::Spearman
                } else {
                    U::Militia
                };
                if wallet.take(rules::unit_cost(kind)) {
                    orders.send(Order::Train {
                        building: b.id(),
                        kind,
                    });
                }
            }
        }

        if age < 2 {
            if age == 1 {
                self.research(ctx, economy, wallet, &[Tech::DoubleBitAxe], orders);
            }
            return;
        }

        // Gold never runs out: when food does, buy it.
        let s = economy.stockpile();
        if s.food < 150 && s.gold > 600 {
            if ctx.count(B::Market) == 0 {
                self.place(ctx, wallet, B::Market, front, 2, villagers, asked, orders);
            }
            if economy.market_prices().food <= 300
                && let Some(market) = ctx
                    .buildings
                    .iter()
                    .find(|b| b.kind() == B::Market && b.complete())
            {
                orders.send(Order::MarketBuy {
                    building: market.id(),
                    resource: TradeResource::Food,
                });
                wallet.0.gold = wallet.0.gold.saturating_sub(rules::market_quote(
                    economy.market_prices().food,
                    true,
                ));
            }
        }

        // Knights.
        let knight = if economy.has_researched(Tech::Paladin) {
            U::Paladin
        } else if economy.has_researched(Tech::Cavalier) {
            U::Cavalier
        } else {
            U::Knight
        };
        self.research(
            ctx,
            economy,
            wallet,
            &[Tech::GoldMining, Tech::DoubleBitAxe, Tech::HorseCollar],
            orders,
        );
        for b in ctx
            .buildings
            .iter()
            .filter(|b| b.kind() == B::Stable && b.idle())
        {
            if wallet.take(rules::unit_cost(knight)) {
                orders.send(Order::Train {
                    building: b.id(),
                    kind: knight,
                });
            }
        }
        let rich = wallet.0.food > 200 && wallet.0.gold > 200 && wallet.0.wood >= 175;
        let stables = ctx.count(B::Stable);
        let least = if n >= 45 { 5 } else { 3 };
        if stables < least || rich && stables < 14 && stables < ctx.done(B::Stable) + 2 {
            self.place(ctx, wallet, B::Stable, front, 2, villagers, asked, orders);
        }
        if soldiers >= 6 {
            self.research(
                ctx,
                economy,
                wallet,
                &[
                    Tech::Bloodlines,
                    Tech::Forging,
                    Tech::ScaleBardingArmor,
                    Tech::Wheelbarrow,
                    Tech::HeavyPlow,
                    Tech::BowSaw,
                    Tech::GoldShaftMining,
                    Tech::IronCasting,
                    Tech::ChainBardingArmor,
                    Tech::Husbandry,
                    Tech::HandCart,
                ],
                orders,
            );
        }

        // Late game: Cavaliers, and rams for stone.
        if age == 2 && n >= 60 && soldiers >= 20 {
            if ctx.count(B::University) == 0 {
                self.place(ctx, wallet, B::University, front, 2, villagers, asked, orders);
            }
            if ctx.count(B::SiegeWorkshop) == 0 {
                self.place(ctx, wallet, B::SiegeWorkshop, front, 2, villagers, asked, orders);
            }
            if wallet.0.food >= 1100 && wallet.0.gold >= 900 {
                self.research(ctx, economy, wallet, &[Tech::ImperialAge], orders);
            }
        }
        if age == 3 {
            self.research(
                ctx,
                economy,
                wallet,
                &[
                    Tech::Cavalier,
                    Tech::BlastFurnace,
                    Tech::PlateBardingArmor,
                    Tech::Paladin,
                    Tech::CappedRam,
                ],
                orders,
            );
        }
        let rams = ctx
            .world
            .my_units(None)
            .iter()
            .filter(|u| matches!(u.kind(), U::BatteringRam | U::CappedRam | U::SiegeRam))
            .count();
        if rams < 4 && soldiers >= 20 {
            let kind = if economy.has_researched(Tech::CappedRam) {
                U::CappedRam
            } else {
                U::BatteringRam
            };
            for b in ctx
                .buildings
                .iter()
                .filter(|b| b.kind() == B::SiegeWorkshop && b.idle())
            {
                if wallet.take(rules::unit_cost(kind)) {
                    orders.send(Order::Train {
                        building: b.id(),
                        kind,
                    });
                }
            }
        }
    }

    fn research(
        &mut self,
        ctx: &Ctx,
        economy: &Economy,
        wallet: &mut Wallet,
        list: &[Tech],
        orders: &mut Orders,
    ) {
        let table = rules::technologies();
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();
        for &tech in list {
            if economy.has_researched(tech)
                || ctx
                    .buildings
                    .iter()
                    .any(|b| b.state.queued_technologies().any(|q| q == tech))
            {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else {
                continue;
            };
            if age_rank(row.age) > age_rank(economy.age())
                || row.prerequisite.is_some_and(|p| !economy.has_researched(p))
            {
                continue;
            }
            let at = ctx.buildings.iter().find(|b| {
                b.kind() == row.building && b.idle() && !busy.contains(&b.id())
            });
            if let Some(b) = at
                && wallet.take(rules::tech_cost(tech))
            {
                busy.insert(b.id());
                orders.send(Order::Research {
                    building: b.id(),
                    tech,
                });
            }
        }
    }
}

trait Spread {
    fn to_bits_like(self) -> u64;
}

impl Spread for EntityId {
    /// Any stable number for a unit, to spread them over directions.
    fn to_bits_like(self) -> u64 {
        format!("{self:?}")
            .bytes()
            .fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(u64::from(b)))
    }
}
