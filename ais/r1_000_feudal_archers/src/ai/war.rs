//! The war: one victim at a time. Too weak for his Town Center the army circles it out of reach
//! and shoots whoever comes out to work; with rams it walks in, and it leaves when he is gone.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    BuildingKind, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask, Visibility,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Tiles from the middle of a Town Center or Castle that its arrows cover, with room to spare.
const ARROWS: i32 = 10;
/// Units in one group order.
const CHUNK: usize = 40;

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: UnitKind,
    pub range: u8,
    pub siege: bool,
    pub worth: f64,
}

#[derive(Default)]
pub struct War {
    front: BTreeSet<EntityId>,
    victim: Option<u64>,
    fallen: u32,
    target: Option<EntityId>,
    launches: u32,
    retreat_until: u64,
    /// Where each soldier was last sent, and when.
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// Enemy Villagers: where and when last seen.
    prey: BTreeMap<EntityId, (TileCoord, u64)>,
    scout_goal: Option<(TileCoord, u64)>,
    /// The soldier who scouts in the dead Scout's place.
    spy: Option<EntityId>,
    looking: u8,
    anchor: Option<(TileCoord, u64)>,
    profiles: BTreeMap<u16, Profile>,
    mood: &'static str,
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
}

/// How a group walks: join (fight on the way), advance (leave fighters alone), flee.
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

fn fort(kind: BuildingKind) -> bool {
    matches!(
        kind,
        BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::GuardTower | BuildingKind::Keep
    )
}

