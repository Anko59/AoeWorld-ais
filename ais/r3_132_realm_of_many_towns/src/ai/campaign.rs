//! Soldiers work from the nearest post. Assign local battles in order
//! of urgency, then leave a watch and assemble the surplus at the front.
use super::{Ai, Ask, Turn, near, gap, toward, trains};
use aoe_sdk::{BuildingKind as B, EntityId, Formation, Order, TileCoord as Point, Unit,
    UnitKind as U, Visibility, distance_squared, rules };
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct War {
    pub goal: Option<Point>,
    pub danger: Vec<Point>,
    pub alarm: usize,
    pub riders: usize,
    pub no_auto: bool,
    pub order: BTreeMap<EntityId, (Point, u64)>,
    spies: BTreeSet<EntityId>,
    pub target: Option<EntityId>,
    victim: Option<u64>,
    stage: Option<Point>,
    started: u64,
    depart: u64,
    best: usize,
    progress: u64,
    siege: BTreeSet<U>,
    known_types: BTreeSet<U>,
    survey: usize,
}

impl War {
    pub fn describe(&self) -> String {
        format!("goal {:?}, stage {:?}, attack {} alarm {}", self.goal, self.stage, self.depart, self.alarm)
    }
}

fn armed(u: &Unit) -> bool { u.is_military() || u.kind() == U::Scout }

fn speed(u: &Unit) -> i32 {
    match u.kind() {
        U::Trebuchet | U::TrebuchetUnpacked => 80,
        U::BombardCannon => 70,
        U::BatteringRam | U::CappedRam | U::SiegeRam => 60,
        U::LightCavalry | U::Hussar | U::Scout => 150,
        U::Knight | U::Cavalier | U::Paladin => 135,
        _ if u.state.can_auto_scout => 140,
        _ => 96,
    }
}

// A diagonal costs about 1.4 straight steps. Add room for a building or
// a bend around trees. Formation members are grouped by their speed.
fn eta(from: Point, to: Point, rate: i32) -> i32 {
    let (a, b) = ((to.x - from.x).abs(), (to.y - from.y).abs());
    (a.max(b) * 115 + a.min(b) * 46) / rate
}

type March = BTreeMap<(Point, bool, i32, i32, i32), Vec<EntityId>>;

