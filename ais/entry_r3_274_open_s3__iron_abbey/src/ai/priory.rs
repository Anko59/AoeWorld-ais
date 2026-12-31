//! The Monastery is one of the two buildings needed for Imperial.
//! It can earn a permanent gold income and swing a fight without
//! consuming food or lumber for each additional soldier.
use super::{Ai, View, Out, NONE, TECH, GOAL, key, near, gap, toward, battery::bolt};
use aoe_sdk::{Age, BuildingKind as B, UnitKind as U, EntityId, TileCoord, Order,
    Tech, RelicAction, distance_squared, Visibility};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Priory {
    relics: BTreeMap<EntityId,TileCoord>,
    errand: BTreeMap<EntityId,(EntityId,u64)>,
    waited: BTreeMap<EntityId,u64>,
    sent: BTreeMap<EntityId,(TileCoord,u64)>,
    ready: BTreeMap<EntityId,u64>,
    // Last known enemy identity, position and kind of a conversion attempt.
    claims: BTreeMap<EntityId,(EntityId,TileCoord,Option<U>)>,
    high_id: u32,
    pub victories: u32,
}

impl Ai {
    pub fn monastic_orders(&mut self,v:&View<'_>,o:&mut Out<'_>,saving:bool,hot:bool) {
        let n=v.monks.len();
        let host=v.men.len();
        let r=v.eco.state.recent_deliveries;
        let imperial=v.age==Age::Imperial;
        let pending=v.studying(Tech::ImperialAge);
        let mut used=None;
        let enemy_monks=v.foes.iter().filter(|e|e.kind()==U::Monk).count();
        let enemy_church=enemy_monks>0;
        if n>0 && !saving {
            let study=[
                (Tech::Illumination,n>=3),
                (Tech::BlockPrinting,n>=4),
                (Tech::Atonement,enemy_church),
                (Tech::Devotion,enemy_monks>=3 && host>=25 && o.bank.food>=325),
                (Tech::Faith,enemy_monks>=8 && host>=75 && o.bank.food>=900),
                (Tech::Sanctity,n>=4),
                (Tech::Redemption,n>=5 && (r[2]>385 || o.bank.gold>920)
                    && (imperial || hot) && (n>=8 || v.foes.iter().any(|e|bolt(e.kind()) || self.of(e.kind()).siege))),
                (Tech::Fervor,n>=5),
            ];
            for (tech,want) in study {
                if !want {continue;}
                let Some(building)=self.desk(v,tech,1) else {continue;};
                let cost=v.tech_cost(tech);
                if o.bank.gold>=cost.gold+if hot {40} else {115} && o.pay(cost) {
                    self.send(o,Order::Research{building,tech},"clergy",TECH,tech as u64);
                    used=Some(building);
                    break;
                }
            }
        }
        if o.bank.gold<65 || v.eco.free_population()==0 || !v.options(B::Monastery).contains(&U::Monk) {return;}
        let goal=if imperial || pending {
            (3+host/9+usize::from(hot)*3).min(96)
        } else if hot {4} else if !self.priory.relics.is_empty() {2} else {1};
        let queued=v.b.iter().filter(|b|b.kind()==B::Monastery)
            .flat_map(|b|b.state.queued_units()).filter(|k|*k==U::Monk).count();
        let mut need=goal.saturating_sub(n+queued).min(v.eco.free_population() as usize);
        let price=v.unit_cost(U::Monk);
        // Keep enough gold to replace the sword screen too.
        let margin=if saving {175} else if hot || n==0 && !self.priory.relics.is_empty() {12}
            else if n==0 || pending || n*15<host && r[2]>280 {52}
            else if n*9>host {175} else {92};
        for b in v.b.iter().filter(|b|b.kind()==B::Monastery && b.idle() && used!=Some(b.id())) {
            if need==0 || o.bank.gold<price.gold+margin || !o.pay(price) {break;}
            need-=1;
            self.send(o,Order::Train{building:b.id(),kind:U::Monk},"monk",NONE,0);
        }
    }

