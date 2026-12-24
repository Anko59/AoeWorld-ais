//! The host: one army of bows and riders around rams, one victim at a time, the starved realm
//! first. It gathers at home, walks at the rams' pace, breaks what trains units, then hunts the
//! Villagers that are left, because houses do not keep a realm alive. Home is guarded by the
//! reserve.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, Visibility,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Units in one group order.
const CHUNK: usize = 40;

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: UnitKind,
    pub siege: bool,
    /// Spearmen are the answer to it.
    pub rider: bool,
    pub worth: f64,
}

#[derive(Default)]
pub struct War {
    front: BTreeSet<EntityId>,
    victim: Option<u64>,
    target: Option<EntityId>,
    launches: u32,
    retreat_until: u64,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// The rider who looks for enemies; never part of the army.
    pub spy: Option<EntityId>,
    scout_goal: Option<(TileCoord, u64)>,
    /// Soldiers who look for the last enemies one by one, with goal and patience.
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    /// The farthest place where an enemy unit was met while no building is known.
    trail: Option<(TileCoord, u64)>,
    anchor: Option<(TileCoord, u64)>,
    profiles: BTreeMap<u16, Profile>,
    mood: &'static str,
    looking: u8,
    spot: usize,
    best: i64,
    since: u64,
}

impl War {
    pub fn describe(&self) -> String {
        format!(
            "front {} launches {} victim {:?} {}",
            self.front.len(),
            self.launches,
            self.victim,
            self.mood
        )
    }

    pub fn idle(&self) -> bool {
        self.front.is_empty()
    }

    pub fn forget(&mut self, id: EntityId) {
        self.sent.remove(&id);
    }
}

pub fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

pub fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

/// What keeps a realm in the game.
fn trains(kind: B) -> bool {
    matches!(
        kind,
        B::TownCenter
            | B::Barracks
            | B::ArcheryRange
            | B::Stable
            | B::SiegeWorkshop
            | B::Castle
            | B::Dock
            | B::Monastery
            | B::Market
    )
}

/// Where an enemy may live: opposite home first, then round the map at the same distance from
/// its middle, then everywhere.
fn search_spots((w, h): (i32, i32), home: TileCoord) -> Vec<TileCoord> {
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    let (dx, dy) = (f64::from(home.x) - cx, f64::from(home.y) - cy);
    let mut spots = Vec::new();
    for turns in [4, 2, 6, 3, 5, 1, 7] {
        let a = f64::from(turns) * std::f64::consts::FRAC_PI_4;
        spots.push(TileCoord::new(
            ((cx + dx * a.cos() - dy * a.sin()) as i32).clamp(6, w - 7),
            ((cy + dx * a.sin() + dy * a.cos()) as i32).clamp(6, h - 7),
        ));
    }
    spots.push(TileCoord::new(w / 2, h / 2));
    for y in 0..5 {
        for x in 0..5 {
            let x = if y % 2 == 0 { x } else { 4 - x };
            spots.push(TileCoord::new((2 * x + 1) * w / 10, (2 * y + 1) * h / 10));
        }
    }
    spots
}

pub fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

