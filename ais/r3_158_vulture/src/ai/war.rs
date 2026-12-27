//! The vulture: remember who bleeds, strike the weakest near realm, answer a broken raid with a
//! march on its owner, and finish a victim to its last trainer and Villager.
use super::{Ai, GOAL, FOE, NONE, Out, View, around, fort, gap, key, near, toward, trains};
use aoe_sdk::{
    BuildingKind as B, EntityId, Event, Formation, Order, PlayerId, TileCoord, TileRect, Unit,
    UnitKind as U, Visibility, World, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The traits of a unit kind that matter here, looked up once.
#[derive(Clone, Copy)]
pub struct Trait {
    pub siege: bool,
    pub naval: bool,
    pub rider: bool,
    pub ranged: bool,
    pub worth: f64,
}

#[derive(Clone, Copy)]
struct Known {
    owner: PlayerId,
    kind: B,
    area: TileRect,
}

impl Known {
    fn at(&self) -> TileCoord {
        TileCoord::new((self.area.min.x + self.area.max.x) / 2, (self.area.min.y + self.area.max.y) / 2)
    }
}

#[derive(Clone, Copy)]
struct Seen {
    owner: PlayerId,
    at: TileCoord,
    time: u64,
    worth: f64,
    rider: bool,
}

#[derive(Default)]
pub struct War {
    traits: BTreeMap<u16, Trait>,
    known: BTreeMap<EntityId, Known>,
    /// Where enemy Town Centers fell.
    pub fallen_towns: Vec<TileCoord>,
    soldiers: BTreeMap<EntityId, Seen>,
    people: BTreeMap<EntityId, Seen>,
    /// Enemy losses seen lately: whose, when, worth (a Villager counts as one).
    blood: VecDeque<(PlayerId, u64, f64)>,
    pub rallies: BTreeMap<EntityId, TileCoord>,
    pub spy: Option<EntityId>,
    pub ramless: bool,
    /// The raid at home: strength now, place, time, owner.
    alarm: Option<(f64, TileCoord, u64, PlayerId)>,
    /// The strongest the current raid has been.
    peak: f64,
    /// A raid broke: its owner is owed a visit until then.
    riposte: Option<(PlayerId, u64)>,
    /// Strength of the men at home.
    pub guard: f64,
    victim: Option<PlayerId>,
    host: BTreeSet<EntityId>,
    place: Option<TileCoord>,
    /// Victims that beat us: until when.
    feared: BTreeMap<PlayerId, u64>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    /// Target, best distance, since when.
    anchor: Option<(EntityId, f64, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    scout_goal: Option<(TileCoord, u64)>,
    looks: usize,
}

impl War {
    pub fn of(&mut self, world: &World, kind: U) -> Trait {
        *self.traits.entry(kind as u16).or_insert_with(|| {
            let ours = world.civilisation();
            let p = ours
                .and_then(|c| c.unit_profile(kind))
                .unwrap_or_else(|| rules::unit_profile(kind));
            let c = rules::unit_cost(kind);
            let price = c.food + c.wood + c.gold;
            let rider = rules::unit_counter_bonus(U::Spearman, kind) > 5;
            let ranged = p.range >= 3;
            let edge = if p.siege {
                0.3
            } else if rider && !ranged && price > 90 {
                1.5
            } else {
                1.0
            };
            Trait {
                siege: p.siege,
                naval: p.naval,
                rider,
                ranged,
                worth: if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 },
            }
        })
    }

    pub fn name_scout(&mut self, world: &World, units: &[Unit], now: u64) {
        if now < 90 && self.spy.is_none() {
            let rider = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
            self.spy = units.iter().find(|u| u.kind() == rider).map(Unit::id);
        }
    }

    /// Remembers what the view shows and who has just been hurt.
    pub fn watch(&mut self, v: &View<'_>, mine: &[Unit], events: &[Event]) {
        let now = v.now;
        for e in &v.foes {
            let t = self.of(v.w, e.kind());
            let seen =
                Seen { owner: e.owner(), at: e.tile(), time: now, worth: t.worth, rider: t.rider };
            if e.kind() == U::Villager {
                self.people.insert(e.id(), seen);
            } else if e.is_military() && !(e.state.can_auto_scout && now < 900) {
                self.soldiers.insert(e.id(), seen);
            }
        }
        for event in events {
            match event {
                Event::UnitDied { id, mine: false, owner, kind, .. } => {
                    let worth = if *kind == U::Villager {
                        self.people.remove(id);
                        1.0
                    } else {
                        self.soldiers.remove(id).map_or(1.0, |s| s.worth)
                    };
                    self.blood.push_back((*owner, now, worth));
                }
                Event::BuildingDestroyed { id, mine: false, .. } => self.forget(*id),
                _ => {}
            }
        }
        while self.blood.front().is_some_and(|b| now > b.1 + 240) {
            self.blood.pop_front();
        }
        let near_own =
            |at: TileCoord| mine.iter().step_by(1 + mine.len() / 200).any(|u| near(u.tile(), at, 4));
        self.soldiers.retain(|_, s| now < s.time + 240);
        self.people.retain(|_, s| now < s.time + 200 && (now < s.time + 3 || !near_own(s.at)));
        self.feared.retain(|_, until| *until > now);
        if now % 5 == 0 {
            let mut listed = BTreeSet::new();
            for b in v.w.known_enemy_buildings() {
                listed.insert(b.id());
                let k = Known { owner: b.owner(), kind: b.kind(), area: b.footprint() };
                self.known.insert(b.id(), k);
            }
            let gone: Vec<EntityId> = self
                .known
                .iter()
                .filter(|(id, k)| {
                    !listed.contains(id)
                        && (v.w.building(**id).is_some()
                            || mine.iter().any(|u| near(u.tile(), k.at(), 4)))
                })
                .map(|(id, _)| *id)
                .collect();
            for id in gone {
                self.forget(id);
            }
        }
    }

    fn forget(&mut self, id: EntityId) {
        if let Some(k) = self.known.remove(&id)
            && k.kind == B::TownCenter
        {
            self.fallen_towns.push(k.at());
        }
    }

    pub fn danger(&self, now: u64) -> f64 {
        self.alarm.filter(|a| now < a.2 + 15).map_or(0.0, |a| a.0)
    }

    pub fn riders(&self) -> usize {
        self.soldiers.values().filter(|s| s.rider).count()
    }

    pub fn front(&self) -> Option<TileCoord> {
        self.place
    }

    pub fn nearest_foe(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .map(Known::at)
            .min_by_key(|k| (distance_squared(*k, from), *k))
    }

    pub fn fort_near(&self, at: TileCoord, reach: i32) -> bool {
        self.known.values().any(|k| fort(k.kind) && near(k.at(), at, reach))
    }

    /// Where new recruits walk: after the host, else in front of home on the enemy's side.
    pub fn post(&self, home: TileCoord) -> TileCoord {
        self.place
            .unwrap_or_else(|| self.nearest_foe(home).map_or(home, |f| toward(home, f, 9)))
    }

    fn army_of(&self, owner: PlayerId) -> f64 {
        self.soldiers.values().filter(|s| s.owner == owner).map(|s| s.worth).sum()
    }

    fn blood_of(&self, owner: PlayerId) -> f64 {
        self.blood.iter().filter(|b| b.0 == owner).map(|b| b.2).sum()
    }

    /// The smell of carrion: lower is better prey. Near, weak, bleeding and undefended.
    fn score(&self, owner: PlayerId, from: TileCoord, home: TileCoord, now: u64) -> Option<f64> {
        let mut near_by = f64::MAX;
        let (mut castles, mut towns) = (0.0, 0);
        for k in self.known.values().filter(|k| k.owner == owner) {
            if trains(k.kind) {
                near_by = near_by.min(gap(k.at(), from) + 0.6 * gap(k.at(), home));
            }
            castles += f64::from(u8::from(k.kind == B::Castle));
            towns += usize::from(k.kind == B::TownCenter);
        }
        if near_by == f64::MAX {
            return None;
        }
        let army = self.army_of(owner);
        let blood = self.blood_of(owner);
        let mut score = near_by + (army * 1.2).min(200.0) + castles * 30.0;
        // A realm that has just lost its army or its people is finished at once.
        if blood > 8.0 && blood > army * 0.8 {
            score -= 90.0 + blood.min(60.0);
        }
        if towns <= 1 && army < 10.0 {
            score -= 50.0;
        }
        if self.riposte.is_some_and(|(who, until)| who == owner && now < until) {
            score -= 100.0;
        }
        if self.feared.contains_key(&owner) {
            score += 250.0;
        }
        Some(score)
    }

    fn choose_victim(&mut self, from: TileCoord, home: TileCoord, now: u64) {
        let owners: BTreeSet<u32> = self.known.values().map(|k| k.owner.0 as u32).collect();
        let mut best: Option<(f64, PlayerId)> = None;
        let mut kept = None;
        for k in self.known.values() {
            if !owners.contains(&(k.owner.0 as u32)) || best.is_some_and(|b| b.1 == k.owner) {
                continue;
            }
            let Some(score) = self.score(k.owner, from, home, now) else { continue };
            if Some(k.owner) == self.victim {
                kept = Some(score);
            }
            if best.is_none_or(|b| score < b.0) {
                best = Some((score, k.owner));
            }
        }
        // Stay on the prey unless another one is clearly better.
        match (kept, best) {
            (Some(kept), Some((score, _))) if kept < score + 70.0 => {}
            _ => self.victim = best.map(|b| b.1),
        }
    }
}

/// Where an enemy may live: opposite home first, then round the map, then everywhere.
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
    for y in 0..5 {
        for x in 0..5 {
            spots.push(TileCoord::new((2 * x + 1) * w / 10, (2 * y + 1) * h / 10));
        }
    }
    spots
}

