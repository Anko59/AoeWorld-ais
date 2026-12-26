//! The raid: the first four swords march on the nearest town, every later one follows. They cut
//! down workers outside the arrows, burn what is new, and avoid soldiers who are more than they.
use super::{Ask, Rush, gap, near, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind as U, Visibility,
    World, distance_squared, program::Orders,
};
use std::collections::{BTreeMap, BTreeSet};

/// The farthest town worth a walk in the first quarter hour.
const REACH: f64 = 190.0;

#[derive(Default)]
pub struct Raid {
    /// Enemy buildings seen: owner, kind, centre.
    pub known: BTreeMap<EntityId, (aoe_sdk::PlayerId, B, TileCoord)>,
    pub soldiers: usize,
    pub launched: bool,
    pub in_reach: bool,
    pub lost: u32,
    pub killed: u32,
    pub workers: u32,
    pub razed: u32,
    members: BTreeSet<EntityId>,
    victim: Option<aoe_sdk::PlayerId>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    spot: usize,
    spot_since: u64,
    scout_spot: usize,
    scout_since: u64,
}

impl Raid {
    pub fn died(&mut self, _id: EntityId, mine: bool, kind: U) {
        if mine {
            if kind != U::Villager && kind != U::Scout {
                self.lost += 1;
            }
        } else if kind == U::Villager {
            self.workers += 1;
            self.killed += 1;
        } else {
            self.killed += 1;
        }
    }

    pub fn describe(&self) -> String {
        format!(
            "soldiers {} raiding {} lost {} killed {} (workers {}) razed {} known {}",
            self.soldiers,
            self.members.len(),
            self.lost,
            self.killed,
            self.workers,
            self.razed,
            self.known.len()
        )
    }

    /// Where the war goes: the victim's Town Center, or anything of anybody.
    pub fn goal(&self, home: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| Some(k.0) == self.victim && gap(k.2, home) < REACH)
            .min_by_key(|k| (k.1 != B::TownCenter, distance_squared(k.2, home), k.2))
            .map(|k| k.2)
    }
}

/// Likely starts: opposite home, then round the middle of the map at the same distance.
fn starts((w, h): (i32, i32), home: TileCoord) -> Vec<TileCoord> {
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    let (dx, dy) = (f64::from(home.x) - cx, f64::from(home.y) - cy);
    // Neighbours first: they are the ones a rush can reach.
    [1, 7, 2, 6, 3, 5, 4]
        .into_iter()
        .map(|turns| {
            let a = f64::from(turns) * std::f64::consts::FRAC_PI_4;
            TileCoord::new(
                ((cx + dx * a.cos() - dy * a.sin()) as i32).clamp(6, w - 7),
                ((cy + dx * a.sin() + dy * a.cos()) as i32).clamp(6, h - 7),
            )
        })
        .collect()
}

impl Rush {
    pub fn run_raid(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        let (now, hz) = (world.tick(), u64::from(world.tick_hz().max(1)));
        for b in world.known_enemy_buildings() {
            if !b.kind().is_wall() && !matches!(b.kind(), B::Farm | B::Road | B::Bridge) {
                self.raid.known.insert(b.id(), (b.owner(), b.kind(), b.center()));
            }
        }
        let mine = world.my_units(None);
        self.raid
            .known
            .retain(|id, k| world.building(*id).is_some() || !mine.iter().any(|u| near(u.tile(), k.2, 4)));
        let soldiers: Vec<Unit> = mine.iter().filter(|u| u.is_military()).copied().collect();
        self.raid.soldiers = soldiers.len();
        self.raid
            .members
            .retain(|id| soldiers.iter().any(|s| s.id() == *id));

        // The nearest Town Center is the victim; he stays it while anything of his is known.
        let alive = self
            .raid
            .victim
            .is_some_and(|v| self.raid.known.values().any(|k| k.0 == v));
        if !alive || !self.raid.launched {
            let (w, h) = world.map_size();
            let next = self
                .raid
                .known
                .values()
                .filter(|k| gap(k.2, home) < REACH && k.2.x < w && k.2.y < h)
                .min_by_key(|k| (k.1 != B::TownCenter, distance_squared(k.2, home), k.2));
            self.raid.victim = next.map(|k| k.0);
        }
        let goal = self.raid.goal(home);
        self.raid.in_reach = goal.is_some();

        self.ride(world, orders, home);

        let enemies = world.visible_enemies();
        let armed: Vec<Unit> = enemies.iter().filter(|e| e.is_military()).copied().collect();
        let home_raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| e.kind() != U::Villager && e.is_military() && near(e.tile(), home, 24))
            .copied()
            .collect();

        if !self.raid.launched && goal.is_some() && soldiers.len() >= 4 && home_raiders.is_empty() {
            self.raid.launched = true;
            eprintln!(
                "{}s first group of {} marches on {:?}",
                world.seconds(),
                soldiers.len(),
                goal
            );
        }
        if self.raid.launched {
            for s in &soldiers {
                self.raid.members.insert(s.id());
            }
        }
        let decide = self.due("swords", now, hz);

