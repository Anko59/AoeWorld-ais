//! The keep: walls that are manned before a siege closes, and Castles that cover several assets.
//! `volleys` and `citadel` come from Gold Standard (r3_280); `first_keep` is new.
use super::{Ai, NONE, Out, View, fort, near};
use aoe_sdk::{Age, BuildingKind as B, EntityId, Order, TileCoord, UnitKind as U, distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Sortie {
    inside: BTreeMap<EntityId, u64>,
}

impl Ai {
    // When columns meet near one of our towns, arm the tower even when
    // friendly troops already screen the workers. Reserve the builders
    // who are trying to keep the seat standing.
    pub fn volleys(&mut self, v:&View<'_>,o:&mut Out<'_>) {
        self.sortie.inside.retain(|_,t| *t>v.now);
        o.busy.extend(self.sortie.inside.keys().copied());
        if v.foes.is_empty() || v.count<6 || !self.due("volley defence",v.now,4) {return;}
        let attackers: Vec<_>=v.foes.iter().filter(|e| self.armed(v,e) || e.kind()==U::King ||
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
            let desired=goal.min(2+danger*2).min(b.garrison_capacity() as usize);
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
                        && !self.of(u.kind()).siege)
                    .min_by_key(|e|(e.kind()!=U::King,e.state.hp/25,
                        distance_squared(at,e.tile()),e.id()));
                if let Some(e)=target {
                    self.send(o,Order::Attack{unit:b.id(),target:e.id()},"wall arrows",NONE,0);
                }
            }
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
    /// Whether the realm saves stone for the King's first Castle. A Town Center falls to forty
    /// swords within a minute; behind a Castle's walls the King outlasts the raid.
    pub fn wants_keep(&self, v: &View<'_>) -> bool {
        v.castle() && v.can(B::Castle) && v.total(B::Castle) == 0 && v.count >= 48
            && v.towns.len() >= 2 && v.done(B::Barracks) > 0 && !self.treeless(v)
    }

    pub fn first_keep(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        // The stone is mined, never put aside: a new town still comes first while it is short.
        if !self.wants_keep(v) || !o.has(v.building_cost(B::Castle)) || !self.due("first keep", v.now, 4) {
            return;
        }
        let seat = self.court.seat.unwrap_or(v.home);
        if v.foes.iter().filter(|e| self.armed(v, e) && near(e.tile(), seat, 22)).take(9).count() > 8 {
            return;
        }
        if self.build(v, o, B::Castle, seat, 14, if v.age == Age::Imperial { 12 } else { 9 }) {
            eprintln!("{}s a keep for the King with {} Villagers", v.now, v.count);
        }
    }
}

impl Ai {
    /// A manager holds a town until its health is gone; without one it changes hands at half. While our
    /// Steward has no office he hurries into a besieged town that is near and still open.
    pub fn seal(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let Some((at, force)) = self.watch.alarm else { return };
        if !v.castle() || force < 6.0 || !self.due("seal", v.now, 4) {
            return;
        }
        let Some(town) = v
            .b
            .iter()
            .filter(|b| super::court::seat(b) && near(b.center(), at, 4))
            .find(|b| {
                b.garrison().len() < usize::from(b.garrison_capacity())
                    && !b.garrison().iter().any(|g| matches!(g.kind, U::Steward | U::King))
            })
        else {
            return;
        };
        let steward = v.w.my_units(Some(U::Steward)).into_iter()
            .filter(|u| near(u.tile(), town.center(), 32))
            .min_by_key(|u| (distance_squared(u.tile(), town.center()), u.id()));
        if let Some(u) = steward {
            self.send(o, Order::Garrison { unit: u.id(), building: town.id() }, "seal", NONE, 0);
        }
    }
}