fn middle_man(units: &[Unit]) -> Option<TileCoord> {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    let mean = TileCoord::new((x / n) as i32, (y / n) as i32);
    units.iter().min_by_key(|u| (distance_squared(u.tile(), mean), u.id())).map(Unit::tile)
}

impl Ai {
    /// The nearest tile where a unit can stand and that nobody refused.
    pub fn standable(&self, v: &View<'_>, tile: TileCoord) -> TileCoord {
        let (w, h) = v.w.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        let area = around(tile, 7);
        let touches = |r: &TileRect| {
            r.min.x < area.max.x && r.max.x > area.min.x && r.min.y < area.max.y && r.max.y > area.min.y
        };
        let mut taken: Vec<TileRect> = v
            .b
            .iter()
            .map(|b| b.footprint())
            .chain(self.war.known.values().map(|k| k.area))
            .filter(touches)
            .collect();
        taken.extend(v.w.resources_in(None, area).iter().map(|n| around(n.tile, 0)));
        for ring in 0..7_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if dx.abs().max(dy.abs()) == ring
                        && v.w.passable(at) == Some(true)
                        && !taken.iter().any(|r| r.contains(at))
                        && !self.banned(GOAL, key(at))
                    {
                        return at;
                    }
                }
            }
        }
        tile
    }

    /// Group orders for everyone who is not there and not on the way.
    fn march(&mut self, v: &View<'_>, o: &mut Out<'_>, units: &[Unit], to: TileCoord, slack: i32) {
        let mut to = self.standable(v, to);
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let wait = if u.idle() { 4 } else { 20 };
            let same = self
                .war
                .sent
                .get(&u.id())
                .is_some_and(|(goal, at)| near(*goal, to, 5) && v.now < at + wait);
            if !same {
                let siege = self.war.of(v.w, u.kind()).siege;
                let cell = (siege, u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values().take(8) {
            // A goal nobody can walk to: go as far as the known ground allows.
            if let Some(from) = v.w.unit(units[0]).map(|u| u.tile())
                && v.w.land_known(from)
                && !v.w.land_reachable(from, to)
                && let Some(edge) = v.w.land_frontier(from, to)
            {
                to = self.standable(v, edge);
            }
            for id in &units {
                self.war.sent.insert(*id, (to, v.now));
            }
            for part in units.chunks(60) {
                let order = Order::FormationMove {
                    units: part.to_vec(),
                    formation: Formation::Box,
                    to,
                    queued: false,
                    attack_move: true,
                };
                self.send(o, order, GOAL, key(to));
            }
        }
    }

    /// Gives every soldier near the enemy the best unit to strike at. Returns who has a target.
    fn fight(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let mut targets: Vec<(EntityId, TileCoord, f64, f64)> = Vec::new();
        for e in enemies.iter().take(80) {
            if self.banned(FOE, u64::from(e.id().0)) {
                continue;
            }
            let t = self.war.of(v.w, e.kind());
            let hurt = -2.0 * f64::from(1.0 - e.health());
            let (sword, spear) = if !e.is_military() {
                (-3.0, -3.0)
            } else if t.rider {
                (-3.0, -9.0)
            } else if t.siege || t.ranged {
                (-5.0, -4.0)
            } else {
                (-6.0, -4.0)
            };
            targets.push((e.id(), e.tile(), sword + hurt, spear + hurt));
        }
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            if self.war.of(v.w, u.kind()).siege {
                continue;
            }
            let spears = rules::unit_counter_bonus(u.kind(), U::Knight) > 5;
            let at = u.tile();
            let mut best: Option<(f64, EntityId)> = None;
            for (id, t, sword, spear) in &targets {
                if !near(*t, at, reach) {
                    continue;
                }
                let mut s = gap(*t, at) + if spears { *spear } else { *sword };
                if u.state.attack_target == Some(*id) {
                    s -= 2.5;
                }
                if load.get(id).copied().unwrap_or(0) >= 4 {
                    s += 4.5;
                }
                if best.is_none_or(|b| s < b.0) {
                    best = Some((s, *id));
                }
            }
            let Some((_, best)) = best else { continue };
            engaged.insert(u.id());
            *load.entry(best).or_insert(0) += 1;
            if u.state.attack_target != Some(best) {
                self.war.sent.remove(&u.id());
                volleys.entry(best).or_default().push(u.id());
            }
        }
        for (target, units) in volleys.into_iter().take(14) {
            for part in units.chunks(40) {
                let order = Order::AttackSelection { units: part.to_vec(), target };
                self.send(o, order, FOE, u64::from(target.0));
            }
        }
        engaged
    }

    fn strength(&mut self, v: &View<'_>, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.war.of(v.w, u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
    }

    pub fn run_war(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        // Somebody who was a friend or unsettled and fights us is an enemy.
        if self.due("stance", v.now, 10)
            && let Some(view) = v.w.diplomacy()
        {
            use aoe_sdk::DiplomaticStance::{Enemy, Neutral};
            let soft: Vec<PlayerId> =
                view.seats.iter().filter(|s| s.stance == Neutral).map(|s| s.player).collect();
            for player in soft {
                self.send(o, Order::Diplomacy { player, stance: Enemy }, NONE, 0);
            }
        }
        self.scout(v, o);
        let soldiers = v.men.clone();
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.host.retain(|id| alive.contains(id));

        // --- Home: whoever comes near any of my buildings.
        let holdings: Vec<TileCoord> = v
            .b
            .iter()
            .filter(|b| !matches!(b.kind(), B::Farm | B::House | B::Road | B::Bridge))
            .map(|b| b.center())
            .filter(|c| !self.war.fort_near(*c, 12))
            .collect();
        let raiders: Vec<Unit> = v
            .foes
            .iter()
            .filter(|e| near(e.tile(), v.home, 26) || holdings.iter().any(|t| near(e.tile(), *t, 12)))
            .take(100)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders
            .iter()
            .filter(|e| e.is_military() && !(e.state.can_auto_scout && v.now < 900))
            .copied()
            .collect();
        let seen = self.strength(v, &armed);
        if let Some(first) = armed.first() {
            self.war.alarm = Some((seen, first.tile(), v.now, first.owner()));
            self.war.peak = self.war.peak.max(seen);
        }
        // A raid that was thrown back is answered at once.
        if let Some((_, _, at, owner)) = self.war.alarm
            && self.war.peak > 5.0
            && (v.now > at + 6 || seen < self.war.peak * 0.25)
        {
            eprintln!("{}s raid of {:.0} by {} broke: riposte", v.now, self.war.peak, owner.0);
            self.war.riposte = Some((owner, v.now + 240));
            self.war.feared.remove(&owner);
            self.war.peak = 0.0;
        }
        let danger = self.war.danger(v.now);
        let spot = self.war.alarm.map_or(v.home, |a| a.1);

        let mut host: Vec<Unit> =
            soldiers.iter().filter(|u| self.war.host.contains(&u.id())).copied().collect();
        let mut reserve: Vec<Unit> =
            soldiers.iter().filter(|u| !self.war.host.contains(&u.id())).copied().collect();
        self.war.guard = self.strength(v, &reserve);

        // --- Relief: a raid the guard cannot hold brings the host home.
        if danger > 5.0 && danger > self.war.guard * 1.1 && !host.is_empty() {
            let far = middle_man(&host).map_or(999.0, |p| gap(p, spot));
            let mine = self.strength(v, &host);
            // A far host that wins its own war stays unless the raid is a real army.
            if far < 90.0 || danger > mine * 0.4 {
                eprintln!("{}s host comes home: raid {danger:.0}", v.now);
                self.war.host.clear();
                self.war.sent.clear();
                reserve.append(&mut host);
            }
        }

        // --- The reserve defends.
        if !reserve.is_empty() {
            let guard = self.strength(v, &reserve);
            let engaged = if raiders.is_empty() {
                BTreeSet::new()
            } else {
                // Against more than we are, fight only under our own roofs.
                let close: Vec<Unit> = if danger > guard * 1.3 {
                    raiders
                        .iter()
                        .filter(|e| v.towns.iter().any(|t| near(e.tile(), *t, 10)))
                        .copied()
                        .collect()
                } else {
                    raiders.clone()
                };
                self.fight(v, o, &reserve, &close, 20)
            };
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let town = v
                .towns
                .iter()
                .copied()
                .min_by_key(|t| distance_squared(*t, spot))
                .unwrap_or(v.home);
            let post = if danger > 0.0 {
                if danger > guard * 1.3 { toward(town, spot, 4) } else { spot }
            } else {
                self.war.nearest_foe(v.home).map_or(v.home, |f| toward(v.home, f, 9))
            };
            self.march(v, o, &free, post, 7);
        }

        // --- Launch and reinforce.
        let force = self.strength(v, &reserve);
        let rams = soldiers.iter().filter(|u| self.war.of(v.w, u.kind()).siege).count();
        let from = self.war.place.unwrap_or(v.home);
        if self.due("victim", v.now, 8) {
            self.war.choose_victim(from, v.home, v.now);
        }
        let quiet = danger < 3.0 || danger * 4.0 < force;
        let foe = self.war.victim.map_or(0.0, |x| self.war.army_of(x));
        let riposte = self
            .war
            .riposte
            .is_some_and(|(who, until)| Some(who) == self.war.victim && v.now < until);
        if quiet && v.castle() {
            if host.is_empty() {
                let need = if riposte {
                    16.0_f64.max(foe * 1.1)
                } else {
                    30.0_f64.max((foe * 1.3).min(150.0))
                };
                let need = if v.eco.population() + 10 > v.eco.population_cap() && v.now > 3000 {
                    need.min(40.0)
                } else {
                    need
                };
                let covered = rams >= 2 || self.war.ramless || force > 70.0 || riposte;
                if force >= need && covered && self.war.victim.is_some() {
                    let stay = if v.now < 1800 { 4 } else { (reserve.len() / 8).min(14) };
                    let mut sorted = reserve.clone();
                    sorted.sort_by_key(|u| {
                        (!self.war.of(v.w, u.kind()).siege, u.health() < 0.5, u.id())
                    });
                    let keep = sorted.len().saturating_sub(stay);
                    self.war.host = sorted.iter().take(keep).map(|u| u.id()).collect();
                    host = sorted.into_iter().take(keep).collect();
                    eprintln!(
                        "{}s host of {} goes at {:?}, foe {foe:.0}",
                        v.now,
                        host.len(),
                        self.war.victim.map(|p| p.0)
                    );
                }
            } else {
                // Fresh companies follow.
                let stay = (soldiers.len() / 8).min(14);
                if reserve.len() >= stay + 8 {
                    for u in reserve.iter().skip(stay) {
                        self.war.host.insert(u.id());
                        host.push(*u);
                    }
                }
            }
        }
        if host.is_empty() {
            self.war.place = None;
        } else {
            self.campaign(v, o, &host);
        }
        self.look(v, o, danger > 0.0);
    }

    fn campaign(&mut self, v: &View<'_>, o: &mut Out<'_>, front: &[Unit]) {
        // The head is the man with the most company; the rest walk to him.
        let step = front.len().div_ceil(50).max(1);
        let sample: Vec<TileCoord> = front.iter().step_by(step).map(Unit::tile).collect();
        let spread = (13 + ((front.len() as f64).sqrt() * 0.8) as i32).max(17);
        let center = front
            .iter()
            .step_by(step)
            .max_by_key(|u| {
                let company =
                    sample.iter().filter(|s| near(**s, u.tile(), spread * 2 / 3)).count();
                (company, std::cmp::Reverse(u.id()))
            })
            .map_or(v.home, Unit::tile);
        self.war.place = Some(center);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), center, spread));
        let close: Vec<Unit> =
            v.foes.iter().filter(|e| near(e.tile(), center, spread + 1)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let rams: Vec<Unit> = group
            .iter()
            .filter(|u| self.war.of(v.w, u.kind()).siege)
            .copied()
            .collect();
        let arrows: f64 = self
            .war
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.at(), center, 11))
            .map(|k| if k.kind == B::WatchTower { 1.5 } else { 6.0 })
            .sum::<f64>()
            * if rams.len() >= 2 { 0.4 } else { 1.0 };
        let theirs = self.strength(v, &armed) + arrows;
        let ours = self.strength(v, &group);
        let whole = self.strength(v, front);
        if (theirs > ours * 1.35 && theirs > whole && armed.len() >= 5) || front.len() < 6 {
            eprintln!("{}s retreat {ours:.0} against {theirs:.0}", v.now);
            if front.len() >= 6
                && let Some(victim) = self.war.victim.take()
            {
                self.war.feared.insert(victim, v.now + 300);
            }
            self.war.host.clear();
            self.war.place = None;
            self.march(v, o, front, v.home, 10);
            return;
        }
        // The stragglers walk to the group; a head too thin waits for them.
        self.march(v, o, &late, center, 8);
        let strong = group.len() >= 45 || (rams.len() >= 2 && group.len() >= 12);
        let forts: Vec<TileCoord> =
            self.war.known.values().filter(|k| fort(k.kind)).map(Known::at).collect();
        let mut close = close;
        if !strong {
            close.retain(|e| !forts.iter().any(|f| near(*f, e.tile(), 9)));
        }
        let engaged = self.fight(v, o, &group, &close, 12);
        let free: Vec<Unit> =
            group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        if late.len() > group.len() {
            return;
        }
        let victim = self.war.victim;
        let target = self
            .war
            .known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == victim
                    && !k.kind.is_wall()
                    && !matches!(k.kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
                    && !self.banned(FOE, u64::from(id.0))
            })
            .filter(|(_, k)| strong || !forts.iter().any(|f| near(*f, k.at(), 10)))
            .min_by_key(|(id, k)| {
                let bonus = match k.kind {
                    B::TownCenter => -35,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -8,
                    B::Castle => 20,
                    B::House => 70,
                    _ => 30,
                };
                (gap(k.at(), center) as i64 + bonus, **id)
            })
            .map(|(id, k)| (*id, *k));
        // His fleeing people: hunted when the town is gone, or by the way.
        let heart = target.is_some_and(|(_, k)| trains(k.kind));
        let game = self
            .war
            .people
            .values()
            .filter(|s| near(s.at, center, 30) || (!heart && Some(s.owner) == victim))
            .filter(|s| !forts.iter().any(|f| near(*f, s.at, 9)))
            .map(|s| s.at)
            .min_by_key(|t| (distance_squared(*t, center), *t));
        if let Some(at) = game
            && !heart
        {
            self.march(v, o, &free, at, 3);
            return;
        }
        let Some((id, k)) = target else {
            if let Some(at) = game {
                self.march(v, o, &free, at, 3);
            } else {
                self.search(v, o, &free, center);
            }
            return;
        };
        // No progress for long: that target is not for us.
        let distance = gap(center, k.at());
        match self.war.anchor {
            Some((last, best, since)) if last == id && engaged.is_empty() && distance + 3.0 >= best => {
                if v.now > since + 160 {
                    self.ban(FOE, u64::from(id.0), v.now + 300);
                    self.war.anchor = None;
                    if let Some(victim) = self.war.victim.take() {
                        self.war.feared.insert(victim, v.now + 300);
                    }
                }
            }
            _ => self.war.anchor = Some((id, distance, v.now)),
        }
        let shown = v.w.building(id).is_some_and(|b| b.visible);
        if shown && distance <= 18.0 {
            let storm = fort(k.kind) && !rams.is_empty();
            let led = !storm || rams.iter().any(|u| near(u.tile(), k.at(), 8));
            let mut hands = Vec::new();
            let mut behind = Vec::new();
            for u in &free {
                let siege = self.war.of(v.w, u.kind()).siege;
                if !led && !siege {
                    behind.push(*u);
                } else if u.state.attack_target != Some(id)
                    && self
                        .war
                        .sent
                        .get(&u.id())
                        .is_none_or(|(g, at)| *g != k.at() || v.now >= at + 5)
                {
                    self.war.sent.insert(u.id(), (k.at(), v.now));
                    hands.push(u.id());
                }
            }
            if !behind.is_empty() {
                self.march(v, o, &behind, toward(k.at(), center, 13), 5);
            }
            for part in hands.chunks(40) {
                let order = Order::AttackSelection { units: part.to_vec(), target: id };
                self.send(o, order, FOE, u64::from(id.0));
            }
            return;
        }
        // Walk in legs, so that the swords do not leave the rams behind.
        let leg = if distance > 34.0 {
            let slow = middle_man(&rams).unwrap_or(center);
            toward(slow, k.at(), 24)
        } else {
            let side = if fort(k.kind) { 11 } else { k.area.width().max(k.area.height()) / 2 + 2 };
            toward(k.at(), center, side)
        };
        self.march(v, o, &free, leg, 3);
    }

    /// Nobody to hit is known: the host visits one likely start after another.
    fn search(&mut self, v: &View<'_>, o: &mut Out<'_>, units: &[Unit], center: TileCoord) {
        let spots = search_spots(v.w.map_size(), v.home);
        let spot = spots.into_iter().find(|s| {
            v.w.visibility(*s) == Visibility::Unexplored && !self.banned(GOAL, key(*s))
        });
        let goal = match spot {
            Some(s) => s,
            None => {
                // Everything was seen once: the longest unvisited place.
                let spots = search_spots(v.w.map_size(), v.home);
                spots
                    .into_iter()
                    .min_by_key(|s| (self.war.swept.get(s).copied().unwrap_or(0), *s))
                    .unwrap_or(v.home)
            }
        };
        if near(center, goal, 14) {
            self.war.swept.insert(goal, v.now);
            self.ban(GOAL, key(goal), v.now + 300);
        }
        let entry = self.war.swept.get(&goal).copied();
        if entry.is_none() && self.due("give up", v.now, 120) {
            self.ban(GOAL, key(goal), v.now + 150);
        }
        self.march(v, o, units, toward(center, goal, 30.min(gap(center, goal) as i32)), 3);
    }

    /// The rider finds sheep first, then the neighbours, and keeps visiting them.
    fn scout(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let Some(id) = self.war.spy else { return };
        let Some(scout) = v.w.unit(id).filter(|u| u.mine && u.alive()) else {
            // One swordsman takes the dead rider's place while nobody is known.
            self.war.spy = if self.war.known.len() < 5 && v.men.len() > 20 {
                v.men.first().map(Unit::id)
            } else {
                None
            };
            return;
        };
        if v.now < 150 && scout.state.can_auto_scout {
            if !scout.state.auto_scout && self.due("autoscout", v.now, 4) {
                self.send(o, Order::AutoScout { unit: id, enabled: true }, NONE, 0);
            }
            return;
        }
        let at = scout.tile();
        let arrived = self
            .war
            .scout_goal
            .is_none_or(|(goal, until)| near(goal, at, 5) || v.now > until);
        if !(arrived || scout.idle()) || !self.due("ride", v.now, 3) {
            return;
        }
        let spots = search_spots(v.w.map_size(), v.home);
        let goal = spots
            .into_iter()
            .take(20)
            .min_by_key(|s| {
                let seen = self.war.swept.get(s).copied().unwrap_or(0);
                let fog = u64::from(v.w.visibility(*s) != Visibility::Unexplored) * 400;
                (seen + fog + gap(at, *s) as u64 * 3, *s)
            })
            .unwrap_or(v.home);
        self.war.swept.insert(goal, v.now + 200);
        let mut to = self.standable(v, goal);
        if v.w.land_known(at)
            && !v.w.land_reachable(at, to)
            && let Some(edge) = v.w.land_frontier(at, goal)
        {
            to = self.standable(v, edge);
        }
        self.war.scout_goal = Some((to, v.now + 60));
        self.send(o, Order::Move { unit: id, to }, GOAL, key(to));
    }

    /// The view window covers 128 tiles: home, the host and the rider in turn.
    fn look(&mut self, v: &View<'_>, o: &mut Out<'_>, hit: bool) {
        if !self.due("look", v.now, 3) {
            return;
        }
        self.war.looks += 1;
        let slot = self.war.looks % 4;
        let spy = self.war.spy.and_then(|id| v.w.unit(id)).map(|u| u.tile());
        let tile = if slot == 0 || (hit && slot == 2) {
            v.home
        } else if let Some(p) = self.war.place.filter(|_| slot != 3) {
            p
        } else {
            spy.unwrap_or(v.home)
        };
        o.orders.focus_view(Some(tile));
    }
}