        // Whoever is at home deals with visitors.
        if decide && !home_raiders.is_empty() {
            let hands: Vec<Unit> = soldiers
                .iter()
                .filter(|s| near(s.tile(), home, 40))
                .copied()
                .collect();
            for s in &hands {
                if let Some(e) = home_raiders
                    .iter()
                    .min_by_key(|e| (distance_squared(e.tile(), s.tile()), e.id()))
                    && s.state.attack_target != Some(e.id())
                {
                    let order = Order::Attack { unit: s.id(), target: e.id() };
                    self.send(orders, order, Ask::Target(e.id()));
                }
            }
        }
        let field: Vec<Unit> = soldiers
            .iter()
            .filter(|s| {
                self.raid.members.contains(&s.id())
                    && !(!home_raiders.is_empty() && near(s.tile(), home, 40))
            })
            .copied()
            .collect();
        let Some(goal) = goal else {
            return;
        };
        if field.is_empty() {
            // Before the march the swords wait on the side of the enemy.
            if decide {
                let post = toward(home, goal, 8);
                for s in &soldiers {
                    if s.idle() && !near(s.tile(), post, 6) {
                        let order = Order::Move { unit: s.id(), to: post };
                        self.send(orders, order, Ask::Other("post"));
                    }
                }
            }
            return;
        }

        // The head of the raid: the member with most company, nearest to the goal.
        let company = |u: &Unit| field.iter().filter(|o| near(o.tile(), u.tile(), 9)).count();
        let lead = field
            .iter()
            .take(60)
            .max_by_key(|u| {
                (
                    company(u).min(6),
                    std::cmp::Reverse(distance_squared(u.tile(), goal)),
                )
            })
            .map_or(goal, Unit::tile);
        // Look where the fight is.
        if self.due("view", now, 2 * hz) {
            let early = world.seconds() < 200;
            if !early {
                let home_look = !home_raiders.is_empty() || (world.seconds() / 2) % 6 == 0;
                orders.focus_view(Some(if home_look { home } else { lead }));
            }
        }
        if !decide {
            return;
        }
        let group: Vec<Unit> = field.iter().filter(|u| near(u.tile(), lead, 14)).copied().collect();

        // A prowl point round the town, at the distance where its people work.
        if near(lead, self.prowl_point(goal, home), 5) || now > self.raid.spot_since + 25 * hz {
            if near(lead, goal, 24) {
                self.raid.spot += 1;
            }
            self.raid.spot_since = now;
        }
        let prowl = self.prowl_point(goal, home);
        let prowl = if world.passable(prowl) == Some(false) {
            self.raid.spot += 1;
            goal
        } else {
            prowl
        };

