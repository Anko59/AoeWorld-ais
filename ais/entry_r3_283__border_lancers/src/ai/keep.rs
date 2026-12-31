//! An occupied Castle fires many missiles. Fill the nearest one as the
//! fight approaches, while there is still time to get the workers inside.
use super::{Ai,View,Out,NONE,TECH,near,gap,toward};
use aoe_sdk::{Age,BuildingKind as B,EntityId,Order,TileCoord,UnitKind as U,Tech,UnitTask,distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Ward {
    posted: BTreeMap<EntityId, u64>,
    pub alarm: BTreeMap<EntityId,u64>,
    next:u64,
    pub price:u32,
}

impl Ai {
    /// A small raid near the wheat must not empty fields at the other
    /// end of town. Nor should woodcutters flee a solitary scout forever.
    pub fn rally_workers(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        let now=v.now;
        self.ward.alarm.retain(|_,t|*t>now);
        self.ward.posted.retain(|_,t|*t>now);
        o.busy.extend(self.ward.posted.keys().copied());
        if v.foes.is_empty() || v.count<5 {return;}
        if now<1560 {
            for u in v.v.iter().filter(|u|u.state.attack_target.is_some() && !near(v.home,u.tile(),17)).take(8) {
                let to=self.standable(v,v.home);
                self.send(o,Order::Move{unit:u.id(),to},"return workers",NONE,0);
            }
        }
        let foes:Vec<_>=v.foes.iter().filter(|e|e.is_military() || e.kind()==U::Scout).collect();
        if foes.is_empty(){return;}
        if now<1450 && self.due("counter raid",now,5){
            for e in foes.iter().filter(|e| near(v.home,e.tile(),18) &&
                (e.kind()==U::Scout || e.state.can_auto_scout || e.kind()==U::Militia)){
                let at=e.tile();
                if self.covered(at,14) || e.state.attack_target.is_none() &&
                    !v.v.iter().any(|u|near(u.tile(),at,3)) {continue;}
                let mut hands:Vec<_>=v.v.iter().filter(|u|near(at,u.tile(),6) && u.state.hp>=20 &&
                    !o.busy.contains(&u.id()) && !matches!(u.state.task,UnitTask::Building | UnitTask::Seeding)).collect();
                if hands.len()<4 {continue;}
                hands.sort_unstable_by_key(|u|(distance_squared(at,u.tile()),u.id()));
                let units:Vec<_>=hands.into_iter().take(6).filter(|u|u.state.attack_target!=Some(e.id())).map(|u|u.id()).collect();
                if !units.is_empty() {
                    o.busy.extend(units.iter().copied());
                    self.send(o,Order::AttackSelection{units,target:e.id()},"sally on scout",NONE,0);
                }
                break;
            }
        }
        let mut alarms=Vec::new();
        for b in v.b.iter().filter(|b|b.complete() && matches!(b.kind(),B::Castle|B::TownCenter)) {
            let at=b.center();
            let castle=b.kind()==B::Castle;
            let nearby=foes.iter().filter(|u|near(u.tile(),at,if castle{22}else{15}));
            let mut size:usize=0;
            let mut closest=1000;
            for e in nearby.take(32){
                size+=1;
                closest=closest.min(gap(at,e.tile()) as i32);
            }
            if size==0 || size<3 && closest>if castle {15} else {9}{continue;}
            if size>=3 || closest<=9 {self.ward.alarm.insert(b.id(),now+5);}
            let want=if castle {(size+3).min(16)} else if size>=4 || closest<7 {(size*2+2).min(10)} else {2};
            let seats=b.garrison().iter().filter(|g|g.kind!=U::King).count();
            let space=want.saturating_sub(seats).min(usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len()+1));
            if space>0 && (size>=2 || closest<=8) {
                alarms.push((!castle,closest,b.id(),at,space));
            }
        }
        alarms.sort_unstable();
        for (town,_,building,at,space) in alarms.into_iter().take(5) {
            let mut close:Vec<_>=v.v.iter().filter(|u|!o.busy.contains(&u.id())
                && near(u.tile(),at,if town {10}else{14})
                && u.state.task!=UnitTask::Building).map(|u|(distance_squared(at,u.tile()),u.id())).collect();
            close.sort_unstable();
            let units:Vec<_>=close.into_iter().take(space).map(|x|x.1).collect();
            if !units.is_empty(){
                for &id in &units{self.ward.posted.insert(id,now+7);o.busy.insert(id);}
                self.send(o,Order::GarrisonSelection{units,building},"fill",NONE,0);
            }
        }
    }

    /// The first keep covers both a major school district and a seat.
    /// Later ones cover the fronts where a loss would cut off the march.
    pub fn fortify(&mut self,v:&View<'_>,o:&mut Out<'_>){
        self.ward.price=0;
        if !v.castle() || !v.can(B::Castle) || v.count<48 {return;}
        let total=v.total(B::Castle);
        let price=v.building_cost(B::Castle);
        if total>v.done(B::Castle) || total>=1+v.count/125 {return;}
        if total==0 && v.towns.len()>=3 && !self.treeless(v) {
            self.ward.price=price.stone;
        }
        if !o.has(price) || v.now<self.ward.next {return;}
        self.ward.next=v.now+12;
        let royal=self.court.seat.unwrap_or(v.home);
        let mut options=Vec::new();
        for &town in &v.towns {
            if v.b.iter().any(|b|b.kind()==B::Castle && near(town,b.center(),18))
                || self.covered(town,17) {continue;}
            let front=self.known.values().filter(|k|super::trains(k.kind))
                .map(|k|k.at()).min_by_key(|p|distance_squared(*p,town));
            let workers=v.v.iter().filter(|u|near(u.tile(),town,15)).count();
            if workers<4 {continue;}
            let schools=v.b.iter().filter(|b|super::trains(b.kind()) && near(b.center(),town,15)).count();
            let risk=v.foes.iter().filter(|e|e.is_military() && near(e.tile(),town,20)).take(15).count();
            let d=front.map_or(120,|p|gap(town,p) as i32);
            let weight=workers.min(20)*2+schools*4+if near(royal,town,8){if total==0{72}else{26}}else{0};
            let toward_foe=front.map_or(town,|p|toward(town,p,6));
            options.push((d.min(125)/2-weight as i32+3*risk as i32,toward_foe,town));
        }
        options.sort_unstable();
        for (_,aim,town) in options.into_iter().take(3){
            let mut sides=Vec::new();
            for (x,y) in [(0,6),(0,-6),(6,0),(-6,0),(6,5),(6,-5),(-6,5),(-6,-5)]{
                let p=TileCoord::new(town.x+x,town.y+y);
                sides.push((distance_squared(aim,p),p));
            }
            sides.sort_unstable();
            for (_,p) in sides {
                let Some(origin)=self.site(v,B::Castle,TileCoord::new(p.x-2,p.y-2),3) else{continue};
                let center=TileCoord::new(origin.x+2,origin.y+2);
                if !near(center,town,10) || self.covered(center,15) {continue;}
                if self.break_ground(v,o,B::Castle,origin,9) {
                    self.ward.price=0;
                    return;
                }
            }
        }
        self.ward.next=v.now+38;
    }

    /// A Castle sitting idle while the barracks overflow is a waste.
    /// Consider the usable unique unit, accounting for range and price.
    pub fn castle_troops(&mut self,v:&View<'_>,o:&mut Out<'_>){
        if v.done(B::Castle)==0 || v.eco.state.food_upkeep_shortage || o.sent>64{return;}
        let Some(c)=v.w.civilisation() else{return};
        let weight=|k| {
            let Some(p)=c.unit_profile(k) else{return 0};
            if !p.armed || p.naval || !c.is_castle_unit(k) || p.strength>=20000{return 0;}
            let cost=v.unit_cost(k);
            let ranged=if p.range>=4 {195} else if p.range>=2 {134}else{100};
            let d=cost.food+cost.wood+cost.gold*if v.eco.stockpile().gold<170 {2}else{1};
            p.strength*ranged/u64::from(d.max(1))
        };
        let Some((w,k))=v.options(B::Castle).into_iter().map(|k|(weight(k),k)).max() else{return;};
        let ready=v.age>=Age::Imperial;
        if w<if ready && v.eco.has_researched(Tech::Champion){700}else{540} {return;}
        let mut room=v.eco.free_population();
        if ready && (w>950 || v.men.iter().filter(|u|u.kind()==k).count()>=5) &&
            let Some(line)=c.unit_profile(k).map(|p|p.line) {
            for row in c.technologies().iter().filter(|r|r.building==B::Castle && r.civilisation_specific) {
                let improves=row.unlocks.iter().any(|u|c.unit_profile(*u).is_some_and(|p|p.line==line) && weight(*u)>w);
                if !improves {continue;}
                if let Some(building)=self.desk(v,row.tech,0) && o.pay(v.tech_cost(row.tech)) {
                    self.send(o,Order::Research{building,tech:row.tech},"elite",TECH,row.tech as u64);
                    o.busy.insert(building);
                    break;
                }
            }
        }
        let cost=v.unit_cost(k);
        for b in v.b.iter().filter(|b|b.kind()==B::Castle && b.idle()){
            if room<1 || o.sent>=72 {break;}
            if !o.busy.contains(&b.id()) && o.pay(cost) {
                self.send(o,Order::Train{building:b.id(),kind:k},"retainer",NONE,0);
                room-=1;
            }
        }
    }
}