fn mean(units: &[Unit]) -> TileCoord {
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
            Profile {
                line: p.line,
                range: p.range,
                siege: p.siege,
                worth: if price > 0 { f64::from(price) / 70.0 } else { 1.0 },
            }
        })
    }

    fn worth(&mut self, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.profile(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military())
            .collect();
        let enemies = world.visible_enemies();
        self.watch_prey(turn, &soldiers, &enemies);
        self.scout(turn, home, &soldiers);
        soldiers.retain(|u| Some(u.id()) != self.war.spy);

        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.front.retain(|id| alive.contains(id));
        self.war.sent.retain(|id, _| alive.contains(id));
        let (front, reserve): (Vec<Unit>, Vec<Unit>) = soldiers
            .iter()
            .partition(|u| self.war.front.contains(&u.id()));

        // --- Home: the reserve fights whoever comes, otherwise waits on the enemy's side.
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 28))
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| e.is_military()).copied().collect();
        let danger = self.worth(&armed);
        let guard = self.worth(&reserve);
        let recall = if danger > 8.0 { 140 } else { 60 };
        if danger > guard + 3.0 && !front.is_empty() && near(mean(&front), home, recall) {
            self.war.front.clear();
            self.war.sent.clear();
            self.war.mood = "recalled";
            return;
        }
        if !raiders.is_empty() && !reserve.is_empty() {
            self.fight(turn, &reserve, &raiders, &[], 30);
        } else {
            let to = self.goal(home).unwrap_or(home);
            let post = self.standable(world, toward(home, to, 9));
            self.march(turn, &reserve, post, 6, Pace::Join);
        }

        // --- Launch and reinforce.
        if front.is_empty() {
            let first = if self.known.is_empty() { 14 } else { 8 + 3 * self.war.launches.min(5) as usize };
            if reserve.len() >= first && turn.now >= self.war.retreat_until && danger < 1.0 {
                self.war.launches += 1;
                self.war.front = reserve.iter().map(|u| u.id()).collect();
                self.war.anchor = None;
                eprintln!("{}s march with {}", world.seconds(), reserve.len());
            }
            self.look(turn, home, None);
            return;
        }
        if reserve.len() >= 5 && danger < 1.0 {
            self.war.front.extend(reserve.iter().map(|u| u.id()));
        }
        let place = self.campaign(turn, home, &front, &enemies);
        self.look(turn, home, Some(place));
    }

    fn watch_prey(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies.iter().filter(|e| e.kind() == UnitKind::Villager) {
            self.war.prey.insert(e.id(), (e.tile(), turn.now));
        }
        let (now, hz) = (turn.now, turn.hz);
        self.war.prey.retain(|_, (tile, at)| {
            now < *at + 100 * hz
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
    }

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// The realm under attack: the nearest, and then that one until nothing of it is known.
    fn pick_victim(&mut self, from: TileCoord, home: TileCoord) {
        let lives = |ai: &Ai, owner: u64| {
            ai.known.iter().any(|(id, k)| {
                k.owner == owner && !harmless(k.kind) && !ai.bad_target(*id)
            })
        };
        if let Some(victim) = self.war.victim {
            if lives(self, victim) {
                return;
            }
            self.war.fallen += 1;
            self.war.victim = None;
            eprintln!("victim {victim} has nothing left that is known");
        }
        self.war.victim = self
            .known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| (gap(k.center(), from) + 0.4 * gap(k.center(), home), k.owner))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner);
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
        self.pick_victim(mean(front), home);
        let aim = self
            .war
            .target
            .and_then(|id| self.known.get(&id))
            .map(Known::center)
            .or_else(|| self.goal(mean(front)))
            .unwrap_or(mean(front));
        // The head is the soldier with most company near him, closest to the aim.
        let leader = front
            .iter()
            .filter(|u| front.iter().filter(|o| near(o.tile(), u.tile(), 10)).count() * 4 >= front.len())
            .chain(front.iter())
            .min_by_key(|u| {
                let lonely = front.iter().filter(|o| near(o.tile(), u.tile(), 10)).count() * 4 < front.len();
                (lonely, distance_squared(u.tile(), aim), u.id())
            })
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, 15));
        let center = mean(&group);
        let (mut rams, mut swords) = (0, 0);
        for u in &group {
            let p = self.profile(u.kind());
            rams += usize::from(p.siege);
            swords += usize::from(p.line == UnitKind::Militia);
        }
        let strong = (rams >= 2 && group.len() >= 16)
            || (group.len() >= 45 && swords >= 12)
            || group.len() >= 60;

        // Count both sides before standing and fighting.
        let close: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), center, 18))
            .copied()
            .collect();
        let forts: Vec<Known> = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.center(), center, 34))
            .copied()
            .collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let under = forts.iter().filter(|k| near(k.center(), center, 8)).count() as f64;
        let theirs = self.worth(&armed) + 5.0 * under;
        let ours = self.worth(&group);
        let beaten = theirs > 2.5 && ours < 0.65 * theirs;
        if beaten && group.len() * 2 < front.len() {
            let body = self.standable(world, mean(&late));
            self.march(turn, &group, body, 4, Pace::Flee);
            self.war.mood = "falling back";
            return center;
        }
        if beaten || front.len() < 4 {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
            self.war.front.clear();
            self.war.sent.clear();
            self.war.retreat_until = turn.now + 25 * turn.hz;
            let post = self.standable(world, toward(home, center, 7));
            self.march(turn, front, post, 5, Pace::Flee);
            self.war.mood = "retreat";
            return center;
        }

        // Too few for a siege: nobody stays under the arrows.
        let avoid: &[Known] = if strong { &[] } else { &forts };
        let mut burnt = BTreeSet::new();
        if let Some(k) = avoid
            .iter()
            .min_by_key(|k| distance_squared(k.center(), center))
        {
            let hot: Vec<Unit> = group
                .iter()
                .filter(|u| near(u.tile(), k.center(), ARROWS - 2))
                .copied()
                .collect();
            if !hot.is_empty() {
                burnt.extend(hot.iter().map(|u| u.id()));
                let out = self.standable(world, toward(k.center(), center, ARROWS + 3));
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
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 6, Pace::Join);

        // --- Where next.
        let mut target = self.choose(center, strong);
        let quiet = engaged.is_empty();
        if let Some((id, _)) = target
            && self.stuck(turn.now, turn.hz, center, !quiet)
        {
            self.bad_targets.insert(id, turn.now + 90 * turn.hz);
            target = self.choose(center, strong);
        }
        self.war.target = target.map(|(id, _)| id);
        let covered = |ai: &Ai, tile: TileCoord| {
            ai.known
                .values()
                .any(|k| fort(k.kind) && near(k.center(), tile, ARROWS))
        };
        if !strong {
            // Workers out of the arrows' reach come first: that is the war in the Feudal Age.
            let game = self
                .war
                .prey
                .values()
                .map(|(tile, _)| *tile)
                .filter(|t| near(*t, center, 45) && !covered(self, *t))
                .min_by_key(|t| (distance_squared(*t, center), *t));
            if let Some(tile) = game {
                let to = self.reach(turn, center, tile);
                self.march(turn, &free, to, 3, Pace::Advance);
                self.war.mood = "hunting";
                return center;
            }
        }
        if let Some((id, k)) = target {
            self.war.mood = if strong { "siege" } else { "razing" };
            let shown = world.building(id).is_some_and(|b| b.visible);
            if shown && near(k.center(), center, 17) {
                let mut hands = Vec::new();
                for u in &free {
                    if u.state.attack_target != Some(id)
                        && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                    {
                        hands.push(u.id());
                    }
                }
                self.strike(turn, hands, id, true);
            } else {
                let side = k.area.width().max(k.area.height()) / 2 + 3;
                let stop = self.standable(world, toward(k.center(), center, side));
                let to = self.reach(turn, center, stop);
                self.march(turn, &free, to, 3, Pace::Advance);
            }
            return center;
        }
        // Everything left stands under arrows: circle it, so that no wood line is ever safe.
        let den = self
            .known
            .values()
            .filter(|k| Some(k.owner) == self.war.victim && fort(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, center), *c));
        if let Some(den) = den {
            let step = (turn.now / (35 * turn.hz)) % 8;
            let mut post = None;
            for skip in 0..8 {
                let angle = ((step + skip) % 8) as f64 * std::f64::consts::FRAC_PI_4;
                let at = TileCoord::new(
                    den.x + (angle.cos() * f64::from(ARROWS + 4)).round() as i32,
                    den.y + (angle.sin() * f64::from(ARROWS + 4)).round() as i32,
                );
                let at = self.standable(world, at);
                if !world.land_known(center) || world.land_reachable(center, at) {
                    post = Some(at);
                    break;
                }
            }
            let to = post.unwrap_or_else(|| self.reach(turn, center, den));
            self.march(turn, &free, to, 4, Pace::Advance);
            self.war.mood = "circling";
            return center;
        }
        self.war.mood = "searching";
        self.sweep(turn, &free);
        center
    }

    /// `to` itself, or as near as the known ground allows.
    fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord) -> TileCoord {
        let world = turn.world;
        let to = self.standable(world, to);
        if world.land_known(from)
            && !world.land_reachable(from, to)
            && let Some(edge) = world.land_frontier(from, to)
        {
            return edge;
        }
        to
    }

    /// The victim's next building: near first, trainers before houses, forts only in strength.
    fn choose(&self, from: TileCoord, strong: bool) -> Option<(EntityId, Known)> {
        let shooters: Vec<TileCoord> = self
            .known
            .values()
            .filter(|k| fort(k.kind))
            .map(Known::center)
            .collect();
        self.known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == self.war.victim && !harmless(k.kind) && !self.bad_target(**id)
            })
            .filter(|(_, k)| strong || !shooters.iter().any(|s| near(*s, k.center(), ARROWS + 1)))
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) as i64;
                score += match k.kind {
                    BuildingKind::TownCenter => -16,
                    BuildingKind::LumberCamp | BuildingKind::MiningCamp | BuildingKind::Mill => 0,
                    BuildingKind::Castle => 25,
                    BuildingKind::House => 14,
                    BuildingKind::Barracks
                    | BuildingKind::ArcheryRange
                    | BuildingKind::Stable
                    | BuildingKind::SiegeWorkshop => 2,
                    _ => 8,
                };
                if self.war.target == Some(**id) {
                    score -= 8;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    /// Group orders to attack one target.
    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection {
                units: part.to_vec(),
                target,
            };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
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
        let targets: Vec<Unit> = enemies
            .iter()
            .filter(|e| {
                !self.bad_target(e.id())
                    && !avoid.iter().any(|k| near(k.center(), e.tile(), ARROWS - 1))
            })
            .copied()
            .collect();
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        let mut steps = 0;
        for u in group {
            let profile = self.profile(u.kind());
            if profile.siege {
                continue;
            }
            let ranged = profile.range > 0;
            // A wounded archer steps away from a blade; the others keep shooting.
            if ranged && u.health() < 0.55 && steps < 12 {
                let blade = targets.iter().find(|e| {
                    e.is_military()
                        && near(e.tile(), u.tile(), 2)
                        && self.war.profiles.get(&(e.kind() as u16)).is_none_or(|p| p.range == 0)
                });
                if let Some(blade) = blade.copied()
                    && self.fresh(u, blade.tile(), turn.now, 2 * turn.hz)
                {
                    let (at, from) = (u.tile(), blade.tile());
                    let away = TileCoord::new(2 * at.x - from.x, 2 * at.y - from.y);
                    let to = self.standable(turn.world, toward(at, away, 4));
                    self.send(turn, Order::Move { unit: u.id(), to }, Ask::Other("step back"));
                    engaged.insert(u.id());
                    steps += 1;
                    continue;
                }
            }
            let best = targets
                .iter()
                .filter(|e| near(e.tile(), u.tile(), reach))
                .map(|e| {
                    let mut s = gap(e.tile(), u.tile()) - 2.0 * f64::from(1.0 - e.health());
                    if e.is_military() {
                        s -= 4.0;
                    } else if e.kind() == UnitKind::Villager {
                        s -= 3.0;
                    } else {
                        s += 4.0;
                    }
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    // Spread the volleys: more arrows than hit points are wasted.
                    let arrows = load.get(&e.id()).copied().unwrap_or(0);
                    if arrows * 4 > u32::from(e.state.hp) {
                        s += 3.0;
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
        for (target, units) in volleys {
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
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, pace: Pace) {
        let mut parties: BTreeMap<(i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            let fighting = u.state.task == UnitTask::Attacking && pace == Pace::Advance;
            if near(u.tile(), to, slack) || fighting {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self
                .war
                .sent
                .get(&u.id())
                .is_some_and(|(goal, at)| near(*goal, to, 5) && turn.now < at + wait * turn.hz);
            if !same {
                self.war.sent.insert(u.id(), (to, turn.now));
                let cell = (u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values() {
            let order = Order::FormationMove {
                units,
                formation: Formation::Line,
                to,
                queued: false,
                attack_move: pace != Pace::Flee,
            };
            self.send(turn, order, Ask::Goal(to));
        }
    }

    fn stuck(&mut self, now: u64, hz: u64, at: TileCoord, fighting: bool) -> bool {
        match self.war.anchor {
            Some((tile, since)) if near(tile, at, 4) && !fighting => {
                let late = now > since + 90 * hz;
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

    /// Nothing left to attack: squads look at the ground nobody has seen for longest.
    fn sweep(&mut self, turn: &mut Turn<'_>, units: &[Unit]) {
        if units.is_empty() || !self.due("sweep", turn.now, 2 * turn.hz) {
            return;
        }
        // Before the first enemy is found the army stays in one piece.
        let first = self.war.fallen == 0;
        let squads = if first { 1 } else { (units.len() / 5).clamp(1, 6) };
        for squad in units.chunks(units.len().div_ceil(squads)) {
            let idle = squad.iter().filter(|u| u.idle()).count();
            if idle * 2 < squad.len() {
                continue;
            }
            if let Some(to) = self.unseen(turn, squad[0].tile()) {
                for u in squad {
                    self.war.sent.remove(&u.id());
                }
                self.march(turn, squad, to, 2, Pace::Advance);
            }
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
                // Nobody starts next door.
                let close = if near(tile, home, 40) { 200 } else { 0 };
                spots.push((seen + fog + close + gap(tile, from) as u64 * 4, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(6) {
            self.war.swept.insert(tile, turn.now + 120 * turn.hz);
            if !world.land_known(from) {
                return Some(self.standable(world, tile));
            }
            if world.land_reachable(from, tile) && !self.bad_goals.contains_key(&tile) {
                return Some(tile);
            }
            if let Some(edge) = world.land_frontier(from, tile)
                && !near(edge, from, 3)
                && !self.bad_goals.contains_key(&edge)
            {
                return Some(edge);
            }
        }
        None
    }

    /// The Scout circles the town for sheep, then rides to where enemies are likely.
    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, soldiers: &[Unit]) {
        let world = turn.world;
        let mut eyes = world.my_units(Some(UnitKind::Scout)).first().copied();
        if eyes.is_none() && self.known.is_empty() && soldiers.len() >= 4 {
            // One soldier takes the dead Scout's place while no enemy is known.
            eyes = soldiers
                .iter()
                .find(|u| Some(u.id()) == self.war.spy)
                .or_else(|| soldiers.iter().find(|u| !self.war.front.contains(&u.id())))
                .copied();
            self.war.spy = eyes.map(|u| u.id());
        } else {
            self.war.spy = None;
        }
        let Some(scout) = eyes else { return };
        if world.seconds() < 100 && scout.kind() == UnitKind::Scout {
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
        // It keeps away from Town Centers and soldiers it has seen.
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
                .filter(|edge| !near(*edge, at, 3) && !self.bad_goals.contains_key(edge));
        }
        if let Some(to) = goal.or_else(|| self.unseen(turn, at)) {
            self.war.scout_goal = Some((to, turn.now + 60 * turn.hz));
            self.war.sent.insert(scout.id(), (to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles: mostly the front, now and then home or the Scout.
    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, front: Option<TileCoord>) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking = (self.war.looking + 1) % 8;
        let hit = self.belled || (self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz);
        let main = front.unwrap_or(home);
        let scout = turn
            .world
            .my_units(Some(UnitKind::Scout))
            .first()
            .map(Unit::tile);
        let late = turn.world.seconds() > 100;
        let tile = match self.war.looking {
            0 | 5 => home,
            2 | 4 if hit => home,
            4..=6 if front.is_none() && !hit && late => scout.unwrap_or(main),
            3 | 7 if !hit && late => scout.unwrap_or(main),
            _ => main,
        };
        turn.orders.focus_view(Some(tile));
    }
}
