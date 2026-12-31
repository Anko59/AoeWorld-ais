//! Patrolling the edge of a settlement can keep workers sheltering
//! without losing the scouts to the arrows of its Town Center. (From Mill Patrol, r3_269.)
use super::{Ai, View, Out, NONE, GOAL, gap, near, fort, key, around, toward};
use aoe_sdk::{
    BuildingKind as B, CombatStance, EntityId, TileCoord, Unit, Order, Visibility,
    UnitKind as U, PlayerId, distance_squared,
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
    watch: BTreeMap<EntityId,(TileCoord,u64)>,
    rings: [usize;2],
    sample: u64,
    supply: u32,
    enlisted: usize,
    requested: usize,
}

impl Ai {
    /// Two scouts can divide the search. The Steward walks a short arc
    /// close to home. Where the initial grove will not last to Castle,
    /// the rider must locate the next good stand before going raiding.
    fn timber_scout(&mut self, v: &View<'_>, o: &mut Out<'_>, u: &Unit, fast: bool) -> bool {
        let now = v.now;
        let home = v.home;
        let land = &mut self.patrol;
        if land.sample <= now {
            land.sample = now + 18;
            let trees = v.w.resources_in(Some(aoe_sdk::ResourceKind::Wood),around(home,65));
            land.supply = trees.iter().map(|tree|u32::from(tree.remaining)).sum();
        }
        let limit = if fast {
            if land.supply > 5200 {90} else if land.supply>2750 {220} else {470}
        } else if land.supply>4000 {280} else {950};
        if now>=limit {return false;}
        if land.watch.get(&u.id()).is_some_and(|(to,end)| !near(*to,u.tile(),4) && !u.idle() && now<*end) {
            return true;
        }
        let (w,h) = v.w.map_size();
        let centre = TileCoord::new(w/2,h/2);
        let inland = f64::from(centre.y-home.y).atan2(f64::from(centre.x-home.x));
        let index = usize::from(fast);
        let mut goal = None;
        for _ in 0..28 {
            let step = self.patrol.rings[index];
            self.patrol.rings[index]+=1;
            let angle = inland+if fast {0.52*(step%12) as f64} else {-0.48*(step%13) as f64};
            let r = if fast { [38.,61.,26.][step/12%3] } else { [21.,43.,32.,56.][step/13%4] };
            let at = TileCoord::new(home.x+(angle.cos()*r) as i32,home.y+(angle.sin()*r) as i32);
            if at.x<3 || at.y<3 || at.x>=w-3 || at.y>=h-3 || self.covered(at,20)
                || self.banned(GOAL,key(at)) || v.w.visibility(at)!=Visibility::Unexplored {continue;}
            goal=Some(at);
            break;
        }
        if let Some(to)=goal {
            self.patrol.watch.insert(u.id(),(to,now+if fast {45}else{65}));
            self.send(o,Order::Move{unit:u.id(),to},"survey",GOAL,key(to));
            return true;
        }
        false
    }

    /// Keep the scouts separate from soldiers that will be mustered
    /// into a formation. Hand the surviving foot back for the first war.
    pub fn patrols(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
        let now = v.now;
        if (18..960).contains(&now) && let Some(surveyor)=v.w.my_units(Some(U::Steward)).first() {
            if !self.timber_scout(v,o,surveyor,false) && self.patrol.watch.remove(&surveyor.id()).is_some() {
                let to=self.standable(v,v.home);
                self.send(o,Order::Move{unit:surveyor.id(),to},"survey return",GOAL,key(to));
            }
        }
        if now < 60 { return; }
        self.patrol.routes.retain(|id, _| v.w.unit(*id).is_some_and(|u| u.alive() && u.mine));
        let mut scouts = Vec::new();
        if let Some(spy) = self.war.spy.and_then(|id| v.w.unit(id)).filter(Unit::alive) {
            if now>=480 || !self.timber_scout(v,o,&spy,true) {scouts.push(spy);}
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

    /// Attack orders take precedence over formation moves, so pick
    /// these men only after groups have received their marching orders.
    pub fn intercept(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.foes.is_empty() || v.men.is_empty() {
            return;
        }
        let mut priority = Vec::new();
        let throne=self.court.seat.unwrap_or(v.home);
        for e in &v.foes {
            let at=e.tile();
            let royal=e.kind()==U::King;
            let crown=near(at,throne,18);
            let engine=self.of(e.kind()).siege;
            let rear=e.kind()==U::Monk || super::battery::bolt(e.kind());
            if !royal && !engine && !rear {continue;}
            let distance=gap(v.hold(at),at) as i32;
            let key=if royal {0} else if engine && (distance<=15 || crown) {1}
                else if rear && (crown || !self.covered(at,10)) {
                    if e.kind()==U::Monk {2} else {3}
                } else {continue;};
            priority.push((key,!crown,e.state.hp/16,distance,e.id(),at));
        }
        if priority.len()>36 {
            priority.select_nth_unstable(36);
            priority.truncate(36);
        }
        priority.sort_unstable();
        let mut used=BTreeSet::new();
        let mut calls=0;
        for (role,away,_,distance,target,at) in priority {
            if calls>=8 || o.sent>=99 {break;}
            let mut candidates=Vec::new();
            for u in &v.men {
                let t=self.of(u.kind());
                let d=distance_squared(u.tile(),at);
                let reach=match role {
                    0=>21,1=>if away {13} else {18},_=>if t.rider {10} else {6}
                };
                if d>reach*reach || t.siege || used.contains(&u.id()) || role!=0 && t.ranged {continue;}
                let on=u.state.attack_target;
                if on!=Some(target) && role>=2 && on.is_some() {
                    if d>if t.rider {36} else {16} {continue;}
                    if on.is_some_and(|id|self.known.get(&id).is_some_and(|k|
                        matches!(k.kind,B::TownCenter|B::Castle))) {continue;}
                }
                // A monk or gun is vulnerable when a few men are already
                // through its screen. Do not send the whole first line.
                candidates.push((on!=Some(target),d+if t.spear {20} else if t.rider {-17} else {0},u.id()));
            }
            candidates.sort_unstable();
            let limit=match role {
                0=>17,1=>if !away || distance<8 {6} else {4},2=>3,_=>2
            };
            let mut units=Vec::new();
            for (fresh,_,id) in candidates.into_iter().take(limit) {
                used.insert(id);
                if fresh {units.push(id);}
            }
            if !units.is_empty() {
                let label=if role>=2 {"screen strike"} else {"intercept"};
                self.send(o,Order::AttackSelection{units,target},label,NONE,0);
                calls+=1;
            }
        }
    }
}
