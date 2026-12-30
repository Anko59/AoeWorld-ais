//! The Monastery is both a way to Imperial Age and a way to turn gold
//! directly into troops without competing with the town queues for food.
//! A Monk makes one independent choice of enemy, then recovers among
//! friends. Issuing the same target to two Monks can exhaust both.
use super::{Ai, View, Out, NONE, TECH, near, toward, gap};
use aoe_sdk::{Age, BuildingKind as B, EntityId, Order, Tech, TileCoord, Unit, UnitKind as U, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Abbey {
    roster: BTreeMap<EntityId, Friar>,
    // Work through the roster fairly even in a battle with many targets.
    cursor: usize,
    pub attempts: u32,
    pub taken: u32,
}

impl Abbey {
    pub fn ready(&self, id: EntityId) -> u64 {
        self.roster.get(&id).map_or(0, |f| f.ready)
    }
}

#[derive(Default)]
struct Friar {
    moving: Option<(TileCoord, u64)>,
    prayer: Option<Prayer>,
    ready: u64,
    screen: Option<EntityId>,
}

#[derive(Clone, Copy)]
struct Prayer {
    id: EntityId,
    start: u64,
    at: TileCoord,
    kind: Option<U>,
}

/// One block of the front. Lead the infantry on the march but
/// stand off on the friendly side during fighting.
#[derive(Default)]
struct Screen {
    x: i32,
    y: i32,
    size: i32,
    wounded: i32,
    fighting: i32,
    assigned: i32,
    leader: Option<EntityId>,
    contact: Option<TileCoord>,
}

impl Screen {
    fn at(&self) -> TileCoord {
        TileCoord::new(self.x / self.size.max(1), self.y / self.size.max(1))
    }

    fn destination(&self) -> TileCoord {
        let c = self.at();
        match self.contact {
            Some(e) if !near(c, e, 1) => toward(c, e, -3),
            _ => c
        }
    }

    fn rank(&self, from: TileCoord, prev: Option<EntityId>) -> i32 {
        let distance = gap(from, self.at()) as i32;
        // Don't crowd a few isolated men. The first healer in
        // contact is worth more than a third one at a rally point.
        let penalty = (self.assigned * 6 + 4 - self.size).max(0);
        distance + penalty.min(20) * 2 - self.wounded.min(4) * 2
            - self.fighting.min(5) * 3 - self.size.min(15)
            - if self.leader == prev { 11 } else { 0 }
    }
}

fn range2(a: &Unit, b: &Unit) -> i64 {
    let dx = i64::from(a.position().x) - i64::from(b.position().x);
    let dy = i64::from(a.position().y) - i64::from(b.position().y);
    dx * dx + dy * dy
}

fn priority(e: &Unit, redemption: bool, atonement: bool) -> Option < i32> {
    let k = e.kind();
    let value = match k {
        U::Villager => 52,
        U::Scout => 64,
        U::Monk => if atonement { 180 } else { return None },
        U::BatteringRam | U::CappedRam | U::SiegeRam => if redemption { 198 } else { return None },
        U::Scorpion | U::HeavyScorpion | U::Onager | U::SiegeOnager | U::Mangonel
        |U::BombardCannon | U::Trebuchet | U::TrebuchetUnpacked | U::Petard =>
            if redemption { 210 } else { return None },
        U::Spearman | U::Pikeman | U::Halberdier => 75,
        U::Knight | U::Cavalier | U::Paladin => 147,
        U::Champion | U::TwoHandedSwordsman | U::HandCannoneer => 114,
        _ if e.is_military() => 97,
        _ => return None
    };
    Some(value + i32::from(e.state.hp.min(300)) / 3
        + (e.health() * 35.) as i32 + if e.state.attack_target.is_some() { 9 } else { 0 })
}

fn prize(k: B) -> Option < i32> {
    Some(match k {
        B::Barracks | B::Stable | B::SiegeWorkshop | B::ArcheryRange => 125,
        B::GuardTower | B::Keep | B::WatchTower => 162,
        B::House => 49,
        B::MiningCamp | B::LumberCamp | B::Mill => 56,
        B::Blacksmith | B::University | B::Market => 40,
        _ => return None,
    })
}

impl Ai {
    /// Keep a monastery building while growing. Only draw heavily on
    /// the mine when it is supporting both infantry and the next age.
    pub fn ministry(&mut self, v: &View<'_>, o: &mut Out<'_>, urgent: bool, reserve: bool) {
        let n = v.count;
        let m = v.men.len();
        if !v.castle() || v.done(B::Monastery) == 0 || o.sent >= 46 { return; }
        let gold = v.eco.state.recent_deliveries[2] as usize;
        let s = v.eco.stockpile();
        let abundant = gold > n * 6 || s.gold > 1150;
        let crew = v.monks.len();
        let underway: usize = v.b.iter().filter(|b| b.kind() == B::Monastery)
            .map(|b| b.state.queued_units().filter(|k| *k == U::Monk).count()).sum();
        let recovery = v.eco.has_researched(Tech::Illumination);
        let escort = if abundant || urgent && recovery { 4 } else if gold > n * 3 || recovery { 5 } else { 8 };
        let raiding = v.now < 2220 && self.mission.moves.len() >= 1;
        let early = if raiding && gold >= 100 { 5 }
            else if m > 4 || urgent || raiding { 3 } else { 1 };
        let wanted = (early + m / escort).min(100);
        let imp = v.age == Age::Imperial || v.studying(Tech::ImperialAge);
        let mut idle: Vec<_> = v.b.iter().filter(|b| b.kind() == B::Monastery && b.idle()).collect();
        if idle.is_empty() || v.eco.state.food_upkeep_shortage { return; }
        let front = self.war.front().unwrap_or(v.home);
        idle.sort_unstable_by_key(|b| (distance_squared(b.center(), front), b.id()));
        let mut planned = crew + underway;
        let can_buy = v.options(B::Monastery).contains(&U::Monk);
        let cost = v.unit_cost(U::Monk);
        let room = v.eco.free_population() as usize;
        let keep = if urgent || crew == 0 && !reserve { 0 }
            else if reserve { 180 }
            else if raiding && crew < 3 { 20 }
            else if !imp && n >= 55 { 290 }
            else if !imp { 75 }
            else if crew < 5 { 40 }
            else if abundant { 75 }
            else { 135 };
        let techs = [
            (Tech::Illumination, 2),
            (Tech::BlockPrinting, 3),
            (Tech::Sanctity, 5),
            (Tech::Fervor, 7),
            (Tech::Redemption, if v.foes.iter().any(|e| self.of(e.kind()).siege || super::battery::bolt(e.kind())) { 4 } else { 9 }),
            (Tech::Atonement, if v.foes.iter().any(|e| e.kind() == U::Monk) { 2 } else { 20 }),
        ];
        if imp && !reserve && !urgent && crew >= 2 {
            for (tech, minimum) in techs {
                if crew < minimum { continue; }
                let Some(building) = self.desk(v, tech, 0) else { continue };
                let c = v.tech_cost(tech);
                if o.bank.gold >= c.gold + if tech == Tech::Illumination { 25 } else { 80 } && o.pay(c) {
                    self.send(o, Order::Research { building, tech }, "cloister", TECH, tech as u64);
                    o.busy.insert(building);
                    break;
                }
            }
        }
        if !can_buy { return; }
        for b in idle {
            if planned >= wanted || planned - crew - underway >= room || o.sent >= 52 { break; }
            if o.busy.contains(&b.id()) { continue; }
            if o.bank.gold < keep + cost.gold || !o.pay(cost) { break; }
            self.send(o, Order::Train { building: b.id(), kind: U::Monk }, "friar", NONE, 0);
            o.busy.insert(b.id());
            planned += 1;
        }
    }

    fn screens(&self, v: &View<'_>) -> Vec<Screen> {
        let mut cells = BTreeMap::<_, Screen>::new();
        for u in &v.men {
            let at = u.tile();
            if self.of(u.kind()).siege { continue; }
            let key = (at.x.div_euclid(10), at.y.div_euclid(10));
            let s = cells.entry(key).or_default();
            s.leader.get_or_insert(u.id());
            s.size += 1;
            s.x += at.x;
            s.y += at.y;
            s.wounded += i32::from(u.health() < 0.85);
            if let Some(target) = u.state.attack_target {
                s.fighting += 1;
                if s.contact.is_none() {
                    s.contact = v.w.unit(target).map(|e| e.tile())
                        .or_else(|| self.known.get(&target).map(|k| k.at()));
                }
            }
        }
        let mut screens: Vec<_> = cells.into_values()
            .filter(|s| s.size >= 3 || v.men.len() < 16 || s.fighting > 0 && s.size >= 2).collect();
        if screens.len() > 85 {
            screens.sort_by_key(|s| std::cmp::Reverse(s.size + s.fighting));
            screens.truncate(85);
        }
        screens
    }

    /// When a conversion succeeds, the new soldier has a new id. The
    /// SDK doesn't report faith, so infer rest from the disappearance
    /// of the target and confirm conversions by kind and position.
    fn faith(&mut self, v: &View<'_>, reach: i32) -> BTreeSet<EntityId> {
        let now = v.now;
        let wait = if v.eco.has_researched(Tech::Illumination) { 31 } else { 62 };
        let mut taken = BTreeSet::new();
        for monk in &v.monks {
            let f = self.abbey.roster.entry(monk.id()).or_default();
            let Some(p) = f.prayer.take() else { continue };
            let still = if p.kind.is_some() {
                v.w.unit(p.id).is_some_and(|e| !e.mine && e.alive())
            } else {
                v.w.building(p.id).is_some_and(|b| !b.mine)
            };
            if !still && near(monk.tile(), p.at, reach + 2) {
                let won = match p.kind {
                    None => v.b.iter().any(|b| near(b.center(), p.at, 1)),
                    Some(U::Villager) => v.v.iter().any(|u| near(u.tile(), p.at, 3)),
                    Some(k) => v.men.iter().any(|u| u.kind() == k && near(u.tile(), p.at, 3))
                };
                self.abbey.taken += u32::from(won);
                f.ready = now + if won || p.start + 3 >= now { wait - 1 } else { 6 };
            } else if still && monk.state.attack_target == Some(p.id) && now < p.start + 5 {
                taken.insert(p.id);
                f.prayer = Some(p);
            } else {
                f.ready = now + 2;
            }
        }
        taken
    }

    pub fn accompany(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.monks.is_empty() { return; }
        let now = v.now;
        let reach = if v.eco.has_researched(Tech::BlockPrinting) { 12 } else { 9 };
        let radius = i64::from(reach) * 1024;
        let redemption = v.eco.has_researched(Tech::Redemption);
        let atonement = v.eco.has_researched(Tech::Atonement);
        let mut taken = self.faith(v, reach);
        self.missions(v);
        let collecting = self.collect(v, o);
        if self.due("roll", now, 40) {
            self.abbey.roster.retain(|id, _|v.w.unit(*id).is_some_and(|u| u.mine && u.alive()));
        }
        let mut targets = BTreeMap::<(i32, i32), Vec<(&Unit, i32)>>::new();
        for e in &v.foes {
            if let Some(weight) = priority(e, redemption, atonement) {
                let t = e.tile();
                targets.entry((t.x / 16, t.y / 16)).or_default().push((e, weight));
            }
        }
        let sites: Vec<_> = if redemption {
            v.hostile.iter().filter(|b| b.visible && b.complete())
              .filter_map(|b| prize(b.kind()).map(|value| (b.center(), b.id(), value)))
              .take(128).collect()
        } else { Vec::new() };
        let mut screens = self.screens(v);
        let mut orders = Vec::new();
        let mut travel = Vec::new();
        let start = self.abbey.cursor % v.monks.len();
        let count = v.monks.len().min(120);
        for monk in v.monks.iter().cycle().skip(start).take(count) {
            let unit = monk.id();
            if collecting.contains(&unit) { continue; }
            let at = monk.tile();
            let f = self.abbey.roster.entry(unit).or_default();
            if f.prayer.is_some() { continue; }
            let mut enemy = None;
            let mut advance = None;
            let mut pressure = i64::MAX;
            let ready = f.ready <= now;
            let mut best = None;
            for x in at.x / 16 - 1..=at.x / 16 + 1 {
                for y in at.y / 16 - 1..=at.y / 16 + 1 {
                    let Some(list) = targets.get(&(x, y)) else { continue };
                    for &(e, weight) in list {
                        let d = range2(monk, e);
                        if d < pressure && e.kind() != U::Villager {
                            pressure = d;
                            enemy = Some(e.tile());
                        }
                        if !ready || taken.contains(&e.id()) { continue; }
                        if d > radius * radius {
                            if d < (radius + 5120).pow(2) && v.men.len() >= 10 {
                                let desirability = weight - (d / (2 * 1024 * 1024)) as i32;
                                if advance.is_none_or(|(w, _)| desirability > w) {
                                    advance = Some((desirability, e.tile()));
                                }
                            }
                            continue;
                        }
                        let danger = if e.state.attack_target == Some(unit) { 90 }
                            else if d < 16 * 1024 * 1024 { 22 } else { 0 };
                        let score = weight + danger - (d / (3 * 1024 * 1024)) as i32;
                        let p = Prayer { id: e.id(), at: e.tile(), kind: Some(e.kind()), start: now };
                        if best.is_none_or(|(w, _)|score > w) { best = Some((score, p)); }
                    }
                }
            }
            if ready && pressure > 25 * 1024 * 1024 {
                for &(tile, id, value) in &sites {
                    if taken.contains(&id) || !near(at, tile, reach) { continue; }
                    if best.is_none_or(|(s, _)|s < value) {
                        best = Some((value, Prayer { id, at: tile, kind: None, start: now }));
                    }
                }
            }
            if let Some((_, p)) = best {
                orders.push((unit, p));
                taken.insert(p.id);
                continue;
            }

            // During recovery let him heal. When the screen breaks
            // turn away from the foremost attacker before regrouping.
            let retreat = pressure < 16 * 1024 * 1024;
            if !retreat && monk.state.attack_target.is_none()
                && f.moving.is_some_and(|(_, time)|now < time + 5) { continue; }
            let mut dest = None;
            if retreat && let Some(e) = enemy {
                let t = if near(at, e, 1) { v.hold(at) } else { toward(e, at, 10) };
                dest = Some(t);
            } else if let Some(to) = self.mission.moves.get(&unit) {
                dest = Some(*to);
            } else if let Some((_, prey)) = advance
                && screens.iter().any(|s| s.size >= 3 && near(s.at(), at, 8)
                    && distance_squared(s.at(), prey) < distance_squared(at, prey)) {
                // Step just far enough to convert an enemy that is
                // already engaging our line. Avoid walking into forts.
                let approach = toward(prey, at, reach - 2);
                if !self.known.values().any(|k| super::fort(k.kind) && near(k.at(), approach, 9)) { dest = Some(approach); }
                else { continue; }
            } else if let Some(s) = screens.iter_mut().min_by_key(|s| s.rank(at, f.screen)) {
                let close = near(at, s.at(), 5);
                if close && s.wounded > 0 && monk.idle() && !ready {
                    s.assigned += 1;
                    continue;
                }
                f.screen = s.leader;
                s.assigned += 1;
                dest = Some(s.destination());
            }
            let mut to = dest.unwrap_or_else(|| v.hold(at));
            let (width, height) = v.w.map_size();
            to.x = to.x.clamp(1, width - 2);
            to.y = to.y.clamp(1, height - 2);
            if v.w.passable(to) == Some(false) { to = v.hold(at); }
            if !retreat && monk.state.attack_target.is_none() {
                if near(at, to, 3) { continue; }
                if f.moving.is_some_and(|(t, time)|now < time + 16 && near(t, to, 5) && !monk.idle()) { continue; }
            }
            travel.push((!retreat, unit, to));
        }
        self.abbey.cursor += count.min(19);
        for (unit, p) in orders {
            if o.sent >= 74 { break; }
            self.abbey.roster.entry(unit).or_default().prayer = Some(p);
            self.abbey.attempts += 1;
            self.send(o, Order::Attack { unit, target: p.id }, "conversion", NONE, 0);
        }
        travel.sort_by_key(|q| q.0);
        for (_, unit, to) in travel.into_iter().take(12) {
            if o.sent >= 64 { break; }
            let to = self.standable(v, to);
            self.abbey.roster.entry(unit).or_default().moving = Some((to, now));
            self.send(o, Order::Move { unit, to }, "escort", super::GOAL, super::key(to));
        }
    }
}
