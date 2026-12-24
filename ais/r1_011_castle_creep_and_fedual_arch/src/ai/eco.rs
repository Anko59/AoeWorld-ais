use super::*;
use aoe_sdk::ResourceKind;

fn around(t: TileCoord, r: i32) -> TileRect {
    TileRect::new(
        TileCoord::new(t.x - r, t.y - r),
        TileCoord::new(t.x + r + 1, t.y + r + 1),
    )
}

impl Ai {
    pub(super) fn houses(
        &mut self,
        world: &World,
        orders: &mut Orders,
        e: &aoe_sdk::Economy,
        home: TileCoord,
    ) {
        let open = world
            .unfinished_buildings()
            .iter()
            .filter(|b| b.kind() == BuildingKind::House)
            .count();
        let margin = if e.age() < Age::Feudal { 3 } else { 8 };
        let wanted = if e.population() > 40 { 2 } else { 1 };
        if e.free_population() < margin && e.population_cap() < 180 && open < wanted {
            let villagers = world.my_units(Some(UnitKind::Villager));
            if let Some(v) = self.spare(&villagers, home) {
                self.build(world, orders, BuildingKind::House, home, 30, 1, &[v]);
            }
        }
    }

    /// Camps, mill, military and age buildings at home.
    pub(super) fn buildings(
        &mut self,
        world: &World,
        orders: &mut Orders,
        count: usize,
        home: TileCoord,
    ) {
        if !self.every("buildings", 4) {
            return;
        }
        let Some(e) = world.economy() else { return };
        let villagers = world.my_units(Some(UnitKind::Villager));
        let age = e.age();
        let s = e.stockpile();
        // Camps beside the resources that are far from every drop-off.
        for (kind, camp, min, limit) in [
            (ResourceKind::Wood, BuildingKind::LumberCamp, 7, 5),
            (ResourceKind::Stone, BuildingKind::MiningCamp, 7, 4),
            (ResourceKind::Gold, BuildingKind::MiningCamp, 7, 5),
        ] {
            if (kind == ResourceKind::Gold && age < Age::Feudal)
                || (kind == ResourceKind::Stone && count < 14)
                || (kind == ResourceKind::Wood && count < 7)
            {
                continue;
            }
            if self.count(world, camp) >= limit
                || world.unfinished_buildings().iter().any(|b| b.kind() == camp)
            {
                continue;
            }
            let drops = self.drops(world, kind);
            // The first camp of a kind is wanted anyway: Feudal needs two types of building.
            let first = self.count(world, camp) == 0;
            let fed = |d: TileCoord| {
                world
                    .resources_in(Some(kind), around(d, min))
                    .iter()
                    .any(|n| !self.bad_nodes.contains_key(&n.id) && self.reach(world, n.tile))
            };
            if !first && drops.iter().any(|&d| fed(d)) {
                continue;
            }
            let mut nodes: Vec<_> = world
                .resources(Some(kind))
                .into_iter()
                .filter(|n| !self.bad_nodes.contains_key(&n.id) && self.safe(n.tile))
                .filter(|n| dist(n.tile, home) < 70)
                .filter(|n| first || !drops.iter().any(|&d| dist(d, n.tile) <= min))
                .collect();
            nodes.sort_by_key(|n| distance_squared(n.tile, home));
            let node = nodes.iter().take(60).find(|n| self.reach(world, n.tile));
            if let Some(n) = node
                && let Some(v) = self.spare(&villagers, n.tile)
                && self.build(world, orders, camp, n.tile, 8, 0, &[v])
            {
                return;
            }
        }
        let spot = self.toward_enemy(world, home, 9);
        let mut want: Vec<(BuildingKind, TileCoord)> = Vec::new();
        if count >= 11 && self.count(world, BuildingKind::Mill) == 0 {
            let berry = world
                .nearest_resource(ResourceKind::Food, home)
                .map(|n| n.tile)
                .filter(|&t| dist(t, home) < 30);
            want.push((BuildingKind::Mill, berry.unwrap_or(home)));
        }
        if count >= 16 && self.count(world, BuildingKind::Barracks) == 0 {
            want.push((BuildingKind::Barracks, spot));
        }
        if age >= Age::Feudal {
            let ranges = self.count(world, BuildingKind::ArcheryRange);
            let wanted = if count >= 34 { 4 } else { 2 };
            if self.has(world, BuildingKind::Barracks) && ranges < wanted {
                want.push((BuildingKind::ArcheryRange, home));
            } else {
                // Market and Blacksmith are also the Castle Age prerequisites: do not
                // let a long range-building programme postpone them.
                for kind in [BuildingKind::Blacksmith, BuildingKind::Market] {
                    if self.count(world, kind) == 0 {
                        want.push((kind, home));
                    }
                }
                if ranges < wanted && s.wood > 450 {
                    want.push((BuildingKind::ArcheryRange, home));
                }
            }
        }
        if age >= Age::Castle {
            let front = self.front(world, home);
            let back = self.along(front, home, 7);
            for (kind, n) in [
                (BuildingKind::SiegeWorkshop, 1),
                (BuildingKind::Stable, 2),
            ] {
                if self.count(world, kind) < n {
                    want.push((kind, back));
                }
            }
            if e.stockpile().wood > 700 && self.count(world, BuildingKind::Barracks) < 3 {
                want.push((BuildingKind::Barracks, back));
            }
            if e.stockpile().wood > 450
                && e.stockpile().stone > 100
                && count > 30
                && self.count(world, BuildingKind::TownCenter) < 3
            {
                want.push((BuildingKind::TownCenter, home));
            }
        }
        // Farms get the wood first while food is short.
        if age >= Age::Castle && e.stockpile().food < 150 && e.stockpile().wood < 300 {
            return;
        }
        for (kind, at) in want {
            if let Some(v) = self.spare(&villagers, at) {
                let gap = i32::from(kind != BuildingKind::Mill);
                if self.build(world, orders, kind, at, 40, gap, &[v]) {
                    return;
                }
            }
        }
    }

