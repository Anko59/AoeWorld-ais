//! The siege train: rams and their escort take one building after another, nearest first. Every
//! building gets a plan: rams always do the breaking; under arrows the escort waits outside and
//! only guards; an unarmed house or camp the escort tears down with the rams; once nothing that
//! trains is left, the Villagers are hunted and then the last houses fall.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind as U, Visibility,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Army {
    front: BTreeSet<EntityId>,
    target: Option<EntityId>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    /// Best distance to the target so far, and when it last improved.
    best: (i64, u64),
    scout_goal: Option<(TileCoord, u64)>,
    search: Option<(TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    prey: BTreeMap<EntityId, (TileCoord, u64)>,
    pub razed: u32,
    mood: &'static str,
}

impl Army {
    pub fn describe(&self) -> String {
        format!("train {} razed {} {}", self.front.len(), self.razed, self.mood)
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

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

fn is_ram(u: &Unit) -> bool {
    rules::unit_profile(u.kind()).siege
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

fn worth(units: &[Unit]) -> f64 {
    units
        .iter()
        .filter(|u| !is_ram(u))
        .map(|u| {
            let c = rules::unit_cost(u.kind());
            f64::from(c.food + c.wood + c.gold) / 70.0 * (0.3 + 0.7 * f64::from(u.health()))
        })
        .sum()
}

impl Ai {
    pub fn run_army(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let scout_kind = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        let mine = world.my_units(None);
        let scout = mine
            .iter()
            .filter(|u| u.kind() == U::Scout || (u.kind() == scout_kind && world.seconds() < 600))
            .min_by_key(|u| u.id())
            .copied();
        let mut soldiers: Vec<Unit> = mine
            .iter()
            .filter(|u| {
                u.is_military()
                    && u.kind() != U::Scout
                    && Some(u.id()) != scout.map(|s| s.id())
                    && !rules::unit_profile(u.kind()).naval
            })
            .copied()
            .collect();
        let enemies = world.visible_enemies();
        for e in enemies.iter().filter(|e| e.kind() == U::Villager) {
            self.army.prey.insert(e.id(), (e.tile(), turn.now));
        }
        let (now, hz) = (turn.now, turn.hz);
        self.army.prey.retain(|_, (t, at)| {
            now < *at + 60 * hz
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *t, 4)))
        });
        if let Some(scout) = scout {
            self.scout(turn, home, scout);
        }
        let seen = self.seek(turn, &mut soldiers);
        let alive: BTreeSet<EntityId> = soldiers.iter().map(Unit::id).collect();
        self.army.front.retain(|id| alive.contains(id));
        self.army.sent.retain(|id, _| alive.contains(id));
        let (front, reserve): (Vec<Unit>, Vec<Unit>) =
            soldiers.iter().partition(|u| self.army.front.contains(&u.id()));

        // --- Home.
        let holdings: Vec<TileCoord> =
            world.my_buildings(None).iter().map(|b| b.center()).collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 30) || holdings.iter().any(|t| near(e.tile(), *t, 10)))
            .take(80)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| e.is_military()).copied().collect();
        let danger = worth(&armed) + 3.0 * armed.iter().filter(|u| is_ram(u)).count() as f64;
        if danger > worth(&reserve) * 1.3 + 8.0 && !front.is_empty() && near(mean(&front), home, 80)
        {
            self.army.front.clear();
            self.army.sent.clear();
        }
        if !raiders.is_empty() {
            let engaged = self.fight(turn, &reserve, &raiders, 18);
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let near_one = raiders
                .iter()
                .min_by_key(|e| (distance_squared(e.tile(), home), e.id()))
                .map_or(home, Unit::tile);
            // Outmatched soldiers wait under the Town Center's arrows.
            let at = if danger > worth(&reserve) * 1.2 {
                toward(home, near_one, 4)
            } else {
                near_one
            };
            let at = self.standable(world, at);
            self.march(turn, &free, at, 5, true);
        } else if !reserve.is_empty() {
            let to = self
                .known
                .values()
                .map(Known::center)
                .min_by_key(|c| (distance_squared(*c, home), *c))
                .unwrap_or_else(|| {
                    let (w, h) = world.map_size();
                    TileCoord::new(w / 2, h / 2)
                });
            let post = self.standable(world, toward(home, to, 10));
            self.march(turn, &reserve, post, 7, true);
        }

        // --- Launch and reinforce.
        let rams = reserve.iter().filter(|u| is_ram(u)).count();
        let escort = reserve.len() - rams;
        if front.is_empty() {
            let full = world.economy().is_some_and(|e| e.population() + 10 >= e.population_cap())
                && reserve.len() >= 50;
            if (rams >= 3 && escort >= 16 || escort >= 55 || full) && danger < 6.0 {
                self.army.front = reserve.iter().map(Unit::id).collect();
                self.army.target = None;
                eprintln!("{}s siege train leaves: {rams} rams, {escort} escort", world.seconds());
            }
            self.look(turn, home, seen.or(scout.map(|s| s.tile())), !raiders.is_empty());
            return;
        }
        // New soldiers follow in parties large enough to arrive.
        if (escort >= 12 || rams >= 3 && escort >= 4) && danger < 6.0 {
            self.army.front.extend(reserve.iter().map(Unit::id));
        }
        let at = self.campaign(turn, home, &front, &enemies);
        self.look(turn, home, Some(seen.unwrap_or(at)), !raiders.is_empty());
    }

    /// The next building: the nearest one, what trains units well before houses.
    fn choose(&self, from: TileCoord, home: TileCoord) -> Option<(EntityId, Known)> {
        self.known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) + 0.35 * gap(k.center(), home);
                score += match k.kind {
                    B::TownCenter => -12.0,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -8.0,
                    B::Castle => 30.0,
                    B::Monastery | B::Market => 8.0,
                    B::Dock => 35.0,
                    _ => 50.0,
                };
                if self.army.target == Some(**id) {
                    score -= 14.0;
                }
                (score as i64, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    /// Everything the train does. Returns where it is.
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        front: &[Unit],
        enemies: &[Unit],
    ) -> TileCoord {
        let world = turn.world;
        let rams: Vec<Unit> = front.iter().filter(|u| is_ram(u)).copied().collect();
        let foot: Vec<Unit> = front.iter().filter(|u| !is_ram(u)).copied().collect();
        // The heart of the train: the ram, or else the soldier, with most company.
        let core = if rams.is_empty() { &foot } else { &rams };
        let step = core.len().div_ceil(30).max(1);
        let heart = core
            .iter()
            .step_by(step)
            .max_by_key(|u| {
                let company = front.iter().filter(|o| near(o.tile(), u.tile(), 12)).count();
                (company, u.id())
            })
            .map_or(home, Unit::tile);
        let target = self.choose(heart, home);
        let group: Vec<Unit> = foot.iter().filter(|u| near(u.tile(), heart, 18)).copied().collect();

        let close: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), heart, 17))
            .copied()
            .collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = worth(&armed);
        if foot.len() < 6 && rams.len() < 2 || theirs > 10.0 && worth(&foot) < 0.45 * theirs {
            eprintln!("{}s train falls back: {} against {theirs:.0}", world.seconds(), front.len());
            self.army.front.clear();
            self.army.sent.clear();
            let post = self.standable(world, toward(home, heart, 7));
            self.march(turn, front, post, 5, false);
            self.army.mood = "back";
            return heart;
        }

        let engaged = self.fight(turn, &group, &close, 10);
        let free: Vec<Unit> =
            foot.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        let Some((id, k)) = target else {
            // Nothing stands that is known: hunt workers, then search.
            let prey = self
                .army
                .prey
                .values()
                .map(|(t, _)| *t)
                .min_by_key(|t| (distance_squared(*t, heart), *t));
            // One place at a time, until it is reached or has proved too hard.
            if let Some((t, until)) = self.army.search
                && (near(t, heart, 9) || turn.now > until)
            {
                self.army.swept.insert(t, turn.now + 900 * turn.hz);
                self.army.search = None;
            }
            if self.army.search.is_none() {
                self.army.search = self
                    .unseen(turn, heart, "army")
                    .map(|t| (t, turn.now + 180 * turn.hz));
            }
            let goal = prey.or(self.army.search.map(|(t, _)| t));
            if let Some(goal) = goal {
                self.army.mood = "searching";
                let to = self.leg(turn, heart, goal);
                self.march(turn, &free, to, 4, true);
                self.march(turn, &rams, to, 4, true);
            }
            return heart;
        };
        self.army.target = Some(id);

        // No nearer for long and nothing to fight: give this building up for a while.
        let distance = gap(heart, k.center()) as i64;
        if distance + 4 < self.army.best.0 || self.army.best.1 == 0 || !engaged.is_empty() {
            self.army.best = (distance, turn.now);
        }
        if distance > 16 && turn.now > self.army.best.1 + 150 * turn.hz {
            self.bad_targets.insert(id, turn.now + 120 * turn.hz);
            self.army.best = (i64::MAX, turn.now);
        }

        let shown = world.building(id).is_some_and(|b| b.visible);
        // Rams: straight at the building, and never anything else.
        let mut strikers = Vec::new();
        let mut walkers = Vec::new();
        for u in &rams {
            if shown && near(k.center(), u.tile(), 16) {
                if u.state.attack_target != Some(id)
                    && self.fresh(u, k.center(), turn.now, 4 * turn.hz)
                {
                    strikers.push(u.id());
                }
            } else {
                walkers.push(*u);
            }
        }
        // Rams wait for their escort when it has fallen behind.
        let escorted = foot.is_empty() || group.len() * 3 >= foot.len() || distance < 20;
        let to = self.leg(turn, heart, k.center());
        let ram_to = if escorted { to } else { self.standable(world, heart) };
        self.march(turn, &walkers, ram_to, 2, false);

        // The escort, by the kind of building.
        if fort(k.kind) && distance < 26 {
            // Stand off, out of its arrows, between the rams and home.
            self.army.mood = "breaking a fort";
            let post = self.standable(world, toward(k.center(), home, 12));
            let post = if world.land_known(heart) && !world.land_reachable(heart, post) {
                self.standable(world, toward(k.center(), heart, 12))
            } else {
                post
            };
            self.march(turn, &free, post, 4, true);
        } else if shown && distance < 16 {
            self.army.mood = "razing";
            for u in &free {
                if u.state.attack_target != Some(id)
                    && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                {
                    strikers.push(u.id());
                }
            }
        } else {
            self.army.mood = "rolling";
            // Ahead of the rams by a few tiles.
            let ahead = if rams.is_empty() || distance < 16 { to } else { toward(heart, to, 6) };
            let ahead = self.standable(world, ahead);
            self.march(turn, &free, ahead, 4, true);
        }
        for part in strikers.chunks(40) {
            let order = Order::AttackSelection { units: part.to_vec(), target: id };
            self.send(turn, order, Ask::Raze(id));
        }
        heart
    }

    /// The next stretch of the road from `from` to `goal`; a bridge where water is in the way.
    fn leg(&mut self, turn: &mut Turn<'_>, from: TileCoord, goal: TileCoord) -> TileCoord {
        let world = turn.world;
        let distance = gap(from, goal);
        let stop = if distance > 30.0 {
            toward(from, goal, 24)
        } else {
            toward(goal, from, 3)
        };
        let to = self.standable(world, stop);
        if world.land_known(from) && !world.land_reachable(from, to) {
            let far = self.standable(world, goal);
            if !world.land_reachable(from, far)
                && let Some(edge) = world.land_frontier(from, goal)
            {
                if near(from, edge, 14) {
                    self.bridge(turn, from, goal);
                }
                return self.standable(world, edge);
            }
            return far;
        }
        to
    }

    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if !self.due("bridge", turn.now, 25 * turn.hz) {
            return;
        }
        let world = turn.world;
        if world.my_buildings(Some(B::Bridge)).iter().any(|b| !b.complete()) {
            return;
        }
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let Some((from, to)) = world
            .find_bridge_site(bank, goal)
            .or_else(|| world.find_bridge_site(at, goal))
        else {
            self.fell(turn, bank, goal);
            return;
        };
        let mut builders: Vec<Unit> = world.my_units(Some(U::Villager));
        builders.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        builders.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = builders.iter().take(5).map(Unit::id).collect();
        if !builders.is_empty() {
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Other("bridge"));
        }
    }

    /// No water to bridge: a forest is in the way. Villagers cut through it toward the goal.
    fn fell(&mut self, turn: &mut Turn<'_>, edge: TileCoord, goal: TileCoord) {
        let world = turn.world;
        let tree = world
            .resources_in(Some(aoe_sdk::ResourceKind::Wood), super::around(edge, 4))
            .into_iter()
            .filter(|n| !self.bad_nodes.contains_key(&n.id))
            .min_by_key(|n| (distance_squared(n.tile, goal), n.id));
        let Some(tree) = tree else { return };
        let mut hands: Vec<Unit> = world.my_units(Some(U::Villager));
        hands.sort_by_key(|v| (distance_squared(v.tile(), tree.tile), v.id()));
        let units: Vec<EntityId> = hands.iter().take(8).map(Unit::id).collect();
        if !units.is_empty() {
            let order = Order::GatherSelection { units, resource: tree.id };
            self.send(turn, order, Ask::Node(tree.id));
        }
    }

    /// Soldiers shoot and strike the nearest enemies; rams never.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let targets: Vec<&Unit> =
            enemies.iter().filter(|e| !self.bad_target(e.id())).take(80).collect();
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group.iter().filter(|u| !is_ram(u)) {
            let best = targets
                .iter()
                .filter(|e| near(e.tile(), u.tile(), reach))
                .map(|e| {
                    let mut s = gap(e.tile(), u.tile());
                    if e.is_military() {
                        s -= 4.0;
                    }
                    if is_ram(e) {
                        s -= 3.0;
                    }
                    if u.state.attack_target == Some(e.id()) {
                        s -= 3.0;
                    }
                    if load.get(&e.id()).copied().unwrap_or(0) * 4 > u32::from(e.state.hp) {
                        s += 5.0;
                    }
                    (s, e.id())
                })
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let Some((_, best)) = best else { continue };
            engaged.insert(u.id());
            *load.entry(best).or_insert(0) += 1;
            if u.state.attack_target != Some(best) {
                self.army.sent.remove(&u.id());
                volleys.entry(best).or_default().push(u.id());
            }
        }
        for (target, units) in volleys.into_iter().take(16) {
            let order = Order::AttackSelection { units, target };
            self.send(turn, order, Ask::Foe(target));
        }
        engaged
    }

    /// True when this soldier has no equal order from the last `wait` ticks.
    fn fresh(&mut self, u: &Unit, to: TileCoord, now: u64, wait: u64) -> bool {
        if let Some((goal, at)) = self.army.sent.get(&u.id())
            && *goal == to
            && now < at + wait
        {
            return false;
        }
        self.army.sent.insert(u.id(), (to, now));
        true
    }

    /// Group orders for everyone who is not there and not on the way; only neighbours share one.
    fn march(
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
            let same = self.army.sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 4) && turn.now < at + wait * turn.hz
            });
            if !same {
                self.army.sent.insert(u.id(), (to, turn.now));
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

    /// While no enemy building is known, six soldiers go looking, each alone.
    fn seek(&mut self, turn: &mut Turn<'_>, soldiers: &mut Vec<Unit>) -> Option<TileCoord> {
        let blind = !self
            .known
            .iter()
            .any(|(id, k)| !harmless(k.kind) && !self.bad_target(*id));
        if !blind || soldiers.len() < 16 || turn.world.seconds() < 1200 {
            self.army.seekers.clear();
            return None;
        }
        self.army.seekers.retain(|id, _| soldiers.iter().any(|u| u.id() == *id));
        for u in soldiers.iter().filter(|u| !is_ram(u)) {
            if self.army.seekers.len() >= 6 {
                break;
            }
            self.army.seekers.entry(u.id()).or_insert((u.tile(), 0));
        }
        let mut seen = Vec::new();
        let ids: Vec<EntityId> = self.army.seekers.keys().copied().collect();
        for id in ids {
            let Some(u) = soldiers.iter().find(|u| u.id() == id).copied() else { continue };
            seen.push(u.tile());
            let (goal, until) = self.army.seekers[&id];
            if (near(goal, u.tile(), 6) || turn.now > until)
                && let Some(to) = self.unseen(turn, u.tile(), "seek")
            {
                self.army.seekers.insert(id, (to, turn.now + 90 * turn.hz));
                self.send(turn, Order::Move { unit: id, to }, Ask::Goal(to));
            }
        }
        soldiers.retain(|u| !self.army.seekers.contains_key(&u.id()));
        let glance = turn.world.seconds() as usize / 3;
        if seen.is_empty() || glance % 3 == 2 { None } else { Some(seen[glance % seen.len()]) }
    }

    /// A reachable place to look at next.
    fn unseen(&mut self, turn: &Turn<'_>, from: TileCoord, who: &str) -> Option<TileCoord> {
        let world = turn.world;
        let home = self.home.unwrap_or(from);
        let (w, h) = world.map_size();
        let step = (w.max(h) / 20).max(10);
        let mirror = TileCoord::new(w - 1 - home.x, h - 1 - home.y);
        let mut spots = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                let seen = self.army.swept.get(&tile).copied().unwrap_or(0) / turn.hz;
                let fog = match world.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 700,
                    Visibility::Visible => 4000,
                };
                let close = if near(tile, home, 40) { 300 } else { 0 };
                let lure = gap(tile, mirror) as u64;
                spots.push((seen + fog + close + lure + gap(tile, from) as u64 * 3, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(8) {
            // The army finds its own way there, with bridges and axes if need be.
            if who == "army" {
                return Some(tile);
            }
            let spot = self.standable(world, tile);
            // Lone riders must not share a goal.
            self.army.swept.insert(tile, turn.now + 120 * turn.hz);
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

    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, scout: Unit) {
        let world = turn.world;
        // Only a true Scout can ride by itself; other starting scouts are steered below.
        if world.seconds() < 150 && scout.kind() == U::Scout {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 3 * turn.hz) {
                let order = Order::AutoScout { unit: scout.id(), enabled: true };
                self.send(turn, order, Ask::Other("autoscout"));
            }
            return;
        }
        let at = scout.tile();
        let arrived = self
            .army
            .scout_goal
            .is_none_or(|(goal, until)| near(goal, at, 5) || turn.now > until);
        if !(arrived || scout.idle()) || !self.due("ride", turn.now, 2 * turn.hz) {
            return;
        }
        if let Some(to) = self.unseen(turn, at, "scout") {
            self.army.scout_goal = Some((to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles: mostly the front, now and then home.
    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, away: Option<TileCoord>, hit: bool) {
        if !self.due("look", turn.now, 3 * turn.hz) {
            return;
        }
        let n = turn.world.seconds() / 3 % 4;
        let tile = if n == 0 || hit && n == 2 || turn.world.seconds() < 100 {
            home
        } else {
            away.unwrap_or(home)
        };
        turn.orders.focus_view(Some(tile));
    }
}