impl Ai {
    /// The public tables are searched on every question, so the answers are kept.
    pub fn profile(&mut self, kind: UnitKind) -> Profile {
        *self.war.profiles.entry(kind as u16).or_insert_with(|| {
            let p = rules::unit_profile(kind);
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            // A Knight rides down more Archers than his price says.
            let edge = if rider && price > 90 { 1.8 } else { 1.0 };
            Profile {
                line: p.line,
                siege: p.siege,
                rider,
                worth: if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 },
            }
        })
    }

    pub fn worth(&mut self, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.profile(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let rider = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military() || u.kind() == rider)
            .collect();
        if world.seconds() < 60 && self.war.spy.is_none() {
            self.war.spy = soldiers.iter().find(|u| u.kind() == rider).map(Unit::id);
        }
        let spy = soldiers.iter().find(|u| Some(u.id()) == self.war.spy).copied();
        soldiers.retain(|u| Some(u.id()) != self.war.spy && u.kind() != UnitKind::Scout);
        let enemies = world.visible_enemies();
        self.watch_prey(turn, &soldiers, &enemies);
        if let Some(spy) = spy {
            self.scout(turn, home, spy);
        }
        let spy_at = spy.map(|u| u.tile());

        let seeker = self.seek(turn, home, &soldiers, &enemies);
        soldiers.retain(|u| !self.war.seekers.contains_key(&u.id()));
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.front.retain(|id| alive.contains(id));
        self.war.sent.retain(|id, _| alive.contains(id));
        self.raid.pack.retain(|id| alive.contains(id));
        let (pack, rest): (Vec<Unit>, Vec<Unit>) =
            soldiers.iter().partition(|u| self.raid.pack.contains(&u.id()));
        let (front, reserve): (Vec<Unit>, Vec<Unit>) =
            rest.iter().partition(|u| self.war.front.contains(&u.id()));

        // --- Home: whoever is near any of my towns gets fought.
        let holdings: Vec<TileCoord> =
            world.my_buildings(None).iter().map(|b| b.center()).collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| {
                near(e.tile(), home, 30) || holdings.iter().any(|t| near(e.tile(), *t, 12))
            })
            .take(100)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| e.is_military()).copied().collect();
        let danger = self.worth(&armed);
        let guard = self.worth(&reserve);
        if danger > guard * 1.2 + 6.0 && !front.is_empty() && near(mean(&front), home, 90) {
            self.war.front.clear();
            self.war.sent.clear();
            self.war.mood = "recalled";
            return;
        }
        if danger > guard * 1.2 + 3.0 && !pack.is_empty() && near(mean(&pack), home, 70) {
            self.raid.pack.clear();
            return;
        }
        if !raiders.is_empty() && !reserve.is_empty() && danger > guard * 1.1 {
            // Outmatched: stand under the Town Center's arrows and shoot only what comes there.
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), home, 11)).copied().collect();
            let engaged = self.fight(turn, &reserve, &close, 9);
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let at = self.standable(world, toward(home, mean(&armed), 4));
            self.march(turn, &free, at, 4, false);
        } else if !raiders.is_empty() && !reserve.is_empty() {
            let engaged = self.fight(turn, &reserve, &raiders, 16);
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let at = raiders
                .iter()
                .min_by_key(|e| (distance_squared(e.tile(), home), e.id()))
                .map_or(home, Unit::tile);
            let at = self.standable(world, at);
            self.march(turn, &free, at, 6, true);
        } else {
            let to = self.goal(home).unwrap_or_else(|| {
                let (w, h) = world.map_size();
                TileCoord::new(w / 2, h / 2)
            });
            let post = self.standable(world, toward(home, to, 9));
            self.march(turn, &reserve, post, 7, true);
        }

        // --- The pack lives in the enemy's fields.
        let wild = self.run_raid(turn, home, &pack, &enemies);
        // Whoever joins the pack now gets his first order with the next decision.
        self.muster(turn, home, &reserve, danger);

        // --- Launch and reinforce.
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(Age::Castle | Age::Imperial));
        let rams = reserve.iter().filter(|u| self.profile(u.kind()).siege).count();
        if front.is_empty() {
            let need = 32 + 8 * self.war.launches.min(5) as usize;
            let bodies = reserve.len() + pack.len();
            let strong = bodies >= need && rams >= 2 && reserve.len() >= 20;
            let many = reserve.len() >= need + 36;
            let late = world.seconds() > 3000 && reserve.len() >= 24;
            let ours = guard + self.worth(&pack);
            if ours > 0.9 * self.foe_strength(self.raid.den.map(|(owner, _)| owner))
                && (strong && advanced || many || late)
                && turn.now >= self.war.retreat_until
                && danger < 4.0
            {
                self.war.launches += 1;
                self.war.front = reserve.iter().map(|u| u.id()).collect();
                self.war.anchor = None;
                // The starved realm falls first.
                self.war.victim = self.raid.den.map(|(owner, _)| owner);
                eprintln!("{}s march with {} ({rams} rams)", world.seconds(), reserve.len());
            }
            self.look(turn, home, wild, spy_at, !raiders.is_empty());
            return;
        }
        // New soldiers follow in waves big enough to survive the road.
        if reserve.len() >= 14 && danger < 4.0 {
            self.war.front.extend(reserve.iter().map(|u| u.id()));
        }
        let place = self.campaign(turn, home, &front, &enemies);
        // Host and pack meet: from now on they are one army.
        if wild.is_some_and(|w| near(w, place, 24)) && !self.war.front.is_empty() {
            self.war.front.extend(self.raid.pack.iter().copied());
            self.raid.pack.clear();
        }
        let both = if world.seconds() / 8 % 3 == 0 { wild.unwrap_or(place) } else { place };
        let both = seeker.unwrap_or(both);
        self.look(turn, home, Some(both), spy_at, !raiders.is_empty());
    }

    /// While no enemy building is known six soldiers go to six unseen corners, each alone, and
    /// the view visits them in turn. Enemy units met far from home show where to look next.
    /// Returns what the view should show.
    fn seek(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        soldiers: &[Unit],
        enemies: &[Unit],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let blind = !self
            .known
            .iter()
            .any(|(id, k)| !harmless(k.kind) && !self.bad_target(*id));
        if !blind || self.war.front.len() + self.war.seekers.len() < 24 {
            // Back to the army, which needs everybody now.
            let back: Vec<EntityId> = self.war.seekers.keys().copied().collect();
            self.war.seekers.clear();
            if !self.war.front.is_empty() {
                self.war.front.extend(back);
            }
            self.war.trail = None;
            return None;
        }
        let far = enemies
            .iter()
            .filter(|e| !near(e.tile(), home, 40))
            .max_by_key(|e| (distance_squared(e.tile(), home), e.id()));
        if let Some(e) = far {
            let old = self.war.trail.filter(|(_, at)| turn.now < at + 180 * turn.hz);
            if old.is_none_or(|(t, _)| gap(e.tile(), home) > gap(t, home)) {
                self.war.trail = Some((e.tile(), turn.now));
            }
        }
        self.war.seekers.retain(|id, _| soldiers.iter().any(|u| u.id() == *id));
        // Riders look first: they cover the map in half the time.
        let mut order: Vec<(bool, &Unit)> =
            soldiers.iter().map(|u| (!self.profile(u.kind()).rider, u)).collect();
        order.sort_by_key(|(slow, u)| (*slow, u.id()));
        for (_, u) in order {
            if self.war.seekers.len() >= 8 {
                break;
            }
            if self.war.front.contains(&u.id())
                && !self.war.seekers.contains_key(&u.id())
                && !self.profile(u.kind()).siege
            {
                self.war.front.remove(&u.id());
                self.war.seekers.insert(u.id(), (u.tile(), 0));
            }
        }
        let ids: Vec<EntityId> = self.war.seekers.keys().copied().collect();
        let mut seen = Vec::new();
        for id in ids {
            let Some(u) = soldiers.iter().find(|u| u.id() == id) else { continue };
            seen.push(u.tile());
            let (goal, until) = self.war.seekers[&id];
            if near(goal, u.tile(), 6) || turn.now > until {
                if let Some(to) = self.unseen(turn, u.tile()) {
                    self.war.seekers.insert(id, (to, turn.now + 90 * turn.hz));
                    self.send(turn, Order::Move { unit: id, to }, Ask::Goal(to));
                }
            }
        }
        // Two of three glances go to the seekers, the third to the army.
        let glance = world.seconds() as usize / 3;
        if glance % 3 == 2 || seen.is_empty() { None } else { Some(seen[glance % seen.len()]) }
    }

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// The realm under attack: the nearest and least fortified, then that one to the end.
    fn pick_victim(&mut self, from: TileCoord, home: TileCoord) {
        if let Some(victim) = self.war.victim {
            if self
                .known
                .iter()
                .any(|(id, k)| k.owner == victim && !harmless(k.kind) && !self.bad_target(*id))
            {
                return;
            }
            self.war.victim = None;
        }
        let mut castles: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *castles.entry(k.owner).or_default() += 25.0;
        }
        self.war.victim = self
            .known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| {
                let fortified = castles.get(&k.owner).copied().unwrap_or(0.0);
                let relic = if trains(k.kind) { 0.0 } else { 60.0 };
                (
                    gap(k.center(), from) + 0.6 * gap(k.center(), home) + fortified + relic,
                    k.owner,
                )
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner);
    }

    /// The victim's next building: what trains units long before houses.
    fn choose(&self, from: TileCoord) -> Option<(EntityId, Known)> {
        self.known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == self.war.victim && !harmless(k.kind) && !self.bad_target(**id)
            })
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) as i64;
                score += match k.kind {
                    B::TownCenter => -20,
                    B::Castle => 20,
                    B::Dock => 25,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -6,
                    B::Monastery | B::Market => 6,
                    B::House => 45,
                    _ => 30,
                };
                if self.war.target == Some(**id) {
                    score -= 10;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    /// Everything the marching army does. Returns where it is.
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        front: &[Unit],
        enemies: &[Unit],
    ) -> TileCoord {
        let world = turn.world;
        self.pick_victim(mean(front), home);
        let aim = self
            .war
            .target
            .and_then(|id| self.known.get(&id))
            .map(Known::center)
            .or_else(|| self.goal(mean(front)))
            .unwrap_or(mean(front));
        // The head is the soldier with most company near him, closest to the aim.
        let step = front.len().div_ceil(60).max(1);
        let sample: Vec<TileCoord> = front.iter().step_by(step).map(Unit::tile).collect();
        let lonely = |at: TileCoord| {
            sample.iter().filter(|o| near(**o, at, 12)).count() * 3 < sample.len()
        };
        let leader = front
            .iter()
            .min_by_key(|u| (lonely(u.tile()), distance_squared(u.tile(), aim), u.id()))
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, 18));
        let center = mean(&group);

        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, 18)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = self.worth(&armed);
        let ours = self.worth(&group);
        let late_worth = self.worth(&late);
        if front.len() < 10 || (theirs > 6.0 && (ours + late_worth * 0.5) < 0.6 * theirs) {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
            self.war.front.clear();
            self.war.sent.clear();
            self.war.retreat_until = turn.now + 30 * turn.hz;
            let post = self.standable(world, toward(home, center, 7));
            self.march(turn, front, post, 5, false);
            self.war.mood = "retreat";
            return center;
        }

        let rams: Vec<Unit> =
            group.iter().filter(|u| self.profile(u.kind()).siege).copied().collect();
        let engaged = self.fight(turn, &group, &close, 11);
        let free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        let mut target = self.choose(center);
        if let Some((id, _)) = target
            && self.stuck(turn.now, turn.hz, center, !engaged.is_empty())
        {
            self.bad_targets.insert(id, turn.now + 90 * turn.hz);
            target = self.choose(center);
        }
        self.war.target = target.map(|(id, _)| id);

        // The stragglers walk to the group, the group waits for them if they are many.
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 6, true);

        // Nothing left that trains: the last Villagers keep the realm alive, houses do not.
        if target.is_none_or(|(_, k)| !trains(k.kind)) {
            let prey = self
                .raid
                .prey
                .values()
                .map(|(tile, _)| *tile)
                .filter(|t| near(*t, center, 60))
                .min_by_key(|t| (distance_squared(*t, center), *t));
            if let Some(tile) = prey {
                self.war.mood = "hunting";
                let to = self.standable(world, tile);
                let to = self.reach(turn, center, to, tile);
                self.march(turn, &free, to, 3, true);
                return center;
            }
        }

        let Some((id, k)) = target else {
            self.war.mood = "searching";
            self.search(turn, home, &free, center, late.len() * 2 > front.len());
            return center;
        };
        if world.land_known(center)
            && !world.land_reachable(center, self.standable(world, toward(k.center(), center, 6)))
        {
            self.bridge(turn, center, k.center());
        }
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(k.center(), center, 18) {
            self.war.mood = "siege";
            let mut hands = Vec::new();
            for u in &free {
                if u.state.attack_target != Some(id)
                    && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                {
                    hands.push(u.id());
                }
            }
            // Rams never stop hitting the building.
            for u in &rams {
                if u.state.attack_target != Some(id) && !hands.contains(&u.id()) && u.idle() {
                    hands.push(u.id());
                }
            }
            self.strike(turn, hands, id, true);
            return center;
        }
        self.war.mood = "marching";
        // Walk in legs, so that the fast do not leave the rams behind.
        let straggling = late.len() * 3 > front.len();
        let leg = if straggling {
            center
        } else if gap(center, k.center()) > 34.0 {
            let ahead = if rams.is_empty() { center } else { mean(&rams) };
            toward(ahead, k.center(), 22)
        } else {
            let side = k.area.width().max(k.area.height()) / 2 + 3;
            toward(k.center(), center, side)
        };
        let leg = self.standable(world, leg);
        let leg = self.reach(turn, center, leg, k.center());
        self.march(turn, &free, leg, 3, true);
        center
    }

    /// `to` itself, or as near to the goal as the known ground allows.
    pub fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord, goal: TileCoord) -> TileCoord {
        let world = turn.world;
        if world.land_known(from)
            && !world.land_reachable(from, to)
            && let Some(edge) = world.land_frontier(from, goal)
        {
            return edge;
        }
        to
    }

    /// Group orders to attack one target.
    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Gives every soldier the best unit to shoot at, so many arrows each and no more.
    pub fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let targets: Vec<Unit> = enemies
            .iter()
            .filter(|e| !self.bad_target(e.id()))
            .take(80)
            .copied()
            .collect();
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            if self.profile(u.kind()).siege {
                continue;
            }
            let best = targets
                .iter()
                .filter(|e| near(e.tile(), u.tile(), reach))
                .map(|e| {
                    let mut s = gap(e.tile(), u.tile()) - 2.0 * f64::from(1.0 - e.health());
                    if e.is_military() {
                        s -= 5.0;
                    } else if e.kind() == UnitKind::Villager {
                        s -= 2.0;
                    } else {
                        s += 4.0;
                    }
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    let arrows = load.get(&e.id()).copied().unwrap_or(0);
                    if arrows * 4 > u32::from(e.state.hp) {
                        s += 4.0;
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
        for (target, units) in volleys.into_iter().take(20) {
            self.strike(turn, units, target, false);
        }
        engaged
    }

    /// True when this soldier has no equal order from the last `wait` ticks.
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

    /// Group orders for everyone who is not there and not on the way. A formation gathers around
    /// its middle, so only neighbours share one.
    pub fn march(
        &mut self,
        turn: &mut Turn<'_>,
        units: &[Unit],
        to: TileCoord,
        slack: i32,
        fight: bool,
    ) {
        let mut parties: BTreeMap<(i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self.war.sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 5) && turn.now < at + wait * turn.hz
            });
            if !same {
                self.war.sent.insert(u.id(), (to, turn.now));
                let cell = (u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values().take(8) {
            for part in units.chunks(60) {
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

    fn stuck(&mut self, now: u64, hz: u64, at: TileCoord, fighting: bool) -> bool {
        match self.war.anchor {
            Some((tile, since)) if near(tile, at, 4) && !fighting => {
                let late = now > since + 100 * hz;
                if late {
                    self.war.anchor = None;
                }
                late
            }
            _ => {
                self.war.anchor = Some((at, now));
                false
            }
        }
    }

    /// No enemy known: the whole army visits one likely start after another, and the view goes
    /// with it. Where the road ends at water it builds a bridge.
    fn search(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        units: &[Unit],
        center: TileCoord,
        gathering: bool,
    ) {
        if gathering || units.is_empty() || !self.due("search", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let spots = search_spots(world.map_size(), home);
        // On the first round only places nobody has seen: a town in seen country is known.
        for _ in 0..spots.len() {
            if self.war.spot >= spots.len()
                || world.visibility(spots[self.war.spot]) == Visibility::Unexplored
            {
                break;
            }
            self.war.spot += 1;
        }
        let mut goal = spots[self.war.spot % spots.len()];
        if let Some((trail, at)) = self.war.trail {
            if near(trail, center, 12) || turn.now > at + 240 * turn.hz {
                self.war.trail = None;
            } else {
                goal = trail;
            }
        }
        // The goal is done with when seen from close by, or when the army stops getting nearer.
        let distance = gap(center, goal) as i64;
        if distance + 4 < self.war.best || self.war.since == 0 {
            self.war.best = distance;
            self.war.since = turn.now;
        }
        if distance < 14 || turn.now > self.war.since + 120 * turn.hz {
            self.war.spot += 1;
            self.war.trail = None;
            self.war.best = i64::MAX;
            self.war.since = 0;
            return;
        }
        let mut to = self.standable(world, goal);
        if world.land_known(center) && !world.land_reachable(center, to) {
            self.bridge(turn, center, goal);
            if let Some(edge) = world.land_frontier(center, goal) {
                to = self.standable(world, edge);
            }
        } else if gap(center, goal) > 40.0 {
            to = self.standable(world, toward(center, goal, 30));
        }
        self.march(turn, units, to, 3, true);
    }

    /// Lay a bridge from the bank near `at` toward the goal.
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if !self.due("bridge", turn.now, 25 * turn.hz) {
            return;
        }
        let world = turn.world;
        // One bridge at a time: a span that is begun gets more hands until it stands.
        let begun = world.my_buildings(Some(B::Bridge)).into_iter().find(|b| !b.complete());
        if let Some(span) = begun {
            let mut hands: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
            hands.sort_by_key(|v| (distance_squared(v.tile(), span.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(8).map(Unit::id).collect();
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: span.id() };
                self.send(turn, order, Ask::Other("bridge hands"));
            }
            return;
        }
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let Some((from, to)) = world
            .find_bridge_site(bank, goal)
            .or_else(|| world.find_bridge_site(at, goal))
        else {
            return;
        };
        let mut builders: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
        builders.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        builders.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = builders.iter().take(5).map(Unit::id).collect();
        if !builders.is_empty() {
            eprintln!("{}s bridge from {from:?} to {to:?}", world.seconds());
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Other("bridge"));
        }
    }

    /// A reachable place to look at next; it is marked as looked at.
    fn unseen(&mut self, turn: &Turn<'_>, from: TileCoord) -> Option<TileCoord> {
        let world = turn.world;
        let home = self.home.unwrap_or(from);
        let (w, h) = world.map_size();
        let step = (w.max(h) / 24).max(10);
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
                let close = if near(tile, home, 40) { 200 } else { 0 };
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
            if let Some(edge) = world.land_frontier(from, tile) {
                let edge = self.standable(world, edge);
                if !near(edge, from, 3) {
                    return Some(edge);
                }
            }
        }
        None
    }

    /// The rider circles the town for sheep, then goes to where enemies are likely.
    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, scout: Unit) {
        let world = turn.world;
        if world.seconds() < 120 {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 3 * turn.hz) {
                let order = Order::AutoScout { unit: scout.id(), enabled: true };
                self.send(turn, order, Ask::Other("autoscout"));
            }
            return;
        }
        let at = scout.tile();
        let arrived = self
            .war
            .scout_goal
            .is_none_or(|(goal, until)| near(goal, at, 5) || turn.now > until);
        if !(arrived || scout.idle()) || !self.due("ride", turn.now, 2 * turn.hz) {
            return;
        }
        let (w, h) = world.map_size();
        let far = TileCoord::new(w - 1 - home.x, h - 1 - home.y);
        let mut goal = None;
        if self.known.is_empty() && world.visibility(far) == Visibility::Unexplored {
            goal = world
                .land_frontier(at, far)
                .map(|edge| self.standable(world, edge))
                .filter(|edge| !near(*edge, at, 3));
        }
        if let Some(to) = goal.or_else(|| self.unseen(turn, at)) {
            self.war.scout_goal = Some((to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles: mostly the front, now and then home or the rider.
    fn look(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        front: Option<TileCoord>,
        spy: Option<TileCoord>,
        hit: bool,
    ) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking = (self.war.looking + 1) % 8;
        let main = front.unwrap_or(home);
        let late = turn.world.seconds() > 100;
        let tile = match self.war.looking {
            0 | 5 => home,
            2 | 4 if hit => home,
            3 | 4 | 6 | 7 if front.is_none() && !hit && late => spy.unwrap_or(main),
            _ => main,
        };
        turn.orders.focus_view(Some(tile));
    }
}