    fn drops(&self, world: &World, kind: ResourceKind) -> Vec<TileCoord> {
        world
            .my_complete_buildings(None)
            .iter()
            .filter(|b| {
                b.kind() == BuildingKind::TownCenter
                    || (kind == ResourceKind::Wood && b.kind() == BuildingKind::LumberCamp)
                    || (kind == ResourceKind::Food && b.kind() == BuildingKind::Mill)
                    || (matches!(kind, ResourceKind::Gold | ResourceKind::Stone)
                        && b.kind() == BuildingKind::MiningCamp)
            })
            .map(|b| b.center())
            .collect()
    }

    /// Whether a Villager can walk up to `t` from home.
    pub(super) fn reach(&self, world: &World, t: TileCoord) -> bool {
        let Some(&start) = self.route.first() else {
            return true;
        };
        [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|&(x, y)| world.land_reachable(start, TileCoord::new(t.x + x, t.y + y)))
    }

    pub(super) fn safe(&self, t: TileCoord) -> bool {
        !self.foes.values().any(|f| {
            matches!(
                f.kind,
                BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::WatchTower
            ) && dist(f.at, t) < 14
        })
    }

    /// Put idle villagers to work, and move one now and then to the short resource.
    pub(super) fn work(
        &mut self,
        world: &World,
        orders: &mut Orders,
        villagers: &[Unit],
        home: TileCoord,
    ) {
        let Some(e) = world.economy() else { return };
        let s = e.stockpile();
        let pool: Vec<&Unit> = villagers
            .iter()
            .filter(|v| !self.crew.contains(&v.id()))
            .collect();
        let n = pool.len() as f32;
        // food, wood, gold, stone
        let mut share: [f32; 4] = match e.age() {
            Age::Dark if pool.len() < 7 => [1.0, 0.0, 0.0, 0.0],
            Age::Dark if pool.len() < 14 => [0.65, 0.35, 0.0, 0.0],
            Age::Dark => [0.62, 0.28, 0.0, 0.10],
            Age::Feudal => [0.46, 0.22, 0.14, 0.18],
            _ => [0.36, 0.20, 0.22, 0.22],
        };
        if s.stone > 1000 {
            share[3] *= 0.2;
        }
        if s.wood > 700 {
            share[1] *= 0.3;
        }
        if s.gold > 900 {
            share[2] *= 0.3;
        }
        if s.food > 1200 {
            share[0] *= 0.5;
        }
        let total: f32 = share.iter().sum();
        let kinds = [Job::Food, Job::Wood, Job::Gold, Job::Stone];
        let want: Vec<f32> = share.iter().map(|x| x / total * n).collect();
        let mut have = [0f32; 4];
        // A farm's builder stays on it as its farmer.
        for v in &pool {
            if v.state.task == aoe_sdk::UnitTask::Farming {
                self.jobs.insert(v.id(), Job::Food);
            }
        }
        for v in &pool {
            if let Some(j) = self.jobs.get(&v.id())
                && let Some(i) = kinds.iter().position(|k| k == j)
                && (!v.idle() || self.busy(v.id()))
            {
                have[i] += 1.0;
            }
        }
        let mut idle: Vec<Unit> = pool
            .iter()
            .filter(|v| v.idle() && !self.busy(v.id()))
            .map(|v| **v)
            .collect();
        // A gatherer that stands idle could not work its node.
        for v in &idle {
            if let Some(a) = self.prey.remove(&v.id())
                && world
                    .animals()
                    .iter()
                    .any(|x| x.id == a && x.food_remaining > 0)
            {
                self.bad_targets.insert(a, self.now + 60 * self.hz);
            }
            if let Some(node) = self.node_of.remove(&v.id()) {
                self.bad_nodes.insert(node, self.now + 90 * self.hz);
            }
        }
        if self.every("shift", 8) {
            let short = (0..4).max_by(|&a, &b| (want[a] - have[a]).total_cmp(&(want[b] - have[b])));
            let over = (0..4).max_by(|&a, &b| (have[a] - want[a]).total_cmp(&(have[b] - want[b])));
            if let (Some(short), Some(over)) = (short, over)
                && want[short] - have[short] >= 1.5
                && have[over] - want[over] >= 1.0
            {
                let moved = ((want[short] - have[short]) / 2.0).ceil() as usize;
                idle.extend(
                    pool.iter()
                        .filter(|v| {
                            !v.idle()
                                && !self.busy(v.id())
                                && self.jobs.get(&v.id()) == Some(&kinds[over])
                        })
                        .take(moved.min(4))
                        .map(|v| **v),
                );
                have[over] -= moved.min(4) as f32;
            }
        }
        for v in idle {
            let mut order: Vec<usize> = (0..4).filter(|&i| want[i] > 0.0).collect();
            order.sort_by(|&a, &b| (want[b] - have[b]).total_cmp(&(want[a] - have[a])));
            // Anything is better than standing still.
            order.extend([1, 0]);
            for i in order {
                if self.assign(world, orders, &v, kinds[i], home) {
                    have[i] += 1.0;
                    break;
                }
            }
        }
    }

