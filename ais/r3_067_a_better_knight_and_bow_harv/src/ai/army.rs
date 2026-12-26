//! Scouting, defence and the waves.
use super::{Asked, ask};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit,
    UnitKind as U, World, distance_squared, program::Orders,
};
use std::collections::{BTreeMap, BTreeSet};

const CELL: i32 = 14;

#[derive(Default)]
pub struct Army {
    /// Soldiers who belong to the running wave.
    wave: BTreeSet<EntityId>,
    launched: usize,
    waves: usize,
    /// The enemy under attack and the building the wave walks to.
    victim: Option<PlayerId>,
    goal: Option<EntityId>,
    /// Enemy soldiers seen: owner, place, tick.
    seen: BTreeMap<EntityId, (PlayerId, TileCoord, u64)>,
    /// Map cells and when they were last visible or assigned.
    cells: BTreeMap<(i32, i32), u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    moved: BTreeMap<EntityId, u64>,
    home: Option<TileCoord>,
    threats: Vec<Unit>,
    last_cells: u64,
}

fn value(kind: B) -> i64 {
    // Lower is attacked first.
    match kind {
        B::TownCenter => 1,
        B::Stable | B::Barracks | B::ArcheryRange | B::SiegeWorkshop => 0,
        B::Castle => 3,
        B::Farm => 6,
        B::House => 4,
        k if k.is_wall() || k.is_gate() => 12,
        _ => 2,
    }
}

impl Army {
    pub fn refused_target(&mut self, target: EntityId, now: u64) {
        self.bad_targets.insert(target, now);
    }

    /// Note what is in sight and return the enemies that threaten my town.
    pub fn look(&mut self, world: &World) -> Vec<Unit> {
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        let enemies = world.visible_enemies();
        let mine = world.my_buildings(None);
        if let Some(t) = world.town_center() {
            self.home = Some(t.center());
        }
        for e in enemies.iter().filter(|e| e.is_military()) {
            self.seen.insert(e.id(), (e.owner(), e.tile(), now));
        }
        self.seen.retain(|_, s| now < s.2 + 90 * hz);
        self.bad_targets.retain(|_, t| now < *t + 20 * hz);
        self.threats = enemies
            .into_iter()
            .filter(|e| e.is_military())
            .filter(|e| {
                mine.iter()
                    .any(|b| distance_squared(b.center(), e.tile()) <= 13 * 13)
            })
            .collect();
        self.threats.clone()
    }

    pub fn run(&mut self, world: &World, asked: &mut BTreeMap<u64, Asked>, orders: &mut Orders) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        let Some(home) = self.home else { return };
        self.scout(world, orders);
        let units = world.my_units(None);
        let soldiers: Vec<&Unit> = units.iter().filter(|u| u.is_military()).collect();
        if soldiers.is_empty() {
            self.wave.clear();
            return;
        }
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.wave.retain(|id| alive.contains(id));
        self.moved.retain(|id, _| alive.contains(id));

        let enemy_buildings = world.known_enemy_buildings();
        let enemies = world.visible_enemies();

        // A real attack on my town turns everybody round.
        let defend = !self.threats.is_empty()
            && (self.threats.len() >= 3 || self.wave.len() < 8);
        if defend {
            let at = self
                .threats
                .iter()
                .min_by_key(|e| distance_squared(e.tile(), home))
                .map(Unit::tile)
                .unwrap_or(home);
            let help: Vec<&Unit> = soldiers
                .iter()
                .copied()
                .filter(|u| {
                    !self.wave.contains(&u.id())
                        || distance_squared(u.tile(), at) < 45 * 45
                })
                .collect();
            // Too few to meet them: wait under the Town Center's arrows.
            let strong = help.len() * 2 >= self.threats.len();
            self.fight(world, &help, &enemies, &[], asked, orders);
            self.march(world, &help, if strong { at } else { home }, orders);
            if help.len() == soldiers.len() {
                return;
            }
        }

        let free: Vec<&Unit> = soldiers
            .iter()
            .copied()
            .filter(|u| !self.wave.contains(&u.id()))
            .collect();

        if enemy_buildings.is_empty() {
            self.goal = None;
            self.victim = None;
            if !defend && soldiers.len() >= 3 {
                self.sweep(world, &soldiers, &enemies, asked, orders);
            }
            return;
        }

        // Launch, reinforce or give up a wave.
        let needed = (14 + 5 * self.waves).min(40);
        if self.wave.is_empty() {
            self.launched = 0;
        }
        if !self.wave.is_empty() && self.wave.len() * 3 < self.launched {
            // Spent: the survivors come back to join the next one.
            self.wave.clear();
            self.goal = None;
        }
        if !defend && self.wave.is_empty() && free.len() >= needed {
            self.wave.extend(free.iter().map(|u| u.id()));
            self.launched = self.wave.len();
            self.waves += 1;
            self.victim = None;
            self.goal = None;
        } else if !defend && !self.wave.is_empty() && free.len() >= 9 {
            self.wave.extend(free.iter().map(|u| u.id()));
            self.launched = self.launched.max(self.wave.len());
        }

