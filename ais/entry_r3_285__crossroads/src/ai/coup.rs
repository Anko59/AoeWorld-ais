//! Capitals are vulnerable when the defenders have marched away. Keep a
//! separate group of Petards, assemble them just outside the settlement and
//! order all of the attacks together. When an alliance is no longer useful,
//! the group can get all the way to the walls before declaring war.
use super::{Ai,View,Out,NONE,GOAL,near,gap,toward,key};
use aoe_sdk::{BuildingKind as B,UnitKind as U,PlayerId,EntityId,TileCoord,Order,
    Formation,CombatStance,DiplomaticStance as Stance,Visibility,Unit,distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Column {
    // All seats in sight, including those learned by our visiting envoy.
    seen:BTreeMap<EntityId,Seat>,
    tours:BTreeMap<PlayerId,u64>,
    envoy:Option<(PlayerId,TileCoord,u64)>,
    pub declared:BTreeSet<PlayerId>,
    skip:BTreeMap<EntityId,u64>,
    next:u64,
    march:Option<March>,
    made:usize,
    captures:usize,
}

#[derive(Clone,Copy)]
struct Seat {
    who:PlayerId,
    at:TileCoord,
    castle:bool,
    hp:u16,
}

struct March {
    target:EntityId,
    seat:Seat,
    agents:BTreeSet<EntityId>,
    next:u64,
    until:u64,
    declared:bool,
    closer:u64,
}

fn truce(v:&View<'_>,who:PlayerId)->bool {
    v.w.diplomacy().is_some_and(|d| d.seats.iter().any(|s|s.player==who && s.truce_seconds>0))
}

fn ally(v:&View<'_>,who:PlayerId)->bool {
    v.w.diplomacy().is_some_and(|d|d.stance(who)==Stance::Ally)
}

impl Ai {
    /// Public allied market coordinates let the Steward walk a circuit of
    /// trading partners. A market indicates a settlement, not the seat itself.
    pub fn embassies(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.now<790 || self.pact.friends==0 || !self.due("visit",v.now,6) {return;}
        let Some(d)=v.w.diplomacy() else{return};
        if v.now>2400 || self.work.growth>=145 || self.war.danger()>3. {return;}
        let Some(u)=v.w.own_units(Some(U::Steward)).find(|u|!o.busy.contains(&u.id())) else{return;};
        let now=v.now;
        let mut dest=None;
        if let Some((id,at,due))=self.column.envoy {
            let there=self.column.seen.iter().any(|(i,s)|s.who==id && !s.castle && i.0<=u32::from(id.0)*25+15);
            if now<due && !there && ally(v,id) {
                if !u.idle() {o.busy.insert(u.id());return;}
                let step=match (now/6)%4 {0=>(9,1),1=>(0,9),2=>(-9,1),_=>(1,-9)};
                dest=Some(TileCoord::new(at.x+step.0,at.y+step.1));
            } else {self.column.envoy=None;}
        }
        if dest.is_none() {
            let market=d.markets.iter().filter(|m|m.kind==B::Market && near(m.tile,v.home,197)
                && d.stance(m.player)==Stance::Ally && Some(m.player)!=v.w.me()
                && self.column.tours.get(&m.player).is_none_or(|&t|t<now)
                && !self.column.seen.iter().any(|(i,s)|s.who==m.player && !s.castle && i.0<=u32::from(m.player.0)*25+15))
                .min_by_key(|m|distance_squared(m.tile,u.tile())+distance_squared(m.tile,v.home));
            let Some(m)=market else{return;};
            self.column.tours.insert(m.player,now+600);
            self.column.envoy=Some((m.player,m.tile,now+70+2*gap(m.tile,u.tile()) as u64));
            dest=Some(m.tile);
        }
        if let Some(at)=dest {
            let to=self.standable(v,at);
            o.busy.insert(u.id());
            self.send(o,Order::Move{unit:u.id(),to},"envoy",GOAL,key(to));
        }
    }

    fn survey_seats(&mut self,v:&View<'_>) {
        self.column.seen.retain(|id,s|v.w.building(*id).is_some_and(|b|
            b.owner()==s.who && !b.mine) && !self.conquered.contains(&s.who));
        // Old town IDs are few and usually learned first. Check them
        // frequently even when a scan of all buildings takes minutes.
        let upper=v.w.met_realms().iter().map(|p|u32::from(p.0)).max().unwrap_or(0)*25+17;
        if self.pact.friends>0 && self.due("ancient",v.now,19) {
            for i in 1..=upper.min(3200) {
                let id=EntityId(i);
                if let Some(b)=v.w.building(id).filter(|b|!b.mine && b.kind()==B::TownCenter && b.complete()) {
                    self.column.seen.insert(id,Seat{who:b.owner(),at:b.center(),castle:false,hp:b.state.hp});
                }
            }
        }
        for id in self.grab.foreign.keys().chain(self.known.keys()) {
            if let Some(b)=v.w.building(*id).filter(|b|!b.mine && super::court::seat(b)) {
                self.column.seen.insert(*id,Seat{who:b.owner(),at:b.center(),castle:b.kind()==B::Castle,hp:b.state.hp});
            }
        }
    }

    /// The founding TC is a good candidate until a Castle goes up.
    /// Spies or seeing the King move supersedes either inference.
    fn objective(&self,v:&View<'_>,from:TileCoord)->Option<(EntityId,Seat,usize)> {
        let mut goals=vec![];
        let mut first=BTreeSet::new();
        let castles=self.column.seen.values().filter(|s|s.castle).map(|s|s.who).collect::<BTreeSet<_>>();
        for (&id,&seat) in &self.column.seen {
            let who=seat.who;
            let original=first.insert((who,seat.castle));
            let ancient=!seat.castle && id.0<=u32::from(who.0)*25+15;
            let allied=ally(v,who);
            if self.conquered.contains(&who) || truce(v,who) ||
                self.column.skip.get(&id).is_some_and(|&t|v.now<t) {continue;}
            let certain=self.watch.palace(who).is_some_and(|t|near(t,seat.at,4));
            let royal=self.known.get(&id).is_some_and(|b|b.royal);
            let d=gap(from,seat.at) as i32;
            if d>if allied || v.count>=190 {235}else{160} {continue;}
            let cover=v.foes.iter().filter(|e|near(e.tile(),seat.at,17) && self.armed(v,e)).take(15).count();
            let fortified=castles.contains(&who);
            let prize=if certain {290} else if ancient && !fortified {180}
                else if original && seat.castle {115} else if ancient {80}
                else if royal && !fortified {99} else if original {26} else {0};
            let score=d+(d-95).max(0)/2-prize-if allied {127}else{0}
                +cover as i32*5+if seat.castle && !allied {52}else{0}
                +if seat.hp<1300 {-53} else {0};
            let need=usize::from(seat.hp).div_ceil(if seat.castle {551}else{470})
                .clamp(3,10) + if allied {2} else if seat.castle {4} else {2};
            goals.push((score,id,seat,need));
        }
        goals.sort_unstable_by_key(|a|(a.0,a.1));
        goals.into_iter().find(|p|v.reach(from,p.2.at) ||
            !v.w.land_known(from) || (gap(from,p.2.at)>55. &&
            (1..=12).filter(|&i|v.w.known_water(toward(from,p.2.at,(gap(from,p.2.at)*i as f64/12.) as i32))).count()==0))
            .map(|(_,i,s,n)|(i,s,n))
    }

    pub fn passage(&self,v:&View<'_>)->bool {
        self.pact.friends>0 && v.w.civilisation().is_some_and(|c|c.has_training(B::Castle,|k|k==U::Petard)) &&
            (self.column.seen.values().any(|s|ally(v,s.who) && near(s.at,v.home,185)) ||
            v.w.diplomacy().is_some_and(|d|d.markets.iter().any(|m|m.kind==B::Market && Some(m.player)!=v.w.me() && d.stance(m.player)==Stance::Ally && near(m.tile,v.home,185))))
    }

    pub fn charges(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        let Some(keep)=v.b.iter().find(|b|b.kind()==B::Castle && b.complete()) else{return;};
        if !v.options(B::Castle).contains(&U::Petard) || v.now<self.column.next {return;}
        if o.bank.food<60 || o.bank.gold<15 || !self.due("stock",v.now,4) {return;}
        let Some((_,target,need))=self.objective(v,keep.center()) else{return;};
        let others=v.eco.state.unit_counts[U::Petard as usize] as usize;
        let pending=v.b.iter().filter(|b|b.kind()==B::Castle)
            .flat_map(|b|b.state.queued_units()).filter(|k|*k==U::Petard).count();
        let deployed=self.column.march.as_ref().map_or(0,|m|m.agents.len());
        let stock=(others+pending).saturating_sub(deployed);
        let price=v.unit_cost(U::Petard);
        let safe=self.war.danger()<v.men.len() as f64*0.42+1.5;
        let aid=ally(v,target.who);
        let reserve=if aid && safe && v.count>=45 {0} else if v.count>=108 && safe {115} else {225};
        if stock>=need || o.bank.food<reserve+price.food || !o.has(price)
            || v.eco.free_population()<2 || !safe && v.count<115
            || !aid && (v.men.len()<32 || v.age!=aoe_sdk::Age::Imperial || !safe) || v.eco.state.food_upkeep_shortage {return;}
        if self.column.made>22+12*self.column.captures && (v.men.len()<90 || o.bank.food<490) {return;}
        if let Some(b)=v.b.iter().filter(|b|b.kind()==B::Castle && b.complete())
            .filter(|b|b.idle() || b.state.production_queue.len()==1 && o.bank.food>450)
            .min_by_key(|b|(b.state.production_queue.len(),distance_squared(b.center(),target.at))) {
            o.save(price);
            self.send(o,Order::Train{building:b.id(),kind:U::Petard},"charge",NONE,0);
            self.column.made+=1;
        }
    }

    /// Incident on a friendly wall. Walk each sapper to a different
    /// adjacent tile. At one tile or less all their strikes can resolve on
    /// the tick of the order, before a garrison has time to evacuate.
    fn stage(&mut self,v:&View<'_>,o:&mut Out<'_>,m:&mut March,squad:&[&Unit])->bool {
        let Some(b)=v.w.building(m.target) else {return false;};
        let r=b.footprint();
        let delta=|u:&Unit|{
            let p=u.position();
            let x=(p.x-p.x.clamp(1024*r.min.x,1024*r.max.x)) as i64;
            let y=(p.y-p.y.clamp(1024*r.min.y,1024*r.max.y)) as i64;
            x*x+y*y
        };
        let placed=squad.iter().filter(|u|delta(u)<=1024*1024).count();
        let wait=v.now.saturating_sub(m.closer);
        let ready=usize::from(b.state.hp).div_ceil(if m.seat.castle {575}else{494});
        if wait>=40 && placed+1<ready && placed*4<squad.len()*3 {
            self.column.skip.insert(m.target,v.now+175);
            m.until=v.now;
            return false;
        }
        if placed>=ready.min(squad.len()) || wait>=24 && placed*4>=squad.len()*3 || wait>=40 {
            eprintln!("{}s {} in contact out of {} at {:?}, {} hp",v.now,placed,squad.len(),b.id(),b.state.hp);
            return true;
        }
        if !self.due("place charges",v.now,5){return false;}
        let mut open=Vec::new();
        for x in r.min.x-1..=r.max.x {
            for y in r.min.y-1..=r.max.y {
                let t=TileCoord::new(x,y);
                if r.contains(t) || v.w.passable(t)!=Some(true) || self.banned(GOAL,key(t)) ||
                    squad.iter().any(|u|u.tile()==t && delta(u)<=1024*1024) {continue;}
                open.push(t);
            }
        }
        for u in squad {
            if delta(u)<=1024*1024 || o.sent>=87 {continue;}
            if let Some((j,&to))=open.iter().enumerate().min_by_key(|(_,t)|distance_squared(**t,u.tile())){
                open.swap_remove(j);
                self.send(o,Order::Move{unit:u.id(),to},"stage",GOAL,key(to));
            }
        }
        false
    }

    fn advance(&mut self,v:&View<'_>,o:&mut Out<'_>,m:&mut March,squad:&[&Unit])->bool {
        let now=v.now;
        let id=m.target;
        let seat=m.seat;
        let at=seat.at;
        let who=seat.who;
        let target=v.w.building(id);
        if self.conquered.contains(&who) || target.as_ref().is_some_and(|b|b.mine) ||
            v.b.iter().any(|b|super::court::seat(b) && near(b.center(),at,3)) {
            self.column.captures+=1;
            return false;
        }
        if squad.is_empty() || now>=m.until || truce(v,who) ||
            v.w.visibility(at)==Visibility::Visible && target.as_ref().is_none_or(|b|b.owner()!=who) {
            self.column.skip.insert(id,now+280);
            return false;
        }
        let close=|r|squad.iter().filter(|u|near(u.tile(),at,r)).count();
        let friend=ally(v,who);
        let near_gate=close(6);
        if near_gate>0 && m.closer==0 {m.closer=now;}
        if near_gate>0 && self.watch.distress.is_none() {o.orders.focus_view(Some(at));}
        let ready=!friend || near_gate>0;
        if friend && near_gate>0 && let Some(b)=target.as_ref().filter(|b|b.visible) {
            let needed=usize::from(b.state.hp).div_ceil(if seat.castle {589} else {498});
            if squad.len()<needed {
                // Casualties en route. Keep the pact, gather replacements.
                self.column.skip.insert(id,now+80);
                return false;
            }
            // On arrival the scouts may have found the original town.
            // Divert there before breaking an alliance over a frontier post.
            if !seat.castle && id.0>u32::from(who.0)*25+15 &&
                self.watch.palace(who).is_none_or(|t|!near(t,at,4)) &&
                self.column.seen.iter().any(|(i,s)|s.who==who && !s.castle &&
                    i.0<=u32::from(who.0)*25+15 && near(at,s.at,100) &&
                    self.column.skip.get(i).is_none_or(|t|*t<=now)) {
                self.column.skip.insert(id,now+360);
                return false;
            }
            if !self.stage(v,o,m,squad) {return true;}
        }
        let visible=target.as_ref().is_some_and(|b|b.visible);
        if visible && ready && (close(12)>0 || !friend && close(23)>0) {
            if friend {
                self.column.declared.insert(who);
                self.send(o,Order::Diplomacy{player:who,stance:Stance::Enemy},"declaration",NONE,0);
            }
            if !m.declared {
                m.declared=true;
                m.until=now+59;
                eprintln!("{now}s {} charges on {:?} allied {friend}, {near_gate} close",squad.len(),id);
            }
            let units=squad.iter().filter(|u|u.state.attack_target!=Some(id)).map(|u|u.id()).collect::<Vec<_>>();
            if !units.is_empty() {
                self.send(o,Order::AttackSelection{units,target:id},"detonate",NONE,0);
            }
            return true;
        }
        if !friend && squad.len()<3 && !m.declared && close(15)==0 {return false;}
        if now>=m.next || squad.iter().all(|u|u.idle()) {
            let head=squad.iter().min_by_key(|u|distance_squared(at,u.tile())).unwrap().tile();
            let radius=if seat.castle {4}else{3};
            let mut to=toward(at,head,radius);
            if close(18)>0 {
                // Pick the open gate on the near side of the footprint.
                let mut options=vec![];
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        if dx.abs().max(dy.abs())<radius {continue;}
                        let t=TileCoord::new(at.x+dx,at.y+dy);
                        if !self.banned(GOAL,key(t)) && v.w.passable(t)==Some(true) {
                            options.push((distance_squared(t,head),t));
                        }
                    }
                }
                options.sort_unstable();
                if !options.is_empty(){to=options[(now as usize/8)%options.len().min(4)].1;}
            }
            let to=self.standable(v,to);
            let units:Vec<_>=squad.iter().filter(|u|!friend || !near(u.tile(),at,5)).map(|u|u.id()).collect();
            if !units.is_empty(){
                self.send(o,Order::FormationMove{units,formation:Formation::Box,to,queued:false,attack_move:false},
                    "approach",GOAL,key(to));
            }
            m.next=now+if close(16)>0 {6}else{33};
        }
        true
    }

    pub fn operations(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.castle() && self.due("courts",v.now,10) {self.survey_seats(v);}
        if self.column.march.is_none() && v.eco.state.unit_counts[U::Petard as usize]==0 {return;}
        let agents=v.w.my_units(Some(U::Petard));
        let hold:Vec<_>=agents.iter().filter(|u|u.state.stance!=CombatStance::NoAttack).map(Unit::id).collect();
        if !hold.is_empty(){
            self.send(o,Order::SetStance{units:hold,stance:CombatStance::NoAttack},"hold",NONE,0);
        }
        if let Some(mut m)=self.column.march.take() {
            let squad:Vec<_>=agents.iter().filter(|u|m.agents.contains(&u.id())).collect();
            if self.advance(v,o,&mut m,&squad) {
                self.column.march=Some(m);
            } else {
                self.column.next=v.now+if squad.is_empty() {45}else{15};
            }
            return;
        }
        if agents.len()<3 || v.now<self.column.next || !self.due("form",v.now,6){return;}
        let from=agents.last().unwrap().tile();
        let Some((target,seat,need))=self.objective(v,from) else {return;};
        if agents.len()<need && v.done(B::Castle)>0 {return;}
        let mut squad:Vec<_>=agents.iter().collect();
        squad.sort_unstable_by_key(|u|distance_squared(u.tile(),seat.at));
        squad.truncate(need+1);
        let until=v.now+160+(gap(from,seat.at)*2.1) as u64;
        eprintln!("{}s {} Petards to {:?} at {},{} owner {:?}",v.now,squad.len(),target,seat.at.x,seat.at.y,seat.who);
        self.column.march=Some(March{target,seat,agents:squad.iter().map(|u|u.id()).collect(),
            next:0,until,declared:false,closer:0});
    }
}