    /// The SDK exposes no weapon cooldown. After a successful conversion
    /// the target reappears with a new id at its old position on our side.
    fn conversions(&mut self,v:&View<'_>) {
        let p=&mut self.priory;
        p.ready.retain(|_,t|*t>v.now);
        if !p.claims.is_empty() {
            let rest=if v.eco.has_researched(Tech::Illumination) {31} else {62};
            let fresh:Vec<_>=v.men.iter().chain(&v.monks).chain(&v.v)
                .filter(|u|u.id().0>p.high_id).collect();
            for (monk,(target,at,kind)) in std::mem::take(&mut p.claims) {
                let success=if let Some(kind)=kind {
                    if v.w.unit(target).is_some_and(|u|!u.mine) {continue;}
                    fresh.iter().any(|u|u.kind()==kind && near(u.tile(),at,4))
                } else {
                    if v.w.building(target).is_some_and(|b|!b.mine) {continue;}
                    v.b.iter().any(|b|b.center()==at)
                };
                // A death or loss of sight can look like success. In doubt
                // permit another attempt soon, but avoid running after it.
                if success {p.victories+=1;}
                p.ready.insert(monk,v.now+if success {rest-2} else {4});
            }
        }
        for u in v.men.iter().chain(&v.monks).chain(&v.v) {
            p.high_id=p.high_id.max(u.id().0);
        }
    }