    /// The Steward farms and gathers superbly but never hunts.  Send compact parties
    /// to the food lying beside the start; in particular, never trickle workers into a boar.
    pub(super) fn hunt(
        &mut self,
        world: &World,
        orders: &mut Orders,
        villagers: &[Unit],
        home: TileCoord,
    ) {
        if !self.every("hunt", 5) {
            return;
        }
        let me = world.me();
        let mut animals: Vec<_> = world
            .animals()
            .into_iter()
            .filter(|a| {
                a.food_remaining > 0
                    && dist(a.position.tile_floor(), home) <= 20
                    && !self.bad_targets.contains_key(&a.id)
                    && !villagers.iter().any(|v| v.state.hunt_target == Some(a.id))
                    && match a.kind {
                        aoe_sdk::AnimalKind::Sheep => a.owner.is_none() || a.owner == me,
                        aoe_sdk::AnimalKind::Boar | aoe_sdk::AnimalKind::Deer => a.hp > 0,
                        _ => false,
                    }
            })
            .collect();
        animals.sort_by_key(|a| {
            (
                match a.kind {
                    aoe_sdk::AnimalKind::Sheep => 0,
                    aoe_sdk::AnimalKind::Boar => 1,
                    _ => 2,
                },
                distance_squared(a.position.tile_floor(), home),
                a.id,
            )
        });
        let mut taken = BTreeSet::new();
        for animal in animals.into_iter().take(3) {
            let wanted = match animal.kind {
                aoe_sdk::AnimalKind::Boar => 7,
                aoe_sdk::AnimalKind::Deer => 4,
                _ => 5,
            };
            let at = animal.position.tile_floor();
            let mut party: Vec<_> = villagers
                .iter()
                .filter(|v| {
                    !taken.contains(&v.id())
                        && !self.crew.contains(&v.id())
                        && !self.busy(v.id())
                        && dist(v.tile(), at) <= if animal.kind == aoe_sdk::AnimalKind::Boar { 9 } else { 14 }
                        && !matches!(
                            v.state.task,
                            aoe_sdk::UnitTask::Building
                                | aoe_sdk::UnitTask::Farming
                                | aoe_sdk::UnitTask::Seeding
                        )
                })
                .map(|v| v.id())
                .collect();
            party.sort_by_key(|id| {
                let v = villagers.iter().find(|v| v.id() == *id).unwrap();
                (distance_squared(v.tile(), at), *id)
            });
            if party.len() < wanted {
                continue;
            }
            party.truncate(wanted);
            let seq = orders.send(Order::Hunt {
                units: party.clone(),
                animal: animal.id,
            });
            self.pending.insert(seq, Pending::Attack(animal.id));
            for id in party {
                taken.insert(id);
                self.jobs.insert(id, Job::Food);
                self.node_of.remove(&id);
                self.occupy(id, 10);
            }
        }
    }

