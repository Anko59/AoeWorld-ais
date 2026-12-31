//! Convert a dangerous enemy before contact, then stop within four
//! tiles of a wounded comrade. Losing the same target to two Monks
//! consumes both their recovery periods, so bids are settled together.
use super::{Ai, View, Out, NONE, TECH, GOAL, near, key, toward, pairing};
use aoe_sdk::{Age, BuildingKind as B, Order, UnitKind as U, TileCoord, EntityId,
    Event, Unit, Tech, RelicAction, Visibility, distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Abbey {
    relics:BTreeMap<EntityId,TileCoord>,
    trip:Option<(EntityId,EntityId,u64)>,
    skip:BTreeMap<EntityId,u64>,
    records:BTreeMap<EntityId,Record>,
    pub conversions:u32,
    resistance_until:u64,
}

#[derive(Default)]
struct Record {
    // Target, its type and where last seen. A new friendly replaces a convert.
    attempt:Option<(EntityId,Option<U>,TileCoord,u64)>,
    until:u64,
    march:Option<(TileCoord,u64)>,
    partner:Option<EntityId>,
}

#[derive(Clone,Copy)]
struct Target {
    id:EntityId,
    kind:Option<U>,
    at:TileCoord,
    value:i32,
}

impl Ai {
    /// A Monastery both unlocks advancement and provides support. On a
    /// dry map a Monk can be recruited without grain or timber.
    pub fn vows(&mut self,v:&View<'_>,o:&mut Out<'_>,saving:bool) {
        if v.done(B::Monastery)==0 || o.sent>=48 || o.bank.gold<50 ||
            !v.options(B::Monastery).contains(&U::Monk) {return;}
        let monks=v.eco.state.unit_counts[U::Monk as usize] as usize;
        let men=v.men.len();
        let schools=v.done(B::Monastery);
        let danger=self.war.danger();
        let late=v.age==Age::Imperial || v.studying(Tech::ImperialAge);
        let active=danger>4.0 || v.foes.iter().any(|e| self.armed(v,e) && near(e.tile(),v.hold(e.tile()),50));
        let queued=v.b.iter().filter(|b|b.kind()==B::Monastery)
            .map(|b|b.state.queued_units().filter(|k|*k==U::Monk).count()).sum::<usize>();
        if v.foes.iter().filter(|e|e.kind()==U::Monk).take(4).count()>=4 {
            self.abbey.resistance_until=v.now+180;
        }
        let resistance=self.abbey.resistance_until>v.now;
        let goal=if !late && !active {if v.count>=50 {2} else {1}}
            else { (3 + men/6 + usize::from(active)*2).min(65) };
        let spare=if saving || self.arsenal.priority {170}
            else if active && monks<3 {0} else if !late && !active {105}
            else if monks*10>men+15 {175} else if monks<5 {48} else {95};
        let price=v.unit_cost(U::Monk);
        let mut places=(v.eco.free_population() as usize).saturating_sub(1)
            .min(goal.saturating_sub(monks+queued)).min(4);
        let mut taken=None;
        if monks>=2 && late && !saving && !self.arsenal.priority {
            for (tech,number,keep) in [
                (Tech::Atonement,if resistance {2} else {7},if resistance {90} else {190}),
                (Tech::Illumination,2,60),
                (Tech::BlockPrinting,3,95),
                (Tech::Sanctity,5,140),
                (Tech::Redemption,6,180),
                (Tech::Devotion,if resistance {4} else {100},180),
                (Tech::Faith,if resistance {6} else {100},340),
                (Tech::Fervor,7,210),
            ] {
                if monks<number || o.bank.gold<v.tech_cost(tech).gold+keep {continue;}
                let Some(building)=self.desk(v,tech,1) else {continue};
                if o.pay(v.tech_cost(tech)) {
                    self.send(o,Order::Research{building,tech},"clergy",TECH,tech as u64);
                    taken=Some(building);
                    break;
                }
            }
        }
        let mut batch=Vec::new();
        for b in v.b.iter().filter(|b|b.kind()==B::Monastery && b.idle() && Some(b.id())!=taken) {
            if places==0 || o.bank.gold<price.gold+spare || !o.pay(price) {break;}
            batch.push(b.id());
            places-=1;
        }
        if !batch.is_empty() {
            self.send(o,Order::TrainBatch{buildings:batch,kind:U::Monk},"monks",NONE,0);
        }
        if late && !saving && !self.arsenal.priority && schools==v.total(B::Monastery)
            && schools<(1+v.count/90).min(10) && monks+queued<goal && monks+queued>=schools*2
            && o.bank.wood>=275 && (v.eco.state.recent_deliveries[2]>=300 || o.bank.gold>=430)
            && self.due("second church",v.now,22) {
            let at=self.war.post(v,v.home);
            self.build(v,o,B::Monastery,at,16,3);
        }
    }

    fn sacrament_targets(&self,v:&View<'_>,monks:&[Unit])->Vec<Target> {
        let siege=v.eco.has_researched(Tech::Redemption);
        let clergy=v.eco.has_researched(Tech::Atonement);
        let mut targets=Vec::new();
        for e in &v.foes {
            let kind=e.kind();
            if !e.is_military() && !matches!(kind,U::Villager|U::Scout)
                || kind==U::Captain || kind==U::Monk && !clergy {continue;}
            let t=self.of(kind);
            let engine=t.siege || matches!(kind,U::HeavyScorpion|U::Scorpion|U::Mangonel|U::Onager|U::SiegeOnager);
            if engine && !siege {continue;}
            let at=e.tile();
            if !monks.iter().any(|u|near(u.tile(),at,15)) {continue;}
            let weight=if kind==U::Monk {285} else if engine {300}
                else if t.rider {210} else if kind==U::Champion {160}
                else if kind==U::Villager {if v.now<1900 {122} else {56}}
                else if t.spear || kind==U::Scout {73} else {137};
            let health=(u32::from(e.state.hp)*100/u32::from(e.state.max_hp.max(1))).min(100) as i32;
            let value=weight*(45+health)/125+if e.state.attack_target.is_some() {15} else {0};
            targets.push(Target{id:e.id(),kind:Some(kind),at,value});
        }
        if siege {
            for b in v.w.enemy_buildings().filter(|b|b.visible && b.complete()) {
                let value=match b.kind() {
                    B::SiegeWorkshop|B::Barracks|B::Stable|B::ArcheryRange=>184,
                    B::WatchTower|B::Keep|B::GuardTower=>255,
                    B::MiningCamp|B::Mill|B::LumberCamp=>92,
                    B::Market|B::University|B::Blacksmith=>106,
                    B::House=>48,
                    _=>continue,
                };
                if monks.iter().any(|m|near(m.tile(),b.center(),15)) {
                    targets.push(Target{id:b.id(),kind:None,at:b.center(),value});
                }
            }
        }
        targets
    }

    pub fn mission(&mut self,v:&View<'_>,o:&mut Out<'_>,events:&[Event]) {
        let now=v.now;
        let view=v.w.relics();
        if let Some(r)=view {
            for g in &r.ground {
                self.abbey.relics.insert(g.id,g.position.tile_floor());
            }
        }
        if v.eco.state.unit_counts[U::Monk as usize]==0 {return;}
        let monks=v.w.my_units(Some(U::Monk));
        if monks.is_empty() {return;}
        let mut abbey=std::mem::take(&mut self.abbey);
        if self.due("records",now,32) {
            abbey.skip.retain(|_,t|*t>now);
            abbey.records.retain(|id,_|v.w.unit(*id).is_some_and(|u|u.mine && u.alive()));
        }
        let mut recruits:Vec<_>=events.iter().filter_map(|e|match e {
            Event::UnitSpawned{id,..}=>v.w.unit(*id).filter(|u|u.mine),
            _=>None,
        }).collect();
        let cooldown=if v.eco.has_researched(Tech::Illumination){31}else{62};
        let range=if v.eco.has_researched(Tech::BlockPrinting){12}else{9};
        let mut candidates=Vec::new();
        let mut busy=BTreeSet::new();
        let mut orders_left=if v.count<200 {14} else {19};
        // Observe what happened on the previous cast. The SDK supplies
        // no faith meter. Match each new recruit to at most one cast.
        for m in &monks {
            let mid=m.id();
            let log=abbey.records.entry(mid).or_default();
            if let Some((id,kind,at,since))=log.attempt {
                let there=v.w.unit(id).filter(|u|!u.mine && u.alive());
                let present=if kind.is_some() {there.is_some()}
                    else {v.w.building(id).is_some_and(|b|!b.mine && b.visible)};
                if !present {
                    let won=if let Some(k)=kind {
                        recruits.iter().position(|u|u.kind()==k && near(u.tile(),at,5))
                            .map(|i|recruits.swap_remove(i)).is_some()
                    } else {v.b.iter().any(|b|b.complete() && b.center()==at)};
                    if won {
                        log.until=now+cooldown-1;
                        abbey.conversions+=1;
                    }
                    log.attempt=None;
                } else if now>since+12 && m.state.attack_target!=Some(id) {
                    abbey.skip.insert(id,now+18);
                    log.attempt=None;
                } else if let Some(u)=there {
                    log.attempt=Some((id,kind,u.tile(),since));
                }
            }
            if view.is_some_and(|r|r.carriers.contains(&mid)) {
                if let Some((_,relic,_))=abbey.trip.filter(|p|p.0==mid) {
                    abbey.relics.remove(&relic);
                    abbey.trip=None;
                }
                busy.insert(mid);
                if (m.idle() || log.march.is_none_or(|p|p.1+15<now)) &&
                    let Some(b)=v.b.iter().filter(|b|b.kind()==B::Monastery && b.complete()
                        && !view.is_some_and(|r|r.monasteries.iter().any(|x|x.id==b.id() && x.full)))
                        .min_by_key(|b|distance_squared(b.center(),m.tile())) {
                    self.send(o,Order::Garrison{unit:mid,building:b.id()},"relic home",NONE,0);
                    log.march=Some((b.center(),now));
                }
            } else if now>=log.until {candidates.push(*m);}
        }
        if !candidates.is_empty() && o.sent<81 && (!v.foes.is_empty() || v.eco.has_researched(Tech::Redemption)) {
            let targets=self.sacrament_targets(v,&candidates);
            let bids:Vec<Vec<_>>=candidates.iter().map(|m|{
                let mut options=Vec::new();
                for (j,t) in targets.iter().enumerate() {
                    let d=distance_squared(m.tile(),t.at);
                    let reach=range+i32::from(t.kind.is_none());
                    if d>i64::from((reach+1)*(reach+1)) || abbey.skip.get(&t.id).is_some_and(|end|now<*end) {continue;}
                    let value=t.value-(d/6) as i32+if m.state.attack_target==Some(t.id) {65} else {0}
                        - if d>i64::from(reach*reach) {61}else{0};
                    if value>0 {options.push((j,value));}
                }
                options
            }).collect();
            for (m,win) in candidates.iter().zip(pairing::assign(&bids,targets.len())) {
                let Some(j)=win else {continue;};
                if o.sent>=83 || orders_left==0 {break;}
                let t=targets[j];
                let mid=m.id();
                let log=abbey.records.entry(mid).or_default();
                if m.state.attack_target!=Some(t.id) {
                    self.send(o,Order::Attack{unit:mid,target:t.id},"convert",NONE,0);
                    orders_left-=1;
                }
                if log.attempt.is_none_or(|p|p.0!=t.id) {log.attempt=Some((t.id,t.kind,t.at,now));}
                log.march=None;
                busy.insert(mid);
            }
        }
        self.recover_relic(v,o,&monks,&mut abbey,&mut busy);
        self.tend(v,o,&monks,&mut abbey,&busy,orders_left);
        self.abbey=abbey;
    }

    /// Move to the last sighting first. The server requires fresh
    /// vision for pickup. Abandon a dangerous route for several minutes.
    fn recover_relic(&mut self,v:&View<'_>,o:&mut Out<'_>,monks:&[Unit],a:&mut Abbey,busy:&mut BTreeSet<EntityId>) {
        if a.relics.is_empty() || v.done(B::Monastery)==0 || o.sent>82 {return;}
        let now=v.now;
        let trip=a.trip.take();
        if let Some((id,r,end))=trip {
            if end<=now || busy.contains(&id) || !monks.iter().any(|u|u.id()==id) {
                a.skip.insert(r,now+240);
            } else {a.trip=trip;}
        }
        if a.trip.is_none() && self.due("relic",now,18) && self.war.danger()<5.0 {
            let mut best=None;
            for (&id,&at) in &a.relics {
                if a.skip.get(&id).is_some_and(|t|*t>now) || self.covered(at,16)
                    || !near(v.hold(at),at,if monks.len()<4 {54} else {115}) {continue;}
                let Some(m)=monks.iter().filter(|m|!busy.contains(&m.id()))
                    .min_by_key(|m|distance_squared(m.tile(),at)) else {continue;};
                if !near(m.tile(),at,110) || !v.walk(m.tile(),at) {continue;}
                let rank=distance_squared(m.tile(),at)+distance_squared(v.hold(at),at)/2;
                if best.is_none_or(|b|(rank,m.id(),id)<b) {best=Some((rank,m.id(),id));}
            }
            if let Some((_,mid,r))=best {a.trip=Some((mid,r,now+165));}
        }
        let Some((mid,relic,_))=a.trip else {return;};
        let Some(&to)=a.relics.get(&relic) else {a.trip=None;return;};
        let Some(m)=monks.iter().find(|m|m.id()==mid) else {return;};
        if v.foes.iter().any(|u|self.armed(v,u) && (near(u.tile(),m.tile(),13) || near(u.tile(),to,12))) {
            a.trip=None;
            a.skip.insert(relic,now+145);
            return;
        }
        busy.insert(mid);
        let rec=a.records.entry(mid).or_default();
        if !m.idle() && rec.march.is_some_and(|p|near(to,p.0,2) && now<p.1+9) {return;}
        if v.w.relics().is_some_and(|r|r.ground.iter().any(|g|g.id==relic)) {
            self.send(o,Order::Relic(RelicAction::PickUp{monk:mid,relic}),"collect",NONE,0);
        } else if v.w.visibility(to)==Visibility::Visible || near(to,m.tile(),3) {
            a.trip=None;
            a.relics.remove(&relic);
        } else {
            self.send(o,Order::Move{unit:mid,to},"seek relic",GOAL,key(to));
        }
        rec.march=Some((to,now));
    }

    /// Trail individual soldiers instead of the centre of a column.
    /// This also follows reinforcements when a campaign changes course.
    fn tend(&mut self,v:&View<'_>,o:&mut Out<'_>,monks:&[Unit],a:&mut Abbey,busy:&BTreeSet<EntityId>,mut left:usize) {
        let now=v.now;
        let mut shadowed=BTreeSet::new();
        let stride=monks.len().div_ceil(28).max(1);
        for (i,m) in monks.iter().enumerate() {
            if left==0 || o.sent>=84 {break;}
            let unit=m.id();
            if busy.contains(&unit) || i%stride!=(now as usize/2)%stride {continue;}
            let log=a.records.entry(unit).or_default();
            let at=m.tile();
            let closest=v.foes.iter().filter(|e|self.armed(v,e) && e.kind()!=U::Monk && near(e.tile(),at,17))
                .min_by_key(|e|distance_squared(at,e.tile()));
            let near_foe=closest.is_some_and(|e|near(at,e.tile(),if now<log.until {7} else {5}));
            let base=v.hold(at);
            let stop=m.state.attack_target.is_some();
            if !near_foe && !stop && !m.idle() && log.march.is_some_and(|p|now<p.1+7) {continue;}
            let mut wounded=false;
            let mut best=None;
            for u in &v.men {
                let d=distance_squared(at,u.tile());
                if d<=13 && u.health()<0.94 {wounded=true;}
                if d>115*115 || d>18*18 && near_foe {continue;}
                let marked=log.partner==Some(u.id());
                let score=d/5 - if marked {260} else {0}
                    - if u.state.attack_target.is_some() {450} else {0}
                    - if u.health()<0.84 {135} else {0}
                    + if shadowed.contains(&u.id()) {510} else {0}
                    + if self.of(u.kind()).siege {120} else {0};
                let item=(score,u.id(),u.tile());
                if best.is_none_or(|b|item<b) {best=Some(item);}
            }
            let mut dest=self.war.post(v,at);
            if let Some((_,id,pos))=best {
                shadowed.insert(id);
                log.partner=Some(id);
                // Stand off from the contact rather than walking into it.
                dest=if let Some(e)=closest {
                    let d=super::gap(pos,e.tile()) as i32;
                    if d<8 {toward(e.tile(),pos,8)} else {pos}
                } else if near(pos,base,14) {pos}
                    else {toward(pos,base,4)};
            } else if monks.len()<=3 && v.now<1980 && now>=log.until && self.war.danger()<1.0 {
                // Reach an isolated enemy mining party before armies form.
                if let Some(site)=self.known.values().filter(|k|matches!(k.kind,B::MiningCamp|B::LumberCamp)
                    && near(k.at(),base,65) && !self.covered(k.at(),14))
                    .min_by_key(|k|distance_squared(at,k.at())) {
                    dest=toward(site.at(),base,7);
                }
            }
            let mut go=!near(at,dest,4) && !wounded;
            if near_foe {
                if let Some(enemy)=closest {
                    let e=enemy.tile();
                    let away=if near(at,e,1) {base} else {at};
                    let back=toward(e,away,11);
                    dest=if v.walk(at,back) && !self.covered(back,11) {back} else {base};
                    go=true;
                }
            }
            if go && log.march.is_none_or(|(p,t)|m.idle() || now>=t+9 || !near(p,dest,5)) {
                if self.covered(dest,9) && !near_foe {dest=toward(dest,base,8);}
                let to=if v.w.passable(dest)==Some(true) && !self.banned(GOAL,key(dest)) {dest}
                    else {self.standable(v,dest)};
                self.send(o,Order::Move{unit,to},"escort",GOAL,key(to));
                log.march=Some((dest,now));
                left-=1;
            } else if stop || !go && wounded && (m.state.moving || m.state.planning) {
                self.send(o,Order::Stop{unit},"heal",NONE,0);
                left-=1;
            }
        }
    }
}
