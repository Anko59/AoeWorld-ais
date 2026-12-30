//! Leave the Steward to defend the oldest town and place the King
//! behind the line of settlements. Maintain a warning perimeter and
//! restore the defences of captured towns before moving on.
use super::{Ai, NONE, View, Out, near, gap, toward, fort, trains};
use aoe_sdk::{Building, BuildingKind as B, UnitTask, UnitKind as U, EntityId, TileCoord,
              Unit, Order, distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Court {
    destination: Option<(EntityId, u64)>,
    pub capital: Option<TileCoord>,
    pub watch_until: u64,
    health: Option<(EntityId,u32)>,
    repairs: BTreeMap<EntityId, (EntityId,u64)>,
    pub stone: bool,
    watching: usize,
    // Grid of recent military sightings. Turning the camera away should
    // not make a route safe for the King.
    hostile: BTreeMap<TileCoord,u64>,
    pursuit: Option<(EntityId,u64)>,
}

fn seat(b: &Building) -> bool {
    b.complete() && matches!(b.kind(),B::Castle | B::TownCenter)
}

fn condition(b: &Building) -> i32 {
    (100 * u64::from(b.state.hp) / u64::from(b.state.max_hp.max(1))) as i32
}

impl Ai {
    // Distance from the line segment. Ignore the first few tiles during a
    // desperate evacuation, but never run right through an enemy camp.
    fn lane(&self, v:&View<'_>, from:TileCoord, to:TileCoord, desperate:bool) -> bool {
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        let len = (dx*dx + dy*dy).max(1) as f64;
        let clear = |p:TileCoord, radius:f64| {
            let x = p.x - from.x;
            let y = p.y - from.y;
            let t = (f64::from(x*dx + y*dy)/len).clamp(0.,1.);
            let r = if desperate {radius.min((len.sqrt()*t*0.6).max(0.))} else {radius};
            (x as f64 - dx as f64*t).powi(2) + (y as f64 - dy as f64*t).powi(2) >= r*r
        };
        if !self.known.values().all(|b| !fort(b.kind) || clear(b.at(),14.))
            || !v.foes.iter().all(|e| !self.armed(v,e) || clear(e.tile(),13.))
            || !self.court.hostile.keys().all(|&p|clear(p,11.))
        {
            return false;
        }
        // A straight line can hide a diversion across a different
        // valley. Check the planned walk before leaving shelter.
        if !v.w.land_known(from) {return true;}
        let Some(route)=v.w.land_route(from,to) else {return false;};
        let direct=len.sqrt();
        if route.len() as f64 > (22.+direct*1.65).min(135.) {return false;}
        let mut previous=from;
        let mut travelled=0.;
        let mut next=0.;
        for p in route {
            travelled+=gap(previous,p);
            previous=p;
            if travelled>138. || travelled>24.+direct*1.7 {return false;}
            if travelled<next || desperate && travelled<10. {continue;}
            next=travelled+4.;
            if self.covered(p,12) || self.court.hostile.keys().any(|q|near(*q,p,10)) {
                return false;
            }
        }
        true
    }

    pub fn crown(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        self.court.hostile.retain(|_,until|*until>v.now);
        if v.castle() && !v.towns.is_empty() {
            for e in &v.foes {
                if !self.armed(v,e) {continue;}
                let p=e.tile();
                let cell=TileCoord::new(p.x.div_euclid(6)*6+3,p.y.div_euclid(6)*6+3);
                self.court.hostile.insert(cell,v.now+32);
            }
        }
        let seated = v.b.iter().find_map(|b| {
            b.garrison().iter().find(|u| u.kind == U::King).map(|u| (b, u.id))
        });
        self.court.capital = seated.map(|(b, _)| b.center());
        if v.castle() { self.repair_towns(v,o); }
        let clear = |p| !v.foes.iter().any(|e| e.is_military() && near(e.tile(),p,24));
        let room = |s:&Building| seat(s) && s.garrison().len() < usize::from(s.garrison_capacity());
        let Some((b,king)) = seated else {
            if let Some(king) = v.w.own_units(Some(U::King)).next()
                && (king.idle() || self.due("royal escort", v.now, 6))
            {
                let at = king.tile();
                let wanted = self.court.destination.filter(|(_, t)| t + 88 > v.now).map(|d| d.0);
                let mut seats: Vec<_> = v.b.iter().filter(|s| room(s)).collect();
                seats.sort_by_key(|s| {
                    let distance = gap(at,s.center()) as i32;
                    (distance + if clear(s.center()) {0} else {65}
                        - if wanted==Some(s.id()) {88} else {0},s.id())
                });
                let reachable=|s:&&&Building| v.walk(at,s.center());
                if let Some(s)=seats.iter().take(6).find(|s|self.lane(v,at,s.center(),true))
                    .or_else(||seats.iter().find(reachable)).or(seats.first()) {
                    if !king.idle() && self.court.pursuit.is_some_and(|(id,t)| id==s.id() && v.now<t+25) {
                        return;
                    }
                    self.court.pursuit=Some((s.id(),v.now));
                    self.send(o, Order::Garrison {unit:king.id(),building:s.id()}, "reseat", NONE, 0);
                }
            }
            return;
        };
        self.court.pursuit=None;
        if v.towns.len()<2 && v.done(B::Castle)==0 {return;}
        let here = b.center();
        let hurt = self.court.health.is_some_and(|(id,hp)| id==b.id() && hp > b.state.hp as u32);
        self.court.health = Some((b.id(),b.state.hp as u32));
        let hostiles = v.foes.iter().filter(|e| self.armed(v,e) && near(e.tile(),here,32));
        let assault = hostiles.clone().take(6).count()>=6 || hurt;
        let imminent = assault && (condition(b)< 42 || hostiles.clone()
            .filter(|e| self.of(e.kind()).siege && near(e.tile(),here,13)).count()>=2);
        let flee = imminent || (assault && !hostiles.clone().any(|e| near(e.tile(),here,9))
            && hostiles.count() > v.men.iter().filter(|m| near(m.tile(),here,24)).count()+3);
        if assault {
            self.court.watch_until = v.now + 12;
        }
        // A quiet capital and a capital outside the current view can
        // look alike. Inspect the approach before asking the King to walk.
        if v.w.visibility(here) != aoe_sdk::Visibility::Visible {
            return;
        }
        if !flee && (!self.due("sanctuary",v.now,22) || !clear(here)
            || self.court.destination.is_some_and(|(_,t)| t+180 > v.now)) {return;}
        // Enemies converge on the first Town Center even after seeing
        // later ones. That town also has a Steward to hold it to zero.
        let threats: Vec<_> = self.known.values().filter(|k| fort(k.kind) || trains(k.kind))
            .map(|k| k.at()).collect();
        let safety = |s: &Building| {
            let p = s.center();
            let nearest = threats.iter().map(|t|distance_squared(*t,p)).min().unwrap_or(10000);
            let behind = (nearest as f64).sqrt().min(105.) as i32;
            let supported = v.towns.iter().filter(|t|near(**t,p,36)).take(4).count() as i32;
            behind + 4*supported + condition(s)/3
                + if s.kind()==B::Castle {40} else {0}
                - if near(v.home,p,4) {33} else {0}
        };
        let mut choices:Vec<_> = v.b.iter().filter(|s| room(s) && s.id()!=b.id()
                && condition(s)>=75 && clear(s.center()) && near(s.center(),here,if flee {118} else {66}))
            .map(|s| {
                let way = gap(here,s.center()) as i32;
                let escape = if flee {v.foes.iter().filter(|e| e.is_military()).map(|e| gap(e.tile(),s.center()) as i32).min().unwrap_or(50).min(50) - way/2} else {-way/4};
                (safety(s)+escape,s)
            }).collect();
        choices.sort_by_key(|(score,s)| (-*score,s.id()));
        let margin = safety(b)+20;
        if let Some((_,s)) = choices.into_iter().take(5).find(|(score,s)| {
            (flee || *score>margin) && self.lane(v,here,s.center(),imminent)
        }) {
            self.court.destination = Some((s.id(), v.now));
            eprintln!("{}s King {:?} -> {:?} escape {flee}",v.now,b.id(),s.id());
            self.send(o,Order::Ungarrison{building:b.id(),unit:Some(king)},"court", NONE,0);
        }
    }

    fn repair_towns(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        self.court.repairs.retain(|_,(_,t)| *t>v.now);
        for u in &v.v {
            if !u.idle() && self.court.repairs.contains_key(&u.id()) {o.busy.insert(u.id());}
        }
        if !self.due("inspect",v.now,8) {return;}
        let mut damaged:Vec<_> = v.b.iter().filter(|b| seat(b) && condition(b)<80).collect();
        damaged.sort_unstable_by_key(|b| (Some(b.center())!=self.court.capital,condition(b),b.id()));
        self.court.stone = !damaged.is_empty() && o.bank.stone<45;
        if o.bank.wood<10 || o.bank.stone<3 {return;}
        for b in damaged.into_iter().take(4) {
            let p = b.center();
            let danger = v.foes.iter().filter(|e| self.armed(v,e) && near(e.tile(),p,13)).count();
            if danger>3 && danger > v.men.iter().filter(|u| near(u.tile(),p,14)).count() {continue;}
            let staffed = self.court.repairs.values().filter(|(id,_)| *id==b.id()).count();
            let count = if condition(b)<55 || danger>0 {6usize} else {3};
            if staffed>=count {continue;}
            let mut workers:Vec<_> = v.v.iter().filter(|u| near(u.tile(),p,32)
                && !o.busy.contains(&u.id())
                && !matches!(u.state.task,UnitTask::Building | UnitTask::Seeding | UnitTask::Farming))
                .map(|u| (distance_squared(u.tile(),p) + if u.idle() {0} else {70},u.id())).collect();
            workers.sort_unstable();
            let builders:Vec<_> = workers.into_iter().take(count-staffed).map(|x|x.1).collect();
            if builders.is_empty() {continue;}
            for &id in &builders {
                self.court.repairs.insert(id,(b.id(),v.now+32));
                o.busy.insert(id);
            }
            self.send(o,Order::Construct{builders,building:b.id()},"restore",NONE,0);
        }
    }

    pub fn watch(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.count<40 || !v.can(B::Outpost) || o.bank.wood<100 || o.bank.stone<10
            || !self.due("horizon",v.now,24) || v.total(B::Outpost)>v.done(B::Outpost)
            || v.total(B::Outpost)>=v.towns.len().min(12) || v.towns.is_empty() {return;}
        let sight:Vec<_> = v.b.iter().filter(|b| b.kind()==B::Outpost).map(Building::center).collect();
        let turn = self.court.watching;
        self.court.watching+=1;
        let p = v.towns[turn%v.towns.len()];
        let (w,h) = v.w.map_size();
        let front = self.war.front().unwrap_or(TileCoord::new(w/2,h/2));
        let choice = (0..8).map(|i|{
            let a = std::f64::consts::FRAC_PI_4 * i as f64;
            TileCoord::new(p.x+(15.*a.cos()) as i32,p.y+(15.*a.sin()) as i32)
        }).filter(|t| t.x>9 && t.y>9 && t.x<w-9 && t.y<h-9
            && !self.covered(*t,19) && !sight.iter().any(|p|near(*p,*t,34)))
            .min_by_key(|t|(distance_squared(*t,front),*t));
        if let Some(t) = choice {self.build(v,o,B::Outpost,t,8,1);}
    }

    /// Build the first Castle behind the original town so that the two
    /// cover one another. Keep the stone of the next settlement.
    pub fn keep(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.count < 64 || v.towns.len() < 3 || v.total(B::Castle) > 0
            || !v.can(B::Castle) || o.bank.stone < v.building_cost(B::Castle).stone + 100
            || !self.due("keep", v.now, 12)
        {
            return;
        }
        let behind = self.war.front().map_or(v.home, |at| toward(v.home, at, -8));
        self.build(v, o, B::Castle, behind, 11, 7);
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
            let crown = self.court.capital.is_some_and(|c| near(at, c, 18));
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
    }
}
