//! The creep: a chain of strongholds along the land route to the enemy.
use super::*;

impl Ai {
    /// The enemy place we push at: a known Town Center, else any building, else a guess.
    pub(super) fn target(&self, world: &World, home: TileCoord) -> TileCoord {
        let best = self
            .foes
            .values()
            .filter(|f| self.victim.is_none_or(|owner| f.owner == owner))
            .min_by_key(|f| {
            let rank = match f.kind {
                BuildingKind::TownCenter => 0,
                BuildingKind::Castle => 1,
                BuildingKind::House | BuildingKind::Farm => 3,
                k if k.is_wall() || k.is_gate() => 4,
                _ => 2,
            };
            (rank, distance_squared(f.at, home))
        });
        if let Some(f) = best {
            return f.at;
        }
        let places = self.guesses(world, home);
        places[self.guess % places.len()]
    }

    /// Where an enemy may live: mirrored through the middle of the map or along one side,
    /// and then every part of the map in turn.
    fn guesses(&self, world: &World, home: TileCoord) -> Vec<TileCoord> {
        let (w, h) = world.map_size();
        let mut places = vec![
            TileCoord::new(w - 1 - home.x, h - 1 - home.y),
            TileCoord::new(w - 1 - home.x, home.y),
            TileCoord::new(home.x, h - 1 - home.y),
        ];
        for y in (20..h).step_by(40) {
            for x in (20..w).step_by(40) {
                places.push(TileCoord::new(x, y));
            }
        }
        places
    }

    /// Where the known land ends before the target: try to bridge it.
    fn bridge(&mut self, world: &World, orders: &mut Orders, villagers: &[Unit], home: TileCoord) {
        let Some(e) = world.economy() else { return };
        let s = e.stockpile();
        if s.wood < 500 || s.stone < 100 || !self.every("bridge", 90) {
            return;
        }
        let target = self.target(world, home);
        let Some(&start) = self.route.first() else {
            return;
        };
        if world.land_reachable(start, target) {
            return;
        }
        let Some(edge) = world.land_frontier(start, target) else {
            return;
        };
        if let Some((from, to)) = world.find_bridge_site(edge, target)
            && let Some(v) = self.spare(villagers, edge)
        {
            orders.send(Order::BuildBridge {
                builders: vec![v],
                from,
                to,
            });
            self.jobs.insert(v, Job::Build);
            self.occupy(v, 30);
        }
    }

    pub(super) fn along(&self, from: TileCoord, to: TileCoord, step: i32) -> TileCoord {
        let d = dist(from, to).max(1);
        let s = step.min(d);
        TileCoord::new(
            from.x + (to.x - from.x) * s / d,
            from.y + (to.y - from.y) * s / d,
        )
    }

    pub(super) fn toward_enemy(&self, world: &World, from: TileCoord, step: i32) -> TileCoord {
        self.along(from, self.target(world, from), step)
    }

    pub(super) fn update_route(&mut self, world: &World, home: TileCoord) {
        let target = self.target(world, home);
        if self.route_to == Some(target) && !self.every("route", 45) {
            return;
        }
        self.route_to = Some(target);
        let open = |c: TileCoord| {
            (2..9)
                .flat_map(|r| {
                    [(r, 0), (-r, 0), (0, r), (0, -r), (r, r), (-r, -r)]
                        .map(|(x, y)| TileCoord::new(c.x + x, c.y + y))
                })
                .find(|&t| world.land_known(t) && world.passable(t) == Some(true))
        };
        let Some(start) = open(home) else { return };
        let points = open(target)
            .and_then(|end| world.land_route(start, end))
            .or_else(|| {
                let edge = world.land_frontier(start, target)?;
                let mut r = world.land_route(start, edge)?;
                r.push(target);
                Some(r)
            })
            .unwrap_or_else(|| vec![start, target]);
        let mut route = vec![start];
        for p in points {
            let from = *route.last().unwrap_or(&start);
            let d = dist(from, p);
            for s in 1..=d {
                route.push(self.along(from, p, s));
            }
        }
        self.route = route;
    }

    fn progress(&self, t: TileCoord) -> usize {
        (0..self.route.len())
            .min_by_key(|&i| distance_squared(self.route[i], t))
            .unwrap_or(0)
    }

    fn strongholds(&self, world: &World) -> Vec<Building> {
        world
            .my_buildings(None)
            .into_iter()
            .filter(|b| b.kind() == BuildingKind::Castle || b.kind().is_tower())
            .collect()
    }

    /// The most advanced finished stronghold, or home.
    pub(super) fn front(&self, world: &World, home: TileCoord) -> TileCoord {
        self.strongholds(world)
            .iter()
            .filter(|b| b.complete())
            .max_by_key(|b| (self.progress(b.center()), b.kind() == BuildingKind::Castle))
            .map(|b| b.center())
            .unwrap_or(home)
    }