    pub fn ministry(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        let now=v.now;
        let view=v.w.relics();
        if let Some(rv)=view {
            for rel in &rv.ground {
                self.priory.relics.insert(rel.id,rel.position.tile_floor());
            }
        }
        if v.monks.is_empty(){return;}
        self.conversions(v);
        let budget=(o.sent+if v.men.len()>95 {23} else {12}).min(70);
        if self.due("clean mission",now,20) {
            self.priory.sent.retain(|_,(_,t)|*t+130>now);
            self.priory.waited.retain(|_,t|*t>now);
            self.priory.relics.retain(|id,pos| {
                v.w.visibility(*pos)!=Visibility::Visible || !v.monks.iter().any(|m|near(m.tile(),*pos,4))
                || view.is_some_and(|rv|rv.ground.iter().any(|g|g.id==*id))
            });
        }
        let mut busy=BTreeSet::new();
        if let Some(rv)=view {
            for &id in &rv.carriers {
                let Some(u)=v.w.unit(id).filter(|m|m.mine) else {continue;};
                busy.insert(id);
                if let Some((relic,_))=self.priory.errand.remove(&id) {self.priory.relics.remove(&relic);}
                let home=v.b.iter().filter(|b|b.kind()==B::Monastery && b.complete()
                    && !rv.monasteries.iter().any(|m|m.id==b.id() && m.full))
                    .min_by_key(|b|(distance_squared(b.center(),u.tile()),b.id()));
                if let Some(b)=home && (u.idle() || self.priory.sent.get(&id)
                    .is_none_or(|(t,last)|*t!=b.center() || now>=last+14)) {
                    self.send(o,Order::Garrison{unit:id,building:b.id()},"deposit",NONE,0);
                    self.priory.sent.insert(id,(b.center(),now));
                }
            }
        }
        // Match before walking. For contested targets favour a Monk
        // with few alternative targets. Do not spend two faith bars.
        let range=if v.eco.has_researched(Tech::BlockPrinting) {12} else {9};
        let atonement=v.eco.has_researched(Tech::Atonement);
        let siege=v.eco.has_researched(Tech::Redemption);
        let prey:Vec<_>=v.foes.iter().filter_map(|u|{
            let k=u.kind();
            if k==U::King || k==U::Monk && !atonement || !u.is_military() && k!=U::Villager
                || k==U::Captain || !siege && (self.of(k).siege || bolt(k)) {return None;}
            let base=if k==U::Villager {38} else if k==U::Monk {166}
                else if self.of(k).siege || bolt(k) {145} else if self.of(k).rider {114}
                else if self.of(k).spear {39} else {74};
            let worth=base+(base as f32*u.health()) as i32+i32::from(u.state.hp.min(215));
            Some((u,worth))
        }).collect();
        // Redemption works from the back rank. A converted tower
        // changes which side of a town is safe for the entire column.
        let mut works=Vec::new();
        if siege {
            for b in v.w.enemy_buildings().filter(|b|b.visible && b.complete()) {
                let base=match b.kind() {
                    B::GuardTower|B::Keep=>445,
                    B::WatchTower=>370,
                    B::SiegeWorkshop=>127,
                    B::Barracks|B::Stable|B::ArcheryRange=>112,
                    B::LumberCamp|B::MiningCamp=>72,
                    B::Mill|B::Market=>53,
                    _=>continue
                };
                let ratio=i32::from(b.state.hp)*100/i32::from(b.state.max_hp.max(1));
                if ratio>25 {works.push((b.id(),b.center(),base*(100+ratio)/200));}
            }
        }
        let mut offers=Vec::new();
        let mut limited=BTreeMap::new();
        for m in &v.monks {
            let id=m.id();
            if busy.contains(&id) || self.priory.ready.contains_key(&id) {continue;}
            let mut list=Vec::new();
            for &(u,value) in &prey {
                let d=distance_squared(u.tile(),m.tile());
                if d>(range+1)*(range+1) {continue;}
                let a=m.position(); let b=u.position();
                let dx=i64::from(a.x-b.x); let dy=i64::from(a.y-b.y);
                let r=(range*1024+160).pow(2);
                if dx*dx+dy*dy>r {continue;}
                let attack=if u.state.attack_target==Some(id) {155} else {0};
                let stay=if m.state.attack_target==Some(u.id()) {130} else {0};
                list.push((d as i32/4-attack-stay-value,u.id(),id,u.tile(),Some(u.kind())));
            }
            for &(target,at,value) in &works {
                let d=distance_squared(at,m.tile());
                if d>range*range || value<160 && !list.is_empty() {continue;}
                let stay=if m.state.attack_target==Some(target) {64} else {0};
                list.push((d as i32/5-stay-value,target,id,at,None));
            }
            limited.insert(id,list.len().min(12) as i32);
            if list.len()>12 {list.select_nth_unstable(12);list.truncate(12);}
            offers.extend(list);
        }
        for score in &mut offers {score.0+=limited[&score.2]*3;}
        offers.sort_unstable();
        let bids:Vec<_>=offers.iter().map(|x|(x.2,x.1)).collect();
        for i in super::plan::pair(&bids) {
            let (_,target,id,at,kind)=offers[i];
            let Some(m)=v.w.unit(id) else {continue;};
            if m.state.attack_target!=Some(target) {
                if o.sent>=budget {break;}
                self.send(o,Order::Attack{unit:id,target},"convert",NONE,0);
            }
            self.priory.claims.insert(id,(target,at,kind));
            self.priory.sent.remove(&id);
            busy.insert(id);
        }
        if o.sent>=budget {return;}
        self.procession(v,o,&mut busy);
        // Attach to nearby front lines, taking cover behind the swords
        // on contact. When stationary a Monk heals for free, even at rest.
        let start=(now/2) as usize%v.monks.len();
        let mut travel=Vec::new();
        for m in v.monks.iter().cycle().skip(start).take(v.monks.len()) {
            let id=m.id();
            if busy.contains(&id) {continue;}
            let at=m.tile();
            let escort=self.battery.screen.get(&id).copied().unwrap_or(v.hold(at));
            let foe=v.opponents(at,19).filter(|u|u.is_military())
                .min_by_key(|u|distance_squared(u.tile(),at));
            let emergency=foe.is_some_and(|e|near(e.tile(),at,5));
            let mut goal=escort;
            let mut slack=4;
            if let Some(foe)=foe {
                let t=foe.tile();
                // Do not cross the melee to reach an infantry reservation.
                if near(t,escort,15) {
                    let behind=if near(t,escort,2) {v.hold(t)} else {escort};
                    goal=toward(t,behind,if emergency {8} else {6});
                    if gap(at,goal)>gap(t,goal)+4. && near(t,at,9) {
                        goal=toward(t,at,9);
                    }
                    slack=2;
                } else if emergency {goal=toward(t,at,10);slack=2;}
            } else if !self.priory.ready.contains_key(&id) && near(at,escort,13)
                && let Some((e,_))=prey.iter().filter(|(u,_)|u.kind()==U::Villager && near(at,u.tile(),21))
                    .min_by_key(|(u,_)|distance_squared(at,u.tile()))
                && !self.covered(e.tile(),10) {
                goal=toward(e.tile(),at,range as i32-1);
                slack=1;
            }
            if !emergency && near(at,goal,slack) {
                if m.state.attack_target.is_some() || m.state.moving && near(at,goal,2) &&
                    v.men.iter().any(|u|near(u.tile(),at,4) && u.health()<0.93) {
                    if o.sent<budget {self.send(o,Order::Stop{unit:id},"heal",NONE,0);}
                }
                continue;
            }
            if self.priory.sent.get(&id).is_some_and(|(to,t)|near(*to,goal,4)
                && now<t+if emergency || m.idle() {4} else {14}) {continue;}
            travel.push((!emergency,id,goal));
        }
        travel.sort_unstable_by_key(|(safe,_,_)|*safe);
        let mut sites=BTreeMap::new();
        for (_,unit,goal) in travel {
            if o.sent>=budget {break;}
            let to=*sites.entry(goal).or_insert_with(||self.standable(v,goal));
            self.send(o,Order::Move{unit,to},"accompany",GOAL,key(to));
            self.priory.sent.insert(unit,(goal,now));
        }
    }

