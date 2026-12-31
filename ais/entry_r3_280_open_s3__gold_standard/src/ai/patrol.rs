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
    arrived: u64,
    surveyed: BTreeMap<PlayerId,u64>,
    checked: BTreeMap<EntityId,u64>,
    visit: Option<(EntityId,u64)>,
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
                || self.banned(GOAL,key(at)) || v.w.visibility(at)!=Visibility::Unexplored
                || v.w.passable(at)==Some(false) {continue;}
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
        let outskirts=self.patrol.supply<3600 || self.frontier.imports;
        let forts:Vec<_>=self.known.values().filter(|k|fort(k.kind) && near(k.at(),from,80))
            .map(|k|k.at()).take(16).collect();
        let step = (w.max(h) / 42).max(12);
        for j in (7..h - 4).step_by(step as usize) {
            for i in (7..w - 4).step_by(step as usize) {
                let t = TileCoord::new(i, j);
                if v.w.visibility(t) != Visibility::Unexplored
                    || v.w.passable(t) == Some(false)
                    || self.banned(GOAL, key(t))
                    || self.patrol.waypoints.get(&t).is_some_and(|until| *until > v.now)
                {
                    continue;
                }
                let radius = gap(base, t) as i32;
                if radius < if outskirts {25} else {47} {continue;}
                let likely = if outskirts {
                    (radius-56).abs()
                } else if w.max(h) <= 176 {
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
                let steps=gap(t,from) as i32;
                // Keep the first part of the route clear of known archers.
                let exposed=forts.iter().any(|&p|near(t,p,16)
                    || near(toward(from,t,steps.min(11)),p,13)
                    || near(toward(from,t,steps.min(23)),p,12));
                let score = steps + likely * 5 / 4 + if overlap {130} else {0}
                    + if exposed {108} else {0};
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
        // An empty TC has no archers. Risk an early scout on a direct
        // attack when an evacuation has left the King out in the open.
        if let Some(king)=v.foes.iter().filter(|e|e.kind()==U::King && e.alive()
            && near(e.tile(),from,13)).min_by_key(|e|distance_squared(e.tile(),from)) {
            if spy.state.attack_target!=Some(king.id()) {
                self.send(o,Order::Attack{unit:spy.id(),target:king.id()},"regicide",NONE,0);
            }
            route.visit=None;
            return;
        }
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
        // Look past the outer buildings once. A report of an idle
        // King survives even if this scout takes fire before returning.
        if (225..1250).contains(&v.now) && spy.health()>0.68 && danger.is_empty()
            && route.hit.is_none_or(|(_,t)|v.now>t+95)
            && !forts.iter().any(|(t,r)|*r>9 && near(*t,from,20))
            && let Some(hall)=close.iter().filter(|b|b.kind()==B::TownCenter &&
                route.checked.get(&b.id()).is_none_or(|t|*t<=v.now))
                .min_by_key(|b|distance_squared(from,b.center())) {
            let at=hall.center();
            let id=hall.id();
            if near(at,from,5) || route.visit.is_some_and(|(b,t)|b==id && v.now>=t) {
                route.checked.insert(id,v.now+550);
                route.visit=None;
            } else if route.visit.is_some_and(|(b,_)|b==id) && !spy.idle() {
                return;
            } else {
                let to=self.standable(v,toward(at,from,4));
                if !self.banned(GOAL,key(to)) {
                    route.visit=Some((id,v.now+30));
                    self.send(o,Order::Move{unit:spy.id(),to},"inspect",GOAL,key(to));
                    return;
                }
                route.checked.insert(id,v.now+60);
            }
        }
        let fleeing = risk(from) || danger.iter().any(|d| near(*d, from, 6));
        // Periodic reports from several settlements are more useful
        // than watching the same lumber camp for twenty minutes.
        let stay=if self.patrol.supply<3600 || self.frontier.imports {24} else {53};
        if let Some(owner)=route.watching && v.now>=route.arrived+stay {
            route.surveyed.insert(owner,v.now+280);
            route.sector=(route.sector+1)%3;
            route.watching=None;
        }
        let anchor = close.iter().filter(|b| !b.kind().is_wall() && !busy.contains(&b.owner())
            && !route.surveyed.get(&b.owner()).is_some_and(|until|*until>v.now))
            .min_by_key(|b| {
                let penalty = match b.kind() {
                    B::LumberCamp | B::MiningCamp | B::Mill => 0,
                    B::Barracks | B::Market | B::Blacksmith => 3,
                    B::TownCenter => 11,
                    _ => 8,
                };
                (gap(from, b.center()) as i32 + penalty, b.id())
            });
        if route.watching!=anchor.map(|b|b.owner()) {
            route.arrived=v.now;
            route.watching=anchor.map(|b|b.owner());
        }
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
        for e in &v.foes {
            let royal = e.kind() == U::King;
            if !royal && !self.of(e.kind()).siege { continue; }
            let at = e.tile();
            let distance = gap(v.hold(at), at) as i32;
            let crown = self.court.seat.is_some_and(|c| near(at, c, 18));
            if royal || distance <= 15 || crown {
                priority.push((!royal, !crown, distance, e.id(), at));
            }
        }
        priority.sort_unstable();
        let mut used = BTreeSet::new();
        for (ordinary, away, distance, target, at) in priority.into_iter().take(6) {
            let mut guards: Vec<&Unit> = v.men.iter().filter(|u| {
                !self.of(u.kind()).siege && !used.contains(&u.id())
                    && (!ordinary || !self.of(u.kind()).ranged)
                    && near(u.tile(), at, if ordinary && away { 12 } else { 18 })
            }).collect();
            guards.sort_unstable_by_key(|u| {
                let t = self.of(u.kind());
                let d = gap(u.tile(), at) as i32;
                (u.state.attack_target != Some(target), d + if t.spear { 3 } else { 0 }
                    - if t.rider { 3 } else { 0 }, u.id())
            });
            let limit = if !ordinary { 16 } else if !away || distance < 8 { 6 } else { 4 };
            let mut units = Vec::new();
            for u in guards.into_iter().take(limit) {
                used.insert(u.id());
                if u.state.attack_target != Some(target) {
                    units.push(u.id());
                }
            }
            if !units.is_empty() {
                self.send(o, Order::AttackSelection { units, target }, "intercept", NONE, 0);
            }
        }
        // Catch visible Monks before they can take a second soldier.
        // Leave the swords already engaged with their front line alone.
        let mut budget=(v.men.len()/6+1).min(12);
        for e in v.foes.iter().filter(|e|e.kind()==U::Monk).take(16) {
            if budget==0 || o.sent>=87 {break;}
            let at=e.tile();
            let target=e.id();
            let mut guards:Vec<_>=v.men.iter().filter(|u|{
                if !near(at,u.tile(),13) || used.contains(&u.id()) {return false;}
                let t=self.of(u.kind());
                if t.siege || t.spear || !near(at,u.tile(),if t.rider {13} else if t.ranged {9} else {5}) {
                    return false;
                }
                u.state.attack_target.is_none_or(|id| id==target || near(at,u.tile(),3)
                    || v.w.unit(id).is_some_and(|x|!x.is_military()))
            }).collect();
            guards.sort_unstable_by_key(|u|{
                let t=self.of(u.kind());
                (u.state.attack_target!=Some(target),!t.rider && !t.ranged,
                    distance_squared(u.tile(),at),u.id())
            });
            let mut units=Vec::new();
            for u in guards.into_iter().take(budget.min(2)) {
                budget-=1;
                used.insert(u.id());
                if u.state.attack_target!=Some(target) {units.push(u.id());}
            }
            if !units.is_empty() {
                self.send(o,Order::AttackSelection{units,target},"disrupt",NONE,0);
            }
        }
    }
}
