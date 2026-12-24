//! The army: scout, muster, raid outside the Town Center's reach, siege, sweep.
use super::{Ai, Ask, Known, Turn, near, toward};
use aoe_sdk::{
    AnimalKind, BuildingKind, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask, Visibility,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Soldiers for the first march; later marches wait for a few more.
const FIRST_MARCH: usize = 10;
/// With this many the army walks under the arrows of a Town Center, or with fewer beside rams.
const SIEGE: usize = 40;
const SIEGE_WITH_RAMS: usize = 16;
/// Tiles from the middle of a Town Center or Castle that its arrows cover.
const ARROWS: i32 = 9;

#[derive(Default)]
pub struct Army {
    front: BTreeSet<EntityId>,
    target: Option<EntityId>,
    launches: u32,
    retreat_until: u64,
    /// Where each soldier was last sent, and when.
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    scout_goal: Option<(TileCoord, u64)>,
    looking: u8,
    anchor: Option<(TileCoord, u64)>,
}

impl Army {
    pub fn describe(&self) -> String {
        format!("front {} launches {}", self.front.len(), self.launches)
    }
}

/// How a group walks: join (ignore nobody), advance (leave fighters alone), flee (do not stop).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pace {
    Join,
    Advance,
    Flee,
}

fn harmless(kind: BuildingKind) -> bool {
    kind.is_wall()
        || kind.is_gate()
        || matches!(
            kind,
            BuildingKind::Farm | BuildingKind::Road | BuildingKind::Bridge | BuildingKind::FishTrap
        )
}

