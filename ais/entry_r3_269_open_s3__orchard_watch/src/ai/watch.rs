//! Regional reserves. A strike on a remote town can otherwise recall
//! the last defenders from the King's side to march across the map.
use super::{Ai,View,Out,near,fort,NONE};
use aoe_sdk::{TileCoord, EntityId, Unit, Order, UnitKind as U, BuildingKind as B, Visibility, distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Watch {
    // Measured independently of the current view window.
    walls: BTreeMap<EntityId,u32>,
    incursions: BTreeMap<EntityId,(TileCoord,u64,usize)>,
    assignments: BTreeMap<EntityId,(TileCoord,u64)>,
    pub sentries: BTreeSet<EntityId>,
    pub striking: BTreeMap<EntityId,(EntityId,u64)>,
    pub focus: Option<TileCoord>,
    scouted: BTreeMap<EntityId,u64>,
    volunteers: BTreeMap<EntityId,(EntityId,TileCoord,u64)>,
    rest_until: u64,
}

/// Each place gets its nearest available soldiers up to this limit.
/// Distant soldiers join in company, never in front of a closer order.
struct Call {
    at: TileCoord,
    enemy: Option<TileCoord>,
    value: usize,
    capital: bool,
    radius: i32,
    wanted: usize,
}

impl Ai {
    pub fn outwatch(&mut self,v:&mut View<'_>,o:&mut Out<'_>) {
        self.watch.focus=None;
        let size=v.men.len();
        if !v.castle() || size<8 {self.watch.sentries.clear();return;}
        let now=v.now;
        let capital=self.court.capital.or_else(||v.w.own_units(Some(U::King)).next().map(|u|u.tile())).unwrap_or(v.home);
        self.watch.incursions.retain(|_,(_,t,_)|now < *t+25);
        let mut calls=Vec::new();
        let mut focus=Vec::new();
        let mut capital_threat=false;
        for b in v.b.iter().filter(|b|b.complete() && matches!(b.kind(),B::TownCenter|B::Castle)) {
            let at=b.center();
            let hp=u32::from(b.state.hp);
            let hit=self.watch.walls.insert(b.id(),hp).unwrap_or(hp).saturating_sub(hp);
            let royal=near(at,capital,7);
            let mut weight=0;
            let mut first=None;
            let radius=if royal {32} else {20};
            if !v.foes.is_empty() {
                for e in v.foes.iter().filter(|e| near(at,e.tile(),radius) && self.armed(v,e)) {
                    weight+=if self.of(e.kind()).siege {4} else {1};
                    let key=(distance_squared(e.tile(),at),e.tile());
                    if first.is_none_or(|f|key<f) {first=Some(key);}
                }
            }
            if hit>0 || weight>=if royal {2} else {5} {
                let pressure=weight.max((hit as usize / 12).min(90)).max(4);
                let mut loc=first.map_or(at,|(_,p)|p);
                if first.is_none() && let Some((p,t,_))=self.watch.incursions.get(&b.id())
                    && now<*t+6 {loc=*p;}
                self.watch.incursions.insert(b.id(),(loc,now,pressure));
            } else if weight==0 && v.w.visibility(at)==Visibility::Visible {
                self.watch.incursions.remove(&b.id());
            }
            if let Some(&(enemy,_,count))=self.watch.incursions.get(&b.id()) {
                capital_threat |= royal;
                let local=near(at,v.home,42);
                let value=count.min(150) + 35*usize::from(local) + 250*usize::from(royal);
                if hit>0 || v.w.visibility(at)!=Visibility::Visible {focus.push((value,at));}
                calls.push(Call{at,enemy:Some(enemy),value,capital:royal,
                    radius:if royal {95} else if local {62} else {44},
                    wanted:(count*2+10).min(if royal {450} else {170})});
            }
        }
        // Spend one look on the most urgent damaged seat, then let
        // campaigns and scouts keep their turns.
        if self.due("bell",now,6) {
            self.watch.focus=focus.into_iter().max().map(|x|x.1);
        }
        let reserve=(size.saturating_sub(52)/5).min(340);
        if reserve>0 && !capital_threat {
            calls.push(Call{at:capital,enemy:None,value:if size>160 {85} else {20},
                capital:true,radius:if size>350 {110} else {64},wanted:reserve});
        }
        self.watch.assignments.retain(|_,(_,until)|*until>now);
        calls.sort_unstable_by_key(|c|(std::cmp::Reverse(c.value),c.at));
        let mut kept=BTreeSet::new();
        for c in calls.into_iter().take(6) {
            let quiet=c.enemy.is_none();
            let goal=c.enemy.unwrap_or(c.at);
            let wanted=c.wanted;
            let mut list=Vec::new();
            for u in &v.men {
                if !near(u.tile(),c.at,c.radius) || kept.contains(&u.id()) || self.of(u.kind()).siege {continue;}
                let veteran=self.watch.sentries.contains(&u.id());
                if quiet && !v.towns.iter().any(|t|near(*t,u.tile(),26)) && !veteran {continue;}
                if let Some(id)=u.state.attack_target && !near(u.tile(),goal,14)
                    && (quiet || self.known.get(&id).is_some_and(|k|fort(k.kind))) {continue;}
                let d=distance_squared(u.tile(),goal);
                let bias=if veteran && c.capital {225} else {0};
                list.push((d-bias,u.id(),u));
            }
            if list.len()>wanted {
                list.select_nth_unstable_by_key(wanted,|x|(x.0,x.1));
                list.truncate(wanted);
            }
            let mut march=Vec::new();
            for (_,id,u) in list {
                kept.insert(id);
                if u.state.attack_target.is_some() && (quiet || near(u.tile(),goal,15)) {continue;}
                if near(u.tile(),goal,if quiet {8} else {3}) && (u.idle() || !quiet) {continue;}
                if self.watch.assignments.get(&id).is_some_and(|(to,_)|near(*to,goal,6)) && !u.idle() {continue;}
                self.watch.assignments.insert(id,(goal,now+if quiet {32} else {14}));
                self.war.sent.remove(&id);
                march.push(u);
            }
            if !march.is_empty() && o.sent<35 {
                self.march(o,now,&march,self.standable(v,goal),if quiet {4} else {1},true);
            }
        }
        self.watch.sentries=kept;
        // Hosts drop local defenders from their membership for as long
        // as they are needed. They can be recruited again on release.
        v.men.retain(|u|!self.watch.sentries.contains(&u.id()));
    }

    /// The Steward can hide dozens of gatherers from one harmless Scout.
    /// Have a patrol chase him until he breaks contact.
    pub fn sally(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        // Let civilians chase a harassing rider only while he is still
        // in town. A retreating scout can otherwise lead the workforce
        // far from both its fields and its defenders.
        let mut recalled=Vec::new();
        self.watch.volunteers.retain(|&id,(target,base,limit)| {
            let Some(u)=v.w.unit(id) else {return false;};
            if u.state.attack_target!=Some(*target) {return false;}
            o.busy.insert(id);
            if v.now>=*limit || !near(u.tile(),*base,18) {
                recalled.push((id,*base));
                return false;
            }
            true
        });
        for (unit,base) in recalled {
            self.watch.rest_until=v.now+26;
            let to=self.standable(v,base);
            self.send(o,Order::Move{unit,to},"return to work",NONE,0);
        }
        if v.now>=2250 || v.count>=105 || !self.due("picket",v.now,4) {return;}
        self.watch.scouted.retain(|id,_|v.w.unit(*id).is_some());
        for e in &v.foes {
            if !(e.kind()==U::Scout || e.state.can_auto_scout) || !near(v.hold(e.tile()),e.tile(),20) {continue;}
            let since=*self.watch.scouted.entry(e.id()).or_insert(v.now);
            let mut party:Vec<&Unit>=v.men.iter().filter(|u|near(u.tile(),e.tile(),24) &&
                !self.of(u.kind()).siege).collect();
            let civilian=party.is_empty();
            if civilian {
                if v.now<self.watch.rest_until || !self.watch.volunteers.is_empty() || v.now<since+14 || v.count<10 || v.foes.iter().filter(|e|self.armed(v,e)).take(3).count()>=3 {continue;}
                party.extend(v.v.iter().filter(|u|near(u.tile(),e.tile(),11) && !o.busy.contains(&u.id()) && u.state.hp>=18
                    && !matches!(u.state.task,aoe_sdk::UnitTask::Building|aoe_sdk::UnitTask::Seeding)
                    && u.state.hunt_target.is_none()));
            }
            party.sort_unstable_by_key(|u|(u.state.attack_target!=Some(e.id()),distance_squared(u.tile(),e.tile()),u.id()));
            if civilian && party.len()<3 {continue;}
            let mut units=Vec::new();
            for u in party.into_iter().take(if civilian {5} else {3}) {
                o.busy.insert(u.id());
                if civilian {self.watch.volunteers.insert(u.id(),(e.id(),v.hold(u.tile()),v.now+18));}
                if u.state.attack_target!=Some(e.id()) {units.push(u.id());}
            }
            if !units.is_empty() {
                self.send(o,Order::AttackSelection{units,target:e.id()},"sally",NONE,0);
            }
            break;
        }
    }
}

impl Ai {
    /// A local opportunity can be more valuable than the assigned
    /// objective. Especially when two other realms are already fighting,
    /// the first blow after a town reaches half health may win a province.
    pub fn seize(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        self.watch.striking.retain(|_,(_,t)|*t>v.now);
        if v.men.len()<2 || o.sent>78 {return;}
        let mut seats=Vec::new();
        for b in v.w.enemy_buildings().filter(|b| b.visible && b.complete()
            && matches!(b.kind(),B::Castle|B::TownCenter)) {
            let percent=u64::from(b.state.hp)*100/u64::from(b.state.max_hp.max(1));
            seats.push((percent>55,percent,b.id(),b.center(),b.kind()));
        }
        seats.sort_unstable();
        let mut used=BTreeSet::new();
        for (sound,hp,id,at,kind) in seats {
            if o.sent>=82 || used.len()>=100 {break;}
            let radius=if sound {11} else {18};
            let mut troops=Vec::new();
            let mut striking=0;
            let mut engines=0;
            for u in &v.men {
                if !near(at,u.tile(),radius) || used.contains(&u.id()) {continue;}
                if u.state.attack_target==Some(id) {
                    striking+=1;
                    used.insert(u.id());
                    continue;
                }
                if self.watch.sentries.contains(&u.id()) && sound {continue;}
                if u.state.attack_target.is_some_and(|t|
                    self.known.get(&t).is_some_and(|k| matches!(k.kind,B::Castle|B::TownCenter))) {continue;}
                let ty=self.of(u.kind());
                if !ty.siege && sound && ty.ranged {continue;}
                if ty.siege {engines+=1;}
                let cost=distance_squared(u.tile(),at) - if ty.siege {105} else if ty.rider {7} else {0};
                troops.push((cost,u.id()));
            }
            if troops.is_empty() {continue;}
            let strength=troops.len()+striking;
            if sound && strength+engines*7 < if kind==B::Castle {23} else {13} {continue;}
            let rivals=if sound {v.foes.iter().filter(|u|self.armed(v,u)&&near(u.tile(),at,10)).count()} else {0};
            let limit=if hp<=52 {8usize} else if rivals*2>strength {engines+3} else {(strength*2/3).clamp(7,28)};
            if striking>=limit {continue;}
            troops.sort_unstable();
            let mut units=Vec::new();
            for (_,unit) in troops.into_iter().take(limit-striking) {
                if self.watch.striking.contains_key(&unit) {continue;}
                used.insert(unit);
                self.watch.striking.insert(unit,(id,v.now+6));
                units.push(unit);
            }
            if !units.is_empty() {
                self.send(o,Order::AttackSelection{units,target:id},"seize",NONE,0);
            }
        }
    }
}
