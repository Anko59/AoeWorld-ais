//! The siege train. Rams lead the way to one building at a time, the nearest first; infantry
//! walks with them, kills whoever comes out, and pulls down the soft buildings itself.
use super::{Ai, town::toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind,
    UnitTask, World, distance_squared as d2, program::Orders, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Census {
    pub foot: usize,
    pub spears: usize,
    pub shots: usize,
    pub siege: usize,
}

#[derive(Default)]
pub struct War {
    pub alarm: bool,
    pub enemy_riders: usize,
    pub enemy_archers: usize,
    /// Enemy soldiers standing near a building of ours.
    raiders: Vec<Unit>,
    attacking: bool,
    victim: Option<aoe_sdk::PlayerId>,
    target: Option<EntityId>,
    target_since: u64,
    given_up: BTreeMap<EntityId, u64>,
    /// Last order of each unit: what, and when.
    ordered: BTreeMap<EntityId, (u64, u64)>,
    search: Option<TileCoord>,
    search_since: u64,
    visited: Vec<TileCoord>,
    front: Option<TileCoord>,
    enemy_at: Option<TileCoord>,
    forts: Vec<(TileCoord, i64)>,
    next_look: u64,
}

fn soldier(u: &Unit) -> bool {
    u.is_military() && !rules::unit_profile(u.kind()).naval
}

fn is_siege(u: &Unit) -> bool {
    rules::unit_profile(u.kind()).siege
}

fn fort(k: B) -> bool {
    matches!(k, B::Castle | B::TownCenter | B::WatchTower | B::GuardTower | B::Keep)
}

/// How far its arrows reach, with a margin.
fn reach(k: B) -> i32 {
    match k {
        B::Castle => 12,
        B::TownCenter => 10,
        B::WatchTower | B::GuardTower | B::Keep => 11,
        _ => 0,
    }
}

/// How much sooner a building should fall than its distance says, in tiles.
fn worth(k: B) -> i32 {
    match k {
        B::Castle => 6,
        B::TownCenter => 10,
        B::SiegeWorkshop => 12,
        B::Barracks | B::ArcheryRange | B::Stable => 8,
        B::Market | B::Mill | B::LumberCamp | B::MiningCamp => 0,
        B::House => -6,
        B::Farm | B::FishTrap => -25,
        B::PalisadeWall | B::StoneWall | B::Road | B::Outpost => -40,
        _ => 0,
    }
}

fn mean(units: &[&Unit]) -> Option<TileCoord> {
    let n = units.len() as i64;
    if n == 0 {
        return None;
    }
    let (x, y) = units.iter().fold((0i64, 0i64), |a, u| (a.0 + i64::from(u.tile().x), a.1 + i64::from(u.tile().y)));
    Some(TileCoord::new((x / n) as i32, (y / n) as i32))
}

/// The unit among `units` nearest to the middle of them: a tile somebody can stand on.
fn heart(units: &[&Unit]) -> Option<TileCoord> {
    let m = mean(units)?;
    units.iter().min_by_key(|u| d2(u.tile(), m)).map(|u| u.tile())
}

impl War {
    pub fn muster(&self, base: TileCoord) -> TileCoord {
        match self.enemy_at {
            Some(e) => toward(base, e, 40),
            None => TileCoord::new(base.x + 6, base.y + 6),
        }
    }

    pub fn safe(&self, at: TileCoord) -> bool {
        !self.forts.iter().any(|&(f, r)| d2(f, at) < r)
    }

    pub fn census(&self, world: &World) -> Census {
        let mut c = Census::default();
        for u in world.my_units(None).iter().filter(|u| soldier(u)) {
            if is_siege(u) {
                c.siege += 1;
                continue;
            }
            c.foot += 1;
            let p = rules::unit_profile(u.kind());
            if p.line == UnitKind::Spearman {
                c.spears += 1;
            }
            if p.range > 1 {
                c.shots += 1;
            }
        }
        c
    }

    pub fn watch(&mut self, world: &World, home: TileCoord) {
        let enemies: Vec<Unit> = world.visible_enemies().into_iter().filter(|u| soldier(u)).collect();
        let buildings = world.my_buildings(None);
        self.raiders = enemies
            .iter()
            .filter(|u| {
                buildings.iter().any(|b| {
                    let limit = if matches!(b.kind(), B::TownCenter | B::Castle) { 24 } else { 13 };
                    d2(b.center(), u.tile()) < limit * limit && d2(b.center(), home) < 90 * 90
                })
            })
            .copied()
            .collect();
        self.alarm = self.raiders.len() >= 3;
        let riders = enemies
            .iter()
            .filter(|u| {
                let name = format!("{:?}", u.kind());
                ["Knight", "Cavalry", "Cavalier", "Paladin", "Camel", "Hussar", "Scout", "Elephant", "Lancer"]
                    .iter()
                    .any(|w| name.contains(w))
                    && !name.contains("Archer")
            })
            .count();
        let archers = enemies.iter().filter(|u| rules::unit_profile(u.kind()).range > 1 && !is_siege(u)).count();
        self.enemy_riders = riders.max(self.enemy_riders * 49 / 50);
        self.enemy_archers = archers.max(self.enemy_archers * 49 / 50);
        let known = world.known_enemy_buildings();
        self.enemy_at = known.iter().min_by_key(|b| d2(b.center(), home)).map(|b| b.center());
        self.forts = known
            .iter()
            .filter(|b| fort(b.kind()))
            .map(|b| {
                let r = i64::from(reach(b.kind()) + 4);
                (b.center(), r * r)
            })
            .collect();
    }
}

impl Ai {
    pub fn run_war(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        let now = world.seconds();
        for scout in world.my_units(None) {
            if Some(scout.kind()) == world.civilisation().map(|c| c.starting_scout())
                && scout.idle()
                && now % 4 == 0
                && !(self.war.attacking && self.war.target.is_none())
            {
                orders.send(Order::AutoScout { unit: scout.id(), enabled: true });
            }
        }
        let all = world.my_units(None);
        let army: Vec<&Unit> = all.iter().filter(|u| soldier(u)).collect();
        let rams: Vec<&Unit> = army.iter().copied().filter(|u| is_siege(u)).collect();
        let foot: Vec<&Unit> = army.iter().copied().filter(|u| !is_siege(u)).collect();
        let base = world
            .my_complete_buildings(Some(B::TownCenter))
            .first()
            .map_or(home, |t| t.center());
        let muster = self.war.muster(base);

        if !self.war.attacking {
            if (rams.len() >= 3 && foot.len() >= 16) || foot.len() >= 45 {
                self.war.attacking = true;
            }
        } else if foot.len() < 7 && !(rams.len() >= 4 && foot.len() >= 4) {
            self.war.attacking = false;
            self.war.target = None;
        }
        if army.is_empty() {
            orders.focus_view(None);
            return;
        }

        // Home first: a raid that the host cannot ignore.
        let raiders = self.war.raiders.clone();
        let raid = mean(&raiders.iter().collect::<Vec<_>>()).map(|_| {
            raiders.iter().min_by_key(|u| d2(u.tile(), base)).map(|u| u.tile()).unwrap_or(base)
        });
        let front_now = self.war.front.unwrap_or(muster);
        let mut helpers: BTreeSet<EntityId> = BTreeSet::new();
        if let Some(raid) = raid {
            let mut near: Vec<&Unit> = foot.clone();
            near.sort_by_key(|u| d2(u.tile(), raid));
            let need = raiders.len() * 3 / 2 + 3;
            let home_pool = near.iter().filter(|u| !self.war.attacking || d2(u.tile(), base) < d2(u.tile(), front_now)).count();
            let recall = self.war.attacking && raiders.len() > 12 && home_pool * 2 < raiders.len();
            for u in near {
                let at_home = d2(u.tile(), base) < 60 * 60;
                if !self.war.attacking || recall || (at_home && helpers.len() < need) {
                    helpers.insert(u.id());
                }
            }
            let group: Vec<EntityId> = helpers.iter().copied().collect();
            self.send(world, orders, group, raid, true, 6);
        }

        if !self.war.attacking {
            let group: Vec<EntityId> = army
                .iter()
                .filter(|u| !helpers.contains(&u.id()) && u.idle() && d2(u.tile(), muster) > 100)
                .map(|u| u.id())
                .collect();
            self.send(world, orders, group, muster, true, 25);
            self.war.front = None;
            orders.focus_view(if raid.is_some() { raid } else { None });
            return;
        }

        // The host: the soldiers around the one who has most comrades, far from home preferred.
        let out: Vec<&Unit> = army.iter().copied().filter(|u| !helpers.contains(&u.id())).collect();
        let step = (out.len() / 24).max(1);
        let old_front = self.war.front.unwrap_or(muster);
        let leader = out
            .iter()
            .step_by(step)
            .max_by_key(|c| {
                let near = out.iter().filter(|u| d2(u.tile(), c.tile()) < 14 * 14).count() as i64;
                (near * 4 - d2(c.tile(), old_front).min(60 * 60) / 200, -d2(c.tile(), old_front))
            })
            .map(|c| c.tile());
        let Some(leader) = leader else {
            return;
        };
        let radius = 16 + (out.len() as f64).sqrt() as i64;
        let host: Vec<&Unit> = out.iter().copied().filter(|u| d2(u.tile(), leader) < radius * radius).collect();
        let front = heart(&host).unwrap_or(leader);
        self.war.front = Some(front);
        let host_rams: Vec<&Unit> = host.iter().copied().filter(|u| is_siege(u)).collect();
        let host_foot: Vec<&Unit> = host.iter().copied().filter(|u| !is_siege(u)).collect();

        self.choose_target(world, front, base, host_rams.len(), host_foot.len());
        let target = self.war.target.and_then(|id| world.building(id));

        // Watch the front, and home when it burns.
        orders.focus_view(Some(if raid.is_some() && now % 8 < 2 { raid.unwrap() } else { front }));

        // Stragglers and recruits walk to the host once there is a party of them.
        let late: Vec<&Unit> = out.iter().copied().filter(|u| d2(u.tile(), leader) >= radius * radius).collect();
        let late_near_home: Vec<&Unit> = late.iter().copied().filter(|u| d2(u.tile(), base) < 30 * 30).collect();
        let join: Vec<EntityId> = if late_near_home.len() >= 8 {
            late.iter().map(|u| u.id()).collect()
        } else {
            late.iter().filter(|u| d2(u.tile(), base) >= 30 * 30).map(|u| u.id()).collect()
        };
        self.send(world, orders, join, front, true, 12);
        let waiting: Vec<EntityId> = if late_near_home.len() < 8 {
            late_near_home.iter().filter(|u| u.idle() && d2(u.tile(), muster) > 100).map(|u| u.id()).collect()
        } else {
            Vec::new()
        };
        self.send(world, orders, waiting, muster, true, 25);

        let enemies = world.visible_enemies();
        let ram_at = heart(&host_rams);
        let body = heart(&host_foot).unwrap_or(front);
        // Soldiers who threaten the infantry or the rams.
        let threat = enemies
            .iter()
            .filter(|u| soldier(u))
            .filter(|u| d2(u.tile(), body) < 13 * 13 || ram_at.is_some_and(|r| d2(u.tile(), r) < 11 * 11))
            .min_by_key(|u| d2(u.tile(), ram_at.unwrap_or(body)))
            .map(|u| u.tile());

        let Some(target) = target else {
            // Nothing known to break: go and look.
            let goal = self.search_point(world, front, base);
            if let Some(t) = threat {
                let ids: Vec<EntityId> = host.iter().map(|u| u.id()).collect();
                self.send(world, orders, ids, t, true, 6);
            } else {
                let ids: Vec<EntityId> = host.iter().map(|u| u.id()).collect();
                self.send(world, orders, ids, goal, true, 15);
                for scout in all.iter().filter(|u| Some(u.kind()) == world.civilisation().map(|c| c.starting_scout())) {
                    if scout.idle() {
                        orders.send(Order::Move { unit: scout.id(), to: goal });
                    }
                }
            }
            return;
        };
        let at = target.center();
        let half = (target.footprint().max.x - target.footprint().min.x) / 2;
        // A passable spot beside the building, on the side we come from.
        let beside = toward(at, body, half + 2);
        let far = d2(body, at) > 20 * 20;
        let is_fort = fort(target.kind());

        // The rams.
        let ram_ids: Vec<EntityId> = host_rams.iter().map(|u| u.id()).collect();
        if let Some(ram) = ram_at {
            if d2(ram, at) <= 16 * 16 && target.visible {
                self.attack(world, orders, ram_ids.clone(), target.id(), 12);
            } else {
                // Rams wait for an escort that fell behind.
                let goal = if d2(body, at) > d2(ram, at) + 400 && host_foot.len() >= 8 { body } else { beside };
                self.send(world, orders, ram_ids.clone(), goal, false, 10);
            }
        }

        // The escort.
        let foot_ids: Vec<EntityId> = host_foot.iter().map(|u| u.id()).collect();
        if foot_ids.is_empty() {
            return;
        }
        if let Some(t) = threat {
            self.send(world, orders, foot_ids, t, true, 5);
        } else if far {
            // Keep company with the rams on the way, a few steps ahead.
            let goal = match ram_at {
                Some(ram) if host_rams.len() >= 2 && d2(body, at) + 100 < d2(ram, at) => toward(ram, at, 6),
                _ => beside,
            };
            self.send(world, orders, foot_ids, goal, true, 10);
        } else if is_fort && !host_rams.is_empty() && host_foot.len() < 60 {
            // Stand outside the arrows while the rams work; take what is soft and clear of them.
            let soft = world
                .known_enemy_buildings()
                .into_iter()
                .filter(|b| b.visible && !fort(b.kind()) && d2(b.center(), at) < 30 * 30 && self.war.safe(b.center()))
                .filter(|b| !matches!(b.kind(), B::PalisadeWall | B::StoneWall | B::Farm | B::Road))
                .min_by_key(|b| d2(b.center(), body));
            match soft {
                Some(b) => self.attack(world, orders, foot_ids, b.id(), 10),
                None => {
                    let hold = toward(at, base, reach(target.kind()) + 2);
                    let hold = if world.land_reachable(body, hold) { hold } else { toward(at, body, reach(target.kind()) + 2) };
                    self.send(world, orders, foot_ids, hold, true, 10);
                }
            }
        } else {
            let prey = enemies
                .iter()
                .filter(|u| u.kind() == UnitKind::Villager && d2(u.tile(), body) < 8 * 8)
                .min_by_key(|u| d2(u.tile(), body));
            if let Some(v) = prey
                && !is_fort
                && host_foot.len() > 20
            {
                let half_ids: Vec<EntityId> = foot_ids.iter().copied().take(foot_ids.len() / 3).collect();
                let rest: Vec<EntityId> = foot_ids.iter().copied().skip(foot_ids.len() / 3).collect();
                self.send(world, orders, half_ids, v.tile(), true, 6);
                self.attack(world, orders, rest, target.id(), 10);
            } else if target.visible {
                self.attack(world, orders, foot_ids, target.id(), 10);
            } else {
                self.send(world, orders, foot_ids, beside, true, 10);
            }
        }
    }

    fn choose_target(&mut self, world: &World, front: TileCoord, base: TileCoord, rams: usize, foot: usize) {
        let now = world.seconds();
        let known = world.known_enemy_buildings();
        self.war.given_up.retain(|_, until| *until > now);
        let can = |b: &Building| !fort(b.kind()) || rams > 0 || foot >= 35;
        if let Some(id) = self.war.target {
            let alive = known.iter().find(|b| b.id() == id);
            match alive {
                Some(b) if can(b) => {
                    // A building nobody has hurt in four minutes of standing at it is left alone.
                    if d2(front, b.center()) > 30 * 30 || b.state.hp < b.state.max_hp {
                        self.war.target_since = now;
                    }
                    if now > self.war.target_since + 150 {
                        self.war.given_up.insert(id, now + 600);
                        self.war.target = None;
                    }
                }
                _ => self.war.target = None,
            }
        }
        // A nearer danger takes over: a fort or school just beside the host.
        let score = |b: &Building, victim: Option<aoe_sdk::PlayerId>| {
            let d = (d2(b.center(), front) as f64).sqrt();
            let h = (d2(b.center(), base) as f64).sqrt();
            let other = if victim.is_some_and(|v| v != b.owner()) { 60.0 } else { 0.0 };
            (d + h * 0.35 - f64::from(worth(b.kind())) + other) as i64
        };
        let victim = self.war.victim.filter(|v| known.iter().any(|b| b.owner() == *v));
        let current = self
            .war
            .target
            .and_then(|id| known.iter().find(|b| b.id() == id));
        if current.is_some_and(|c| d2(c.center(), front) < 16 * 16) {
            return;
        }
        let best = known
            .iter()
            .filter(|b| can(b) && !self.war.given_up.contains_key(&b.id()))
            .filter(|b| !matches!(b.kind(), B::PalisadeWall | B::StoneWall | B::Road | B::Bridge))
            .min_by_key(|b| (score(b, victim), b.id()));
        let Some(best) = best else {
            return;
        };
        let better = current.is_none_or(|c| score(best, victim) + 14 < score(c, victim));
        if better {
            self.war.target = Some(best.id());
            self.war.target_since = now;
            self.war.victim = Some(best.owner());
        }
    }

    /// The next place to look: the nearest ground to the host that was not yet visited.
    fn search_point(&mut self, world: &World, front: TileCoord, base: TileCoord) -> TileCoord {
        let now = world.seconds();
        if let Some(p) = self.war.search {
            if d2(p, front) > 100 && now < self.war.search_since + 90 {
                return p;
            }
            self.war.visited.push(p);
        }
        let (w, h) = world.map_size();
        let mut best: Option<(i64, TileCoord)> = None;
        let mut y = 24;
        while y < h {
            let mut x = 24;
            while x < w {
                let p = TileCoord::new(x, y);
                if !self.war.visited.iter().any(|&v| d2(v, p) < 40 * 40)
                    && world.passable(p) != Some(false)
                {
                    let seen = if world.visibility(p) == aoe_sdk::Visibility::Unexplored { 0 } else { 120 };
                    let cost = (d2(p, front) as f64).sqrt() as i64
                        + (d2(p, base) as f64).sqrt() as i64 / 2
                        + seen;
                    if best.is_none_or(|b| cost < b.0) {
                        best = Some((cost, p));
                    }
                }
                x += 48;
            }
            y += 48;
        }
        let p = best.map_or_else(
            || {
                self.war.visited.clear();
                base
            },
            |b| b.1,
        );
        self.war.search = Some(p);
        self.war.search_since = now;
        p
    }

    /// Move a group, telling each unit again only when its order changed or it stands idle.
    fn send(&mut self, world: &World, orders: &mut Orders, ids: Vec<EntityId>, to: TileCoord, attack: bool, again: u64) {
        let now = world.seconds();
        let (w, h) = world.map_size();
        let to = TileCoord::new(to.x.clamp(1, w - 2), to.y.clamp(1, h - 2));
        let to = open_tile(world, to);
        let what = (((to.x / 4) as u64) << 32) | (((to.y / 4) as u64) << 2) | u64::from(attack);
        let group: Vec<EntityId> = ids
            .into_iter()
            .filter(|&id| {
                let Some(u) = world.unit(id) else {
                    return false;
                };
                if d2(u.tile(), to) <= 9 {
                    return false;
                }
                match self.war.ordered.get(&id) {
                    Some(&(old, at)) if old == what => u.idle() && now >= at + 3 || now >= at + again * 4,
                    Some(&(_, at)) => now >= at + again.min(5) && !(u.state.task == UnitTask::Attacking && now < at + again),
                    None => true,
                }
            })
            .collect();
        if group.is_empty() {
            return;
        }
        for &id in &group {
            self.war.ordered.insert(id, (what, now));
        }
        orders.send(Order::FormationMove {
            units: group,
            formation: Formation::Box,
            to,
            queued: false,
            attack_move: attack,
        });
    }

    fn attack(&mut self, world: &World, orders: &mut Orders, ids: Vec<EntityId>, target: EntityId, again: u64) {
        let now = world.seconds();
        let what = u64::from(u32::try_from(format!("{target:?}").len()).unwrap_or(0)) ^ hash(&target) | (1 << 63);
        let group: Vec<EntityId> = ids
            .into_iter()
            .filter(|&id| {
                let Some(u) = world.unit(id) else {
                    return false;
                };
                match self.war.ordered.get(&id) {
                    Some(&(old, at)) if old == what => u.idle() && now >= at + 3 || now >= at + again * 3,
                    Some(&(_, at)) => now >= at + 3,
                    None => true,
                }
            })
            .collect();
        if group.is_empty() {
            return;
        }
        for &id in &group {
            self.war.ordered.insert(id, (what, now));
        }
        orders.send(Order::AttackSelection { units: group, target });
    }
}

fn hash(id: &EntityId) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut h);
    h.finish() >> 1
}

/// The tile itself, or a walkable one next to it.
fn open_tile(world: &World, at: TileCoord) -> TileCoord {
    let blocked = |t: TileCoord| {
        world.passable(t) == Some(false)
    };
    if !blocked(at) {
        return at;
    }
    for r in 1..=6 {
        for (dx, dy) in [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (-1, -1), (1, -1)] {
            let t = TileCoord::new(at.x + dx * r, at.y + dy * r);
            if !blocked(t) {
                return t;
            }
        }
    }
    at
}