/// Buildings a realm lives by: without them, Villagers and soldiers it is out.
fn vital(kind: BuildingKind) -> bool {
    !rules::trainable(kind).is_empty()
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

fn worth(unit: &Unit) -> f64 {
    let cost = rules::unit_cost(unit.kind());
    let price = cost.food + cost.wood + cost.gold;
    let base = if price > 0 { f64::from(price) / 70.0 } else { 1.0 };
    base * (0.3 + 0.7 * f64::from(unit.health()))
}

impl Ai {
    pub fn run_army(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military())
            .collect();
        let enemies = world.visible_enemies();
        self.scout(turn, home);

        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.army.front.retain(|id| alive.contains(id));
        self.army.sent.retain(|id, _| alive.contains(id));
        let (front, reserve): (Vec<Unit>, Vec<Unit>) = soldiers
            .iter()
            .partition(|u| self.army.front.contains(&u.id()));

        // --- Home: the reserve fights whoever comes, otherwise waits on the enemy's side.
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 26))
            .copied()
            .collect();
        let danger: f64 = raiders.iter().filter(|e| e.is_military()).map(worth).sum();
        let guard: f64 = reserve.iter().map(worth).sum();
        let reach = if danger > 8.0 { 130 } else { 60 };
        if danger > guard + 3.0 && !front.is_empty() && near(mean(&front), home, reach) {
            self.army.front.clear();
            return;
        }
        if !raiders.is_empty() && !reserve.is_empty() {
            self.fight(turn, &reserve, &raiders, &[], 26);
        } else {
            let to = self.goal(home).unwrap_or(home);
            let post = self.standable(world, toward(home, to, 9));
            self.march(turn, &reserve, post, 6, Pace::Join);
        }

        // Wolves kill Villagers one by one; whoever is near puts them down.
        if self.due("wolves", turn.now, 5 * turn.hz) {
            let wolves: Vec<_> = world
                .animals()
                .into_iter()
                .filter(|a| {
                    a.kind == AnimalKind::Wolf
                        && a.hp > 0
                        && near(a.position.tile_floor(), home, 26)
                        && !self.bad_targets.contains_key(&a.id)
                })
                .collect();
            for wolf in wolves {
                let at = wolf.position.tile_floor();
                let mut hands = reserve.clone();
                if hands.is_empty() && wolf.target.is_some() {
                    hands = world.my_units(Some(UnitKind::Villager));
                    hands.retain(|v| near(v.tile(), at, 9));
                }
                hands.sort_by_key(|u| (distance_squared(u.tile(), at), u.id()));
                for u in hands.iter().take(5) {
                    let order = Order::Attack {
                        unit: u.id(),
                        target: wolf.id,
                    };
                    self.send(turn, order, Ask::Attack(wolf.id));
                }
            }
        }

        // --- Launch and reinforce.
        let first = FIRST_MARCH + if self.army.launches == 0 { 0 } else { 5 };
        if front.is_empty() {
            if reserve.len() >= first && turn.now >= self.army.retreat_until && danger < 1.0 {
                self.army.launches += 1;
                self.army.front = reserve.iter().map(|u| u.id()).collect();
                self.army.anchor = None;
                eprintln!("{}s march with {}", world.seconds(), reserve.len());
            }
            self.look(turn, home, None);
            return;
        }
        if reserve.len() >= 6 && danger < 1.0 {
            self.army.front.extend(reserve.iter().map(|u| u.id()));
        }
        let place = self.campaign(turn, home, &front, &enemies);
        self.look(turn, home, Some(place));
    }

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(|k| k.center())
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// Everything the marching army does. Returns where the fight is.
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        front: &[Unit],
        enemies: &[Unit],
    ) -> TileCoord {
        let world = turn.world;
        let rams = front
            .iter()
            .filter(|u| rules::unit_profile(u.kind()).siege)
            .count();
        let siege = match rams {
            0 | 1 if world.seconds() > 70 * 60 => 30,
            0 | 1 => SIEGE,
            _ => SIEGE_WITH_RAMS,
        };
        let mut target = self.choose(mean(front), front.len() >= siege);
        let prey = self.goal(mean(front));
        let aim = target
            .map(|(_, k)| k.center())
            .or(prey)
            .unwrap_or(mean(front));
        let leader = front
            .iter()
            .min_by_key(|u| (distance_squared(u.tile(), aim), u.id()))
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, 15));
        let center = mean(&group);
        let strong = front.len() >= siege && group.len() * 3 >= siege * 2;

        // Count both sides before standing and fighting.
        let close: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), center, 17))
            .copied()
            .collect();
        let forts: Vec<Known> = self
            .known
            .values()
            .filter(|k| {
                matches!(
                    k.kind,
                    BuildingKind::TownCenter
                        | BuildingKind::Castle
                        | BuildingKind::WatchTower
                        | BuildingKind::GuardTower
                        | BuildingKind::Keep
                ) && near(k.center(), center, 30)
            })
            .copied()
            .collect();
        let under_fire = forts
            .iter()
            .filter(|k| near(k.center(), center, 9) && k.kind != BuildingKind::WatchTower)
            .count() as f64;
        let theirs = close
            .iter()
            .filter(|e| e.is_military())
            .map(worth)
            .sum::<f64>()
            + 5.0 * under_fire;
        let ours: f64 = group.iter().map(worth).sum();
        let beaten = theirs > 2.0 && ours < 0.6 * theirs;
        if beaten && group.len() * 2 < front.len() {
            // Only the head is outnumbered: it falls back on the body of the army.
            let body = self.standable(world, mean(front));
            self.march(turn, &group, body, 4, Pace::Flee);
            self.march(turn, &late, body, 6, Pace::Join);
            return center;
        }
        if beaten || front.len() < 4 {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
            self.army.front.clear();
            self.army.sent.clear();
            self.army.retreat_until = turn.now + 30 * turn.hz;
            let post = self.standable(world, toward(home, center, 7));
            self.march(turn, front, post, 5, Pace::Flee);
            return center;
        }

        let avoid: &[Known] = if strong { &[] } else { &forts };
        // Too few for a siege: nobody stays under the arrows.
        let mut burnt = BTreeSet::new();
        if !strong && let Some(fort) = forts.iter().find(|k| near(k.center(), center, 20)) {
            let hot: Vec<Unit> = group
                .iter()
                .filter(|u| near(u.tile(), fort.center(), ARROWS))
                .copied()
                .collect();
            if !hot.is_empty() {
                burnt.extend(hot.iter().map(|u| u.id()));
                let out = self.standable(world, toward(fort.center(), center, 13));
                self.march(turn, &hot, out, 2, Pace::Flee);
            }
        }
        let cool: Vec<Unit> = group
            .iter()
            .filter(|u| !burnt.contains(&u.id()))
            .copied()
            .collect();
        let engaged = self.fight(turn, &cool, &close, avoid, 14);
        let free: Vec<Unit> = cool
            .iter()
            .filter(|u| !engaged.contains(&u.id()))
            .copied()
            .collect();
        // Stragglers catch up; the head waits for them unless it is already fighting.
        self.march(turn, &late, self.standable(world, center), 6, Pace::Join);
        if let Some((id, _)) = target
            && self.stuck(turn.now, turn.hz, center, !engaged.is_empty())
        {
            self.bad_targets.insert(id, turn.now + 90 * turn.hz);
            target = None;
        }
        let gathered = group.len() * 5 >= front.len() * 3;
        if engaged.is_empty() && !gathered && target.is_some() {
            return center;
        }
        let Some((id, k)) = target else {
            match prey {
                // Everything left stands under arrows: lock the enemy in and wait for strength.
                Some(place) if !strong => {
                    let post = self.standable(world, toward(place, center, 14));
                    self.march(turn, &free, post, 5, Pace::Advance);
                }
                _ => self.sweep(turn, &free),
            }
            return center;
        };
        self.army.target = Some(id);
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(k.center(), center, 16) {
            self.army.anchor = Some((center, turn.now));
            for u in &free {
                if u.state.attack_target != Some(id)
                    && self.fresh(u, k.center(), turn.now, 4 * turn.hz)
                {
                    let order = Order::Attack {
                        unit: u.id(),
                        target: id,
                    };
                    self.send(turn, order, Ask::Raze(id));
                }
            }
        } else {
            let side = k.area.width().max(k.area.height()) / 2 + 3;
            let mut stop = self.standable(world, toward(k.center(), center, side));
            if world.land_known(center)
                && !world.land_reachable(center, stop)
                && let Some(edge) = world.land_frontier(center, stop)
            {
                stop = edge;
            }
            self.march(turn, &free, stop, 3, Pace::Advance);
        }
        center
    }

    /// The next building: near first, trainers before houses, Town Centers only in strength.
    fn choose(&self, from: TileCoord, strong: bool) -> Option<(EntityId, Known)> {
        let shooters: Vec<TileCoord> = self
            .known
            .values()
            .filter(|k| matches!(k.kind, BuildingKind::TownCenter | BuildingKind::Castle))
            .map(|k| k.center())
            .collect();
        self.known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_targets.contains_key(id))
            .filter(|(_, k)| {
                strong || !shooters.iter().any(|s| near(*s, k.center(), ARROWS + 1))
            })
            .min_by_key(|(id, k)| {
                let mut score = (distance_squared(k.center(), from) as f64).sqrt() as i64;
                if !vital(k.kind) {
                    score += 14;
                }
                if k.kind == BuildingKind::TownCenter {
                    score -= 14;
                }
                if k.kind == BuildingKind::Castle {
                    score += 25;
                }
                if self.army.target == Some(**id) {
                    score -= 6;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    /// Gives every soldier the best unit to shoot at. Returns who has one.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        avoid: &[Known],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let targets: Vec<&Unit> = enemies
            .iter()
            .filter(|e| {
                !self.bad_targets.contains_key(&e.id())
                    && !avoid.iter().any(|k| near(k.center(), e.tile(), 8))
            })
            .collect();
        for u in group {
            let profile = rules::unit_profile(u.kind());
            if profile.siege {
                continue;
            }
            // A wounded archer steps away from a blade; the others keep shooting.
            if profile.range > 0 && u.health() < 0.5 {
                let blade = enemies.iter().find(|e| {
                    e.is_military()
                        && rules::unit_profile(e.kind()).range == 0
                        && near(e.tile(), u.tile(), 2)
                });
                if let Some(blade) = blade
                    && self.fresh(u, blade.tile(), turn.now, 2 * turn.hz)
                {
                    let (at, from) = (u.tile(), blade.tile());
                    let away = TileCoord::new(2 * at.x - from.x, 2 * at.y - from.y);
                    let to = self.standable(turn.world, toward(at, away, 4));
                    self.send(turn, Order::Move { unit: u.id(), to }, Ask::Other("step back"));
                    engaged.insert(u.id());
                    continue;
                }
            }
            let score = |e: &Unit| {
                let d = (distance_squared(e.tile(), u.tile()) as f64).sqrt();
                let mut s = d - 2.0 * f64::from(1.0 - e.health());
                if e.is_military() {
                    s -= 4.0;
                } else if e.kind() == UnitKind::Villager {
                    s -= 2.0;
                } else if e.kind() == UnitKind::Scout {
                    s += 4.0;
                }
                if u.state.attack_target == Some(e.id()) {
                    s -= 2.5;
                }
                s
            };
            let best = targets
                .iter()
                .filter(|e| near(e.tile(), u.tile(), reach))
                .map(|e| (score(e), e.id()))
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let Some((_, best)) = best else { continue };
            engaged.insert(u.id());
            if u.state.attack_target != Some(best) {
                let order = Order::Attack {
                    unit: u.id(),
                    target: best,
                };
                self.army.sent.remove(&u.id());
                self.send(turn, order, Ask::Attack(best));
            }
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

    /// One group order for everyone who is not there and not on the way.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, pace: Pace) {
        let mut ids = Vec::new();
        for u in units {
            let fighting = u.state.task == UnitTask::Attacking && pace == Pace::Advance;
            if near(u.tile(), to, slack) || fighting {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self
                .army
                .sent
                .get(&u.id())
                .is_some_and(|(goal, at)| near(*goal, to, 5) && turn.now < at + wait * turn.hz);
            if !same {
                self.army.sent.insert(u.id(), (to, turn.now));
                ids.push(u.id());
            }
        }
        if ids.is_empty() {
            return;
        }
        let order = Order::FormationMove {
            units: ids,
            formation: Formation::Line,
            to,
            queued: false,
            attack_move: pace != Pace::Flee,
        };
        self.send(turn, order, Ask::Goal(to));
    }

    fn stuck(&mut self, now: u64, hz: u64, at: TileCoord, fighting: bool) -> bool {
        match self.army.anchor {
            Some((tile, since)) if near(tile, at, 5) && !fighting => {
                let late = now > since + 60 * hz;
                if late {
                    self.army.anchor = None;
                }
                late
            }
            _ => {
                self.army.anchor = Some((at, now));
                false
            }
        }
    }

    /// Nothing left to attack: squads look at the ground nobody has seen for longest.
    fn sweep(&mut self, turn: &mut Turn<'_>, units: &[Unit]) {
        if units.is_empty() || !self.due("sweep", turn.now, 2 * turn.hz) {
            return;
        }
        // Before the first enemy is found the army stays in one piece.
        let first = self.known.is_empty() && self.army.target.is_none();
        let squads = if first { 1 } else { (units.len() / 5).clamp(1, 5) };
        for squad in units.chunks(units.len().div_ceil(squads)) {
            let idle = squad.iter().filter(|u| u.idle()).count();
            if idle * 2 < squad.len() {
                continue;
            }
            let at = squad[0].tile();
            if self.suspect.is_some_and(|place| near(place, at, 8)) {
                self.suspect = None;
            }
            let mut to = None;
            if first && let Some(place) = self.suspect {
                let world = turn.world;
                to = if world.land_reachable(at, place) {
                    Some(self.standable(world, place))
                } else {
                    world
                        .land_frontier(at, place)
                        .filter(|edge| !near(*edge, at, 3) && !self.bad_goals.contains_key(edge))
                        .map(|edge| self.standable(world, edge))
                };
            }
            if let Some(to) = to.or_else(|| self.unseen(turn, at)) {
                for u in squad {
                    self.army.sent.remove(&u.id());
                }
                self.march(turn, squad, to, 2, Pace::Advance);
            }
        }
    }

    /// A reachable place to look at next; it is marked as looked at.
    fn unseen(&mut self, turn: &Turn<'_>, from: TileCoord) -> Option<TileCoord> {
        let world = turn.world;
        let (w, h) = world.map_size();
        let step = (w.max(h) / 24).max(10);
        let mut spots = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                let seen = self.army.swept.get(&tile).copied().unwrap_or(0) / turn.hz;
                let fog = match world.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 600,
                    Visibility::Visible => 4000,
                };
                let d = (distance_squared(tile, from) as f64).sqrt() as u64;
                spots.push((seen + fog + d * 4, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(6) {
            self.army.swept.insert(tile, turn.now + 120 * turn.hz);
            if !world.land_known(from) {
                return Some(self.standable(world, tile));
            }
            if world.land_reachable(from, tile) && !self.bad_goals.contains_key(&tile) {
                return Some(self.standable(world, tile));
            }
            if let Some(edge) = world.land_frontier(from, tile)
                && !near(edge, from, 3)
                && !self.bad_goals.contains_key(&edge)
            {
                return Some(self.standable(world, edge));
            }
        }
        None
    }

    /// The Scout circles the town for sheep, then rides to where enemies are likely.
    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord) {
        let world = turn.world;
        // Some civilisations use a different roster kind for their starting scout.
        let scout_kind = world
            .civilisation()
            .map(|c| c.starting_scout())
            .unwrap_or(UnitKind::Scout);
        let scout = world
            .my_units(Some(scout_kind))
            .into_iter()
            .next()
            .or_else(|| world.my_units(Some(UnitKind::Scout)).into_iter().next());
        let Some(scout) = scout else {
            return;
        };
        if world.seconds() < 110 {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 3 * turn.hz) {
                let order = Order::AutoScout {
                    unit: scout.id(),
                    enabled: true,
                };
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
        let (w, h) = world.map_size();
        let far = TileCoord::new(w - 1 - home.x, h - 1 - home.y);
        let mut goal = None;
        if self.known.is_empty() && world.visibility(far) == Visibility::Unexplored {
            goal = world
                .land_frontier(at, far)
                .filter(|edge| !near(*edge, at, 3) && !self.bad_goals.contains_key(edge));
        }
        if let Some(to) = goal.or_else(|| self.unseen(turn, at)) {
            self.army.scout_goal = Some((to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles. Look at the front, now and then at home or the Scout.
    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, front: Option<TileCoord>) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.army.looking = (self.army.looking + 1) % 8;
        let hit = self.sheltering
            || (self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz);
        let main = front.unwrap_or(home);
        let scout_kind = turn
            .world
            .civilisation()
            .map(|c| c.starting_scout())
            .unwrap_or(UnitKind::Scout);
        let scouts = turn.world.my_units(Some(scout_kind));
        let generic = turn.world.my_units(Some(UnitKind::Scout));
        let scout = scouts
            .first()
            .or_else(|| generic.first())
            .map(Unit::tile);
        let tile = match self.army.looking {
            0 | 5 => home,
            2 | 4 if hit => home,
            // Until the army marches, the Scout's finds matter more than the quiet town.
            4..=6 if front.is_none() && !hit && turn.world.seconds() > 110 => {
                scout.unwrap_or(main)
            }
            3 | 7 if !hit && turn.world.seconds() > 110 => scout.unwrap_or(main),
            _ => main,
        };
        turn.orders.focus_view(Some(tile));
    }
}