    pub(super) fn creep(
        &mut self,
        world: &World,
        orders: &mut Orders,
        villagers: &[Unit],
        home: TileCoord,
    ) {
        if !self.every("creep", 3) {
            return;
        }
        let Some(e) = world.economy() else { return };
        if e.age() < Age::Feudal {
            return;
        }
        self.update_route(world, home);
        if self.route.is_empty() {
            return;
        }
        self.bridge(world, orders, villagers, home);
        let strong = self.strongholds(world);
        let open = strong.iter().find(|b| !b.complete()).cloned();
        let castles = strong
            .iter()
            .filter(|b| b.kind() == BuildingKind::Castle)
            .count();
        let towers = strong.len() - castles;
        let s = e.stockpile();
        // Where the siege position is: in range of the target, out of a Town Center's.
        let target = self.target(world, home);
        let stand = (0..self.route.len())
            .find(|&i| dist(self.route[i], target) <= 11)
            .unwrap_or(self.route.len() - 1);
        let anchor = strong
            .iter()
            .filter(|b| b.complete() && b.kind() == BuildingKind::Castle)
            .map(|b| self.progress(b.center()))
            .max()
            .unwrap_or(0);
        let sieging = strong
            .iter()
            .any(|b| b.kind() == BuildingKind::Castle && dist(b.center(), target) <= 13);

        let kind = if e.age() == Age::Feudal {
            (towers < 2 && s.stone >= 125 && s.wood >= 35 && villagers.len() >= 24)
                .then_some(BuildingKind::WatchTower)
        } else if !sieging && castles < 8 {
            (s.stone >= 600).then_some(BuildingKind::Castle)
        } else {
            None
        };
        let size = if open.as_ref().map(|b| b.kind()) == Some(BuildingKind::Castle)
            || kind == Some(BuildingKind::Castle)
        {
            8
        } else if open.is_some() || kind.is_some() {
            3
        } else {
            0
        };
        // Muster or release the crew.
        while self.crew.len() > size {
            if let Some(id) = self.crew.pop_first() {
                self.jobs.remove(&id);
            }
        }
        let front = self.front(world, home);
        while self.crew.len() < size.min(villagers.len().saturating_sub(12) / 2) {
            let next = villagers
                .iter()
                .filter(|v| !self.crew.contains(&v.id()))
                .min_by_key(|v| distance_squared(v.tile(), front));
            let Some(v) = next else { break };
            self.crew.insert(v.id());
            self.jobs.insert(v.id(), Job::Build);
            self.node_of.remove(&v.id());
        }
        if self.sheltered || self.crew.is_empty() {
            return;
        }
        let crew: Vec<Unit> = villagers
            .iter()
            .filter(|v| self.crew.contains(&v.id()))
            .copied()
            .collect();
        if let Some(b) = open {
            let hands: Vec<Id> = crew
                .iter()
                .filter(|v| v.state.task != aoe_sdk::UnitTask::Building && !self.busy(v.id()))
                .map(|v| v.id())
                .collect();
            if !hands.is_empty() {
                for &h in &hands {
                    self.occupy(h, 8);
                }
                orders.send(Order::Construct {
                    builders: hands,
                    building: b.id(),
                });
            }
            return;
        }
        let Some(kind) = kind else { return };
        // The next link of the chain.
        let step = if kind == BuildingKind::Castle {
            let rest = stand.saturating_sub(anchor);
            let step = if rest <= 55 {
                rest
            } else if anchor == 0 {
                (rest / 2).min(60)
            } else {
                40
            };
            anchor + step
        } else {
            (10 + towers * 14).min(stand)
        };
        // A site that keeps failing moves back and forth along the route.
        let wobble = [0i64, -4, 4, -9, -15, -24, -35, 9][(self.site_fail / 3) as usize % 8];
        let index = (step as i64 + wobble).clamp(4, self.route.len() as i64 - 1) as usize;
        let point = self.route[index];
        let away = |f: &Foe| {
            let d = dist(f.at, point);
            match f.kind {
                BuildingKind::TownCenter => d >= 10,
                BuildingKind::Castle => d >= 11,
                k if k.is_tower() => d >= 10,
                _ => true,
            }
        };
        if !self.foes.values().all(away) {
            self.site_fail += 1;
            return;
        }
        let near = crew.iter().filter(|v| dist(v.tile(), point) <= 9).count();
        if near * 2 < crew.len() {
            for v in &crew {
                if !self.busy(v.id()) && dist(v.tile(), point) > 4 {
                    let seq = orders.send(Order::Move {
                        unit: v.id(),
                        to: point,
                    });
                    self.pending.insert(seq, Pending::Other);
                    self.occupy(v.id(), 12);
                }
            }
            if self.every("stuck", 90) {
                self.site_fail += 3;
            }
            return;
        }
        let ids: Vec<Id> = crew.iter().map(|v| v.id()).collect();
        if !self.build(world, orders, kind, point, 9, 0, &ids) {
            if self.afford(world, rules::building_cost(kind)) {
                self.site_fail += 1;
            }
        } else {
            self.timers.insert("stuck", self.now + 90 * self.hz);
        }
    }
}
