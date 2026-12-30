//! Open fresh ground before the nearby stands give out. A route to a
//! distant camp is a one-off expense. A long delivery is paid every trip.
use super::{Ai, View, Out, GOAL, NODE, around, key, near, gap, toward};
use aoe_sdk::{BuildingKind as B, UnitKind as U, ResourceKind as R, Order,
    TileCoord, EntityId, Visibility, distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Frontier {
    // Reservations are for an area, not just for the one tile the explorer visits.
    sent: BTreeMap<EntityId,(TileCoord,u64)>,
    visited: Vec<(TileCoord,u64)>,
    turn: usize,
    idle: usize,
    thin: u64,
    pub imports: bool,
}

impl Ai {
    /// A short interruption at one tree is normal. React much earlier
    /// if a whole woodcutting crew has already run out of work.
    pub fn timber_balance(&mut self, v:&View<'_>, idle:usize) {
        let n=v.count.max(1);
        let s=v.eco.stockpile();
        let logs=v.eco.state.recent_deliveries[1] as usize;
        let low=s.wood<425 && logs<n*3 && (logs<85 || self.work.census[1]*8<n ||
            idle*9>=n || self.work.timber<8);
        let f=&mut self.frontier;
        f.idle=idle;
        if !low {
            f.thin=0;
        } else if f.thin==0 {
            f.thin=v.now;
        }
        let continued=low && (v.now>=f.thin+24 || idle>=6 || self.land.treeless);
        f.imports=v.castle() && n>=23 && (continued || s.wood<210 && idle*6>=n && logs<n*3);
        self.work.barren=f.imports && (logs<n*2 || idle*5>=n);
    }

    /// Probe the unknown in several directions from the nearest settlement.
    /// The original Steward is free after the opening survey. Only send
    /// villagers who are still idle after the normal assignment round.
    pub fn explore_resources(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        let now=v.now;
        if now<950 || v.towns.is_empty() || o.sent>60 || !self.due("prospect",now,6) {return;}
        let n=v.count;
        let thin=self.frontier.imports || v.eco.stockpile().wood<300 &&
            (self.land.wood<1250 && n<60 || self.frontier.idle>=8 && self.work.timber<n/5);
        let ore=n>=40 && v.eco.stockpile().gold<230 && self.land.gold_room<n/6+4;
        if !thin && !ore {return;}
        self.frontier.visited.retain(|p|p.1>now);
        self.frontier.sent.retain(|id,(_,t)|*t>now && v.w.unit(*id)
            .is_some_and(|u|u.mine && u.alive() && !u.idle() && u.state.gathering.is_none()));
        let mut choices=Vec::new();
        if self.work.growth<425 && now>=962 {
            if let Some(u)=v.w.own_units(Some(U::Steward)).find(|u|u.idle() && !o.busy.contains(&u.id())) {
                choices.push(u);
            }
        }
        let max=(self.frontier.idle/4).min(8);
        if self.frontier.sent.len()<max && self.war.danger()<6.0 {
            choices.extend(v.v.iter().filter(|u|u.idle() && !o.busy.contains(&u.id()))
                .take(18).copied());
        }
        if choices.is_empty() {return;}
        let origin=v.towns[self.frontier.turn%v.towns.len()];
        self.frontier.turn+=1;
        let (w,h)=v.w.map_size();
        let mut candidates=Vec::new();
        let radius=if self.frontier.imports {10} else {7};
        for j in -radius..=radius {
            for i in -radius..=radius {
                let t=TileCoord::new(origin.x+10*i,origin.y+10*j);
                if t.x<2 || t.y<2 || t.x>=w-2 || t.y>=h-2 ||
                    v.w.visibility(t)!=Visibility::Unexplored || v.w.passable(t)==Some(false)
                    || self.banned(GOAL,key(t)) ||
                    self.frontier.visited.iter().any(|(a,_)|near(*a,t,15)) ||
                    self.frontier.sent.values().any(|(a,_)|near(*a,t,22)) {continue;}
                let mut open=0;
                for (dx,dy) in [(0,6),(0,-6),(6,0),(-6,0)] {
                    let p=TileCoord::new(t.x+dx,t.y+dy);
                    if v.w.visibility(p)==Visibility::Unexplored {open+=1;}
                }
                let d=gap(t,origin) as i32;
                if d<=104 && (d<40 || open>0) {
                    candidates.push((d-open*6,t));
                }
            }
        }
        candidates.sort_unstable();
        for (_,to) in candidates.into_iter().take(24) {
            if self.covered(to,21) || self.losses.iter().any(|p|near(p.1,to,18)) {continue;}
            let Some(u)=choices.iter().min_by_key(|u|distance_squared(u.tile(),to)
                +if u.kind()==U::Steward {0} else {1400}) else {return;};
            let from=u.tile();
            let d=gap(from,to) as i32;
            if d>144 || (0..d).step_by(10).any(|s|self.covered(toward(from,to,s),14)) {continue;}
            self.frontier.visited.push((to,now+250));
            self.frontier.sent.insert(u.id(),(to,now+160));
            o.busy.insert(u.id());
            self.send(o,Order::Move{unit:u.id(),to},"prospect",GOAL,key(to));
            break;
        }
    }

    /// A last resort for ground with neither forests nor a local mine.
    /// Long hauls to individual sites cost no startup wood. These workers
    /// also expose the terrain for a future camp and check old reports.
    pub fn distant_jobs(&mut self, v:&View<'_>, o:&mut Out<'_>) {
        if !self.frontier.imports || self.frontier.idle<4 || o.sent>55
            || !self.due("haul",v.now,12) || v.towns.is_empty() {return;}
        let mut pool:Vec<_>=v.v.iter().filter(|u|u.idle() && !o.busy.contains(&u.id())).collect();
        if pool.len()<2 {return;}
        let at=v.towns[(v.now/12) as usize%v.towns.len()];
        let mut choices=Vec::new();
        for (resource,drop) in [(R::Gold,B::MiningCamp),(R::Wood,B::LumberCamp),
                                 (R::Stone,B::MiningCamp),(R::Food,B::Mill)] {
            if resource==R::Stone && v.eco.stockpile().stone>800 {continue;}
            let mut list=v.w.resources_in(Some(resource),around(at,if resource==R::Food {37} else {75}));
            list.retain(|p| !self.banned(NODE,p.id) && !v.w.known_water(p.tile));
            list.sort_unstable_by_key(|p|distance_squared(at,p.tile));
            let depots:Vec<_>=v.b.iter().filter(|b|b.complete() &&
                (b.kind()==drop || b.kind()==B::TownCenter)).map(|b|b.center()).collect();
            for node in list.into_iter().take(64) {
                let t=node.tile;
                let steps=depots.iter().map(|d|gap(*d,t) as i32).min().unwrap_or(100);
                if steps<10 || steps>70 || self.cursed(t,10) ||
                    self.losses.iter().rev().take(24).any(|(_,p)|near(t,*p,14)) {continue;}
                let value=match resource {R::Wood=>2,R::Gold=>3,R::Stone=>5,R::Food=>4};
                let old=v.w.visibility(t)!=Visibility::Visible;
                choices.push((value*steps+if old {12} else {0},node.id,t,resource,old));
            }
        }
        choices.sort_unstable_by_key(|c|(c.0,c.1));
        let mut sent=0;
        for (_,id,t,k,fog) in choices.into_iter().take(18) {
            if self.covered(t,18) || v.foes.iter().any(|u|near(u.tile(),t,14) && self.armed(v,u)) {continue;}
            pool.sort_unstable_by_key(|u|(distance_squared(t,u.tile()),u.id()));
            for _ in 0..if fog {1} else {3} {
                let Some(worker)=pool.first() else{return};
                if sent>=7 || o.sent>=60 {return;}
                if !near(worker.tile(),t,85) || !v.reach(worker.tile(),t) {break;}
                let unit=worker.id();
                pool.remove(0);
                o.busy.insert(unit);
                let name=match k {R::Wood=>"timber",R::Gold=>"ore",_=>"haul"};
                self.send(o,Order::Gather{unit,resource:id},name,NODE,id);
                sent+=1;
            }
            // Avoid blindly filling a site whose order is still in flight.
            self.ban(NODE,id,v.now+if fog {48} else {29});
        }
    }
}