        // Those at home wait in front of the town.
        let (width, height) = world.map_size();
        let rally = TileCoord::new(
            home.x + (width / 2 - home.x).signum() * 10,
            home.y + (height / 2 - home.y).signum() * 10,
        );
        if !defend {
            let waiting: Vec<&Unit> = soldiers
                .iter()
                .copied()
                .filter(|u| {
                    !self.wave.contains(&u.id()) && distance_squared(u.tile(), rally) > 100
                })
                .collect();
            self.march(world, &waiting, rally, orders);
        }

        let wave: Vec<&Unit> = soldiers
            .iter()
            .copied()
            .filter(|u| self.wave.contains(&u.id()))
            .collect();
        if wave.is_empty() {
            return;
        }
        // The body of the wave: the unit with the median position.
        let mut xs: Vec<i32> = wave.iter().map(|u| u.tile().x).collect();
        let mut ys: Vec<i32> = wave.iter().map(|u| u.tile().y).collect();
        xs.sort_unstable();
        ys.sort_unstable();
        let body = TileCoord::new(xs[xs.len() / 2], ys[ys.len() / 2]);

        self.choose(world, &enemy_buildings, body, home);
        let goal = self
            .goal
            .and_then(|g| enemy_buildings.iter().find(|b| b.id() == g));
        let Some(goal) = goal else { return };

