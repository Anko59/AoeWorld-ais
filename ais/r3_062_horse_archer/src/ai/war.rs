//! Mounted war. Every soldier weighs the fight around him with every decision: he stays where
//! his side is the stronger and rides out where it is not. Horse bows shoot by the clock of their
//! weapon and step away from blades on foot; light riders go for bows and workers; rams break
//! the town while the riders keep the field.
use super::{Ai, Ask, around, gap, near, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit, UnitKind as U,
    World, distance_squared, program::Orders, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// A bow's reload and the standing draw of a horse archer, in ticks.
const RELOAD: u64 = 20;
const DRAW: u64 = 9;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Class {
    HorseBow,
    Bow,
    Skirm,
    Lancer,
    Light,
    Spear,
    Foot,
    Ram,
    Other,
}

#[derive(Clone, Copy)]
struct Man {
    id: EntityId,
    at: (f64, f64),
    tile: TileCoord,
    class: Class,
    worth: f64,
    owner: PlayerId,
}

#[derive(Clone, Copy)]
struct House {
    owner: PlayerId,
    kind: B,
    at: TileCoord,
}

#[derive(Default, PartialEq, Clone, Copy)]
enum Mood {
    #[default]
    Muster,
    Attack,
}

#[derive(Default)]
pub struct War {
    classes: BTreeMap<U, (Class, f64)>,
    houses: BTreeMap<EntityId, House>,
    /// Enemy soldiers seen lately: place, strength, owner, when.
    contacts: BTreeMap<EntityId, (TileCoord, f64, PlayerId, Class, u64)>,
    pub blades: Vec<TileCoord>,
    /// Ground under buildings: nobody can be sent there.
    pub walls: Vec<aoe_sdk::TileRect>,
    pub home_threat: f64,
    threat_at: Option<TileCoord>,
    pub army: usize,
    pub rams: usize,
    pub skirms: usize,
    pub spears: usize,
    pub archers: usize,
    pub riders: usize,
    pub foe_foot: usize,
    pub foe_bows: usize,
    pub foe_riders: usize,
    mood: Mood,
    target: Option<EntityId>,
    launched: f64,
    best_gap: f64,
    best_at: u64,
    shunned: BTreeMap<EntityId, u64>,
    shots: BTreeMap<EntityId, u64>,
    said: BTreeMap<EntityId, (u64, u64)>,
    scout: Option<EntityId>,
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    searched: BTreeSet<(i32, i32)>,
    launches: u32,
    flights: u32,
    next_fight: u64,
    next_march: u64,
    view_turn: u64,
}

impl War {
    pub fn describe(&self) -> String {
        format!(
            "army {} rams {} {} launches {} flights {} known houses {} foes f{} b{} r{}",
            self.army,
            self.rams,
            if self.mood == Mood::Attack { "attacking" } else { "mustering" },
            self.launches,
            self.flights,
            self.houses.len(),
            self.foe_foot,
            self.foe_bows,
            self.foe_riders
        )
    }

    pub fn dead(&mut self, id: EntityId, mine: bool) {
        if !mine {
            self.contacts.remove(&id);
        }
        self.shots.remove(&id);
        self.said.remove(&id);
    }

    fn class(&mut self, world: &World, kind: U) -> (Class, f64) {
        if let Some(c) = self.classes.get(&kind) {
            return *c;
        }
        let p = world
            .civilisation()
            .and_then(|c| c.unit_profile(kind))
            .unwrap_or_else(|| rules::unit_profile(kind));
        let line = p.line;
        let is = |u: U| line == rules::unit_profile(u).line;
        let stable = rules::trainable(B::Stable);
        let class = if p.naval || !p.armed && !p.siege {
            Class::Other
        } else if p.siege {
            Class::Ram
        } else if is(U::CavalryArcher) {
            Class::HorseBow
        } else if is(U::Skirmisher) {
            Class::Skirm
        } else if p.range >= 3 {
            Class::Bow
        } else if is(U::Scout) {
            Class::Light
        } else if is(U::Spearman) {
            Class::Spear
        } else if stable.iter().any(|k| is(*k)) {
            Class::Lancer
        } else {
            Class::Foot
        };
        let c = rules::unit_cost(kind);
        let mut worth = f64::from(c.food + c.wood + c.gold) / 100.0;
        if worth == 0.0 {
            worth = 1.0;
        }
        if class == Class::Other {
            worth = 0.0;
        }
        self.classes.insert(kind, (class, worth));
        (class, worth)
    }

    /// Keeps what the realm has seen of the others.
    pub fn watch(&mut self, world: &World, now: u64, hz: u64) {
        self.walls = world
            .my_buildings(None)
            .iter()
            .chain(world.known_enemy_buildings().iter())
            .filter(|b| b.kind() != B::Farm)
            .map(aoe_sdk::Building::footprint)
            .collect();
        for b in world.known_enemy_buildings() {
            self.houses.insert(b.id(), House { owner: b.owner(), kind: b.kind(), at: b.center() });
        }
        // What is remembered and no longer there.
        let gone: Vec<EntityId> = self
            .houses
            .keys()
            .filter(|id| world.building(**id).is_none())
            .copied()
            .collect();
        for id in gone {
            self.houses.remove(&id);
        }
        for e in world.visible_enemies() {
            let (class, worth) = self.class(world, e.kind());
            if class != Class::Other && e.kind() != U::Villager {
                self.contacts.insert(e.id(), (e.tile(), worth, e.owner(), class, now));
            }
        }
        self.contacts.retain(|_, c| now < c.4 + 90 * hz);
        let count = |f: fn(Class) -> bool| self.contacts.values().filter(|c| f(c.3)).count();
        self.foe_foot = count(|c| matches!(c, Class::Foot | Class::Spear));
        self.foe_bows = count(|c| matches!(c, Class::Bow | Class::HorseBow | Class::Skirm));
        self.foe_riders = count(|c| matches!(c, Class::Lancer | Class::Light | Class::HorseBow));
        for p in world.projectiles() {
            if let Some(from) = p.attacker {
                let last = self.shots.entry(from).or_insert(0);
                *last = (*last).max(p.launched.0);
            }
        }
    }

    pub fn near_enemy_building(&self, at: TileCoord, reach: i32) -> bool {
        self.houses.values().any(|h| near(h.at, at, reach))
    }

    fn arrows(kind: B) -> (i32, f64) {
        match kind {
            B::Castle => (11, 22.0),
            B::TownCenter => (8, 6.0),
            B::WatchTower | B::GuardTower | B::Keep => (10, 6.0),
            _ => (0, 0.0),
        }
    }

    pub fn near_enemy_fort(&self, at: TileCoord) -> bool {
        self.houses.values().any(|h| {
            let (reach, _) = Self::arrows(h.kind);
            reach > 0 && near(h.at, at, reach + 2)
        })
    }

    pub fn enemy_distance(&self, at: TileCoord) -> f64 {
        self.houses.values().map(|h| gap(h.at, at)).fold(200.0, f64::min)
    }

    /// A tile in the direction of the nearest enemy, or the middle of the map.
    pub fn enemy_side(&self, world: &World, from: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        self.houses
            .values()
            .min_by_key(|x| distance_squared(x.at, from))
            .map_or(TileCoord::new(w / 2, h / 2), |x| x.at)
    }

    fn strength_of(&self, owner: PlayerId) -> f64 {
        self.contacts.values().filter(|c| c.2 == owner).map(|c| c.1).sum()
    }
}

fn spot(u: &Unit) -> (f64, f64) {
    let p = u.position();
    (f64::from(p.x) / 1024.0, f64::from(p.y) / 1024.0)
}

fn apart(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// What one of theirs counts against one of ours.
fn peril(ours: Class, theirs: Class) -> f64 {
    use Class::*;
    match (ours, theirs) {
        (Lancer | Light, Spear) => 1.9,
        (HorseBow, Spear | Foot) => 0.45,
        (HorseBow, Skirm) => 1.4,
        (Lancer | Light, Bow | Skirm) => 0.7,
        (Bow | Skirm, Spear | Foot) => 0.7,
        (_, Ram) => 0.1,
        _ => 1.0,
    }
}

/// Which of theirs one of ours goes for: lower is sooner.
fn liking(ours: Class, theirs: Class) -> f64 {
    use Class::*;
    match (ours, theirs) {
        (Light, Bow | Skirm) => -5.0,
        (Light, Ram) => -4.0,
        (Lancer, Bow | Skirm | Ram) => -3.0,
        (Lancer | Light, Spear) => 5.0,
        (HorseBow, Spear | Foot) => -3.0,
        (HorseBow, Skirm) => 2.0,
        (Skirm, Bow | HorseBow | Spear) => -4.0,
        (Spear, Lancer | Light | HorseBow) => -4.0,
        _ => 0.0,
    }
}

impl Ai {
    fn say(&mut self, id: EntityId, what: u64, wait: u64) -> bool {
        let now = self.now;
        match self.war.said.get(&id) {
            Some((w, at)) if *w == what && now < at + wait => false,
            _ => {
                self.war.said.insert(id, (what, now));
                true
            }
        }
    }

    pub fn run_war(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        let (now, hz) = (self.now, self.hz);
        if now < self.war.next_fight {
            return;
        }
        self.war.next_fight = now + hz / 4;

        // Who is who.
        let mut mine: Vec<(Man, Unit)> = Vec::new();
        let scout_kind = world.civilisation().map(|c| c.starting_scout());
        for u in world.my_units(None) {
            if !u.alive() || u.kind() == U::Villager {
                continue;
            }
            if self.war.scout.is_none() && Some(u.kind()) == scout_kind && world.seconds() < 120 {
                self.war.scout = Some(u.id());
            }
            let (class, worth) = self.war.class(world, u.kind());
            if class == Class::Other {
                continue;
            }
            let man = Man {
                id: u.id(),
                at: spot(&u),
                tile: u.tile(),
                class,
                worth: worth * (0.4 + 0.6 * f64::from(u.health())),
                owner: u.owner(),
            };
            mine.push((man, u));
        }
        // The Scout explores on his own while the town is young.
        if let Some(id) = self.war.scout {
            if let Some((_, u)) = mine.iter().find(|(m, _)| m.id == id) {
                if u.idle() && world.seconds() < 900 && self.say(id, 1, 20 * hz) {
                    self.send(orders, Order::AutoScout { unit: id, enabled: true }, Ask::Other("scout"));
                }
                if world.seconds() < 900 {
                    mine.retain(|(m, _)| m.id != id);
                } else if self.say(id, 2, 1_000_000) {
                    self.send(orders, Order::AutoScout { unit: id, enabled: false }, Ask::Other("scout"));
                }
            }
        }
        self.war.army = mine.len();
        self.war.rams = mine.iter().filter(|m| m.0.class == Class::Ram).count();
        self.war.skirms = mine.iter().filter(|m| m.0.class == Class::Skirm).count();
        self.war.spears = mine.iter().filter(|m| m.0.class == Class::Spear).count();
        self.war.archers = mine.iter().filter(|m| m.0.class == Class::Bow).count();
        self.war.riders =
            mine.iter().filter(|m| matches!(m.0.class, Class::Lancer | Class::Light)).count();

        let mut foes: Vec<Man> = Vec::new();
        let mut workers: Vec<Man> = Vec::new();
        for e in world.visible_enemies() {
            let (class, worth) = self.war.class(world, e.kind());
            let man = Man {
                id: e.id(),
                at: spot(&e),
                tile: e.tile(),
                class,
                worth: worth * (0.4 + 0.6 * f64::from(e.health())),
                owner: e.owner(),
            };
            if e.kind() == U::Villager || class == Class::Other {
                workers.push(man);
            } else {
                foes.push(man);
            }
        }

        // Blades near our own things.
        let own: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| !matches!(b.kind(), B::House))
            .map(aoe_sdk::Building::center)
            .collect();
        // A lone scout frightens nobody: villagers who hide from him gather nothing.
        self.war.blades = foes
            .iter()
            .filter(|f| f.class != Class::Ram)
            .filter(|f| {
                f.class != Class::Light
                    || foes.iter().filter(|o| near(o.tile, f.tile, 8)).count() >= 3
            })
            .map(|f| f.tile)
            .collect();
        self.war.home_threat = 0.0;
        self.war.threat_at = None;
        let mut closest = i64::MAX;
        for f in &foes {
            if own.iter().any(|o| near(*o, f.tile, 14)) {
                self.war.home_threat += f.worth;
                let d = distance_squared(f.tile, home);
                if d < closest {
                    closest = d;
                    self.war.threat_at = Some(f.tile);
                }
            }
        }

        let strength: f64 = mine.iter().filter(|m| m.0.class != Class::Ram).map(|m| m.0.worth).sum();
        let count = mine.len();

        // The middle of the army: the soldier with the most company.
        let core: Option<TileCoord> = {
            let step = (mine.len() / 40).max(1);
            mine.iter()
                .step_by(step)
                .max_by_key(|(m, _)| {
                    let c = mine.iter().filter(|(o, _)| near(o.tile, m.tile, 14)).count();
                    (c, std::cmp::Reverse(distance_squared(m.tile, self.war.target_tile().unwrap_or(home))))
                })
                .map(|(m, _)| m.tile)
        };
        let core = core.unwrap_or(home);

        self.command(world, orders, home, core, strength, count);

        let goal = match (self.war.mood, self.war.threat_at) {
            (Mood::Attack, t) => {
                // A heavy blow at home calls the army back; a small one the fresh men answer.
                match t {
                    Some(t) if self.war.home_threat > 12.0 && self.war.home_threat > strength * 0.25 => Some((t, true)),
                    _ => self.war.target_tile().map(|g| (g, false)),
                }
            }
            (Mood::Muster, Some(t)) => Some((t, true)),
            (Mood::Muster, None) => {
                let side = self.war.enemy_side(world, home);
                Some((toward(home, side, 14), false))
            }
        };

        // The fight, man by man.
        let forts: Vec<(TileCoord, i32, f64)> = self
            .war
            .houses
            .values()
            .filter(|h| War::arrows(h.kind).0 > 0)
            .map(|h| {
                let (r, w) = War::arrows(h.kind);
                (h.at, r, w)
            })
            .collect();
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        let mut free: Vec<EntityId> = Vec::new();
        let mut rams: Vec<usize> = Vec::new();
        // Strength round a place is asked once for every block of tiles.
        let mut cache: BTreeMap<(i32, i32), Vec<(Class, f64)>> = BTreeMap::new();
        let mut ours_near: BTreeMap<(i32, i32), f64> = BTreeMap::new();
        let trees_free = |world: &World, t: TileCoord| {
            world.passable(t) == Some(true) && world.resources_in(None, around(t, 0)).is_empty()
        };
        let mut steps = 0;
        for i in 0..mine.len() {
            let (m, u) = (mine[i].0, mine[i].1.clone());
            if m.class == Class::Ram {
                rams.push(i);
                continue;
            }
            let key = (m.tile.x.div_euclid(4), m.tile.y.div_euclid(4));
            let middle = TileCoord::new(key.0 * 4 + 2, key.1 * 4 + 2);
            let theirs_here = cache.entry(key).or_insert_with(|| {
                foes.iter().filter(|f| near(f.tile, middle, 11)).map(|f| (f.class, f.worth)).collect()
            });
            let mut theirs: f64 = theirs_here.iter().map(|(c, w)| w * peril(m.class, *c)).sum();
            let ours = *ours_near.entry(key).or_insert_with(|| {
                mine.iter()
                    .filter(|(o, _)| o.class != Class::Ram && near(o.tile, middle, 10))
                    .map(|(o, _)| o.worth)
                    .sum()
            });
            let fort = forts.iter().find(|(f, r, _)| near(*f, m.tile, *r)).copied();
            if let Some((_, _, w)) = fort {
                theirs += w;
            }
            let at_home = own.iter().any(|o| near(*o, m.tile, 10));
            // In our own town there is nowhere to go: fight unless it is hopeless.
            let bar = if at_home { 0.55 } else { 0.95 };
            let blade = foes
                .iter()
                .filter(|f| matches!(f.class, Class::Spear | Class::Foot))
                .map(|f| (apart(f.at, m.at), f.at))
                .min_by(|a, b| a.0.total_cmp(&b.0));

            // Arrows of a Castle or tower: nobody stands there unless the host is far the stronger.
            if let Some((f, r, w)) = fort
                && (w > 10.0 || m.class != Class::Lancer)
                && ours < 25.0 + 3.0 * w
                && !at_home
            {
                if self.say(m.id, 3, 2 * hz) {
                    let out = self.standable(world, toward(f, if near(f, core, 3) { home } else { core }, r + 4));
                    self.send(orders, Order::Move { unit: m.id, to: out }, Ask::Other("out of arrows"));
                }
                continue;
            }

            if theirs > 0.5 && ours < theirs * bar && !(m.class == Class::Spear && at_home) {
                // Losing here: ride out, away from them and toward help.
                let close: Vec<&Man> = foes.iter().filter(|f| near(f.tile, m.tile, 9)).collect();
                if !close.is_empty() && self.say(m.id, 4, hz) {
                    let n = close.len() as f64;
                    let c = close.iter().fold((0.0, 0.0), |s, f| (s.0 + f.at.0 / n, s.1 + f.at.1 / n));
                    let h = (f64::from(home.x) - m.at.0, f64::from(home.y) - m.at.1);
                    let hl = h.0.hypot(h.1).max(1.0);
                    let a = (m.at.0 - c.0, m.at.1 - c.1);
                    let al = a.0.hypot(a.1).max(0.1);
                    let d = (a.0 / al + 0.7 * h.0 / hl, a.1 / al + 0.7 * h.1 / hl);
                    let dl = d.0.hypot(d.1).max(0.1);
                    let mut to = TileCoord::new((m.at.0 + d.0 / dl * 8.0) as i32, (m.at.1 + d.1 / dl * 8.0) as i32);
                    if !trees_free(world, to) || !world.land_reachable(m.tile, to) {
                        to = toward(m.tile, home, 10);
                    }
                    let to = self.standable(world, to);
                    self.war.flights += 1;
                    self.send(orders, Order::Move { unit: m.id, to }, Ask::Other("flee"));
                    continue;
                }
                if !close.is_empty() {
                    continue;
                }
            }

            // Shoot, step, shoot: only blades on foot can be left behind.
            let bowman = matches!(m.class, Class::HorseBow | Class::Bow | Class::Skirm);
            if bowman
                && let Some((dist, from)) = blade
                && dist < if m.class == Class::HorseBow { 4.0 } else { 2.8 }
                && let Some(shot) = self.war.shots.get(&m.id).copied()
            {
                let windup = if m.class == Class::HorseBow { DRAW } else { 2 };
                if now + 4 < shot + RELOAD - windup && steps < 24 {
                    let away = (m.at.0 - from.0, m.at.1 - from.1);
                    let base = away.1.atan2(away.0);
                    let hb = (f64::from(home.y) - m.at.1).atan2(f64::from(home.x) - m.at.0);
                    let turn = if (hb - base).sin() >= 0.0 { 1.0 } else { -1.0 };
                    let to = [0.0, 0.8, -0.8, 1.6, -1.6].iter().find_map(|off| {
                        let a = base + off * turn;
                        let t = TileCoord::new((m.at.0 + a.cos() * 2.6).floor() as i32, (m.at.1 + a.sin() * 2.6).floor() as i32);
                        (t != m.tile && trees_free(world, t)).then_some(t)
                    });
                    if let Some(to) = to {
                        if self.say(m.id, 5, hz / 2) {
                            steps += 1;
                            self.send(orders, Order::Move { unit: m.id, to }, Ask::Other("dodge"));
                        }
                        continue;
                    }
                }
            }

            // Pick whom to fight.
            let reach = match m.class {
                Class::Light | Class::Lancer => 10.0,
                _ => 9.0,
            };
            let mut best: Option<(f64, EntityId)> = None;
            for f in &foes {
                let d = apart(f.at, m.at);
                if d > reach {
                    continue;
                }
                let crowd = load.get(&f.id).copied().unwrap_or(0);
                let melee = !bowman;
                let score = d * if melee { 1.5 } else { 1.0 }
                    + liking(m.class, f.class)
                    + if crowd > (if melee { 3 } else { 9 }) { 4.0 } else { 0.0 }
                    - f64::from(crowd.min(3)) * 0.3;
                if best.is_none_or(|b| score < b.0) {
                    best = Some((score, f.id));
                }
            }
            // No soldier in reach: workers, then buildings.
            if best.is_none() {
                for w in &workers {
                    let d = apart(w.at, m.at);
                    if d < 11.0 && !forts.iter().any(|(f, r, _)| near(*f, w.tile, *r)) {
                        let score = d;
                        if best.is_none_or(|b| score < b.0) {
                            best = Some((score, w.id));
                        }
                    }
                }
            }
            if let Some((_, id)) = best {
                *load.entry(id).or_insert(0) += 1;
                if u.state.attack_target != Some(id) {
                    volleys.entry(id).or_default().push(m.id);
                }
                continue;
            }
            if let Some(t) = u.state.attack_target
                && world.unit(t).is_some_and(|x| x.alive())
            {
                continue;
            }
            free.push(m.id);
        }
        for (target, units) in volleys {
            let units: Vec<EntityId> = units
                .into_iter()
                .filter(|id| self.say(*id, target.0.into(), hz))
                .collect();
            if !units.is_empty() {
                self.send(orders, Order::AttackSelection { units, target }, Ask::Other("attack"));
            }
        }

        if now < self.war.next_march {
            return;
        }
        self.war.next_march = now + 2 * hz;
        self.break_houses(world, orders, &mine, &rams, &mut free, core, strength);
        let Some((goal, urgent)) = goal else {
            self.search(world, orders, home, &mine);
            return;
        };
        // The march: the front waits for the tail unless home calls.
        let together = mine.iter().filter(|(m, _)| near(m.tile, core, 14)).count();
        let strung = !urgent && self.war.mood == Mood::Attack && together * 10 < mine.len() * 6;
        let mut movers: Vec<EntityId> = Vec::new();
        let mut late: Vec<EntityId> = Vec::new();
        for id in free {
            let Some((m, u)) = mine.iter().find(|(m, _)| m.id == id) else { continue };
            if near(m.tile, goal, 6) {
                continue;
            }
            let to_core = !urgent && self.war.mood == Mood::Attack && !near(m.tile, core, 14);
            let what = if to_core { 6 } else { 7 };
            if u.idle() || self.say(id, what, 8 * hz) {
                if to_core {
                    late.push(id);
                } else {
                    movers.push(id);
                }
            }
        }
        if !late.is_empty() {
            let to = self.standable(world, if strung { core } else { toward(core, goal, 8) });
            self.send(
                orders,
                Order::FormationMove { units: late, formation: Formation::Line, to, queued: false, attack_move: true },
                Ask::Other("regroup"),
            );
        }
        if !movers.is_empty() && !strung {
            let mut to = goal;
            if gap(core, goal) > 24.0 {
                // Long ways are walked in legs, so the riders stay together.
                to = match world.land_route(core, goal) {
                    Some(route) if route.len() > 18 => route[18],
                    _ => toward(core, goal, 18),
                };
            }
            let to = self.standable(world, to);
            self.send(
                orders,
                Order::FormationMove { units: movers, formation: Formation::Line, to, queued: false, attack_move: true },
                Ask::Other("march"),
            );
        }
        if self.war.houses.is_empty() {
            self.search(world, orders, home, &mine);
        }
        // The eyes follow the army.
        self.war.view_turn += 1;
        if self.war.mood == Mood::Attack && self.war.view_turn % 6 != 0 {
            orders.focus_view(Some(core));
        } else {
            orders.focus_view(self.war.threat_at);
        }
    }

    /// Whom to march on, and when.
    fn command(&mut self, world: &World, _orders: &mut Orders, home: TileCoord, core: TileCoord, strength: f64, count: usize) {
        let (now, hz) = (self.now, self.hz);
        self.war.shunned.retain(|_, until| now < *until);
        let present = self.war.target.is_some_and(|t| self.war.houses.contains_key(&t));
        if !present {
            self.war.target = None;
        }
        if self.war.mood == Mood::Attack && (strength < self.war.launched * 0.3 || count < 8) {
            self.war.mood = Mood::Muster;
            self.war.target = None;
            eprintln!("{}s host comes home with {count}", world.seconds());
        }
        let from = if self.war.mood == Mood::Attack { core } else { home };
        if self.war.target.is_none() {
            let harmless = |k: B| matches!(k, B::Farm | B::House | B::PalisadeWall | B::StoneWall | B::Outpost | B::PalisadeGate | B::StoneGate | B::Road | B::Bridge | B::FishTrap);
            let weights: BTreeMap<PlayerId, f64> = self
                .war
                .houses
                .values()
                .map(|h| (h.owner, self.war.strength_of(h.owner)))
                .collect();
            self.war.target = self
                .war
                .houses
                .iter()
                .filter(|(id, _)| !self.war.shunned.contains_key(id))
                .min_by_key(|(id, h)| {
                    let kind = match h.kind {
                        B::Castle => 60.0,
                        k if harmless(k) => 45.0,
                        B::TownCenter => 5.0,
                        B::LumberCamp | B::MiningCamp | B::Mill => 10.0,
                        _ => 0.0,
                    };
                    let d = gap(h.at, from) + kind + 0.6 * weights.get(&h.owner).copied().unwrap_or(0.0);
                    ((d * 10.0) as i64, **id)
                })
                .map(|(id, _)| *id);
            self.war.best_gap = f64::MAX;
            self.war.best_at = now;
        }
        let Some(target) = self.war.target.and_then(|t| self.war.houses.get(&t)).copied() else {
            return;
        };
        if self.war.mood == Mood::Muster {
            let enemy = self.war.strength_of(target.owner);
            let enough = world.seconds() > 900
                && self.war.home_threat < 4.0
                && ((strength >= 30.0 && strength > enemy * 1.25) || count >= 90);
            if enough {
                self.war.mood = Mood::Attack;
                self.war.launched = strength;
                self.war.launches += 1;
                self.war.best_gap = f64::MAX;
                self.war.best_at = now;
                eprintln!("{}s host of {count} rides, strength {strength:.0} against {enemy:.0}", world.seconds());
            }
        } else {
            self.war.launched = self.war.launched.max(strength * 0.8);
            let d = gap(core, target.at);
            let fighting = self.war.blades.iter().any(|b| near(*b, core, 12));
            if d + 3.0 < self.war.best_gap || fighting || d < 10.0 {
                self.war.best_gap = d.min(self.war.best_gap);
                self.war.best_at = now;
            } else if now > self.war.best_at + 100 * hz {
                if let Some(t) = self.war.target.take() {
                    let at = target.at;
                    let group: Vec<EntityId> = self.war.houses.iter().filter(|(_, h)| near(h.at, at, 12)).map(|(i, _)| *i).collect();
                    for id in group.into_iter().chain([t]) {
                        self.war.shunned.insert(id, now + 240 * hz);
                    }
                }
            }
        }
    }

    /// Rams go for the town; soldiers with nothing to fight help them.
    #[allow(clippy::too_many_arguments)]
    fn break_houses(
        &mut self,
        world: &World,
        orders: &mut Orders,
        mine: &[(Man, Unit)],
        rams: &[usize],
        free: &mut Vec<EntityId>,
        core: TileCoord,
        strength: f64,
    ) {
        let hz = self.hz;
        let weight = |k: B| match k {
            B::Castle => -6.0,
            B::TownCenter => -8.0,
            B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -5.0,
            B::Farm => 12.0,
            B::House => 4.0,
            B::PalisadeWall | B::StoneWall => 15.0,
            _ => 0.0,
        };
        let houses: Vec<(EntityId, B, TileCoord)> =
            self.war.houses.iter().map(|(i, h)| (*i, h.kind, h.at)).collect();
        let pick = |from: TileCoord, reach: i32, safe: bool, war: &War| {
            houses
                .iter()
                .filter(|h| near(h.2, from, reach))
                .filter(|h| !safe || War::arrows(h.1).0 == 0 && !war.near_enemy_fort(h.2))
                .min_by_key(|h| (((gap(h.2, from) + weight(h.1)) * 10.0) as i64, h.0))
                .map(|h| h.0)
        };
        let goal = self.war.target_tile();
        for &i in rams {
            let (m, u) = (&mine[i].0, &mine[i].1);
            if u.state.attack_target.is_some_and(|t| world.building(t).is_some()) {
                continue;
            }
            if let Some(t) = pick(m.tile, 16, false, &self.war) {
                if self.say(m.id, t.0.into(), 4 * hz) {
                    self.send(orders, Order::AttackSelection { units: vec![m.id], target: t }, Ask::Other("ram"));
                }
            } else {
                // Rams walk with the host.
                let to = match (self.war.mood, goal) {
                    (Mood::Attack, Some(g)) => if near(m.tile, core, 12) { g } else { core },
                    _ => self.home.map_or(core, |h| toward(h, core, 8)),
                };
                if !near(m.tile, to, 5) && (u.idle() || self.say(m.id, 8, 10 * hz)) {
                    let to = self.standable(world, to);
                    self.send(orders, Order::Move { unit: m.id, to }, Ask::Other("ram march"));
                }
            }
        }
        let mut raze: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut left = Vec::new();
        for id in free.drain(..) {
            let Some((m, u)) = mine.iter().find(|(m, _)| m.id == id) else { continue };
            // With a strong host and no rams near, the riders pull down town centres too.
            let safe = strength < 60.0;
            if let Some(t) = pick(m.tile, 10, safe, &self.war) {
                if u.state.attack_target != Some(t) && self.say(id, t.0.into(), 4 * hz) {
                    raze.entry(t).or_default().push(id);
                }
            } else {
                left.push(id);
            }
        }
        *free = left;
        for (target, units) in raze {
            self.send(orders, Order::AttackSelection { units, target }, Ask::Other("raze"));
        }
    }

    /// Nothing known to attack: riders fan out to unseen country.
    fn search(&mut self, world: &World, orders: &mut Orders, home: TileCoord, mine: &[(Man, Unit)]) {
        if world.seconds() < 900 || !self.war.houses.is_empty() || mine.len() < 4 {
            self.war.seekers.clear();
            return;
        }
        let (now, hz) = (self.now, self.hz);
        let (w, h) = world.map_size();
        let riders: Vec<&(Man, Unit)> = mine
            .iter()
            .filter(|(m, _)| matches!(m.class, Class::Light | Class::Lancer | Class::HorseBow))
            .take(10)
            .collect();
        for (m, u) in riders {
            if let Some((at, since)) = self.war.seekers.get(&m.id).copied()
                && !near(m.tile, at, 6)
                && now < since + 90 * hz
                && !u.idle()
            {
                continue;
            }
            let taken: Vec<TileCoord> = self.war.seekers.values().map(|s| s.0).collect();
            let mut best: Option<(f64, (i32, i32), TileCoord)> = None;
            for gy in 0..(h / 24).max(1) {
                for gx in 0..(w / 24).max(1) {
                    let at = TileCoord::new(gx * 24 + 12, gy * 24 + 12);
                    if self.war.searched.contains(&(gx, gy))
                        || taken.iter().any(|t| near(*t, at, 20))
                        || world.land_known(at) && !world.land_reachable(home, at) && world.passable(at) == Some(true)
                    {
                        continue;
                    }
                    let score = gap(m.tile, at)
                        - if world.visibility(at) == aoe_sdk::Visibility::Unexplored { 200.0 } else { 0.0 };
                    if best.is_none_or(|b| score < b.0) {
                        best = Some((score, (gx, gy), at));
                    }
                }
            }
            let Some((_, cell, at)) = best else {
                self.war.searched.clear();
                break;
            };
            self.war.searched.insert(cell);
            let to = self.standable(world, at);
            self.war.seekers.insert(m.id, (to, now));
            self.send(orders, Order::Move { unit: m.id, to }, Ask::Other("seek"));
        }
        // Look through each seeker's eyes in turn.
        if !self.war.seekers.is_empty() {
            let k = (now / (4 * hz)) as usize % self.war.seekers.len();
            if let Some(id) = self.war.seekers.keys().nth(k)
                && let Some(u) = world.unit(*id)
            {
                orders.focus_view(Some(u.tile()));
            }
        }
    }
}

impl War {
    pub fn target_tile(&self) -> Option<TileCoord> {
        self.target.and_then(|t| self.houses.get(&t)).map(|h| h.at)
    }
}
