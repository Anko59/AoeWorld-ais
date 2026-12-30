//! Patrolling the edge of a settlement can keep workers sheltering
//! without losing the scouts to the arrows of its Town Center.
use super::{Ai, View, Out, NONE, GOAL, gap, near, fort, key, around, toward};
use aoe_sdk::{
    BuildingKind as B, CombatStance, EntityId, TileCoord, Unit, Order, Visibility,
    UnitKind as U, PlayerId, Age, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Route {
    destination: Option<(TileCoord, u64)>,
    watching: Option<PlayerId>,
    last: Option<(TileCoord, u64)>,
    sector: usize,
    hp: u16,
    hit: Option<(TileCoord, u64)>,
}

#[derive(Default)]
pub struct Patrol {
    waypoints: BTreeMap<TileCoord, u64>,
    routes: BTreeMap<EntityId, Route>,
    enlisted: usize,
    requested: usize,
}

impl Ai {
    /// Spend at most the initial gold left over after Loom on two
    /// outriders. One is enough on the smallest maps.
    pub fn outposts(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.now > 1060 || v.castle() || v.count < 15 || self.war.danger() > 0. {
            return;
        }
        let wanted = if v.w.map_size().0 <= 176 {
            usize::from(self.war.spy.and_then(|id| v.w.unit(id)).is_none())
        } else { 2 };
        if self.patrol.requested >= wanted { return; }
        if v.total(B::Barracks) == 0 {
            if v.done(B::Mill) > 0 && o.bank.wood >= v.building_cost(B::Barracks).wood
                && (v.age == Age::Dark || v.done(B::Market) > 0)
            {
                self.build(v, o, B::Barracks, v.home, 18, 2);
            }
            return;
        }
        if let Some(b) = v.b.iter().find(|b| b.kind() == B::Barracks && b.idle())
            && let Some(kind) = v.options(B::Barracks).into_iter()
                .find(|k| matches!(k, U::Militia | U::ManAtArms))
            && o.pay(v.unit_cost(kind))
        {
            self.send(o, Order::Train { building: b.id(), kind }, "lookout", NONE, 0);
            self.patrol.requested += 1;
        }
    }

    /// Keep the scouts separate from soldiers that will be mustered
    /// into a formation. Hand the surviving foot back for the first war.
    pub fn patrols(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
        let now = v.now;
        if now < 60 { return; }
        self.patrol.routes.retain(|id, _| v.w.unit(*id).is_some_and(|u| u.alive() && u.mine));
        let mut scouts = Vec::new();
        if let Some(spy) = self.war.spy.and_then(|id| v.w.unit(id)).filter(Unit::alive) {
            scouts.push(spy);
        }
        for u in &v.men {
            if self.patrol.routes.contains_key(&u.id()) {
                scouts.push(*u);
            } else if now < 1170 && self.patrol.enlisted < self.patrol.requested
                && matches!(u.kind(), U::Militia | U::ManAtArms) && self.war.danger() == 0.
            {
                self.patrol.enlisted += 1;
                scouts.push(*u);
            }
        }
        for scout in scouts {
            let id = scout.id();
            if now >= 1620 {
                if self.patrol.routes.remove(&id).is_some() {
                    let order = Order::SetStance { units: vec![id], stance: CombatStance::Aggressive };
                    self.send(o, order, "rejoin", NONE, 0);
                }
                continue;
            }
            let mut route = self.patrol.routes.remove(&id).unwrap_or_else(|| {
                let order = Order::SetStance { units: vec![id], stance: CombatStance::NoAttack };
                self.send(o, order, "scout stance", NONE, 0);
                let sector = if self.war.spy == Some(id) { 0 } else { self.patrol.enlisted };
                Route { sector, ..Route::default() }
            });
            self.screen_mill(v, o, &scout, &mut route);
            self.patrol.routes.insert(id, route);
        }
        v.men.retain(|u| !self.patrol.routes.contains_key(&u.id()));
    }

    /// Duel towns tend to face one another across the centre. In
    /// four-way games, try each quarter turn. Sweep unexplored ground
    /// around these guesses, diversifying the scouts' destinations.
    fn expedition(&mut self, v: &View<'_>, from: TileCoord, sector: usize) -> TileCoord {
        let (w, h) = v.w.map_size();
        let base = v.home;
        let x = base.x - w / 2;
        let y = base.y - h / 2;
        let mirror = TileCoord::new(w / 2 - x, h / 2 - y);
        let mut best = None;
        let step = (w.max(h) / 42).max(12);
        for j in (7..h - 4).step_by(step as usize) {
            for i in (7..w - 4).step_by(step as usize) {
                let t = TileCoord::new(i, j);
                if v.w.visibility(t) != Visibility::Unexplored
                    || self.banned(GOAL, key(t))
                    || self.patrol.waypoints.get(&t).is_some_and(|until| *until > v.now)
                {
                    continue;
                }
                let radius = gap(base, t) as i32;
                if radius < 47 { continue; }
                let likely = if w.max(h) <= 176 {
                    gap(t, mirror) as i32
                } else if w.max(h) <= 244 {
                    let a = gap(t, TileCoord::new(w / 2 + y, h / 2 - x));
                    let b = gap(t, TileCoord::new(w / 2 - y, h / 2 + x));
                    match sector {
                        1 => a as i32,
                        2 => gap(t, mirror) as i32,
                        _ => b as i32,
                    }
                } else {
                    if radius > 175 { continue; }
                    (radius - 82).abs() + gap(t, TileCoord::new(w / 2, h / 2)) as i32 / 5
                };
                let overlap = self.patrol.routes.values().any(|r| {
                    let other = r.destination.map(|d| d.0).or(r.last.map(|d| d.0));
                    other.is_some_and(|p| near(p, t, 50))
                });
                let score = gap(t, from) as i32 + likely * 5 / 4 + if overlap { 130 } else { 0 };
                if best.is_none_or(|x| (score, t) < x) { best = Some((score, t)); }
            }
        }
        let t = best.map_or(v.home, |o| o.1);
        self.patrol.waypoints.insert(t, v.now + 240);
        t
    }

    fn screen_mill(&mut self, v: &View<'_>, o: &mut Out<'_>, spy: &Unit, route: &mut Route) {
        let from = spy.tile();
        // On a cramped start explore reachable land for a second
        // house before trying to cross the map to a rival settlement.
        if self.town.boxed && v.age==Age::Dark && v.count<15 && spy.state.can_auto_scout {
            route.destination=None;
            if !spy.state.auto_scout && self.due("find ground",v.now,8) {
                self.send(o,Order::AutoScout{unit:spy.id(),enabled:true},"find ground",NONE,0);
            }
            return;
        }
        let close: Vec<_> = v.w.enemy_buildings()
            .filter(|b| near(b.center(), from, 32)).collect();
        let busy: BTreeSet<_> = self.patrol.routes.values().filter_map(|r| r.watching).collect();
        let danger: Vec<_> = v.foes.iter().filter(|e| (e.is_military() || e.kind() == U::Scout)
            && near(e.tile(), from, 12)).map(Unit::tile).collect();
        // An arrow may arrive before the tower or town is discovered.
        // Leave the impact site and remember it even when the scout
        // is on the other side of a bend in the forest.
        if spy.state.hp < route.hp {
            route.hit = Some((from, v.now));
        }
        route.hp = spy.state.hp;
        let forts: Vec<_> = close.iter().filter(|b| fort(b.kind())).map(|b| {
            (b.center(), if b.kind() == B::TownCenter { 9 } else { 12 })
        }).collect();
        let risk = |p| forts.iter().any(|(f, r)| near(*f, p, *r))
            || route.hit.is_some_and(|(t,when)| v.now < when + 120 && near(p,t,4));
        let fleeing = risk(from) || danger.iter().any(|d| near(*d, from, 6));
        let anchor = close.iter().filter(|b| !b.kind().is_wall() && !busy.contains(&b.owner()))
            .min_by_key(|b| {
                let penalty = match b.kind() {
                    B::LumberCamp | B::MiningCamp | B::Mill => 0,
                    B::Barracks | B::Market | B::Blacksmith => 3,
                    B::TownCenter => 11,
                    _ => 8,
                };
                (gap(from, b.center()) as i32 + penalty, b.id())
            });
        route.watching = anchor.map(|b| b.owner());
        if anchor.is_none() && !fleeing {
            let stalled = route.last.is_some_and(|(p, t)| near(from, p, 3) && v.now >= t + 14);
            if route.last.is_none_or(|(p, _)| !near(from, p, 3)) || stalled {
                route.last = Some((from, v.now));
            }
            if !stalled && route.destination.is_some_and(|(to, until)|
                !spy.idle() && !near(from, to, 4) && v.now < until)
            {
                return;
            }
            let to = self.expedition(v, from, route.sector);
            route.destination = Some((to, v.now + 30 + gap(from, to) as u64));
            self.send(o, Order::Move { unit: spy.id(), to }, "ride", GOAL, key(to));
            return;
        }
        route.destination = None;
        route.last = Some((from, v.now));
        let at = anchor.map_or(v.home, |b| b.center());
        let trees = v.w.resources_in(None, around(from, 8));
        let mut best = None;
        for dy in -7..=7 {
            for dx in -7..=7 {
                let to = TileCoord::new(from.x + dx, from.y + dy);
                let d = distance_squared(to, from);
                if !(9..=52).contains(&d) || self.banned(GOAL, key(to)) || risk(to)
                    || (!fleeing && (risk(toward(from, to, 2))
                        || d > 16 && risk(toward(from, to, 4))))
                    || v.w.passable(to) != Some(true)
                    || close.iter().any(|b| b.footprint().contains(to))
                    || trees.iter().any(|t| t.tile == to) { continue; }
                let separation = danger.iter().map(|t| distance_squared(to, *t)).min().unwrap_or(144);
                // Prefer ground within the line of sight of an outlying
                // building over a closer approach to the town itself.
                let visible = close.iter().any(|b| b.complete()
                    && Some(b.owner()) == route.watching
                    && near(to, b.center(), i32::from(b.state.los)));
                let cost = distance_squared(to, at) * 3 + (d - 14).abs()
                    + if visible { 0 } else { 125 }
                    + (64 - separation).max(0) * 24
                    + if v.w.visibility(to) == Visibility::Unexplored { 25 } else { 0 };
                if best.is_none_or(|x| (cost, to) < x) { best = Some((cost, to)); }
            }
        }
        let to = best.map_or_else(|| {
            let away = forts.iter().min_by_key(|(t, _)| distance_squared(*t, from))
                .map_or_else(|| toward(from, v.home, 11), |(t, _)| toward(from, *t, -9));
            self.standable(v, away)
        }, |x| x.1);
        self.send(o, Order::Move { unit: spy.id(), to }, "patrol", GOAL, key(to));
    }
}