    fn assign(
        &mut self,
        world: &World,
        orders: &mut Orders,
        v: &Unit,
        job: Job,
        home: TileCoord,
    ) -> bool {
        let kind = match job {
            Job::Food => return self.feed(world, orders, v, home),
            Job::Wood => ResourceKind::Wood,
            Job::Gold => ResourceKind::Gold,
            _ => ResourceKind::Stone,
        };
        let cap = if kind == ResourceKind::Wood { 2 } else { 4 };
        let mut load: BTreeMap<u64, u32> = BTreeMap::new();
        for (id, node) in &self.node_of {
            if *id != v.id() {
                *load.entry(*node).or_default() += 1;
            }
        }
        let mut best: Option<(i64, u64)> = None;
        for drop in self.drops(world, kind) {
            for node in world.resources_in(Some(kind), around(drop, 11)) {
                if self.bad_nodes.contains_key(&node.id)
                    || load.get(&node.id).copied().unwrap_or(0) >= cap
                    || !self.safe(node.tile)
                    || !self.reach(world, node.tile)
                {
                    continue;
                }
                let score = distance_squared(node.tile, drop) * 4
                    + distance_squared(node.tile, v.tile()) / 8;
                if best.is_none_or(|b| score < b.0) {
                    best = Some((score, node.id));
                }
            }
        }
        if best.is_none() {
            let mut far: Vec<_> = world
                .resources(Some(kind))
                .into_iter()
                .filter(|n| {
                    !self.bad_nodes.contains_key(&n.id)
                        && load.get(&n.id).copied().unwrap_or(0) < cap
                        && self.safe(n.tile)
                })
                .collect();
            far.sort_by_key(|n| distance_squared(n.tile, home));
            best = far
                .iter()
                .take(80)
                .find(|n| self.reach(world, n.tile))
                .map(|n| (0, n.id));
        }
        let Some((_, node)) = best else { return false };
        let seq = orders.send(Order::Gather {
            unit: v.id(),
            resource: node,
        });
        self.pending.insert(seq, Pending::Gather(node, v.id()));
        self.jobs.insert(v.id(), job);
        self.node_of.insert(v.id(), node);
        self.occupy(v.id(), 5);
        true
    }

