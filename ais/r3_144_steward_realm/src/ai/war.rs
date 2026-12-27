//! One host and a home guard. Raids are met where they are; the host marches when it has rams,
//! takes the weakest near realm and stays on it until nothing of it is left.
use super::{Ai, Ask, Turn, around, gap, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind as U,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
pub struct Known {
    pub owner: u64,
    pub kind: B,
    pub at: TileCoord,
}

#[derive(Default)]
pub struct War {
    pub known: BTreeMap<EntityId, Known>,
    owners: Vec<aoe_sdk::PlayerId>,
    /// Enemy soldiers at our buildings now.
    pub threat: usize,
    /// Enemy riders seen lately.
    pub riders: usize,
    riders_at: u64,
    host: BTreeSet<EntityId>,
    target: Option<EntityId>,
    launched: usize,
    rest_until: u64,
    belled: BTreeMap<EntityId, u64>,
    clocks: BTreeMap<EntityId, (TileCoord, u64)>,
}

impl War {
    pub fn forget(&mut self, id: EntityId) {
        self.known.remove(&id);
    }
    /// No enemy building that shoots or trains within `reach`.
    pub fn safe(&self, at: TileCoord, reach: i32) -> bool {
        self.known.values().all(|k| !near(k.at, at, reach))
    }
}

fn is_ram(u: &Unit) -> bool {
    rules::unit_profile(u.kind()).siege
}

impl Ai {
    fn remember(&mut self, turn: &Turn<'_>) {
        let world = turn.world;
        let mut seen = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            if matches!(b.kind(), B::Farm | B::FishTrap | B::Bridge | B::PalisadeWall | B::StoneWall) {
                continue;
            }
            if self.bad_target(b.id()) {
                continue;
            }
            seen.insert(b.id());
            let owner = match self.war.owners.iter().position(|p| *p == b.owner()) {
                Some(i) => i,
                None => {
                    self.war.owners.push(b.owner());
                    self.war.owners.len() - 1
                }
            } as u64;
            self.war.known.insert(b.id(), Known { owner, kind: b.kind(), at: b.center() });
            if b.kind() == B::TownCenter {
                self.enemy_towns.insert(b.id(), b.center());
            }
        }
        // Standing beside a remembered building that is not there: it is gone.
        let mine = world.my_units(None);
        let gone: Vec<EntityId> = self
            .war
            .known
            .iter()
            .filter(|(id, k)| {
                !seen.contains(*id)
                    && world.building(**id).is_none()
                    && mine.iter().any(|u| near(u.tile(), k.at, 4))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.war.known.remove(&id);
            if let Some(at) = self.enemy_towns.remove(&id) {
                self.taken.push((at, turn.now));
            }
        }
    }

    /// Orders are standing: send a unit again only when its goal moves or after a while.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, again: u64) {
        let now = turn.now;
        // A goal on a building, a tree or water is refused: take the nearest open tile.
        let world = turn.world;
        let open = |t: TileCoord| {
            world.passable(t) == Some(true)
                && !world.known_water(t)
                && world.resources_in(None, around(t, 0)).is_empty()
                && !self.war.known.values().any(|k| near(k.at, t, 2))
        };
        let to = (0..7_i32)
            .flat_map(|r| {
                (-r..=r).flat_map(move |dy| {
                    (-r..=r)
                        .filter(move |dx| dx.abs().max(dy.abs()) == r)
                        .map(move |dx| TileCoord::new(to.x + dx, to.y + dy))
                })
            })
            .find(|t| open(*t))
            .unwrap_or(to);
        let ids: Vec<EntityId> = units
            .iter()
            .filter(|u| {
                self.war.clocks.get(&u.id()).is_none_or(|(goal, at)| {
                    !near(*goal, to, 6) || now > *at + again * turn.hz || (u.idle() && now > *at + 6 * turn.hz)
                }) && !near(u.tile(), to, 3)
            })
            .map(|u| u.id())
            .collect();
        if ids.is_empty() {
            return;
        }
        for id in &ids {
            self.war.clocks.insert(*id, (to, now));
        }
        for group in ids.chunks(120) {
            let order = Order::FormationMove {
                units: group.to_vec(),
                formation: Formation::Line,
                to,
                queued: false,
                attack_move: true,
            };
            self.send(turn, order, Ask::Other);
        }
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>, home: TileCoord, buildings: &[Building]) {
        if !self.due("fight", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        self.remember(turn);
        let army: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military() && u.kind() != U::Scout)
            .collect();
        let foes: Vec<Unit> = world
            .visible_enemies()
            .into_iter()
            .filter(|u| u.is_military() && u.kind() != U::Scout)
            .collect();
        let riders = foes
            .iter()
            .filter(|u| rules::unit_counter_bonus(U::Spearman, u.kind()) > 5)
            .count();
        if riders >= self.war.riders || turn.now > self.war.riders_at + 240 * turn.hz {
            self.war.riders = riders;
            self.war.riders_at = turn.now;
        }
        // The raid: enemy soldiers close to our buildings, the knot nearest home first.
        let posts: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| !matches!(b.kind(), B::Farm | B::House | B::FishTrap | B::Bridge))
            .map(Building::center)
            .collect();
        let raiders: Vec<&Unit> = foes
            .iter()
            .filter(|f| posts.iter().any(|p| near(*p, f.tile(), 14)))
            .collect();
        self.war.threat = raiders.len();
        let raid = raiders
            .iter()
            .min_by_key(|f| (distance_squared(f.tile(), home), f.id()))
            .map(|f| f.tile());
        self.bell(turn, buildings, &foes, &army);

        self.war.host.retain(|id| army.iter().any(|u| u.id() == *id));
        let soldiers: Vec<Unit> = army.iter().copied().filter(|u| !is_ram(u)).collect();
        let rams = army.len() - soldiers.len();

        // Call off a broken host.
        if self.war.target.is_some() && self.war.host.len() * 100 < self.war.launched * 30 {
            self.war.target = None;
            self.war.host.clear();
            self.war.rest_until = turn.now + 60 * turn.hz;
        }

        // Launch.
        let imperial = turn.age == aoe_sdk::Age::Imperial;
        let strong = (soldiers.len() >= 36 && rams >= 2)
            || soldiers.len() >= 75
            || (imperial && soldiers.len() >= 30 && rams >= 3);
        if self.war.target.is_none() && strong && turn.now >= self.war.rest_until && raiders.len() < 8 {
            if let Some(t) = self.pick(home, rams) {
                self.war.target = Some(t);
                self.war.host = army.iter().map(|u| u.id()).collect();
                self.war.launched = self.war.host.len();
                eprintln!("{}s march with {} and {} rams on {:?}", world.seconds(), soldiers.len(), rams, self.war.known[&t]);
            }
        }

        let host: Vec<Unit> =
            army.iter().copied().filter(|u| self.war.host.contains(&u.id())).collect();
        let spare: Vec<Unit> =
            army.iter().copied().filter(|u| !self.war.host.contains(&u.id())).collect();

        // The middle of the host: the man with the median place.
        let middle = |men: &[Unit]| -> Option<TileCoord> {
            if men.is_empty() {
                return None;
            }
            let mut xs: Vec<i32> = men.iter().map(|u| u.tile().x).collect();
            let mut ys: Vec<i32> = men.iter().map(|u| u.tile().y).collect();
            xs.sort_unstable();
            ys.sort_unstable();
            Some(TileCoord::new(xs[xs.len() / 2], ys[ys.len() / 2]))
        };

        // Defence: the guard at once, the host too when the raid is large against the guard.
        let mut recalled = false;
        if let Some(at) = raid {
            let guard: Vec<Unit> = spare.iter().copied().filter(|u| !is_ram(u)).collect();
            let weak = raiders.len() as f64 > 0.8 * guard.len() as f64;
            let close = middle(&host).is_some_and(|m| near(m, at, 55));
            if weak && raiders.len() >= 8 || weak && close {
                recalled = true;
                self.march(turn, &army, at, 10);
            } else if guard.len() * 2 >= raiders.len() || raiders.len() < 4 {
                self.march(turn, &guard, at, 8);
            } else {
                // Too few to meet them: gather under the arrows of home.
                self.march(turn, &guard, home, 15);
            }
        }

        if !recalled {
            if let Some(t) = self.war.target {
                self.campaign(turn, home, t, &host, &foes, middle(&host));
                // Reinforcements go in companies, never one by one.
                if raid.is_none() {
                    let fresh: Vec<Unit> = spare.clone();
                    if fresh.len() >= 14
                        && let Some(m) = middle(&host)
                    {
                        self.war.host.extend(fresh.iter().map(|u| u.id()));
                        self.war.launched += fresh.len() / 2;
                        self.march(turn, &fresh, m, 20);
                    }
                }
            }
            if raid.is_none() {
                let (w, h) = world.map_size();
                let rally = toward(home, TileCoord::new(w / 2, h / 2), 12);
                let waiting: Vec<Unit> = army
                    .iter()
                    .copied()
                    .filter(|u| !self.war.host.contains(&u.id()) && u.idle() && !near(u.tile(), rally, 10))
                    .collect();
                if self.war.target.is_none() && self.war.known.is_empty() && soldiers.len() >= 20 {
                    // Nobody found yet, or the last of them hides: go and look.
                    let from = middle(&army).unwrap_or(home);
                    if let Some(to) = self.unexplored(world, from) {
                        self.march(turn, &army, to, 45);
                    }
                } else {
                    self.march(turn, &waiting, rally, 60);
                }
            }
        }
    }

    /// The realm that is near and small; its Town Centers count most.
    fn pick(&self, from: TileCoord, rams: usize) -> Option<EntityId> {
        let known = &self.war.known;
        let size = |owner: u64| {
            known
                .values()
                .filter(|k| k.owner == owner && matches!(k.kind, B::Castle | B::TownCenter | B::WatchTower))
                .count() as f64
        };
        known
            .iter()
            .filter(|(id, _)| !self.bad_target(**id))
            .min_by_key(|(id, k)| {
                let kind = match k.kind {
                    B::TownCenter => -25.0,
                    B::Castle => {
                        if rams >= 4 { 15.0 } else { 70.0 }
                    }
                    B::WatchTower => 20.0,
                    B::House => 15.0,
                    B::Barracks | B::Stable | B::ArcheryRange | B::SiegeWorkshop => -10.0,
                    _ => 0.0,
                };
                ((gap(from, k.at) + kind + 9.0 * size(k.owner)) as i64, **id)
            })
            .map(|(id, _)| *id)
    }

    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        target: EntityId,
        host: &[Unit],
        foes: &[Unit],
        middle: Option<TileCoord>,
    ) {
        let Some(m) = middle else { return };
        let rams: Vec<Unit> = host.iter().copied().filter(is_ram).collect();
        let men: Vec<Unit> = host.iter().copied().filter(|u| !is_ram(u)).collect();
        let Some(k) = self.war.known.get(&target).copied() else {
            // Razed: the same realm next, from where the host stands.
            self.war.target = self.pick(m, rams.len());
            if self.war.target.is_none() {
                self.war.host.clear();
            }
            return;
        };
        // An army in the way is fought first.
        let near_foes: Vec<&Unit> = foes.iter().filter(|f| near(f.tile(), m, 12)).collect();
        if near_foes.len() >= 4 {
            let at = near_foes
                .iter()
                .min_by_key(|f| (distance_squared(f.tile(), m), f.id()))
                .map_or(m, |f| f.tile());
            self.march(turn, &men, at, 6);
            self.march(turn, &rams, m, 20);
            return;
        }
        if gap(m, k.at) > 16.0 {
            // Close up before going on: a long tail dies piece by piece.
            let behind: usize =
                host.iter().filter(|u| !near(u.tile(), m, 16)).count();
            let goal = if behind * 3 > host.len() && gap(m, home) > 40.0 {
                m
            } else {
                toward(m, k.at, 30.min(gap(m, k.at) as i32))
            };
            self.march(turn, &host.to_vec(), goal, 25);
            return;
        }
        // At the walls: rams take the fort, swords everything else.
        let world = turn.world;
        if world.building(target).is_some() {
            let fresh: Vec<EntityId> = rams
                .iter()
                .filter(|u| u.state.task != aoe_sdk::UnitTask::Attacking || u.idle())
                .map(|u| u.id())
                .collect();
            if !fresh.is_empty() && self.due("ram", turn.now, 6 * turn.hz) {
                let order = Order::AttackSelection { units: fresh, target };
                self.send(turn, order, Ask::Foe(target));
            }
        } else {
            self.march(turn, &rams, k.at, 10);
        }
        let fort = matches!(k.kind, B::TownCenter | B::Castle | B::WatchTower);
        let soft = self
            .war
            .known
            .iter()
            .filter(|(id, b)| {
                near(b.at, m, 18)
                    && !self.bad_target(**id)
                    && world.building(**id).is_some()
                    && (rams.is_empty() || !matches!(b.kind, B::Castle | B::WatchTower))
            })
            .min_by_key(|(id, b)| (distance_squared(b.at, m), **id))
            .map(|(id, _)| *id);
        let goal = if fort && !rams.is_empty() { soft.filter(|s| *s != target).or(Some(target)) } else { soft };
        let idle: Vec<EntityId> = men.iter().filter(|u| u.idle()).map(|u| u.id()).collect();
        let civilians = world
            .visible_enemies()
            .into_iter()
            .filter(|u| u.kind() == U::Villager && near(u.tile(), m, 12))
            .min_by_key(|u| (distance_squared(u.tile(), m), u.id()))
            .map(|u| u.tile());
        if let Some(at) = civilians {
            self.march(turn, &men, at, 8);
        } else if let Some(goal) = goal {
            if !idle.is_empty() && self.due("sack", turn.now, 4 * turn.hz) {
                let order = Order::AttackSelection { units: idle, target: goal };
                self.send(turn, order, Ask::Foe(goal));
            }
        } else if world.building(target).is_none() && world.resources_in(None, around(k.at, 0)).is_empty() {
            self.march(turn, &men, k.at, 10);
        }
    }

    /// Villagers hide from a raid that the soldiers there cannot meet.
    fn bell(&mut self, turn: &mut Turn<'_>, buildings: &[Building], foes: &[Unit], army: &[Unit]) {
        for b in buildings {
            if b.kind() != B::TownCenter || !b.complete() {
                continue;
            }
            let at = b.center();
            let enemy = foes.iter().filter(|f| near(f.tile(), at, 11)).count();
            let friend = army.iter().filter(|f| near(f.tile(), at, 14)).count();
            if enemy >= 4 && enemy > friend {
                if !self.war.belled.contains_key(&b.id()) {
                    self.send(turn, Order::TownBell { building: b.id() }, Ask::Other);
                }
                self.war.belled.insert(b.id(), turn.now);
            } else if let Some(t) = self.war.belled.get(&b.id()).copied()
                && turn.now > t + 8 * turn.hz
            {
                self.war.belled.remove(&b.id());
                self.send(turn, Order::BackToWork { building: b.id() }, Ask::Other);
            }
        }
    }
}
