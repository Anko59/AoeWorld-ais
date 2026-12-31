//! A small force sent against the nearest unguarded workplaces. Ride
//! around the town if necessary. Keep the horsemen together by having
//! laggards follow a lead rider until they can share the next attack.
use super::{Ai,View,Out,GOAL,NONE,near,gap,fort,key};
use aoe_sdk::{BuildingKind as B,EntityId,Order,TileCoord,Unit,UnitKind as U,UnitTask, Visibility,distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Raid {
    party: BTreeSet<EntityId>,
    last: BTreeMap<EntityId,(TileCoord,u64)>,
    mark: Option<(TileCoord,u64)>,
    visited: BTreeMap<TileCoord,u64>,
    trail: BTreeMap<EntityId,(TileCoord,u64)>,
    pub called: usize,
    pub focus: Option<TileCoord>,
    wait: u64,
    lost: u64,
    position: Option<(TileCoord,u64)>,
    hits: u32,
}

fn radius(kind:B)->i32 {
    if kind==B::TownCenter { 8 } else { 12 }
}
fn avoid(from:TileCoord, to:TileCoord, centre:TileCoord, range:i32)->i32 {
    let x = (to.x-from.x) as f64;
    let y = (to.y-from.y) as f64;
    let a = (centre.x-from.x) as f64;
    let b = (centre.y-from.y) as f64;
    let t = ((a*x+b*y)/(x*x+y*y).max(1.)).clamp(0.,1.);
    let closest = (x*t-a).hypot(y*t-b);
    (f64::from(range)-closest).max(0.).ceil() as i32
}

impl Ai {
    /// Target the workers who must walk the longest distance back to
    /// safety. Keep hitting an injured worker rather than chasing another.
    pub fn strike_worker(&mut self, v:&View<'_>,o:&mut Out<'_>, riders:&[&Unit],at:TileCoord,solo:bool)->bool {
        let reach=if solo {9} else {14};
        let guards:Vec<_>=self.known.values().filter(|k|fort(k.kind) && near(k.at(),at,28)).collect();
        let best=v.foes.iter().filter(|e|matches!(e.kind(),U::Villager | U::King | U::TradeCart)
              && near(at,e.tile(),reach))
            .filter(|e|e.kind()==U::King || !guards.iter().any(|k|
                avoid(at,e.tile(),k.at(),radius(k.kind)-i32::from(!solo))>0))
            .min_by_key(|e|{
                let distance=gap(at,e.tile()) as i32;
                let bonus=match (e.kind(),e.state.task) {
                    (U::King,_)=>120,
                    (U::TradeCart,_)=>-12,
                    (_,UnitTask::Building)=>7,
                    (_,UnitTask::Gathering | UnitTask::Farming)=>2,
                    _=>0,
                };
                let chasing=riders.iter().any(|r|r.state.attack_target==Some(e.id()));
                (distance*3+ i32::from(e.state.hp)/3 - bonus - i32::from(chasing)*13,e.id())
            });
        let Some(target)=best else{return false};
        let units:Vec<_>=riders.iter().filter(|u|u.state.attack_target!=Some(target.id())).map(|u|u.id()).collect();
        if !units.is_empty() {
            self.send(o,Order::AttackSelection{units,target:target.id()},"foray",NONE,0);
            self.raid.hits+=1;
        }
        true
    }

    fn destination(&mut self,v:&View<'_>,at:TileCoord) -> TileCoord {
        let r=&mut self.raid;
        if let Some((goal,end))=r.mark {
            if v.now<end && !near(goal,at,6) && !self.bans.contains_key(&(GOAL,key(goal))) {
                return goal;
            }
            r.visited.insert(goal,v.now+90);
        }
        r.visited.retain(|_,t| *t>v.now);
        let mut points=Vec::new();
        for k in self.known.values() {
            let priority=match k.kind {
                B::MiningCamp=>-14,
                B::LumberCamp=>-12,
                B::Mill=>-7,
                B::Farm=>2,
                B::House=>13,
                B::TownCenter=>18,
                B::Market | B::Blacksmith | B::Barracks=>20,
                _=>continue
            };
            points.push((k.at(),priority));
        }
        for &(work,time) in r.trail.values() {
            points.push((work,(v.now-time) as i32/4-31));
        }
        let goal=points.into_iter().filter(|(p,_)|!near(*p,at,6)
            && !r.visited.keys().any(|t|near(*t,*p,8)))
            .map(|(p,priority)|{
                let risk=self.known.values().filter(|k|fort(k.kind) && near(k.at(),p,12))
                    .map(|k|if k.kind==B::TownCenter { 24 } else { 85 }).sum::<i32>();
                (gap(at,p) as i32+gap(v.home,p) as i32/3+priority+risk,p)
            }).min().map(|x|x.1)
            .unwrap_or_else(||self.expedition(v,at,1));
        self.raid.mark=Some((goal,v.now+gap(at,goal) as u64+34));
        goal
    }

    /// The waypoint scoring includes the entire short path, so a safe
    /// destination behind the town is approached from the side.
    fn evade(&self,v:&View<'_>,at:TileCoord,goal:TileCoord,guards:&[TileCoord],flee:bool)->TileCoord {
        let towers:Vec<_>=self.known.values().filter(|k|fort(k.kind) && near(k.at(),at,32)).collect();
        let obstacle=towers.iter().any(|k|avoid(at,goal,k.at(),radius(k.kind)+2)>0);
        if !flee && !obstacle && guards.is_empty() {return self.standable(v,goal);}
        let mut best=None;
        for radius_step in [6.,11.,16.] {
            for i in 0..24 {
                let angle=std::f64::consts::TAU*i as f64/24.;
                let to=TileCoord::new(at.x+(radius_step*angle.cos()).round() as i32,
                    at.y+(radius_step*angle.sin()).round() as i32);
                if v.w.passable(to)==Some(false) || self.banned(GOAL,key(to)) {continue;}
                let mut cost=gap(to,goal) as i32*4+(radius_step as i32)*2;
                for k in &towers {
                    let r=radius(k.kind)+2;
                    cost+=avoid(at,to,k.at(),r)*28+(r-gap(to,k.at()) as i32).max(0)*54;
                }
                for &guard in guards {
                    let d=gap(guard,to) as i32;
                    cost+=(13-d).max(0)*if flee {13} else {4}+avoid(at,to,guard,7)*6;
                }
                if best.is_none_or(|b|(cost,to)<b) {best=Some((cost,to));}
            }
        }
        self.standable(v,best.map_or(goal,|b|b.1))
    }

    fn ride(&mut self,v:&View<'_>,o:&mut Out<'_>,men:&[&Unit],to:TileCoord,urgent:bool) {
        for u in men {
            if near(u.tile(),to,2) && !urgent {continue;}
            if !u.idle() && self.raid.last.get(&u.id()).is_some_and(|(p,t)|
                near(*p,to,if urgent {2} else {6}) && v.now<*t+if urgent {5} else {18}) {continue;}
            self.raid.last.insert(u.id(),(to,v.now));
            self.send(o,Order::Move{unit:u.id(),to},"riders",GOAL,key(to));
        }
    }

    pub fn raiding(&mut self,v:&mut View<'_>,o:&mut Out<'_>) {
        self.raid.focus=None;
        if v.now>2220 {return;}
        for e in v.foes.iter().filter(|u|u.kind()==U::Villager) {
            self.raid.trail.insert(e.id(),(e.tile(),v.now));
        }
        if !v.castle(){return;}
        self.raid.trail.retain(|_,(p,t)|v.now<*t+165 && (v.now==*t||v.w.visibility(*p)!=Visibility::Visible));
        let before=self.raid.party.len();
        self.raid.party.retain(|id|v.w.unit(*id).is_some_and(|u|u.alive() && u.mine));
        if self.raid.party.len()<before {
            self.raid.lost=v.now;
            if self.raid.party.is_empty(){
                self.raid.wait=v.now+120;
                eprintln!("{}s patrol lost after {} attack orders",v.now,self.raid.hits);
            }
        }
        if self.war.danger()>3.5 && self.raid.party.iter().any(|id|v.w.unit(*id).is_some_and(|u|near(u.tile(),v.home,36))) {
            self.raid.party.clear();
            self.raid.wait=v.now+80;
        }
        if v.now>=self.raid.wait && self.war.danger()<2. && self.raid.called<6 && v.now<1840 {
            let mounted=v.total(B::Stable)>0;
            let quota:usize=if mounted {4} else {5};
            let mut candidates=v.men.iter().filter(|u| !self.raid.party.contains(&u.id())
                && near(u.tile(),v.home,45) && u.health()>0.72
                && if mounted {self.of(u.kind()).rider && !self.of(u.kind()).ranged}
                    else {matches!(u.kind(), U::LongSwordsman | U::TwoHandedSwordsman)
                        || u.kind()==U::ManAtArms && v.studying(aoe_sdk::Tech::LongSwordsman)});
            let first=if mounted {2} else {4};
            if !self.raid.party.is_empty() || candidates.clone().count()>=first {
                for u in candidates.by_ref().take(quota.saturating_sub(self.raid.party.len()).min(6-self.raid.called)).collect::<Vec<_>>() {
                    self.raid.party.insert(u.id());
                    self.raid.called+=1;
                    eprintln!("{}s {:?} joins patrol of {}",v.now,u.kind(),self.raid.party.len());
                }
            }
        }
        let group:Vec<_>=v.men.iter().filter(|u|self.raid.party.contains(&u.id())).copied().collect();
        let Some(leader)=group.iter().min_by_key(|u|u.id()) else{return};
        v.men.retain(|u|!self.raid.party.contains(&u.id()));
        let at=leader.tile();
        self.raid.focus=Some(at);
        let (here,late):(Vec<_>,Vec<_>)=group.iter().partition(|u|near(at,u.tile(),11));
        self.ride(v,o,&late,at,false);
        let foes:Vec<_>=v.foes.iter().filter(|u|(u.is_military()||u.kind()==U::Scout) && near(u.tile(),at,13)).collect();
        let own=self.worth(here.iter().copied());
        let force=self.worth(foes.iter().copied());
        let danger=self.known.values().any(|k|fort(k.kind) && near(k.at(),at,radius(k.kind)));
        let flee=danger || force>own*0.68 || v.now<self.raid.lost+8;
        if !flee && self.strike_worker(v,o,&here,at,false) {return;}
        if !flee && let Some(e)=foes.iter().filter(|u|!self.covered(u.tile(),10))
            .min_by_key(|u|distance_squared(u.tile(),at)).filter(|u|near(u.tile(),at,6)) {
            let units:Vec<_>=here.iter().filter(|u|u.state.attack_target!=Some(e.id())).map(|u|u.id()).collect();
            if !units.is_empty(){self.send(o,Order::AttackSelection{units,target:e.id()},"skirmish",NONE,0);}
            return;
        }
        if self.raid.position.is_none_or(|(p,_)|!near(p,at,5)) {
            self.raid.position=Some((at,v.now));
        }else if self.raid.position.is_some_and(|(_,t)|v.now>t+17) {
            if let Some((p,_))=self.raid.mark.take(){self.raid.visited.insert(p,v.now+140);}
            self.raid.position=None;
        }
        let guards:Vec<_>=foes.into_iter().map(Unit::tile).take(9).collect();
        if flee {
            if let Some((p,_))=self.raid.mark.take(){self.raid.visited.insert(p,v.now+60);}
            self.raid.wait=v.now+11;
        }
        let retreat=v.now<self.raid.wait;
        let goal=if retreat {v.hold(at)}else{self.destination(v,at)};
        let to=self.evade(v,at,goal,&guards,retreat);
        if here.len()==1 && !late.is_empty() && !retreat && near(at,v.home,35) {
            return;
        }
        self.ride(v,o,&here,to,retreat);
    }
}
