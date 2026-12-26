//! The swarm: a guard answers raids, everything else goes at the nearest realm, Town Centers
//! first, and whoever is trained later walks after it. Up to two hosts.
use super::{Ai, Ask, Known, Turn, dangerous, gap, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, Visibility,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: UnitKind,
    pub siege: bool,
    pub naval: bool,
    pub ranged: bool,
    pub rider: bool,
    pub worth: f64,
}

#[derive(Default)]
struct Host {
    front: BTreeSet<EntityId>,
    victim: Option<u64>,
    /// The target, the best distance to it so far, and since when.
    anchor: Option<(EntityId, i64, u64)>,
    place: Option<TileCoord>,
}

#[derive(Default)]
pub struct War {
    hosts: [Host; 2],
    launches: u32,
    rest_until: u64,
    feared: BTreeMap<u64, u64>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    spy: Option<EntityId>,
    spy_goal: Option<(TileCoord, u64)>,
    pub no_auto: bool,
    /// Enemy Villagers seen lately: where and when.
    prey: BTreeMap<EntityId, (TileCoord, u64)>,
    /// Enemy soldiers seen lately: whose, when, worth, rider.
    foes: BTreeMap<EntityId, (u64, u64, f64, bool)>,
    profiles: BTreeMap<u16, Profile>,
    looking: usize,
}

impl War {
    pub fn describe(&self) -> String {
        format!(
            "launches {} hosts {}@{:?} {}@{:?}",
            self.launches,
            self.hosts[0].front.len(),
            self.hosts[0].place,
            self.hosts[1].front.len(),
            self.hosts[1].place,
        )
    }