    fn feed(&mut self, world: &World, orders: &mut Orders, v: &Unit, home: TileCoord) -> bool {
        let drops = self.drops(world, ResourceKind::Food);
        let near = |t: TileCoord| drops.iter().any(|&d| dist(d, t) <= 18);
        // Sheep and carcasses, one at a time, nearest first.
        let me = world.me();
        let sheep = world
            .animals()
            .into_iter()
            .filter(|a| {
                a.food_remaining > 0
                    && (a.hp == 0
                        || (a.kind == aoe_sdk::AnimalKind::Sheep
                            && (a.owner == me || a.owner.is_none())))
                    && near(a.position.tile_floor())
                    && !self.bad_targets.contains_key(&a.id)
            })
            .min_by_key(|a| (a.hp > 0, distance_squared(a.position.tile_floor(), home)));
        if let Some(a) = sheep {
            let seq = orders.send(Order::Hunt {
                units: vec![v.id()],
                animal: a.id,
            });
            self.pending.insert(seq, Pending::Attack(a.id));
            self.prey.insert(v.id(), a.id);
            self.jobs.insert(v.id(), Job::Food);
            self.node_of.remove(&v.id());
            self.occupy(v.id(), 6);
            return true;
        }
        let mut load: BTreeMap<u64, u32> = BTreeMap::new();
        for node in self.node_of.values() {
            *load.entry(*node).or_default() += 1;
        }
        let berry = world
            .resources(Some(ResourceKind::Food))
            .into_iter()
            .filter(|n| {
                near(n.tile)
                    && !self.bad_nodes.contains_key(&n.id)
                    && load.get(&n.id).copied().unwrap_or(0) < 2
                    && self.safe(n.tile)
            })
            .min_by_key(|n| distance_squared(n.tile, v.tile()));
        if let Some(n) = berry {
            let seq = orders.send(Order::Gather {
                unit: v.id(),
                resource: n.id,
            });
            self.pending.insert(seq, Pending::Gather(n.id, v.id()));
            self.jobs.insert(v.id(), Job::Food);
            self.node_of.insert(v.id(), n.id);
            self.occupy(v.id(), 5);
            return true;
        }
        if !self.has(world, BuildingKind::Mill) {
            return false;
        }
        let farmers: BTreeSet<(i32, i32)> = world
            .my_units(Some(UnitKind::Villager))
            .iter()
            .filter(|u| !u.idle())
            .map(|u| (u.tile().x, u.tile().y))
            .collect();
        let free = world
            .my_complete_buildings(Some(BuildingKind::Farm))
            .into_iter()
            .filter(|f| {
                !self.busy(f.id()) && !farmers.iter().any(|&(x, y)| f.footprint().contains(TileCoord::new(x, y)))
            })
            .min_by_key(|f| distance_squared(f.center(), v.tile()));
        if let Some(f) = free {
            orders.send(Order::Farm {
                unit: v.id(),
                farm: f.id(),
            });
            self.occupy(f.id(), 30);
            self.occupy(v.id(), 5);
            self.jobs.insert(v.id(), Job::Food);
            self.node_of.remove(&v.id());
            return true;
        }
        for drop in drops {
            if self.build(world, orders, BuildingKind::Farm, drop, 24, 0, &[v.id()]) {
                self.jobs.insert(v.id(), Job::Food);
                self.node_of.remove(&v.id());
                return true;
            }
        }
        false
    }
}