        let forts: Vec<TileCoord> = self
            .raid
            .known
            .values()
            .filter(|k| matches!(k.1, B::TownCenter | B::Castle | B::GuardTower | B::WatchTower))
            .map(|k| k.2)
            .collect();
        let strong = group.len() >= 12;
        let exposed = |t: TileCoord| strong || !forts.iter().any(|f| near(*f, t, 7));
        let foes: Vec<Unit> = armed.iter().filter(|e| near(e.tile(), lead, 12)).copied().collect();
        let close_soldiers = group.len();
        // Villagers hit back weakly; an army larger than the group is not fought.
        let outnumbered = foes.len() > close_soldiers && foes.len() >= 3;
        let mut load: BTreeMap<EntityId, usize> = BTreeMap::new();
        for s in &field {
            let at = s.tile();
            let in_group = near(at, lead, 14);
            if outnumbered && in_group {
                let back = toward(lead, home, 18);
                self.step(orders, s, back, false, now, hz);
                continue;
            }
            let ok = |e: &Unit| !self.bad_targets.contains_key(&e.id());
            let soldier = armed
                .iter()
                .filter(|e| ok(e) && near(e.tile(), at, 5))
                .min_by_key(|e| (distance_squared(e.tile(), at), e.id()));
            let worker = enemies
                .iter()
                .filter(|e| {
                    e.kind() == U::Villager
                        && ok(e)
                        && near(e.tile(), at, 11)
                        && exposed(e.tile())
                        && load.get(&e.id()).copied().unwrap_or(0) < 3
                })
                .min_by_key(|e| (distance_squared(e.tile(), at), e.id()));
            if let Some(e) = soldier.or(worker) {
                *load.entry(e.id()).or_default() += 1;
                if s.state.attack_target != Some(e.id()) {
                    let order = Order::Attack { unit: s.id(), target: e.id() };
                    self.send(orders, order, Ask::Target(e.id()));
                    self.raid.sent.remove(&s.id());
                }
                continue;
            }
            let building = self
                .raid
                .known
                .iter()
                .filter(|(id, k)| {
                    near(k.2, at, 10)
                        && !self.bad_targets.contains_key(*id)
                        && world.building(**id).is_some_and(|b| b.visible)
                        && match k.1 {
                            B::TownCenter => group.len() >= 18,
                            B::Castle | B::GuardTower => group.len() >= 30,
                            _ => exposed(k.2),
                        }
                })
                .min_by_key(|(id, k)| {
                    let rank = match k.1 {
                        B::Barracks | B::ArcheryRange | B::Stable => 0,
                        B::Mill | B::LumberCamp | B::MiningCamp => 30,
                        B::TownCenter => 90,
                        _ => 60,
                    };
                    (distance_squared(k.2, at) + rank, **id)
                })
                .map(|(id, _)| *id);
            if let Some(id) = building {
                if s.state.attack_target != Some(id) {
                    let order = Order::Attack { unit: s.id(), target: id };
                    self.send(orders, order, Ask::Target(id));
                    self.raid.sent.remove(&s.id());
                }
                continue;
            }
            // Recruits walk to the group; the group walks to the town and round it.
            let to = if in_group || gap(at, goal) < gap(lead, goal) - 8.0 { prowl } else { lead };
            let to = if gap(at, to) > 40.0 { toward(at, to, 36) } else { to };
            let to = if world.land_known(at) && !world.land_reachable(at, to) {
                world.land_frontier(at, goal).unwrap_or(goal)
            } else {
                to
            };
            self.step(orders, s, to, !s.idle(), now, hz);
        }
        let _ = Formation::Line;
    }

    fn prowl_point(&self, goal: TileCoord, home: TileCoord) -> TileCoord {
        if self.raid.spot == 0 {
            return toward(goal, home, 11);
        }
        const RING: [(i32, i32); 8] = [
            (13, 0),
            (9, 9),
            (0, 13),
            (-9, 9),
            (-13, 0),
            (-9, -9),
            (0, -13),
            (9, -9),
        ];
        let d = RING[self.raid.spot % 8];
        let wide = if (self.raid.spot / 8) % 2 == 0 { 1 } else { 2 };
        TileCoord::new(goal.x + d.0 * wide, goal.y + d.1 * wide)
    }

    fn step(&mut self, orders: &mut Orders, s: &Unit, to: TileCoord, walking: bool, now: u64, hz: u64) {
        if near(s.tile(), to, 3) {
            return;
        }
        let same = self.raid.sent.get(&s.id()).is_some_and(|(goal, at)| {
            near(*goal, to, 4) && now < at + if walking { 10 } else { 4 } * hz
        });
        if !same {
            self.raid.sent.insert(s.id(), (to, now));
            let order = Order::Move { unit: s.id(), to };
            self.send(orders, order, Ask::Other("march"));
        }
    }

    /// The Scout rides from one likely start to the next until a neighbour is found.
    fn ride(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        let (now, hz) = (world.tick(), u64::from(world.tick_hz().max(1)));
        if !self.due("ride", now, 3 * hz) {
            return;
        }
        let rider = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        let Some(scout) = world.my_units(Some(rider)).into_iter().next() else {
            return;
        };
        if self.raid.launched {
            return;
        }
        // Sheep first: one turn round the town.
        if world.seconds() < 45 {
            let ring = [(14, 0), (0, 14), (-14, 0), (0, -14)];
            let d = ring[(world.seconds() / 11) as usize % 4];
            let to = TileCoord::new(home.x + d.0, home.y + d.1);
            self.send(orders, Order::Move { unit: scout.id(), to }, Ask::Other("scout"));
            return;
        }
        let spots = starts(world.map_size(), home);
        if self.raid.in_reach {
            let goal = self.raid.goal(home).unwrap_or(home);
            orders.focus_view(Some(if (world.seconds() / 3) % 3 == 0 { home } else { goal }));
            if near(scout.tile(), home, 20) {
                return;
            }
            let to = toward(home, goal, 6);
            self.send(orders, Order::Move { unit: scout.id(), to }, Ask::Other("scout"));
            return;
        }
        let mut goal = spots[self.raid.scout_spot % spots.len()];
        let arrived = near(scout.tile(), goal, 12)
            || (world.visibility(goal) != Visibility::Unexplored && near(scout.tile(), goal, 30))
            || now > self.raid.scout_since + 75 * hz;
        if arrived {
            self.raid.scout_spot += 1;
            self.raid.scout_since = now;
            goal = spots[self.raid.scout_spot % spots.len()];
        }
        let at = scout.tile();
        if world.land_known(at) && !world.land_reachable(at, goal) {
            goal = world.land_frontier(at, goal).unwrap_or(goal);
        }
        orders.focus_view(Some(at));
        if scout.idle() || arrived {
            self.send(orders, Order::Move { unit: scout.id(), to: goal }, Ask::Other("scout"));
        }
    }
}
