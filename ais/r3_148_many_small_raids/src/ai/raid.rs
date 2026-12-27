//! The bands. Each has its own place to hurt, flees what is stronger and never waits for a wave.
use super::{Ai, Ask, Set, fort, gap, harmless, near, rider, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind as U, Visibility,
    World, distance_squared, program::Orders, rules,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Band {
    men: Set,
    foot: bool,
    goal: Option<TileCoord>,
    since: u64,
    /// The best distance to the goal so far.
    best: f64,
    flee_until: u64,
    refuge: Option<TileCoord>,
    ordered: Option<(TileCoord, u64)>,
    center: TileCoord2,
    mood: &'static str,
}

#[derive(Clone, Copy)]
pub struct TileCoord2(TileCoord);
impl Default for TileCoord2 {
    fn default() -> Self {
        Self(TileCoord::new(0, 0))
    }
}

#[derive(Default)]
pub struct Raid {
    bands: Vec<Band>,
    scout: Option<EntityId>,
    /// Riders ever ordered at a Stable.
    pub bought: u32,
    pub riders: BTreeMap<u16, bool>,
    worth: BTreeMap<u16, f64>,
    /// Enemy Villagers seen lately.
    prey: BTreeMap<EntityId, (TileCoord, u64)>,
    /// Places that sent a band running.
    hot: Vec<(TileCoord, u64)>,
    swept: Vec<(TileCoord, u64)>,
    pub hurt: Option<(TileCoord, u64)>,
    looking: usize,
    focus: Option<TileCoord>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
}

fn middle(units: &[Unit]) -> TileCoord {
    let mut xs: Vec<i32> = units.iter().map(|u| u.tile().x).collect();
    let mut ys: Vec<i32> = units.iter().map(|u| u.tile().y).collect();
    xs.sort_unstable();
    ys.sort_unstable();
    let m = TileCoord::new(xs[xs.len() / 2], ys[ys.len() / 2]);
    units
        .iter()
        .min_by_key(|u| (distance_squared(u.tile(), m), u.id()))
        .map_or(m, |u| u.tile())
}

impl Ai {
    fn worth(&mut self, u: &Unit) -> f64 {
        let base = *self.raid.worth.entry(u.kind() as u16).or_insert_with(|| {
            let c = rules::unit_cost(u.kind());
            f64::from(c.food + c.wood + c.gold).max(40.0) / 70.0
        });
        base * (0.3 + 0.7 * f64::from(u.health()))
    }

    fn strength(&mut self, units: &[Unit]) -> f64 {
        units.iter().map(|u| self.worth(u)).sum()
    }

    fn standable(&self, world: &World, t: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let t = TileCoord::new(t.x.clamp(3, w - 4), t.y.clamp(3, h - 4));
        for ring in 0..7_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let at = TileCoord::new(t.x + dx, t.y + dy);
                    if dx.abs().max(dy.abs()) == ring
                        && world.passable(at) != Some(false)
                        && !self.bad_goals.iter().any(|b| near(b.0, at, 1))
                    {
                        return at;
                    }
                }
            }
        }
        t
    }

    /// One standing order for the whole band; repeated only when the goal moves.
    fn march(
        &mut self,
        world: &World,
        orders: &mut Orders,
        units: &[Unit],
        to: TileCoord,
        fight: bool,
    ) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        let to = self.standable(world, to);
        let mut who = Vec::new();
        for u in units {
            if near(u.tile(), to, 4) {
                continue;
            }
            let wait = if u.idle() { 4 } else { 20 };
            if self
                .raid
                .sent
                .get(&u.id())
                .is_some_and(|(g, at)| near(*g, to, 4) && now < at + wait * hz)
            {
                continue;
            }
            self.raid.sent.insert(u.id(), (to, now));
            who.push(u.id());
        }
        for part in who.chunks(40) {
            let order = Order::FormationMove {
                units: part.to_vec(),
                formation: Formation::Box,
                to,
                queued: false,
                attack_move: fight,
            };
            self.send(orders, order, Ask::Goal(to));
        }
    }

    fn strike(&mut self, orders: &mut Orders, units: &[Unit], target: EntityId) {
        let who: Vec<EntityId> = units
            .iter()
            .filter(|u| u.state.attack_target != Some(target))
            .map(|u| u.id())
            .collect();
        for id in &who {
            self.raid.sent.remove(id);
        }
        for part in who.chunks(40) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            self.send(orders, order, Ask::Target(target));
        }
    }

    pub fn run_raids(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        let enemies = world.visible_enemies();
        let foes: Vec<Unit> = enemies
            .iter()
            .filter(|e| e.is_military() && !rules::unit_profile(e.kind()).naval)
            .copied()
            .collect();
        let buildings = world.known_enemy_buildings();
        let forts: Vec<(TileCoord, B)> = buildings
            .iter()
            .filter(|b| fort(b.kind()) && b.complete())
            .map(|b| (b.center(), b.kind()))
            .collect();
        for e in enemies.iter().filter(|e| e.kind() == U::Villager) {
            self.raid.prey.insert(e.id(), (e.tile(), now));
        }
        self.raid.hot.retain(|h| h.1 > now);

        // --- Who is a soldier; the first rider explores while the town is young.
        let all = world.my_units(None);
        if world.seconds() < 60 && self.raid.scout.is_none() {
            let start = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
            self.raid.scout = all.iter().find(|u| u.kind() == start).map(|u| u.id());
        }
        let scout = self.raid.scout.and_then(|id| all.iter().find(|u| u.id() == id)).copied();
        let explores = world.seconds() < 720;
        if let Some(s) = scout
            && explores
        {
            if !s.state.auto_scout && self.due(world, "autoscout", 5) {
                let order = Order::AutoScout { unit: s.id(), enabled: true };
                self.send(orders, order, Ask::Other);
            }
        }
        let soldiers: Vec<Unit> = all
            .iter()
            .filter(|u| {
                (u.is_military() || u.kind() == U::Scout)
                    && !(explores && Some(u.id()) == self.raid.scout)
                    && !rules::unit_profile(u.kind()).naval
            })
            .copied()
            .collect();
        let by_id: BTreeMap<EntityId, Unit> = soldiers.iter().map(|u| (u.id(), *u)).collect();
        self.raid.sent.retain(|id, _| by_id.contains_key(id));
        let mut placed = Set::new();
        for band in &mut self.raid.bands {
            band.men.retain(|id| by_id.contains_key(id));
            placed.extend(band.men.iter().copied());
        }
        self.raid.bands.retain(|b| !b.men.is_empty());

        // --- New riders make up bands of their own at home.
        let size = if world.seconds() < 1500 { 5 } else { (6 + horse_count(&soldiers) / 12).min(14) };
        let mut riders_free = Vec::new();
        let mut foot_free = Vec::new();
        for u in soldiers.iter().filter(|u| !placed.contains(&u.id())) {
            if rider(u.kind(), &mut self.raid.riders) {
                riders_free.push(*u);
            } else {
                foot_free.push(*u);
            }
        }
        for u in &riders_free {
            let near_home = near(u.tile(), home, 45);
            let slot = self.raid.bands.iter_mut().find(|b| {
                !b.foot && b.men.len() < size && (near_home || near(b.center.0, u.tile(), 40))
            });
            if let Some(band) = slot {
                band.men.insert(u.id());
            } else {
                let mut band = Band::default();
                band.men.insert(u.id());
                band.center = TileCoord2(u.tile());
                self.raid.bands.push(band);
            }
        }

        // --- Foot: a guard stays; what is over goes out in small ram columns.
        let guard_size = (8 + foot_free.len() / 4).min(30);
        let rams: Vec<Unit> = foot_free
            .iter()
            .filter(|u| rules::unit_profile(u.kind()).line == U::BatteringRam)
            .copied()
            .collect();
        let men: Vec<Unit> = foot_free
            .iter()
            .filter(|u| {
                rules::unit_profile(u.kind()).line != U::BatteringRam && near(u.tile(), home, 60)
            })
            .copied()
            .collect();
        let columns = self.raid.bands.iter().filter(|b| b.foot).count();
        let home_rams: Vec<EntityId> =
            rams.iter().filter(|u| near(u.tile(), home, 60)).map(|u| u.id()).collect();
        let quiet = now >= self.pressed;
        if quiet
            && columns < 4
            && men.len() >= guard_size + 18
            && (home_rams.len() >= 2 || men.len() >= guard_size + 45)
        {
            let mut band = Band { foot: true, ..Band::default() };
            band.men.extend(men.iter().skip(guard_size).take(40).map(|u| u.id()));
            band.men.extend(home_rams.iter().take(3).copied());
            band.center = TileCoord2(home);
            self.raid.bands.push(band);
        } else if columns > 0 && quiet && men.len() > guard_size + 6 {
            // Recruits and rams walk after the thinnest column.
            if let Some(band) =
                self.raid.bands.iter_mut().filter(|b| b.foot).min_by_key(|b| b.men.len())
                && band.men.len() < 45
            {
                band.men.extend(men.iter().skip(guard_size).map(|u| u.id()));
                band.men.extend(home_rams.iter().take(1).copied());
            }
        }
        let grouped: Set = self.raid.bands.iter().flat_map(|b| b.men.iter().copied()).collect();
        let guard: Vec<Unit> =
            foot_free.iter().filter(|u| !grouped.contains(&u.id())).copied().collect();

        self.defend(world, orders, home, &guard, &foes, &by_id);

        let focus = self.raid.focus.unwrap_or(home);
        let mut goals: Vec<TileCoord> = self.raid.bands.iter().filter_map(|b| b.goal).collect();
        let mut bands = std::mem::take(&mut self.raid.bands);
        for band in &mut bands {
            let units: Vec<Unit> =
                band.men.iter().filter_map(|id| by_id.get(id)).copied().collect();
            if units.is_empty() {
                continue;
            }
            let center = middle(&units);
            band.center = TileCoord2(center);
            self.lead(
                world, orders, home, band, &units, center, &foes, &enemies, &buildings, &forts,
                &mut goals, near(center, focus, 55),
            );
        }
        self.raid.bands = bands;

        if self.due(world, "report", 300) {
            let text: Vec<String> = self
                .raid
                .bands
                .iter()
                .map(|b| format!("{}{} {}", if b.foot { "F" } else { "R" }, b.men.len(), b.mood))
                .collect();
            eprintln!(
                "{}m v{} guard {} prey {} known {} | {}",
                world.seconds() / 60,
                world.my_units(Some(U::Villager)).len(),
                guard.len(),
                self.raid.prey.len(),
                buildings.len(),
                text.join(", ")
            );
        }

        // --- The view goes round the bands; blows draw it at once.
        self.raid.looking += 1;
        let turn = self.raid.looking;
        let hurt = self.raid.hurt.filter(|(_, at)| now < at + 4 * hz).map(|h| h.0);
        let n = self.raid.bands.len();
        let tile = if now < self.pressed && turn % 2 == 0 {
            home
        } else if let Some(at) = hurt.filter(|_| turn % 3 == 0) {
            at
        } else if n == 0 || turn % 5 == 0 {
            if turn % 10 == 0 { scout.map_or(home, |s| s.tile()) } else { home }
        } else {
            self.raid.bands[turn % n].center.0
        };
        self.raid.focus = Some(tile);
        orders.focus_view(Some(tile));
    }

    /// The guard and whoever is close meet what comes to the town.
    fn defend(
        &mut self,
        world: &World,
        orders: &mut Orders,
        home: TileCoord,
        guard: &[Unit],
        foes: &[Unit],
        by_id: &BTreeMap<EntityId, Unit>,
    ) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| !matches!(b.kind(), B::Road | B::Bridge))
            .map(|b| b.center())
            .filter(|c| near(*c, home, 75))
            .collect();
        let raiders: Vec<Unit> = foes
            .iter()
            .filter(|e| {
                near(e.tile(), home, 24) || holdings.iter().any(|h| near(e.tile(), *h, 9))
            })
            .take(100)
            .copied()
            .collect();
        if raiders.is_empty() {
            if now >= self.pressed && self.due(world, "post", 8) {
                let (w, h) = world.map_size();
                let post = toward(home, TileCoord::new(w / 2, h / 2), 8.0);
                self.march(world, orders, guard, post, true);
            }
            return;
        }
        let worth = self.strength(&raiders);
        if worth > 2.5 {
            self.pressed = now + 15 * hz;
        }
        let at = raiders
            .iter()
            .min_by_key(|e| (distance_squared(e.tile(), home), e.id()))
            .map_or(home, |e| e.tile());
        let mut help: Vec<Unit> = guard.to_vec();
        let mut ours = self.strength(guard);
        if ours < worth * 1.3 {
            // Only as many bands as the raid needs come home, the nearest first.
            let mut order: Vec<usize> = (0..self.raid.bands.len())
                .filter(|i| near(self.raid.bands[*i].center.0, at, 90))
                .collect();
            order.sort_by_key(|i| distance_squared(self.raid.bands[*i].center.0, at));
            for i in order {
                if ours >= worth * 1.3 {
                    break;
                }
                let units: Vec<Unit> = self.raid.bands[i]
                    .men
                    .iter()
                    .filter_map(|id| by_id.get(id))
                    .copied()
                    .collect();
                ours += self.strength(&units);
                self.raid.bands[i].flee_until = now + 4 * hz;
                self.raid.bands[i].refuge = Some(at);
                self.raid.bands[i].mood = "relieving";
                help.extend(units);
            }
        }
        // Against much more than we have the men wait under the Town Center.
        let to = if ours < worth * 0.6 && !near(at, home, 8) { toward(home, at, 3.0) } else { at };
        if self.due(world, "defend", 3) {
            self.march(world, orders, &help, to, true);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lead(
        &mut self,
        world: &World,
        orders: &mut Orders,
        home: TileCoord,
        band: &mut Band,
        units: &[Unit],
        center: TileCoord,
        foes: &[Unit],
        enemies: &[Unit],
        buildings: &[aoe_sdk::Building],
        forts: &[(TileCoord, B)],
        goals: &mut Vec<TileCoord>,
        seen: bool,
    ) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        if now < band.flee_until {
            if let Some(to) = band.refuge {
                self.march(world, orders, units, to, band.mood == "relieving");
            }
            return;
        }
        // Stragglers come to the band.
        let (with, late): (Vec<Unit>, Vec<Unit>) =
            units.iter().partition(|u| near(u.tile(), center, if band.foot { 18 } else { 12 }));
        self.march(world, orders, &late, center, false);
        let ours = self.strength(&with);
        let has_rams = with
            .iter()
            .filter(|u| rules::unit_profile(u.kind()).line == U::BatteringRam)
            .count()
            >= 2;
        let storm = band.foot && (has_rams || with.len() >= 35);
        if seen {
            let close: Vec<Unit> = foes
                .iter()
                .filter(|e| near(e.tile(), center, if band.foot { 12 } else { 11 }))
                .copied()
                .collect();
            let arrows: f64 = forts
                .iter()
                .filter(|f| near(f.0, center, 9))
                .map(|f| if f.1 == B::WatchTower { 2.0 } else { 6.0 })
                .sum::<f64>()
                * if storm { 0.3 } else { 1.0 };
            let theirs = self.strength(&close) + arrows;
            if theirs > ours * if band.foot { 1.1 } else { 0.7 } && theirs > 1.5 {
                // Gone before the army arrives.
                let from = if close.is_empty() {
                    forts.iter().find(|f| near(f.0, center, 9)).map_or(center, |f| f.0)
                } else {
                    middle(&close)
                };
                let away = TileCoord::new(2 * center.x - from.x, 2 * center.y - from.y);
                let away = toward(center, away, 14.0);
                let back = toward(center, home, 14.0);
                let to = if gap(away, from) > gap(back, from) { away } else { back };
                band.refuge = Some(self.standable(world, to));
                band.flee_until = now + 7 * hz;
                band.mood = "fleeing";
                self.raid.hot.push((from, now + 100 * hz));
                band.goal = None;
                for u in &with {
                    self.raid.sent.remove(&u.id());
                }
                if let Some(to) = band.refuge {
                    self.march(world, orders, &with, to, false);
                }
                return;
            }
            let (engage, rams): (Vec<Unit>, Vec<Unit>) = with
                .iter()
                .partition(|u| rules::unit_profile(u.kind()).line != U::BatteringRam);
            // Weaker soldiers in the way die first.
            let nearest_foe = close
                .iter()
                .filter(|e| near(e.tile(), center, 7))
                .min_by_key(|e| (distance_squared(e.tile(), center), e.id()));
            if let Some(foe) = nearest_foe {
                band.mood = "fighting";
                self.strike(orders, &engage, foe.id());
                return;
            }
            let worker = enemies
                .iter()
                .filter(|e| {
                    e.kind() == U::Villager
                        && near(e.tile(), center, 13)
                        && !self.bad_targets.contains_key(&e.id())
                        && (storm || !forts.iter().any(|f| near(f.0, e.tile(), 8)))
                })
                .min_by_key(|e| (distance_squared(e.tile(), center), e.id()));
            if let Some(worker) = worker {
                band.mood = "hunting";
                self.strike(orders, &engage, worker.id());
                return;
            }
            // Something of theirs within reach is torn down.
            let thing = buildings
                .iter()
                .filter(|b| {
                    b.visible
                        && !harmless(b.kind())
                        && !self.bad_targets.contains_key(&b.id())
                        && near(b.center(), center, if storm { 18 } else { 9 })
                        && (storm
                            || !fort(b.kind())
                                && !forts.iter().any(|f| near(f.0, b.center(), 9)))
                })
                .min_by_key(|b| {
                    let first = match b.kind() {
                        B::TownCenter | B::Castle if storm => -12,
                        B::Farm => 6,
                        B::House => 4,
                        _ => 0,
                    };
                    (gap(b.center(), center) as i64 + first, b.id())
                });
            if let Some(thing) = thing {
                band.mood = "burning";
                self.strike(orders, &engage, thing.id());
                if !rams.is_empty() {
                    self.strike(orders, &rams, thing.id());
                }
                return;
            }
            self.raid.prey.retain(|_, (t, at)| now < *at + 2 * hz || !near(*t, center, 6));
        }
        // --- Where to go.
        if let Some(goal) = band.goal {
            let d = gap(center, goal);
            if d + 3.0 < band.best {
                band.best = d;
                band.since = now;
            }
            if d < 7.0 && seen || now > band.since + 40 * hz {
                if now > band.since + 40 * hz {
                    self.raid.hot.push((goal, now + 200 * hz));
                }
                band.goal = None;
            }
        }
        if band.goal.is_none() {
            let goal = self.choose(world, home, center, buildings, forts, goals, storm);
            if let Some(goal) = goal {
                goals.push(goal);
                band.goal = Some(goal);
                band.best = gap(center, goal);
                band.since = now;
            }
        }
        let Some(goal) = band.goal else { return };
        band.mood = "marching";
        // Round the forts, not through their arrows.
        let mut leg = goal;
        if !storm {
            let d = gap(center, goal);
            let mut step = 6.0;
            while step < d - 6.0 && step < 30.0 {
                let p = toward(center, goal, step);
                if let Some(f) = forts.iter().find(|f| near(f.0, p, 10)) {
                    let (dx, dy) =
                        (f64::from(goal.x - center.x) / d, f64::from(goal.y - center.y) / d);
                    let side = if dx * f64::from(f.0.y - center.y) - dy * f64::from(f.0.x - center.x)
                        > 0.0
                    {
                        -15.0
                    } else {
                        15.0
                    };
                    leg = TileCoord::new(
                        f.0.x + (-dy * side) as i32,
                        f.0.y + (dx * side) as i32,
                    );
                    break;
                }
                step += 3.0;
            }
        }
        if world.land_known(center) && !world.land_reachable(center, self.standable(world, leg)) {
            if let Some(edge) = world.land_frontier(center, leg) {
                leg = edge;
            }
        }
        self.march(world, orders, &with, leg, band.foot);
    }

    /// A soft place of theirs that no other band is after.
    #[allow(clippy::too_many_arguments)]
    fn choose(
        &mut self,
        world: &World,
        home: TileCoord,
        from: TileCoord,
        buildings: &[aoe_sdk::Building],
        forts: &[(TileCoord, B)],
        goals: &[TileCoord],
        storm: bool,
    ) -> Option<TileCoord> {
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        let places = buildings
            .iter()
            .filter(|b| !harmless(b.kind()) && !self.bad_targets.contains_key(&b.id()))
            .filter(|b| storm || !fort(b.kind()))
            .map(|b| {
                let value = match b.kind() {
                    B::LumberCamp | B::MiningCamp | B::Mill => -25.0,
                    B::TownCenter => -30.0,
                    B::Farm => -10.0,
                    B::House => 10.0,
                    _ => 0.0,
                };
                (b.center(), value)
            })
            .chain(
                self.raid
                    .prey
                    .values()
                    .filter(|p| now < p.1 + 90 * hz)
                    .map(|p| (p.0, -15.0)),
            );
        let best = places
            .filter(|(t, _)| storm || !forts.iter().any(|f| near(f.0, *t, 8)))
            .filter(|(t, _)| !self.raid.hot.iter().any(|h| near(h.0, *t, 12)))
            .filter(|(t, _)| !near(*t, from, 6))
            .filter(|(t, _)| !self.bad_goals.iter().any(|b| near(b.0, *t, 2)))
            .map(|(t, value)| {
                let taken = goals.iter().filter(|g| near(**g, t, 24)).count();
                // A column goes where the others go not, but less strictly than a raid.
                let crowd = taken as f64 * if storm { 30.0 } else { 70.0 };
                (gap(t, from) + 0.4 * gap(t, home) + value + crowd, t)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        if let Some((_, t)) = best {
            return Some(t);
        }
        // Nothing known: look where nobody has looked.
        let (w, h) = world.map_size();
        self.raid.swept.retain(|s| s.1 > now);
        let step = (w.max(h) / 9).max(16);
        let mut spots = Vec::new();
        let mut y = step / 2;
        while y < h {
            let mut x = step / 2;
            while x < w {
                let t = TileCoord::new(x, y);
                x += step;
                if near(t, home, 40) || self.raid.swept.iter().any(|s| s.0 == t) {
                    continue;
                }
                let fog = match world.visibility(t) {
                    Visibility::Unexplored => 0.0,
                    _ => 90.0,
                };
                // The first looks go opposite home, where neighbours live.
                spots.push((fog + gap(t, from) + 0.3 * gap(t, home), t));
            }
            y += step;
        }
        let spot = spots.into_iter().min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))?.1;
        self.raid.swept.push((spot, now + 240 * hz));
        Some(spot)
    }
}

fn horse_count(units: &[Unit]) -> usize {
    units.len()
}
