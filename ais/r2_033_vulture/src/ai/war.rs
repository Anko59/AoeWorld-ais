//! The vulture's wings: a guard at home and one host that goes where the meat is.
//!
//! - Every realm has a ledger entry: soldiers seen, fresh wounds, lessons it taught us.
//! - A realm that was just bled and shows little army is prey: the host leaves at once, small as
//!   it may be, and turns from a tougher victim to it.
//! - A raid on us that breaks is answered at once, at the raider.
//! - Otherwise it waits until it is clearly stronger than its victim.
use super::{Ai, Ask, Known, Turn, gap, near, toward, worth};
use aoe_sdk::{
    BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind as U, UnitTask,
    Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct War {
    front: BTreeSet<EntityId>,
    victim: Option<usize>,
    target: Option<EntityId>,
    /// The target, the nearest we ever were to it, and since when we get no nearer.
    anchor: Option<(EntityId, i64, u64)>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    /// The raid being fought at home: its owner, its greatest strength, when last seen.
    raid: Option<(usize, f64, u64)>,
    place: Option<TileCoord>,
    retreat_until: u64,
    looking: usize,
    launches: u32,
}

impl War {
    pub fn describe(&self) -> String {
        format!(
            "host {} on {:?} at {:?} launches {}",
            self.front.len(),
            self.victim,
            self.place.map(|p| (p.x, p.y)),
            self.launches
        )
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

fn trains(kind: B) -> bool {
    !rules::trainable(kind).is_empty()
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

fn power(turn: &Turn<'_>, units: &[Unit]) -> f64 {
    units.iter().map(|u| worth(turn, u)).sum()
}

impl Ai {
    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let scout_kind = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| {
                u.is_military() && u.kind() != U::Scout && !rules::unit_profile(u.kind()).naval
            })
            .collect();
        let enemies: Vec<Unit> = world
            .visible_enemies()
            .into_iter()
            .filter(|e| !rules::unit_profile(e.kind()).naval)
            .collect();
        self.scout(turn, scout_kind);
        // The starting scout of some civilisations counts as a soldier.
        if world.seconds() < 900 {
            soldiers.retain(|u| u.kind() != scout_kind);
        }
        let seeking = self.seek(turn, &soldiers);
        soldiers.retain(|u| !self.war.seekers.contains_key(&u.id()));

        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.front.retain(|id| alive.contains(id));
        self.war.sent.retain(|id, _| alive.contains(id));
        let (mut front, mut guard): (Vec<Unit>, Vec<Unit>) =
            soldiers.iter().partition(|u| self.war.front.contains(&u.id()));

        // --- Home.
        let towns: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| matches!(b.kind(), B::TownCenter | B::Castle))
            .map(|b| b.center())
            .collect();
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| b.kind() != B::Bridge)
            .map(|b| b.center())
            .filter(|c| near(*c, home, 60) || towns.iter().any(|t| near(*c, *t, 25)))
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| {
                holdings.iter().any(|h| near(*h, e.tile(), 11))
                    || towns.iter().any(|t| near(*t, e.tile(), 24))
            })
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| e.is_military()).copied().collect();
        let danger = power(turn, &armed);
        if danger > 2.5 {
            let owner = self.owner_index(armed[0].owner());
            let peak = self.war.raid.map_or(0.0, |r| r.1).max(danger);
            self.war.raid = Some((owner, peak, turn.now));
            let ours = power(turn, &guard);
            if danger > ours * 1.1 + 2.0
                && !front.is_empty()
                && (gap(mean(&front), mean(&armed)) < 90.0 || danger > 15.0)
            {
                eprintln!("{}s host called home: {danger:.0} against {ours:.0}", world.seconds());
                self.war.front.clear();
                self.war.sent.clear();
                guard.append(&mut front);
            }
        }
        // The counter-blow: their raid is broken and we still stand.
        if let Some((owner, peak, seen)) = self.war.raid {
            let broken = danger < peak * 0.3 && peak >= 5.0;
            if broken && turn.now > seen.min(turn.now) && power(turn, &guard) > 6.0 {
                let ours = power(turn, &guard) + power(turn, &front);
                if ours > 1.1 * self.strength(owner) + 4.0
                    && self.known.values().any(|k| k.owner == owner)
                {
                    eprintln!("{}s counter-attack on {owner} with {ours:.0}", world.seconds());
                    self.rivals[owner].blood += 8.0;
                    self.rivals[owner].feared = 0;
                    self.rivals[owner].lesson = 0.0;
                    self.war.victim = Some(owner);
                    self.war.target = None;
                    self.war.retreat_until = 0;
                    self.launch(&mut front, &mut guard, 3);
                }
                self.war.raid = None;
            } else if turn.now > seen + 60 * turn.hz {
                self.war.raid = None;
            }
        }

        // --- The guard fights whoever is there, else waits on the enemy side of home.
        if !raiders.is_empty() {
            let near_guard: Vec<Unit> = guard.clone();
            if danger > power(turn, &guard) * 1.2 {
                let close: Vec<Unit> = raiders
                    .iter()
                    .filter(|e| towns.iter().any(|t| near(*t, e.tile(), 10)))
                    .copied()
                    .collect();
                let engaged = self.fight(turn, &near_guard, &close, 10);
                let free: Vec<Unit> =
                    guard.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
                let post = self.standable(world, toward(home, mean(&armed), 3));
                self.march(turn, &free, post, 6, false);
            } else {
                let engaged = self.fight(turn, &near_guard, &raiders, 22);
                let free: Vec<Unit> =
                    guard.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
                let to = self.standable(world, raiders[0].tile());
                self.march(turn, &free, to, 3, true);
            }
        } else {
            let to = self
                .known
                .values()
                .map(|k| k.at)
                .min_by_key(|c| (distance_squared(*c, home), *c))
                .unwrap_or_else(|| {
                    let (w, h) = world.map_size();
                    TileCoord::new(w / 2, h / 2)
                });
            let post = self.standable(world, toward(home, to, 9));
            self.march(turn, &guard, post, 8, true);
        }

        // --- Whom, and when.
        let ours = power(turn, &front) + power(turn, &guard);
        let prey = self.pick_victim(home, ours);
        if turn.now >= self.war.retreat_until && danger < 2.5 {
            if front.is_empty() {
                if let Some((victim, crushed)) = prey {
                    let foe = self.strength(victim).max(self.rivals[victim].lesson);
                    let ready = if crushed {
                        guard.len() >= 7 && ours > 1.3 * foe + 4.0
                    } else {
                        (guard.len() >= 24 && ours > 1.3 * foe + 10.0) || guard.len() >= 90
                    };
                    if ready {
                        self.war.victim = Some(victim);
                        self.war.target = None;
                        let stay = if crushed { 0 } else { (guard.len() / 8).min(8) };
                        self.launch(&mut front, &mut guard, stay);
                    }
                }
            } else {
                // Fresh blood elsewhere: turn there.
                if let Some((victim, true)) = prey
                    && self.war.victim != Some(victim)
                    && self.war.victim.is_none_or(|v| self.rivals[v].blood < 6.0)
                    && self.due("switch", turn.now, 90 * turn.hz)
                {
                    eprintln!("{}s smell of blood: {victim}", world.seconds());
                    self.war.victim = Some(victim);
                    self.war.target = None;
                }
                if guard.len() >= 10 {
                    let stay = (front.len() / 10).min(8);
                    if guard.len() > stay + 8 {
                        self.launch(&mut front, &mut guard, stay);
                    }
                }
            }
        }

        if !front.is_empty() {
            let at = self.campaign(turn, home, &front, &enemies);
            self.war.place = Some(at);
        } else {
            self.war.place = None;
        }

        // --- The eyes of the realm.
        if self.due("look", turn.now, 2 * turn.hz) {
            self.war.looking += 1;
            let slot = self.war.looking;
            let scout = world.my_units(Some(scout_kind)).first().map(Unit::tile);
            let hit = self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz;
            let tile = if world.seconds() < 110 || slot % 5 == 0 || (hit && slot % 2 == 0) {
                home
            } else if let Some(at) = self.war.place.filter(|_| slot % 4 != 3) {
                at
            } else if let Some(at) = seeking.filter(|_| slot % 2 == 1) {
                at
            } else {
                scout.unwrap_or(home)
            };
            turn.orders.focus_view(Some(tile));
        }
    }

    fn launch(&mut self, front: &mut Vec<Unit>, guard: &mut Vec<Unit>, stay: usize) {
        let go = guard.len().saturating_sub(stay);
        if go == 0 {
            return;
        }
        if front.is_empty() {
            self.war.launches += 1;
            self.war.anchor = None;
        }
        for u in guard.drain(..go) {
            self.war.front.insert(u.id());
            self.war.sent.remove(&u.id());
            front.push(u);
        }
    }

    /// The best realm to fall upon, and whether it is crushed right now.
    fn pick_victim(&self, home: TileCoord, ours: f64) -> Option<(usize, bool)> {
        let now_tick = self.known.len();
        if now_tick == 0 {
            return None;
        }
        (0..self.rivals.len())
            .filter_map(|o| {
                let nearest = self
                    .known
                    .iter()
                    .filter(|(id, k)| {
                        k.owner == o && !harmless(k.kind) && !self.bad_targets.contains_key(id)
                    })
                    .map(|(_, k)| gap(k.at, self.war.place.unwrap_or(home)))
                    .min_by(f64::total_cmp)?;
                let r = self.rivals[o];
                let strength = self.strength(o);
                let castles =
                    self.known.values().filter(|k| k.owner == o && k.kind == B::Castle).count();
                let crushed = r.blood >= 7.0 && strength < 0.6 * ours;
                let mut score = nearest + 2.0 * strength + 30.0 * castles as f64
                    - 5.0 * r.blood.min(30.0);
                if r.feared > 0 && ours < r.lesson {
                    score += 250.0;
                }
                Some((score, o, crushed))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, o, crushed)| (o, crushed))
    }

    /// The victim's next building.
    fn choose(&self, from: TileCoord, strong: bool) -> Option<(EntityId, Known)> {
        let shooters: Vec<TileCoord> = if strong {
            Vec::new()
        } else {
            self.known.values().filter(|k| fort(k.kind)).map(|k| k.at).collect()
        };
        self.known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == self.war.victim
                    && !harmless(k.kind)
                    && !self.bad_targets.contains_key(id)
            })
            .filter(|(_, k)| !shooters.iter().any(|s| near(*s, k.at, 10)))
            .min_by_key(|(id, k)| {
                let mut score = gap(k.at, from) as i64;
                score += match k.kind {
                    B::TownCenter => -15,
                    B::Castle => 20,
                    B::House => 60,
                    k if trains(k) => -5,
                    _ => 35,
                };
                if self.war.target == Some(**id) {
                    score -= 10;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        front: &[Unit],
        enemies: &[Unit],
    ) -> TileCoord {
        let world = turn.world;
        // A victim with nothing left that we know of is done with.
        let left = |ai: &Ai, v: usize| {
            ai.known.values().any(|k| k.owner == v && !harmless(k.kind))
                || ai.prey.values().any(|p| p.0 == v)
        };
        if self.war.victim.is_none_or(|v| !left(self, v)) {
            let from = mean(front);
            self.war.victim = self.pick_victim(from, power(turn, front)).map(|p| p.0);
            self.war.target = None;
        }
        let aim = self
            .war
            .target
            .and_then(|id| self.known.get(&id))
            .map_or_else(
                || {
                    self.known
                        .values()
                        .filter(|k| Some(k.owner) == self.war.victim)
                        .map(|k| k.at)
                        .min_by_key(|c| (distance_squared(*c, mean(front)), *c))
                        .unwrap_or(mean(front))
                },
                |k| k.at,
            );
        let step = front.len().div_ceil(50).max(1);
        let sample: Vec<TileCoord> = front.iter().step_by(step).map(Unit::tile).collect();
        let lonely =
            |at: TileCoord| sample.iter().filter(|o| near(**o, at, 12)).count() * 3 < sample.len();
        let leader = front
            .iter()
            .min_by_key(|u| (lonely(u.tile()), distance_squared(u.tile(), aim), u.id()))
            .map_or(home, Unit::tile);
        let spread = if front.len() > 80 { 22 } else { 16 };
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, spread));
        let middle = mean(&group);
        let center = group
            .iter()
            .min_by_key(|u| (distance_squared(middle, u.tile()), u.id()))
            .map_or(leader, Unit::tile);

        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, spread + 1)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = power(turn, &armed);
        let ours = power(turn, &group);
        let late_worth = power(turn, &late);
        if front.len() < 4 || (theirs > 4.0 && ours + 0.4 * late_worth < 0.75 * theirs) {
            eprintln!("{}s retreat, {ours:.0} against {theirs:.0}", world.seconds());
            if let Some(v) = self.war.victim {
                let seen = self.strength(v).max(theirs);
                let r = &mut self.rivals[v];
                r.feared = turn.now + 400 * turn.hz;
                r.lesson = 1.3 * seen + 15.0;
            }
            self.war.front.clear();
            self.war.sent.clear();
            self.war.victim = None;
            self.war.retreat_until = turn.now + 25 * turn.hz;
            let post = self.standable(world, toward(home, center, 8));
            self.march(turn, front, post, 5, false);
            return center;
        }

        let rams: Vec<Unit> =
            group.iter().filter(|u| rules::unit_profile(u.kind()).siege).copied().collect();
        let strong = group.len() >= 35 || (rams.len() >= 2 && group.len() >= 12);
        let engaged = self.fight(turn, &group, &close, 12);
        let mut free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        if !late.is_empty() {
            let meet = self.standable(world, center);
            self.march(turn, &late, meet, 6, true);
        }
        let mut target = self.choose(center, strong);
        if let Some((id, k)) = target {
            let distance = gap(center, k.at) as i64;
            match self.war.anchor {
                Some((last, best, since))
                    if last == id && best <= distance + 3 && engaged.is_empty() =>
                {
                    let patience = if distance < 14 { 240 } else { 110 };
                    if turn.now > since + patience * turn.hz {
                        self.war.anchor = None;
                        self.bad_targets.insert(id, turn.now + 240 * turn.hz);
                        target = self.choose(center, strong);
                    }
                }
                _ => self.war.anchor = Some((id, distance, turn.now)),
            }
        }
        self.war.target = target.map(|t| t.0);

        // Their workers are the realm of tomorrow.
        let worker = self
            .prey
            .values()
            .filter(|p| Some(p.0) == self.war.victim)
            .map(|p| p.1)
            .filter(|t| near(*t, center, 45))
            .min_by_key(|t| (distance_squared(*t, center), *t));
        let Some((id, k)) = target else {
            // Forts only, and too weak for them: wait outside for rams and friends.
            let held = self
                .known
                .values()
                .filter(|k| Some(k.owner) == self.war.victim && !harmless(k.kind))
                .map(|k| k.at)
                .min_by_key(|c| (distance_squared(*c, center), *c));
            let to = worker.or_else(|| held.map(|h| toward(h, home, 15))).or_else(|| {
                if self.war.victim.is_none() { self.unseen(turn, center, false) } else { None }
            });
            if let Some(to) = to {
                let to = self.standable(world, to);
                let to = self.reach(turn, center, to);
                self.march(turn, &free, to, 3, true);
            }
            return center;
        };
        // Some hunt while the rest break.
        if let Some(tile) = worker
            && free.len() >= 16
        {
            let mut party = Vec::new();
            for u in &free {
                if party.len() < 6 && !rules::unit_profile(u.kind()).siege {
                    party.push(*u);
                }
            }
            free.retain(|u| !party.iter().any(|p: &Unit| p.id() == u.id()));
            let to = self.standable(world, tile);
            self.march(turn, &party, to, 3, true);
        }
        let post = self.standable(world, toward(k.at, center, 6));
        if world.land_known(center) && !world.land_reachable(center, post) {
            self.bridge(turn, center, k.at);
        }
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(k.at, center, spread) {
            let mut hands = Vec::new();
            for u in &free {
                if u.state.attack_target != Some(id) && self.fresh(u, k.at, turn.now, 5 * turn.hz) {
                    hands.push(u.id());
                }
            }
            for u in &rams {
                if u.state.attack_target != Some(id) && !hands.contains(&u.id()) && u.idle() {
                    hands.push(u.id());
                }
            }
            for part in hands.chunks(40) {
                let order = Order::AttackSelection { units: part.to_vec(), target: id };
                self.send(turn, order, Ask::Raze(id));
            }
            return center;
        }
        // The head waits while too many are behind.
        let leg = if late.len() * 3 > front.len() && group.len() < 30 {
            center
        } else if gap(center, k.at) > 34.0 {
            let ahead = if rams.is_empty() { center } else { mean(&rams) };
            let way = if world.land_known(center) && world.land_reachable(center, post) {
                world
                    .land_route(center, post)
                    .and_then(|r| r.into_iter().find(|t| !near(*t, center, 26)))
            } else {
                None
            };
            way.unwrap_or_else(|| toward(ahead, k.at, 24))
        } else {
            toward(k.at, center, k.side / 2 + 3)
        };
        let leg = self.standable(world, leg);
        let leg = self.reach(turn, center, leg);
        self.march(turn, &free, leg, 3, true);
        center
    }

    fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord) -> TileCoord {
        let world = turn.world;
        if world.land_known(from)
            && !world.land_reachable(from, to)
            && let Some(edge) = world.land_frontier(from, to)
        {
            return edge;
        }
        to
    }

    /// Gives every soldier the best unit to strike at.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let targets: Vec<&Unit> = enemies
            .iter()
            .filter(|e| !self.bad_targets.contains_key(&e.id()))
            .take(60)
            .collect();
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            let p = rules::unit_profile(u.kind());
            if p.siege {
                continue;
            }
            let best = targets
                .iter()
                .filter(|e| near(e.tile(), u.tile(), reach))
                .map(|e| {
                    let mut s = gap(e.tile(), u.tile()) - 2.0 * f64::from(1.0 - e.health());
                    if e.is_military() {
                        s -= 5.0;
                    } else if e.kind() == U::Villager {
                        s -= 2.0;
                    }
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    let crowd = load.get(&e.id()).copied().unwrap_or(0);
                    if crowd >= if p.range > 0 { 10 } else { 4 } {
                        s += 5.0;
                    }
                    (s, e.id())
                })
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let Some((_, best)) = best else { continue };
            engaged.insert(u.id());
            *load.entry(best).or_insert(0) += 1;
            if u.state.attack_target != Some(best) {
                self.war.sent.remove(&u.id());
                volleys.entry(best).or_default().push(u.id());
            }
        }
        let mut volleys: Vec<_> = volleys.into_iter().collect();
        volleys.sort_by_key(|(id, units)| (std::cmp::Reverse(units.len()), *id));
        for (target, units) in volleys.into_iter().take(12) {
            let order = Order::AttackSelection { units, target };
            self.send(turn, order, Ask::Foe(target));
        }
        engaged
    }

    fn fresh(&mut self, u: &Unit, to: TileCoord, now: u64, wait: u64) -> bool {
        if let Some((goal, at)) = self.war.sent.get(&u.id())
            && *goal == to
            && now < at + wait
        {
            return false;
        }
        self.war.sent.insert(u.id(), (to, now));
        true
    }

    /// Group orders for everyone who is not there and not on the way, neighbours together.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) || (fight && u.state.task == UnitTask::Attacking && u.state.attack_target.is_some()) {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self.war.sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 5) && turn.now < at + wait * turn.hz
            });
            if !same {
                let siege = rules::unit_profile(u.kind()).siege;
                let cell = (siege, u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values().take(8) {
            for part in units.chunks(60) {
                if turn.sent >= 46 {
                    return;
                }
                for id in part {
                    self.war.sent.insert(*id, (to, turn.now));
                }
                let order = Order::FormationMove {
                    units: part.to_vec(),
                    formation: Formation::Box,
                    to,
                    queued: false,
                    attack_move: fight,
                };
                self.send(turn, order, Ask::Goal(to));
            }
        }
    }

    /// While no enemy building is known, or the army is large, lone soldiers look about.
    fn seek(&mut self, turn: &mut Turn<'_>, soldiers: &[Unit]) -> Option<TileCoord> {
        let blind = !self.known.values().any(|k| !harmless(k.kind));
        self.war.seekers.retain(|id, _| soldiers.iter().any(|u| u.id() == *id));
        let wanted = if blind && soldiers.len() >= 12 {
            (soldiers.len() / 6).min(8)
        } else if soldiers.len() >= 40 {
            2
        } else {
            0
        };
        while self.war.seekers.len() > wanted {
            self.war.seekers.pop_last();
        }
        if self.war.seekers.len() < wanted {
            let more: Vec<(EntityId, TileCoord)> = soldiers
                .iter()
                .filter(|u| {
                    !rules::unit_profile(u.kind()).siege && !self.war.seekers.contains_key(&u.id())
                })
                .take(wanted - self.war.seekers.len())
                .map(|u| (u.id(), u.tile()))
                .collect();
            for (id, tile) in more {
                self.war.seekers.insert(id, (tile, 0));
            }
        }
        let mut seen = Vec::new();
        let ids: Vec<EntityId> = self.war.seekers.keys().copied().collect();
        for id in ids {
            let Some(u) = soldiers.iter().find(|u| u.id() == id) else { continue };
            seen.push(u.tile());
            let (goal, until) = self.war.seekers[&id];
            if (near(goal, u.tile(), 6) || turn.now > until)
                && let Some(to) = self.unseen(turn, u.tile(), true)
            {
                self.war.seekers.insert(id, (to, turn.now + 90 * turn.hz));
                self.send(turn, Order::Move { unit: id, to }, Ask::Goal(to));
            }
        }
        if seen.is_empty() {
            None
        } else {
            Some(seen[turn.world.seconds() as usize / 8 % seen.len()])
        }
    }

    /// A reachable place to look at next.
    fn unseen(&mut self, turn: &mut Turn<'_>, from: TileCoord, bridges: bool) -> Option<TileCoord> {
        let world = turn.world;
        let home = self.home.unwrap_or(from);
        let (w, h) = world.map_size();
        let step = (w.max(h) / 20).max(10);
        let mut spots = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                let seen = self.war.swept.get(&tile).copied().unwrap_or(0) / turn.hz;
                let fog = match world.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 600,
                    Visibility::Visible => 4000,
                };
                let close = if near(tile, home, 40) { 300 } else { 0 };
                spots.push((seen + fog + close + gap(tile, from) as u64 * 4, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(6) {
            self.war.swept.insert(tile, turn.now + 120 * turn.hz);
            let spot = self.standable(world, tile);
            if !world.land_known(from) || world.land_reachable(from, spot) {
                return Some(spot);
            }
            if bridges {
                self.bridge(turn, from, tile);
            }
            if let Some(edge) = world.land_frontier(from, tile)
                && !near(edge, from, 3)
            {
                return Some(self.standable(world, edge));
            }
        }
        None
    }

    /// Lay a bridge toward the goal, or go on with the one begun.
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        let world = turn.world;
        if world.seconds() < 900 || !self.due("bridge", turn.now, 25 * turn.hz) {
            return;
        }
        let mut hands: Vec<Unit> = world.my_units(Some(U::Villager));
        hands.retain(|v| v.state.task != UnitTask::Building);
        let open = world.my_buildings(Some(B::Bridge)).into_iter().find(|b| !b.complete());
        if let Some(span) = open
            && self.due("span", turn.now, 90 * turn.hz)
        {
            hands.sort_by_key(|v| (distance_squared(v.tile(), span.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(6).map(Unit::id).collect();
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: span.id() };
                self.send(turn, order, Ask::Other);
            }
            return;
        }
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let Some((from, to)) = world
            .find_bridge_site(bank, goal)
            .filter(|(from, _)| !self.bad_sites.iter().any(|(t, _)| t == from))
        else {
            return;
        };
        hands.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        hands.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(5).map(Unit::id).collect();
        if !builders.is_empty() {
            let order = Order::BuildBridge { builders, from, to };
            self.send(turn, order, Ask::Site(B::Bridge, from));
        }
    }

    fn scout(&mut self, turn: &mut Turn<'_>, kind: U) {
        let Some(scout) = turn.world.my_units(Some(kind)).first().copied() else { return };
        if turn.world.seconds() > 900 && kind != U::Scout {
            return;
        }
        if scout.state.can_auto_scout {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 5 * turn.hz) {
                let order = Order::AutoScout { unit: scout.id(), enabled: true };
                self.send(turn, order, Ask::Other);
            }
        } else if scout.idle()
            && self.due("ride", turn.now, 3 * turn.hz)
            && let Some(to) = self.unseen(turn, scout.tile(), false)
        {
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }
}