    fn procession(&mut self,v:&View<'_>,o:&mut Out<'_>,busy:&mut BTreeSet<EntityId>) {
        let now=v.now;
        let p=&mut self.priory;
        p.errand.retain(|m,(relic,end)|now<*end && p.relics.contains_key(relic)
            && v.w.unit(*m).is_some_and(|u|u.mine && u.alive()));
        let limit=if self.war.danger()>=5. {0} else {1+(v.monks.len()/7).min(3)};
        if p.errand.len()<limit && !p.relics.is_empty() && v.done(B::Monastery)>0
            && self.due("quest",now,9) {
            let mut pairs=Vec::new();
            for (&relic,&to) in &self.priory.relics {
                if self.priory.waited.contains_key(&relic) || self.priory.errand.values().any(|x|x.0==relic)
                    || self.covered(to,15) || v.foes.iter().any(|e|e.is_military() && near(to,e.tile(),17)) {continue;}
                for m in &v.monks {
                    if busy.contains(&m.id()) || self.priory.errand.contains_key(&m.id()) {continue;}
                    let d=gap(m.tile(),to) as i32;
                    if d<if v.monks.len()<4 {65} else {102} && v.reach(m.tile(),to) {
                        pairs.push((d,relic,m.id()));
                    }
                }
            }
            if let Some((_,relic,m))=pairs.into_iter().min() {
                self.priory.errand.insert(m,(relic,now+185));
                self.priory.waited.insert(relic,now+230);
                self.priory.sent.remove(&m);
            }
        }
        let tasks=std::mem::take(&mut self.priory.errand);
        for (monk,(relic,until)) in tasks {
            let Some(u)=v.w.unit(monk) else {continue;};
            let Some(&to)=self.priory.relics.get(&relic) else {continue;};
            if busy.contains(&monk) || v.foes.iter().any(|e|e.is_military() &&
                (near(e.tile(),to,13) || near(e.tile(),u.tile(),14))) {continue;}
            let visible=v.w.relics().is_some_and(|r|r.ground.iter().any(|g|g.id==relic));
            if !visible && near(u.tile(),to,3) {
                self.priory.relics.remove(&relic);
                continue;
            }
            if self.priory.sent.get(&monk).is_none_or(|(_,t)|now>=t+if visible || u.idle() {5}else{24}) {
                if visible {
                    self.send(o,Order::Relic(RelicAction::PickUp{monk,relic}),"relic",NONE,0);
                } else {
                    self.send(o,Order::Move{unit:monk,to},"journey",GOAL,key(to));
                }
                self.priory.sent.insert(monk,(to,now));
            }
            busy.insert(monk);
            self.priory.errand.insert(monk,(relic,until));
        }
    }
}