    pub fn spearhead(&self) -> Option<TileCoord> {
        self.hosts
            .iter()
            .filter(|h| h.front.len() >= 12)
            .max_by_key(|h| h.front.len())
            .and_then(|h| h.place)
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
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
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            let edge = if p.siege {
                0.3
            } else if rider && price > 90 {
                1.6
            } else {
                1.0
            };
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
                ranged: p.range >= 3,
                rider,
                worth: if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 },
            }
        })
    }

    fn worth(&mut self, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.profile(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
    }

    pub fn foe_riders(&self) -> usize {
        self.war.foes.values().filter(|f| f.3).count()
    }

    pub fn foe_strength(&self, owner: Option<u64>) -> f64 {
        let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
        for (who, _, worth, _) in self.war.foes.values() {
            *sums.entry(*who).or_default() += worth;
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let scout_kind = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military() || u.kind() == scout_kind)
            .collect();
        soldiers.retain(|u| !self.profile(u.kind()).naval);
        if world.seconds() < 60 && self.war.spy.is_none() {
            self.war.spy = soldiers.iter().find(|u| u.kind() == scout_kind).map(Unit::id);
        }
        let mut spy = soldiers.iter().find(|u| Some(u.id()) == self.war.spy).copied();
        if spy.is_none() && soldiers.len() >= 12 && self.known.len() < 80 {
            spy = soldiers.iter().find(|u| !self.profile(u.kind()).siege).copied();
            self.war.spy = spy.map(|u| u.id());
        }
        soldiers.retain(|u| Some(u.id()) != self.war.spy && u.kind() != UnitKind::Scout);
        let mut enemies = world.visible_enemies();
        enemies.retain(|e| !self.profile(e.kind()).naval);

        for e in &enemies {
            let owner = self.owner_index(e.owner());
            if e.kind() == UnitKind::Villager {
                self.war.prey.insert(e.id(), (e.tile(), turn.now));
            } else if dangerous(world, e) {
                let p = self.profile(e.kind());
                self.war.foes.insert(e.id(), (owner, turn.now, p.worth, p.rider));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = std::mem::take(&mut self.fallen);
        self.war.foes.retain(|id, f| now < f.1 + 240 * hz && !dead.contains(id));
        self.war.prey.retain(|id, (tile, at)| {
            now < *at + 150 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
        if let Some(spy) = spy {
            self.scout(turn, home, spy);
        }

        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.feared.retain(|_, until| *until > now);
        for host in &mut self.war.hosts {
            host.front.retain(|id| alive.contains(id));
        }
        let mut reserve: Vec<Unit> = soldiers
            .iter()
            .filter(|u| !self.war.hosts.iter().any(|h| h.front.contains(&u.id())))
            .copied()
            .collect();

        // --- Raids: whoever is near any of my buildings gets fought by whoever is near enough.
        let holdings: Vec<TileCoord> =
            world.my_buildings(None).iter().map(|b| b.center()).collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| {
                near(e.tile(), home, 24) || holdings.iter().any(|t| near(e.tile(), *t, 10))
            })
            .take(100)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| dangerous(world, e)).copied().collect();
        let danger = self.worth(&armed);
        let raid = if armed.is_empty() { None } else { Some(mean(&armed)) };
        if let Some(raid) = raid {
            // A big raid on a town calls the nearest host's men back.
            if danger > 8.0 && self.worth(&reserve) < danger && self.due("relieve", now, 20 * hz) {
                let mut need = danger * 1.3 - self.worth(&reserve);
                for i in 0..2 {
                    let mut back: Vec<Unit> = soldiers
                        .iter()
                        .filter(|u| {
                            self.war.hosts[i].front.contains(&u.id()) && near(u.tile(), raid, 80)
                        })
                        .copied()
                        .collect();
                    back.sort_by_key(|u| (distance_squared(u.tile(), raid), u.id()));
                    for u in back {
                        if need <= 0.0 {
                            break;
                        }
                        need -= self.profile(u.kind()).worth;
                        self.war.hosts[i].front.remove(&u.id());
                        self.war.sent.remove(&u.id());
                        reserve.push(u);
                    }
                }
            }
        }
        let post = match raid {
            Some(at) => at,
            None => {
                let buildings = world.my_buildings(None);
                let front = self.front(home, &buildings);
                toward(front, self.goal(front).unwrap_or(home), 8)
            }
        };
        if !reserve.is_empty() {
            let weak = danger > self.worth(&reserve) * 1.3;
            let engaged = if raiders.is_empty() {
                BTreeSet::new()
            } else {
                self.fight(turn, &reserve, &raiders, 18)
            };
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            // Too few: wait under the nearest roof.
            let post = if weak {
                holdings
                    .iter()
                    .copied()
                    .min_by_key(|h| (distance_squared(*h, post), *h))
                    .unwrap_or(home)
            } else {
                post
            };
            let to = self.standable(world, post);
            self.march(turn, &free, to, 7, !weak);
        }

        // --- Launch and reinforce.
        let advanced = world.economy().map(|e| e.age()).is_some_and(|a| a >= Age::Castle);
        let ready = now >= self.war.rest_until && danger < 6.0;
        let guard = self.worth(&reserve);
        for i in 0..2 {
            let marching = !self.war.hosts[i].front.is_empty();
            let other = &self.war.hosts[1 - i];
            if i == 1 && !marching && other.front.len() < 90 {
                continue;
            }
            let taken: Vec<u64> = other.victim.into_iter().collect();
            if !marching {
                if !ready {
                    continue;
                }
                let Some(victim) = self.next_victim(turn, home, &taken) else { continue };
                let foe = self.foe_strength(Some(victim));
                let need = if advanced {
                    22.0 + 8.0 * f64::from(self.war.launches.min(6))
                } else {
                    11.0
                };
                let close = advanced
                    || self.known.values().any(|k| k.owner == victim && near(k.center(), home, 110));
                if close && guard > need && guard > 0.9 * foe {
                    let stay = (reserve.len() / 8).clamp(2, 20);
                    reserve.sort_by_key(|u| (distance_squared(u.tile(), home), u.id()));
                    let go: BTreeSet<EntityId> = reserve.iter().skip(stay).map(Unit::id).collect();
                    reserve.retain(|u| !go.contains(&u.id()));
                    eprintln!("{}s host {i} marches with {} at {victim}", world.seconds(), go.len());
                    self.war.launches += 1;
                    self.war.hosts[i] =
                        Host { front: go, victim: Some(victim), anchor: None, place: Some(home) };
                }
            } else if ready {
                let stay = if advanced { (soldiers.len() / 10).clamp(4, 20) } else { 2 };
                let company = if advanced { 10 } else { 4 };
                if reserve.len() >= stay + company {
                    let go: Vec<EntityId> = reserve.iter().skip(stay).map(Unit::id).collect();
                    reserve.retain(|u| !go.contains(&u.id()));
                    self.war.hosts[i].front.extend(go);
                }
            }
        }
        for i in 0..2 {
            let front: Vec<Unit> = soldiers
                .iter()
                .filter(|u| self.war.hosts[i].front.contains(&u.id()))
                .copied()
                .collect();
            if !front.is_empty() {
                let mut host = std::mem::take(&mut self.war.hosts[i]);
                let others: Vec<u64> = self.war.hosts[1 - i].victim.into_iter().collect();
                self.campaign(turn, home, &mut host, &others, &front, &enemies, advanced);
                self.war.hosts[i] = host;
            }
        }
        self.look(turn, home, spy.map(|u| u.tile()), raid);
    }

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    fn next_victim(&self, turn: &Turn<'_>, from: TileCoord, taken: &[u64]) -> Option<u64> {
        let mut heads: BTreeMap<u64, f64> = BTreeMap::new();
        for (id, k) in &self.known {
            if harmless(k.kind) || self.bad_targets.contains_key(id) {
                continue;
            }
            // Realms with a Town Center or Barracks first.
            let bonus = if matches!(k.kind, B::TownCenter | B::Barracks) { 0.0 } else { 40.0 };
            let score = gap(k.center(), from) + bonus;
            let entry = heads.entry(k.owner).or_insert(score);
            *entry = entry.min(score);
        }
        heads
            .into_iter()
            .map(|(owner, near_by)| {
                let mut score = near_by + (self.foe_strength(Some(owner)) * 0.5).min(90.0);
                if self.war.feared.get(&owner).is_some_and(|until| *until > turn.now) {
                    score += 200.0;
                }
                if taken.contains(&owner) {
                    score += 300.0;
                }
                (score, owner)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner)
    }

    #[allow(clippy::too_many_arguments)]
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        host: &mut Host,
        others: &[u64],
        front: &[Unit],
        enemies: &[Unit],
        advanced: bool,
    ) {
        let world = turn.world;
        let lives = host.victim.is_some_and(|v| {
            self.known
                .iter()
                .any(|(id, k)| k.owner == v && !harmless(k.kind) && !self.bad_targets.contains_key(id))
        });
        if !lives {
            host.victim = self.next_victim(turn, mean(front), others);
            host.anchor = None;
        }
        // The body: the soldier with most company, and all near him.
        let spread = (13 + ((front.len() as f64).sqrt() * 0.9) as i32).max(18);
        let step = front.len().div_ceil(50).max(1);
        let sample: Vec<TileCoord> = front.iter().step_by(step).map(Unit::tile).collect();
        let aim = self.goal(mean(front)).unwrap_or(home);
        let leader = front
            .iter()
            .step_by(step)
            .max_by_key(|u| {
                let company = sample.iter().filter(|o| near(**o, u.tile(), spread * 2 / 3)).count();
                (company, -distance_squared(u.tile(), aim), u.id())
            })
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, spread));
        let middle = mean(&group);
        let center = group
            .iter()
            .min_by_key(|u| (distance_squared(middle, u.tile()), u.id()))
            .map_or(leader, Unit::tile);
        host.place = Some(center);

        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, spread + 1)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = self.worth(&armed);
        let ours = self.worth(&group);
        let tail = self.worth(&late);
        if front.len() < if advanced { 6 } else { 3 }
            || (theirs > 6.0 && ours + tail * 0.5 < 0.65 * theirs)
        {
            eprintln!("{}s retreat, {ours:.0} against {theirs:.0}", world.seconds());
            if let Some(victim) = host.victim.take() {
                self.war.feared.insert(victim, turn.now + 300 * turn.hz);
            }
            host.front.clear();
            host.place = None;
            for u in front {
                self.war.sent.remove(&u.id());
            }
            self.war.rest_until = turn.now + 30 * turn.hz;
            let post = self.standable(world, toward(home, center, 7));
            self.march(turn, front, post, 5, false);
            return;
        }

        let engaged = self.fight(turn, &group, &close, 12);
        let free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        let strong = advanced && group.len() >= 25 || group.len() >= 40;
        // Town Centers first: a realm that loses its last one with few men left is ours whole.
        let forts: Vec<TileCoord> = if strong {
            Vec::new()
        } else {
            self.known
                .values()
                .filter(|k| matches!(k.kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep))
                .map(Known::center)
                .collect()
        };
        let target = self
            .known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == host.victim
                    && !harmless(k.kind)
                    && !self.bad_targets.contains_key(id)
                    && !forts.iter().any(|f| near(*f, k.center(), 11))
            })
            .min_by_key(|(id, k)| {
                let score = gap(k.center(), center) as i64
                    + match k.kind {
                        B::TownCenter => -25,
                        B::Castle => 20,
                        B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -6,
                        B::House => 50,
                        B::LumberCamp | B::MiningCamp | B::Mill => 10,
                        _ => 25,
                    };
                (score, **id)
            })
            .map(|(id, k)| (*id, *k));

        // Stragglers walk to the body.
        if !late.is_empty() {
            let meet = self.standable(world, center);
            self.march(turn, &late, meet, 6, true);
        }
        let prey = self
            .war
            .prey
            .values()
            .filter(|(t, _)| near(*t, center, if target.is_some() { 14 } else { 60 }))
            .map(|(t, _)| *t)
            .min_by_key(|t| (distance_squared(*t, center), *t));
        let Some((id, k)) = target else {
            // Nothing left to see of anybody: hunt, or go and look.
            let lurk = self.goal(center).map(|town| toward(town, center, 14));
            let to = prey.or(lurk).or_else(|| self.unseen(turn, center));
            if let Some(to) = to {
                let to = self.standable(world, to);
                let to = self.reach(turn, center, to);
                self.march(turn, &free, to, 3, true);
            }
            return;
        };
        // No progress toward the same building for two minutes: leave it.
        let distance = gap(center, k.center()) as i64;
        match host.anchor {
            Some((last, best, since)) if last == id && distance + 3 >= best && engaged.is_empty() => {
                if turn.now > since + if distance < 9 { 220 } else { 140 } * turn.hz {
                    self.bad_targets.insert(id, turn.now + 240 * turn.hz);
                    host.anchor = None;
                }
            }
            _ => host.anchor = Some((id, distance, turn.now)),
        }
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(k.center(), center, 18) {
            let mut hands = Vec::new();
            for u in &free {
                if u.state.attack_target != Some(id) && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                {
                    hands.push(u.id());
                }
            }
            self.strike(turn, hands, id, true);
            return;
        }
        let leg = if late.len() * 2 > front.len() {
            center
        } else if gap(center, k.center()) > 34.0 {
            toward(center, k.center(), 24)
        } else {
            let side = k.area.width().max(k.area.height()) / 2 + 3;
            toward(k.center(), center, side)
        };
        let leg = self.standable(world, leg);
        let post = self.standable(world, k.center());
        let leg = if world.land_known(center)
            && !world.land_reachable(center, leg)
            && world.land_reachable(center, post)
        {
            post
        } else {
            self.reach(turn, center, leg)
        };
        if world.land_known(center) && !world.land_reachable(center, post) {
            self.bridge(turn, center, k.center());
        }
        self.march(turn, &free, leg, 3, true);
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

    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        for part in units.chunks(40) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Gives every soldier a unit to strike at; spears take riders, nobody crowds one victim.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let mut targets: Vec<(Unit, f64, f64)> = Vec::new();
        for e in enemies {
            if targets.len() >= 70 {
                break;
            }
            if self.bad_targets.contains_key(&e.id()) {
                continue;
            }
            let p = self.profile(e.kind());
            let hurt = -2.0 * f64::from(1.0 - e.health());
            let (sword, spear) = if !e.is_military() {
                if e.kind() == UnitKind::Villager { (-2.0, -2.0) } else { (4.0, 4.0) }
            } else if p.rider {
                (-3.0, -9.0)
            } else if p.siege || p.ranged {
                (-5.0, -4.0)
            } else if p.line == UnitKind::Spearman {
                (-7.0, -4.0)
            } else {
                (-5.0, -4.0)
            };
            targets.push((*e, sword + hurt, spear + hurt));
        }
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            let p = self.profile(u.kind());
            if p.siege {
                continue;
            }
            let spears = p.line == UnitKind::Spearman;
            let best = targets
                .iter()
                .filter(|(e, _, _)| near(e.tile(), u.tile(), reach))
                .map(|(e, sword, spear)| {
                    let mut s = gap(e.tile(), u.tile()) + if spears { *spear } else { *sword };
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    if load.get(&e.id()).copied().unwrap_or(0) >= 4 {
                        s += 4.5;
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
        for (target, units) in volleys.into_iter().take(12) {
            self.strike(turn, units, target, false);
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

    /// Group orders for everyone who is not there and not on the way.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let wait = if u.idle() { 4 } else { 14 };
            let same = self.war.sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 5) && turn.now < at + wait * turn.hz
            });
            if !same {
                let siege = self.profile(u.kind()).siege;
                let cell = (siege, u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values().take(8) {
            for id in &units {
                self.war.sent.insert(*id, (to, turn.now));
            }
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

    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if turn.bank.wood < 25 || turn.bank.stone < 5 || !self.due("bridge", turn.now, 20 * turn.hz) {
            return;
        }
        let world = turn.world;
        let mut hands: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
        let span = world.my_buildings(Some(B::Bridge)).into_iter().find(|b| !b.complete());
        if let Some(span) = span {
            hands.sort_by_key(|v| (distance_squared(v.tile(), span.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(6).map(Unit::id).collect();
            if !builders.is_empty() {
                self.send(turn, Order::Construct { builders, building: span.id() }, Ask::Other);
            }
            return;
        }
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let Some((from, to)) =
            world.find_bridge_site(bank, goal).or_else(|| world.find_bridge_site(at, goal))
        else {
            return;
        };
        if self.bad_sites.contains_key(&from) {
            return;
        }
        hands.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        hands.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(5).map(Unit::id).collect();
        if !builders.is_empty() {
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
        }
    }

    /// A reachable place to look at next; it is marked as looked at.
    fn unseen(&mut self, turn: &Turn<'_>, from: TileCoord) -> Option<TileCoord> {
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
                let close = if near(tile, home, 40) { 200 } else { 0 };
                spots.push((seen + fog + close + gap(tile, from) as u64 * 4, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(6) {
            let spot = self.standable(world, tile);
            if !world.land_known(from) || world.land_reachable(from, spot) {
                // Held while someone walks there.
                if near(spot, from, 8) {
                    self.war.swept.insert(tile, turn.now + 300 * turn.hz);
                    continue;
                }
                return Some(spot);
            }
            self.war.swept.insert(tile, turn.now + 600 * turn.hz);
            if let Some(edge) = world.land_frontier(from, tile)
                && !near(edge, from, 4)
            {
                return Some(self.standable(world, edge));
            }
        }
        None
    }

    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, scout: Unit) {
        let world = turn.world;
        if world.seconds() < 150 && !self.war.no_auto {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 3 * turn.hz) {
                let order = Order::AutoScout { unit: scout.id(), enabled: true };
                self.send(turn, order, Ask::Scout);
            }
            return;
        }
        let at = scout.tile();
        let arrived = self
            .war
            .spy_goal
            .is_none_or(|(goal, until)| near(goal, at, 5) || turn.now > until);
        if !(arrived || scout.idle()) || !self.due("ride", turn.now, 2 * turn.hz) {
            return;
        }
        let (w, h) = world.map_size();
        let goal = if world.seconds() < 150 {
            // Round the town for sheep.
            let turns = (world.seconds() / 12) as f64 * std::f64::consts::FRAC_PI_4;
            Some(TileCoord::new(
                (home.x + (turns.cos() * 18.0) as i32).clamp(3, w - 4),
                (home.y + (turns.sin() * 18.0) as i32).clamp(3, h - 4),
            ))
        } else {
            self.unseen(turn, at)
        };
        if let Some(goal) = goal {
            let to = self.standable(world, goal);
            self.war.spy_goal = Some((to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles: the hosts in turn, home often, the rider otherwise.
    fn look(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        spy: Option<TileCoord>,
        raid: Option<TileCoord>,
    ) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking += 1;
        let slot = self.war.looking % 6;
        let fields: Vec<TileCoord> = self.war.hosts.iter().filter_map(|h| h.place).collect();
        let tile = if slot == 0 {
            raid.unwrap_or(home)
        } else if slot < 4 && !fields.is_empty() {
            fields[slot % fields.len()]
        } else if slot % 2 == 0 {
            raid.unwrap_or(home)
        } else if turn.world.seconds() <= 100 {
            home
        } else {
            spy.unwrap_or(home)
        };
        turn.orders.focus_view(Some(tile));
    }
}
