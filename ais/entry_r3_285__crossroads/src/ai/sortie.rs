//! Fight for the actual seats. A siege is a race between the next few
//! volleys, the fall of the town, and the defenders arriving from behind.
use super::{Ai, View, Out, NONE, near, fort};
use aoe_sdk::{Unit, UnitKind as U, BuildingKind as B, Order, EntityId, TileCoord, distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Sortie {
    inside: BTreeMap<EntityId,u64>,
    contested: BTreeMap<EntityId,(TileCoord,u64)>,
    attack: BTreeMap<EntityId,(EntityId,u64)>,
    // A seat which continues to take damage below half is being held.
    weak: BTreeMap<EntityId,(u32,u64)>,
}

impl Ai {
    // When columns meet near one of our towns, arm the tower even when
    // friendly troops already screen the workers. Reserve the builders
    // who are trying to keep the seat standing.
    pub fn volleys(&mut self, v:&View<'_>,o:&mut Out<'_>) {
        self.sortie.inside.retain(|_,t| *t>v.now);
        o.busy.extend(self.sortie.inside.keys().copied());
        if v.foes.is_empty() || v.count<6 || !self.due("volley defence",v.now,4) {return;}
        let attackers: Vec<_>=v.foes.iter().filter(|e| self.threatens(v,e) || e.kind()==U::King ||
            e.kind()==U::Scout && e.state.attack_target.is_some()).collect();
        if attackers.is_empty(){return;}
        let mut forts=Vec::new();
        for b in v.b.iter().filter(|b|b.complete() && fort(b.kind())) {
            let at=b.center();
            let danger=attackers.iter().filter(|e|near(e.tile(),at,14)).take(33).count();
            if danger==0 {continue;}
            let important = self.court.seat.is_some_and(|t|near(t,at,5));
            forts.push((!important,!(b.kind()==B::Castle),std::cmp::Reverse(danger),b));
        }
        forts.sort_by_key(|x|(x.0,x.1,x.2,x.3.id()));
        for (_,_,std::cmp::Reverse(danger),b) in forts.into_iter().take(7) {
            let at=b.center();
            let castle=b.kind()==B::Castle;
            let town=b.kind()==B::TownCenter;
            let n=b.garrison().len();
            let goal=if castle {16} else if town {11} else {5};
            let capacity=(b.garrison_capacity() as usize)
                .saturating_sub(usize::from(Some(b.id())==self.court.goal));
            let desired=goal.min(2+danger*2).min(capacity);
            if n<desired && (danger>=3 || town) {
                let mut people:Vec<_>=v.v.iter()
                    .filter(|u|near(u.tile(),at,12) && !o.busy.contains(&u.id()))
                    .map(|u|(distance_squared(at,u.tile()),u.id())).collect();
                people.sort_unstable();
                let units:Vec<_>=people.into_iter().take(desired-n).map(|p|p.1).collect();
                if !units.is_empty() {
                    for &id in &units {
                        o.busy.insert(id);
                        self.sortie.inside.insert(id,v.now+10);
                    }
                    self.send(o,Order::GarrisonSelection{units,building:b.id()},"man walls",NONE,0);
                }
            }
            // A ram absorbs a whole volley for almost no damage. Aim over it.
            if n>0 || !town {
                let target=attackers.iter().filter(|u|near(u.tile(),at,if town {7} else {9})
                        && (!self.of(u.kind()).siege || u.kind()==U::Petard))
                    .min_by_key(|e|(e.kind()!=U::King,e.kind()!=U::Petard,e.kind()!=U::Monk,e.state.hp/25,
                        distance_squared(at,e.tile()),e.id()));
                if let Some(e)=target {
                    self.send(o,Order::Attack{unit:b.id(),target:e.id()},"wall arrows",NONE,0);
                }
            }
        }
    }

    /// Retake a seat even when a host has been assigned another objective.
    /// Looted towns sit at a quarter of full health. Even a villager can
    /// take such a town before it is repaired.
    pub fn counterstroke(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.count<8 || o.sent>=84 {return;}
        let now=v.now;
        self.sortie.contested.retain(|_,(_,t)|now<*t);
        for event in v.w.conquests() {
            if Some(event.loser)==v.w.me() && event.kind==aoe_sdk::ConquestKind::SeatCaptured
                && event.tick/10+150>now {
                self.sortie.contested.insert(event.entity,(event.at,event.tick/10+150));
            }
        }
        if v.men.is_empty() && self.sortie.contested.is_empty() {return;}
        if self.due("prune orders",now,22) {
            self.sortie.attack.retain(|_,(_,until)|*until>now);
            self.sortie.weak.retain(|_,(_,end)|*end>now);
        }
        let mut seats=Vec::new();
        for b in v.w.enemy_buildings().filter(|b|b.visible && b.complete()
            && matches!(b.kind(),B::Castle|B::TownCenter)) {
            let hp=u32::from(b.state.hp)*100/u32::from(b.state.max_hp.max(1));
            let lost=self.sortie.contested.contains_key(&b.id());
            let royal=self.watch.palace(b.owner()).is_some_and(|p|near(p,b.center(),5))
                || self.known.get(&b.id()).is_some_and(|k|k.royal);
            let held=if hp<=50 {
                let (low,until)=self.sortie.weak.entry(b.id()).or_insert((hp,now+25));
                // Remember the first reading. A newly captured seat
                // often appears at 25 percent and can fall in one hit.
                if now>*until || hp>*low { *low=hp; }
                *until=now+25;
                hp+1<*low || hp<20
            } else {
                self.sortie.weak.remove(&b.id());
                false
            };
            seats.push((hp>50,!lost,hp,b.id(),b.center(),held,royal));
        }
        seats.sort_unstable();
        let mut committed=BTreeSet::new();
        for (hard,foreign,hp,id,at,held,royal) in seats.into_iter().take(10) {
            let mut troops:Vec<_>=v.men.iter().filter(|u|near(u.tile(),at,if hard {16} else {29}))
                .filter(|u|!committed.contains(&u.id())).collect();
            let guards=v.foes.iter().filter(|e|near(e.tile(),at,12) && self.armed(v,e)).take(80).count();
            let engines=troops.iter().filter(|u|self.of(u.kind()).siege).count();
            if hard && engines==0 && (troops.len()<11 || troops.len()<guards*2+5 && hp>65) {continue;}
            if hard || held && troops.len()>6 {
                troops.retain(|u|self.of(u.kind()).siege || !self.of(u.kind()).ranged);
            }
            let mut units=Vec::new();
            troops.sort_unstable_by_key(|u|{
                let t=self.of(u.kind());
                let d=distance_squared(u.tile(),at);
                ((hard || held) && !t.siege, u.state.attack_target!=Some(id),
                    d / if t.ranged {5} else if t.rider {2} else {1},u.id())
            });
            let limit=if held {
                if hp<15 || royal && hp<=25 {28}
                else if guards*2<troops.len() {22} else {engines+6}
            } else if !hard {6}
            else if guards*3>=troops.len() {engines}
            else {(troops.len()*2/3).min(42)};
            let mut charge=|u:&Unit| {
                committed.insert(u.id());
                if u.state.attack_target!=Some(id)
                    && self.sortie.attack.get(&u.id()).is_none_or(|(t,end)|*t!=id || now>=*end) {
                    units.push(u.id());
                    self.sortie.attack.insert(u.id(),(id,now+5));
                }
            };
            for u in troops.iter().take(limit) { charge(u); }
            if !hard && !foreign && troops.len()<3 && guards<7 {
                let mut helpers:Vec<_>=v.v.iter().filter(|u|near(u.tile(),at,16)
                    && !o.busy.contains(&u.id())).collect();
                helpers.sort_by_key(|u|distance_squared(u.tile(),at));
                for u in helpers.iter().take(3) {charge(u);}
            }
            if !units.is_empty() {
                self.send(o,Order::AttackSelection{units,target:id},"seize",NONE,0);
            }
        }
        // Remain in sight of a just-lost town for a fresh attack order,
        // including after the garrison and surrounding buildings change hands.
        if self.sortie.contested.is_empty() || !self.due("return",now,12) {return;}
        let lost:Vec<_>=self.sortie.contested.iter().filter(|(id,_)|v.w.building(**id)
            .is_none_or(|b| !b.mine && !b.visible)).map(|(_,x)|x.0).take(4).collect();
        for at in lost {
            let mut relief:Vec<_>=v.men.iter().filter(|u|near(u.tile(),at,50)
                && !committed.contains(&u.id()) && u.state.attack_target.is_none()
                && (!self.of(u.kind()).siege || u.kind()==U::Petard)).collect();
            relief.sort_by_key(|u|distance_squared(u.tile(),at));
            relief.truncate(6);
            if relief.is_empty() {continue;}
            let to=self.standable(v,at);
            self.march(o,now,&relief,to,2,true);
        }
    }
}

impl Ai {
    /// Spend the stone of a district on a castle covering two or more
    /// assets. Neighbouring schools, mines and seats are good beneficiaries.
    pub fn citadel(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.total(B::Castle)>=1+v.count/130 || v.total(B::Castle)>v.done(B::Castle)
            || !v.can(B::Castle) || !o.has(v.building_cost(B::Castle))
            || !self.due("castle site",v.now,10) { return; }
        let keeps:Vec<_>=v.b.iter().filter(|b|b.kind()==B::Castle).map(|b|b.center()).collect();
        let assets: Vec<_>=v.b.iter().filter_map(|b|{
            let weight=match b.kind(){
                B::TownCenter=>if self.court.seat.is_some_and(|t|near(t,b.center(),4)) {24} else {17},
                B::MiningCamp=>7, B::Barracks|B::Market=>5, B::Mill|B::LumberCamp=>3, _=>return None,
            };
            Some((b.center(),weight))
        }).collect();
        let mut plots=Vec::new();
        for town in v.towns.iter().copied() {
            if keeps.iter().any(|k|near(*k,town,16)) {continue;}
            let edge=self.known.values().filter(|k|fort(k.kind) || super::trains(k.kind))
                .map(|k|k.at()).min_by_key(|t|(distance_squared(town,*t),*t));
            let steps=[(7,0),(0,7),(-7,0),(0,-7),(5,5),(5,-5),(-5,5),(-5,-5)];
            for (dx,dy) in steps {
                let t=TileCoord::new(town.x+dx,town.y+dy);
                if v.w.known_water(t) || keeps.iter().any(|k|near(*k,t,19)) {continue;}
                let guarded=assets.iter().filter(|a|near(t,a.0,12)).map(|a|a.1).sum::<i32>();
                let frontline=edge.map_or(0,|e| (68-super::gap(t,e) as i32).clamp(0,48)/2);
                let builders=v.v.iter().filter(|u|near(u.tile(),t,13)).take(10).count();
                if builders<3 || v.foes.iter().filter(|e|near(t,e.tile(),14) && self.armed(v,e)).take(4).count()>3 {continue;}
                plots.push((guarded+frontline+builders as i32,t));
            }
        }
        if let Some((_,t))=plots.into_iter().max() {
            let at=TileCoord::new(t.x-2,t.y-2);
            self.build(v,o,B::Castle,at,9,8);
        }
    }
}

impl Ai {
    /// Aim through a formation. Estimate the number of bodies on the line
    /// segment from the weapon to one tile past the target. Preserve a shot
    /// in progress when an alternative is only marginally better.
    pub fn support_fire(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.foes.is_empty() || o.sent>70 {return;}
        let mut count=0;
        for u in v.men.iter().filter(|u|matches!(u.kind(),U::Scorpion|U::HeavyScorpion)) {
            if o.sent>76 || count>=16 {break;}
            // One tile is 1024 fixed subunits. At this scale two
            // soldiers on the same tile can be on opposite sides of a bolt.
            let origin=u.position();
            let local:Vec<_>=v.foes.iter().filter(|e|near(u.tile(),e.tile(),9)
                && self.armed(v,e) && !self.of(e.kind()).siege).take(56)
                .map(|e| {
                    let p=e.position();
                    (e.id(), i64::from(p.x-origin.x), i64::from(p.y-origin.y),
                        if e.state.attack_target.is_some() {100} else {72})
                }).collect();
            if local.len()<2 {continue;}
            count+=1;
            let current=u.state.attack_target;
            let mut best=None;
            for &(id,x,y,_) in &local {
                let d=x*x+y*y;
                let range=d.isqrt();
                if !(2048..=7168).contains(&range) {continue;}
                let mut hits=0;
                for &(_,px,py,weight) in &local {
                    let along=px*x+py*y;
                    let cross=px*y-py*x;
                    if along>=0 && along<=d+range*1024 && cross*cross<=307*307*d {
                        hits+=weight;
                    }
                }
                let rank=hits+(range/160) as i32+if current==Some(id) {117} else {0};
                if best.is_none_or(|(s,_)|rank>s) {best=Some((rank,id));}
            }
            if let Some((_,target))=best && current!=Some(target) {
                self.send(o,Order::Attack{unit:u.id(),target},"support fire",NONE,0);
            }
        }
    }
}