        let engaged = self.fight(world, &wave, &enemies, &enemy_buildings, asked, orders);
        let rest: Vec<&Unit> = wave
            .iter()
            .copied()
            .filter(|u| !engaged.contains(&u.id()))
            .collect();
        self.march(world, &rest, goal.center(), orders);
        // A wave that stands still far from its goal cannot get there.
        if now % (30 * hz) < hz / 2
            && rest.len() == wave.len()
            && wave.iter().all(|u| u.idle())
            && distance_squared(body, goal.center()) > 100
        {
            self.bad_targets.insert(goal.id(), now);
            self.goal = None;
        }
    }

    /// Pick the weakest base, then the building in it to walk to.
    fn choose(&mut self, world: &World, buildings: &[Building], body: TileCoord, home: TileCoord) {
        let now = world.tick();
        if let Some(g) = self.goal
            && buildings.iter().any(|b| b.id() == g)
            && !self.bad_targets.contains_key(&g)
        {
            return;
        }
        let mut bases: Vec<(PlayerId, i64)> = Vec::new();
        for b in buildings {
            if bases.iter().any(|x| x.0 == b.owner()) {
                continue;
            }
            let theirs: Vec<&Building> =
                buildings.iter().filter(|o| o.owner() == b.owner()).collect();
            let forts: i64 = theirs
                .iter()
                .map(|o| match o.kind() {
                    B::Castle => 14,
                    B::WatchTower => 3,
                    B::TownCenter => 2,
                    _ => 0,
                })
                .sum();
            let army = self.seen.values().filter(|s| s.0 == b.owner()).count() as i64;
            let near = theirs
                .iter()
                .map(|o| distance_squared(o.center(), home))
                .min()
                .unwrap_or(0);
            let distance = (near as f64).sqrt() as i64;
            // Finishing a realm that has little left is worth a walk.
            let size = theirs.len().min(20) as i64;
            let mut score = 3 * army + 2 * forts + distance / 5 + size / 2;
            if self.victim == Some(b.owner()) {
                score -= 8;
            }
            bases.push((b.owner(), score));
        }
        let Some(&(victim, _)) = bases.iter().min_by_key(|x| x.1) else {
            self.goal = None;
            return;
        };
        self.victim = Some(victim);
        let usable = |b: &&Building| b.owner() == victim && !self.bad_targets.contains_key(&b.id());
        self.goal = buildings
            .iter()
            .filter(usable)
            .min_by_key(|b| {
                let d = (distance_squared(b.center(), body) as f64).sqrt() as i64;
                d + 7 * value(b.kind())
            })
            .or_else(|| buildings.iter().min_by_key(|b| distance_squared(b.center(), body)))
            .map(Building::id);
        let _ = now;
    }

    /// Single targets for those in reach of the enemy. Returns who has one.
    fn fight(
        &mut self,
        world: &World,
        squad: &[&Unit],
        enemies: &[Unit],
        buildings: &[Building],
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let mut load: BTreeMap<EntityId, i64> = BTreeMap::new();
        let visible: Vec<&Building> = buildings.iter().filter(|b| b.visible).collect();
        let mut budget = 30;
        for u in squad {
            let ram = matches!(u.kind(), U::BatteringRam | U::CappedRam | U::SiegeRam);
            let at = u.tile();
            let unit = (!ram)
                .then(|| {
                    enemies
                        .iter()
                        .filter(|e| {
                            !self.bad_targets.contains_key(&e.id())
                                && distance_squared(e.tile(), at)
                                    <= if e.is_military() { 49 } else { 100 }
                        })
                        .min_by_key(|e| {
                            let class = if e.is_military() { 0 } else { 6 };
                            let d = (distance_squared(e.tile(), at) as f64).sqrt() as i64;
                            class + 2 * d + load.get(&e.id()).copied().unwrap_or(0)
                        })
                        .map(Unit::id)
                })
                .flatten();
            let target = unit.or_else(|| {
                visible
                    .iter()
                    .filter(|b| {
                        !self.bad_targets.contains_key(&b.id())
                            && distance_squared(b.center(), at) <= 11 * 11
                    })
                    .min_by_key(|b| {
                        let d = (distance_squared(b.center(), at) as f64).sqrt() as i64;
                        let forts = if ram { -20 * i64::from(value(b.kind()) <= 3) } else { 0 };
                        d + 3 * value(b.kind()) + forts
                    })
                    .map(|b| b.id())
            });
            let Some(target) = target else { continue };
            engaged.insert(u.id());
            *load.entry(target).or_default() += 1;
            if u.state.attack_target == Some(target) || budget == 0 {
                continue;
            }
            // Stay on a living unit rather than flicker between targets.
            if let Some(old) = u.state.attack_target
                && enemies
                    .iter()
                    .any(|e| e.id() == old && distance_squared(e.tile(), at) <= 16)
            {
                continue;
            }
            budget -= 1;
            self.moved.remove(&u.id());
            ask(
                orders,
                asked,
                Order::Attack {
                    unit: u.id(),
                    target,
                },
                Asked::Attack(target),
            );
        }
        let _ = world;
        engaged
    }

    /// Attack-move those who are not on their way already.
    fn march(&mut self, world: &World, squad: &[&Unit], to: TileCoord, orders: &mut Orders) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        let units: Vec<EntityId> = squad
            .iter()
            .filter(|u| {
                if distance_squared(u.tile(), to) <= 16 {
                    return false;
                }
                let last = self.moved.get(&u.id()).copied();
                match last {
                    None => true,
                    Some(t) => now > t + 20 * hz || u.idle() && now > t + 4 * hz,
                }
            })
            .map(|u| u.id())
            .collect();
        if units.is_empty() {
            return;
        }
        for id in &units {
            self.moved.insert(*id, now);
        }
        for chunk in units.chunks(40) {
            orders.send(Order::FormationMove {
                units: chunk.to_vec(),
                formation: Formation::Line,
                to,
                queued: false,
                attack_move: true,
            });
        }
    }

    fn update_cells(&mut self, world: &World) {
        let now = world.tick();
        let (width, height) = world.map_size();
        if now < self.last_cells + 20 {
            return;
        }
        self.last_cells = now;
        for cy in 0..(height + CELL - 1) / CELL {
            for cx in 0..(width + CELL - 1) / CELL {
                let center = TileCoord::new(
                    (cx * CELL + CELL / 2).min(width - 2),
                    (cy * CELL + CELL / 2).min(height - 2),
                );
                let entry = self.cells.entry((cx, cy)).or_insert(0);
                if world.visibility(center) == aoe_sdk::Visibility::Visible {
                    *entry = now.max(1);
                }
            }
        }
    }

    /// The cell not looked at for the longest, nearest first.
    fn next_cell(&mut self, world: &World, from: TileCoord) -> Option<TileCoord> {
        let now = world.tick();
        let (width, height) = world.map_size();
        let hz = u64::from(world.tick_hz().max(1));
        let center = |c: (i32, i32)| {
            TileCoord::new(
                (c.0 * CELL + CELL / 2).min(width - 2),
                (c.1 * CELL + CELL / 2).min(height - 2),
            )
        };
        let best = self
            .cells
            .iter()
            .filter(|(c, _)| world.passable(center(**c)) != Some(false))
            .min_by_key(|(c, t)| {
                let age = if **t == 0 { 0 } else { 1 + **t / (120 * hz) };
                (age, distance_squared(center(**c), from))
            })
            .map(|(c, _)| *c)?;
        self.cells.insert(best, now.max(1));
        Some(center(best))
    }

    fn scout(&mut self, world: &World, orders: &mut Orders) {
        self.update_cells(world);
        for scout in world.idle_units(Some(U::Scout)) {
            let now = world.tick();
            if now % 100 < 5 {
                if let Some(to) = self.next_cell(world, scout.tile()) {
                    orders.send(Order::Move {
                        unit: scout.id(),
                        to,
                    });
                    continue;
                }
            }
            if now < 600 * u64::from(world.tick_hz()) {
                orders.send(Order::AutoScout {
                    unit: scout.id(),
                    enabled: true,
                });
            }
        }
    }

    /// No enemy building known: spread out in small packs and search everywhere.
    fn sweep(
        &mut self,
        world: &World,
        soldiers: &[&Unit],
        enemies: &[Unit],
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) {
        let engaged = self.fight(world, soldiers, enemies, &[], asked, orders);
        let idle: Vec<&Unit> = soldiers
            .iter()
            .copied()
            .filter(|u| u.idle() && !engaged.contains(&u.id()))
            .collect();
        for pack in idle.chunks(4).take(4) {
            if let Some(to) = self.next_cell(world, pack[0].tile()) {
                for u in pack {
                    self.moved.remove(&u.id());
                }
                self.march(world, pack, to, orders);
            }
        }
    }
}