impl Ai {
    fn scouts(&mut self, t: &mut Turn<'_>, men: &[Unit], home: Point) {
        let w = t.world;
        self.war.spies.retain(|id| w.unit(*id).is_some_and(|u| u.alive()));
        let count = if self.known.is_empty() { 1 + men.len() / 23 } else { 1 + men.len() / 80 };
        for u in men {
            if self.war.spies.len() >= count.min(12) { break; }
            if u.state.can_auto_scout || u.kind() == U::Scout || men.len() == 1 && w.seconds() < 600 {
                self.war.spies.insert(u.id());
            }
        }
        let (width, height) = w.map_size();
        for u in men.iter().filter(|u| self.war.spies.contains(&u.id())).copied().collect::<Vec<_>>() {
            if !self.war.no_auto && u.state.can_auto_scout {
                if !u.state.auto_scout && self.due_unit(u.id(), t.now, 7 * t.hz) {
                    self.send(t, Order::AutoScout { unit: u.id(), enabled: true }, Ask::Other("autoscout"));
                }
            } else if u.idle() && self.due_unit(u.id(), t.now, 5 * t.hz) {
                let i = self.war.survey;
                self.war.survey += 1;
                let (x, y) = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)][i % 8];
                let r = (18 + 18 * (i / 8) as i32).min(width.max(height));
                let p = Point::new((home.x + x * r).clamp(2, width - 3), (home.y + y * r).clamp(2, height - 3));
                let to = w.land_frontier(u.tile(), p).unwrap_or(p);
                self.send(t, Order::Move { unit: u.id(), to }, Ask::Goal(to));
            }
        }
    }

    fn choose(&mut self, t: &Turn<'_>, enemies: &[Unit], home: Point) {
        let w = t.world;
        let mut ranking = Vec::new();
        let mut threats = BTreeMap::new();
        for u in enemies.iter().filter(|u| armed(u)) {
            let owner = self.owner_index(u.owner());
            *threats.entry(owner).or_insert(0i32) += 1;
        }
        for (&id, k) in &self.known {
            if !trains(k.kind) || self.bad_target(id) { continue; }
            let p = k.center();
            let from = self.road.towns.iter().copied().min_by_key(|q| distance_squared(*q, p)).unwrap_or(home);
            let seconds = self.routes.from(from, p);
            let value = match k.kind { B::TownCenter => 125, B::Castle => 63,
                B::Stable | B::Barracks | B::ArcheryRange | B::SiegeWorkshop => 32, _ => 0 };
            let force = threats.get(&k.owner).copied().unwrap_or(0);
            let switch = if Some(k.owner) == self.war.victim { 0 } else { 100 };
            let close = self.war.goal.map_or(0, |g| eta(g, p, 135).min(100));
            let penalty = if self.war.victim.is_some() && self.war.depart > 0 { switch + close } else { 0 };
            ranking.push((seconds + penalty - value + force.min(100), id, p, from, k.owner));
        }
        ranking.sort_unstable();
        let best = ranking.iter().take(6).find(|(_, _, p, from, _)|
            !w.land_known(*p) || !w.land_known(*from) || w.land_reachable(*from, *p))
            .or_else(|| ranking.first()).copied();
        let old = self.war.goal;
        if let Some((_, id, p, from, owner)) = best {
            self.war.goal = Some(p);
            self.war.target = Some(id);
            if self.war.victim != Some(owner) || old.is_none_or(|q| !near(q, p, 102)) {
                if old.is_none_or(|q| !near(q, p, 65)) { self.war.depart = 0; }
                self.war.started = t.now;
            }
            self.war.victim = Some(owner);
            let stage = if near(from,p,26) {toward(from,p,-6)} else {self.routes.stage(from,p)};
            self.war.stage = Some(self.standable(w, stage));
        } else {
            self.war.target = None;
            self.war.victim = None;
            self.war.stage = None;
            self.war.goal = enemies.iter().min_by_key(|u| distance_squared(home, u.tile())).map(Unit::tile);
            if self.war.goal.is_none() && self.men.len() >= 55 {
                let (a, b) = w.map_size();
                for _ in 0..24 {
                    self.war.survey += 1;
                    let i = self.war.survey as i32;
                    let p = Point::new(4 + (i * 137) % (a - 8), 4 + (i * 71) % (b - 8));
                    if w.visibility(p) != Visibility::Visible && !w.known_water(p) {
                        self.war.goal = Some(w.land_frontier(home, p).unwrap_or(p));
                        break;
                    }
                }
            }
        }
        if old != self.war.goal {
            self.war.best = 0;
            self.war.progress = t.now;
        }
    }

    fn dispatch(&mut self, t: &Turn<'_>, groups: &mut March, u: &Unit, to: Point, fight: bool, slack: i32) {
        if near(u.tile(), to, slack) { return; }
        let rate = speed(u);
        let travel = eta(u.tile(), to, rate);
        let wait = if u.idle() { 3 } else { travel.clamp(13, 65) } as u64;
        if self.war.order.get(&u.id()).is_some_and(|(p, when)| near(*p, to, 5) && t.now < *when + t.hz * wait) { return; }
        let cell = (to, fight, rate, u.tile().x / 20, u.tile().y / 20);
        groups.entry(cell).or_default().push(u.id());
    }

    fn send_groups(&mut self, t: &mut Turn<'_>, groups: March) {
        for ((p, fight, _, _, _), ids) in groups {
            for group in ids.chunks(48) {
                if t.sent >= 46 { return; }
                for &id in group { self.war.order.insert(id, (p, t.now)); }
                self.send(t, Order::FormationMove { units: group.to_vec(), formation: Formation::Box, to: p,
                    queued: false, attack_move: fight }, Ask::Goal(p));
            }
        }
    }

    pub fn campaign(&mut self, t: &mut Turn<'_>) {
        let Some(home) = self.home else { return; };
        let w = t.world;
        let mut men = w.my_units(None);
        men.retain(armed);
        if self.due("scout", t.now, 4 * t.hz) { self.scouts(t, &men, home); }
        men.retain(|u| !self.war.spies.contains(&u.id()));
        let enemies = w.visible_enemies();
        let troops: Vec<_> = enemies.iter().filter(|u| armed(u)).collect();
        self.war.riders = troops.iter().filter(|u| u.state.can_auto_scout).count();
        for u in &men {
            if self.war.known_types.insert(u.kind()) && rules::unit_profile(u.kind()).siege {
                self.war.siege.insert(u.kind());
            }
        }
        let towns = self.road.towns.clone();
        let mut alarms = vec![Vec::<Point>::new();towns.len()];
        for u in &troops {
            let p = u.tile();
            if let Some((i, _)) = towns.iter().enumerate().min_by_key(|(_, q)|distance_squared(**q, p))
                && near(p, towns[i], 33) { alarms[i].push(p); }
        }
        self.war.alarm = alarms.iter().map(Vec::len).sum();
        self.war.danger.clear();
        let mut engaged = BTreeSet::new();
        let mut groups = March::new();
        let mut priority: Vec<_> = (0..towns.len()).collect();
        priority.sort_by_key(|i| std::cmp::Reverse(alarms[*i].len()));
        for &i in &priority {
            let town = towns[i];
            let Some(&enemy) = alarms[i].iter().min_by_key(|q| distance_squared(**q, town)) else { continue; };
            self.war.danger.push(enemy);
            let count = alarms[i].len();
            let mut answer: Vec<_> = men.iter().filter(|u| !engaged.contains(&u.id()) && !self.war.siege.contains(&u.kind()))
                .map(|u|(eta(u.tile(), enemy, speed(u)), u.id(), u)).collect();
            answer.sort_unstable_by_key(|x|(x.0, x.1));
            let present = answer.iter().filter(|r| r.0 <= 16).count();
            // Do not chase raiders under hostile buildings. Hold the
            // lane between the fields and the attack until support arrives.
            let exposed = self.road.threats.iter().any(|q|near(*q,enemy,15));
            let at = if (exposed || present * 3 < count * 2) && !near(enemy, town, 9) {
                toward(town,enemy,4)
            } else {enemy};
            let to = self.standable(w, at);
            for (seconds, id, u) in answer.into_iter().take(count * 3 / 2 + 6) {
                if seconds > if count > 30 { 125 } else { 53 } { break; }
                engaged.insert(id);
                let fighting = u.state.attack_target.is_some_and(|id|w.unit(id).is_some());
                if !fighting { self.dispatch(t, &mut groups, u, to, true, 2); }
            }
        }
        self.send_groups(t, groups);
        if men.is_empty() { return; }
        if self.war.target.is_none() || self.war.target.is_some_and(|id| !self.known.contains_key(&id) || self.bad_target(id)) {
            if self.due("target", t.now, 9 * t.hz) { self.choose(t, &enemies, home); }
        } else if self.war.depart == 0 && self.due("rethink", t.now, 30 * t.hz) {
            self.choose(t, &enemies, home);
        }
        let mut orders = March::new();
        let watch = match men.len() { 0..=23 => 0, 24..=70 => 2, 71..=160 => 4, 161..=380 => 7, _ => 11 };
        for (i, town) in towns.iter().enumerate() {
            if !alarms[i].is_empty() || watch == 0 { continue; }
            let mut local: Vec<_> = men.iter().filter(|u| near(u.tile(), *town, 26) &&
                !engaged.contains(&u.id()) && !self.war.siege.contains(&u.kind())).collect();
            local.sort_by_key(|u|(distance_squared(u.tile(), *town), u.id()));
            for u in local.into_iter().take(watch) {
                engaged.insert(u.id());
                if !near(u.tile(), *town, 8) || (!u.idle() && self.war.order.get(&u.id()).is_some_and(|(p, _)| !near(*p, *town, 12))) {
                    let p = self.standable(w, toward(*town, u.tile(), 5));
                    self.dispatch(t, &mut orders, u, p, true, 1);
                }
            }
        }
        let Some(goal) = self.war.goal else { self.send_groups(t, orders); return; };
        let front = self.road.forward.unwrap_or(home);
        if self.war.target.is_some() && self.due("rally", t.now, 12*t.hz) {
            let assembly = self.routes.stage(front,goal);
            let safe = if self.road.threats.iter().any(|q| near(*q,assembly,19)) {
                toward(front,goal,-6)
            } else {assembly};
            self.war.stage = Some(self.standable(w, safe));
        }
        let stage = self.war.stage.unwrap_or(goal);
        // No known town yet: leave thin armies with their local posts.
        // Scouts can investigate a visitor without moving the whole guard.
        if self.war.target.is_none() && men.len()<38 {
            self.send_groups(t,orders);
            return;
        }
        men.retain(|u| !engaged.contains(&u.id()));
        let mut ready = 0;
        let mut siege = 0;
        let mut close = 0;
        for u in &men {
            if near(u.tile(), stage, 20) || near(u.tile(), goal, 32) {
                ready += 1;
                if self.war.siege.contains(&u.kind()) { siege += 1; }
            }
            if near(u.tile(), goal, 32) { close += 1; }
        }
        let resistance = troops.iter().filter(|u| near(u.tile(), goal, 36)).count();
        let fort = self.war.target.and_then(|id| self.known.get(&id))
            .is_some_and(|k| matches!(k.kind, B::TownCenter | B::Castle));
        let base = if w.map_size().0 < 250 || near(stage, goal, 48) { 18 } else { 27 };
        let minimum = if self.war.target.is_none() { 10 } else { base + resistance.min(120) };
        if self.war.depart == 0 && (ready >= minimum && (!fort || siege > 0 || ready >= 60)
            || ready >= 100 || !fort && ready >= 14 && w.seconds() > 2500) {
            self.war.depart = t.now;
            self.war.progress = t.now;
        }
        if self.war.depart != 0 && close > self.war.best {
            self.war.best = close;
            self.war.progress = t.now;
        }
        if self.war.depart != 0 && close * 2 < resistance && men.len() < resistance + 25
            && close < 35 && t.now > self.war.depart + 25*t.hz {
            self.war.depart = 0;
            self.war.started = t.now;
        }
        if let Some(id) = self.war.target && t.now > self.war.progress + t.hz * (210 + eta(stage, goal, 65) as u64) {
            self.bad_targets.insert(id, t.now + 240 * t.hz);
            self.war.target = None;
        }
        let attack = self.war.depart != 0 || self.war.target.is_none();
        let spear = men.iter().filter(|u|self.war.siege.contains(&u.kind()))
            .min_by_key(|u| distance_squared(u.tile(),goal)).map(|u|u.tile());
        // When closing with a fort, let the slowest weapons start ahead.
        // A rider reaching a clear road too soon waits on the siege column.
        let cover = if attack && fort && resistance < 20 {
            spear.filter(|p| !near(*p,goal,13) && near(*p,stage,(gap(stage,goal) as i32)+10))
                .map(|p|self.standable(w,toward(p,goal,-4)))
        } else {None};
        let to = if attack { self.standable(w, goal) } else { stage };
        let visible = self.war.target.filter(|id| w.building(*id).is_some_and(|b| b.visible));
        // When our long-range siege can fire, stop short of the arrows.
        // Screen the battery from sorties, and give the engines the
        // building itself. No path is held up waiting for distant siege.
        let battery = attack && fort && visible.is_some() && men.iter().any(|u| {
            matches!(u.kind(), U::Trebuchet | U::TrebuchetUnpacked | U::BombardCannon)
                && near(u.tile(),goal,26)
        });
        let screen = if battery {
            self.standable(w, self.routes.approach(front,goal))
        } else { to };
        let mut hit = Vec::new();
        for u in &men {
            let engine = self.war.siege.contains(&u.kind());
            if let Some(column) = cover && !engine && !battery && u.state.attack_target.is_none()
                && !near(u.tile(),goal,12) && eta(u.tile(),goal,speed(u)) < eta(column,goal,65) {
                self.dispatch(t,&mut orders,u,column,true,5);
                continue;
            }
            if battery && !engine {
                if u.state.attack_target.is_none() || u.state.attack_target == visible {
                    self.dispatch(t, &mut orders, u, screen, true, 5);
                }
                continue;
            }
            if let Some(id) = visible && attack && near(u.tile(), goal, if engine { 36 } else { 13 })
                && (engine || resistance < 4 && (u.idle() || speed(u) >= 130)) {
                if u.state.attack_target != Some(id) && self.due_unit(u.id(), t.now, 6 * t.hz) {
                    hit.push(u.id());
                }
            } else if attack || !near(u.tile(), stage, 9) {
                if u.state.attack_target.is_none() || !attack || engine {
                    self.dispatch(t, &mut orders, u, to, attack && !engine, if attack { 1 } else { 7 });
                }
            }
        }
        if let Some(target) = visible {
            for group in hit.chunks(48).take(7) {
                self.send(t, Order::AttackSelection { units: group.to_vec(), target }, Ask::Raze(target));
            }
        }
        self.send_groups(t, orders);
    }
}
