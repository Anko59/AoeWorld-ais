//! A town defends the approaches covered by its own arrows.
//! Track each shelter separately, including workers still on their way.
use super::{Ai,Ask,Turn,dangerous,near,toward};
use aoe_sdk::{Building,BuildingKind as B,EntityId,Order,Tech,TileCoord,Unit,UnitKind as U,UnitTask,distance_squared};
use std::collections::{BTreeMap,BTreeSet};

type Busy = BTreeSet<EntityId>;

#[derive(Default)]
pub struct Guard {
    pub lines: BTreeMap<EntityId,super::walls::Line>,
    pub posts: Vec<TileCoord>,
    pub mark: BTreeMap<EntityId,EntityId>,
    pub hit: Option<TileCoord>,
    pub raid: Option<(TileCoord,u64,usize,u64)>, // position, realm, strength, last seen
    waves: Vec<(usize,u64)>,
    pub entering: BTreeMap<EntityId,(EntityId,u64)>,
    quiet: BTreeMap<EntityId,u64>,
    repairs: BTreeMap<EntityId,u64>,
    pub denied: BTreeMap<(EntityId,EntityId),u64>,
}

impl Guard {
    pub fn alarm(&self,t:&Turn<'_>) -> usize {
        self.raid.filter(|r|t.now<r.3+12*t.hz).map_or(0,|r|r.2)
    }
    pub fn peak(&self,t:&Turn<'_>) -> usize {
        self.waves.iter().filter(|w|t.now<w.1+300*t.hz).map(|w|w.0).max().unwrap_or(0)
    }

}

pub fn roof(k:B) -> bool { k.is_tower() || matches!(k,B::TownCenter|B::Castle) }

impl Ai {
    fn approach_from(&self,t:&Turn<'_>,home:TileCoord)->TileCoord {
        if let Some((at,_,_,when))=self.guard.raid
            && t.now<when+550*t.hz && near(at,home,45) && !near(at,home,3) { return at; }
        self.known.values().filter(|k| matches!(k.kind,B::TownCenter|B::Barracks|B::Stable|B::ArcheryRange|B::Castle))
            .map(|k|k.center()).min_by_key(|at|distance_squared(*at,home))
            .unwrap_or_else(|| {let (w,h)=t.world.map_size();TileCoord::new(w/2,h/2)})
    }

    pub fn watch_gate(&mut self,t:&mut Turn<'_>,home:TileCoord,workers:&[Unit],buildings:&[Building],busy:&mut Busy) {
        let w=t.world;
        self.guard.entering.retain(|id,(_,until)|*until>t.now && w.unit(*id).is_some_and(|u|u.alive()));
        busy.extend(self.guard.entering.keys().copied());
        if !self.due("ward",t.now,t.hz) {return;}
        let roofs:Vec<_>=buildings.iter().filter(|b|b.complete() && roof(b.kind())).collect();
        self.guard.posts = roofs.iter().map(|b|b.center()).collect();
        let mut foes:Vec<_>=t.enemies.iter().copied().filter(|e| dangerous(w,e) && e.alive()
            && !self.profile(e.kind()).naval && roofs.iter().any(|b|near(b.center(),e.tile(),29))).collect();
        foes.sort_by_key(|e|(distance_squared(e.tile(),home),e.id()));
        self.guard.waves.retain(|(_,at)|t.now<*at+300*t.hz);
        if let Some(first)=foes.first() {
            let who=self.owner_index(first.owner());
            let n=foes.len();
            let peak=self.guard.raid.filter(|r|r.1==who && t.now<r.3+25*t.hz).map_or(n,|r|n.max(r.2));
            if n>=2 || self.guard.alarm(t)==0 {
                self.guard.raid=Some((first.tile(),who,peak,t.now));
            }
            if n>=3 {
                self.start.menaced=t.now;
                self.guard.waves.push((n,t.now));
            }
        }
        let mut room=BTreeMap::new();
        let mut fire=Vec::new();
        self.guard.denied.retain(|_,until|*until>t.now);
        for b in &roofs {
            let at=b.center();
            let nearby=foes.iter().filter(|e| near(e.tile(),at,14)).count();
            let hit=self.home_hit>0 && self.home_hit+7*t.hz>t.now && self.guard.hit.is_some_and(|p|near(p,at,11));
            let inbound=self.guard.entering.values().filter(|(id,_)|*id==b.id()).count();
            let open=usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len()+inbound);
            room.insert(b.id(),open);
            if nearby>0 || hit {
                self.guard.quiet.insert(b.id(),t.now);
                if nearby>1 || hit || foes.iter().any(|e| near(e.tile(),at,9)) {
                    fire.push((*b,nearby));
                }
            } else if self.guard.quiet.get(&b.id()).is_none_or(|x|*x+7*t.hz<t.now)
                && b.garrison().iter().any(|g|g.kind==U::Villager) {
                self.send(t,Order::BackToWork{building:b.id()},Ask::Other("all clear"));
            }
        }
        // Give each endangered hand a place before hiring the rest of the firing crew.
        // Individual verdicts tell us exactly who needs a different route next turn.
        if !foes.is_empty() {
            let mut risk=Vec::new();
            for v in workers {
                if busy.contains(&v.id()) {continue;}
                let at=v.tile();
                if let Some((d,e))=foes.iter().take(360)
                    .map(|e|(distance_squared(e.tile(),at),e.tile())).min()
                    .filter(|(d,_)|*d<=100) {
                    risk.push((d,v.id(),at,e));
                }
            }
            risk.sort_unstable();
            let mut flee=Vec::new();
            for (_,id,at,enemy) in risk {
                if t.sent>=34 {break;}
                let shelter=roofs.iter()
                    .filter(|b|near(b.center(),at,24) && room[&b.id()]>0
                        && !self.guard.denied.contains_key(&(id,b.id())))
                    .min_by_key(|b|{
                        let mid=TileCoord::new((at.x+b.center().x)/2,(at.y+b.center().y)/2);
                        (distance_squared(at,b.center()) + if near(mid,enemy,3) {64} else {0},b.id())
                    });
                if let Some(b)=shelter {
                    *room.entry(b.id()).or_default()-=1;
                    busy.insert(id);
                    self.admit(t,id,b.id());
                } else {
                    flee.push((id,at,enemy));
                }
            }
            // An inundated town can have a hundred workers beyond the last seats.
            // Send neighbours together to a rear assembly point.
            let mut paths:BTreeMap<(i32,i32), (TileCoord,Vec<EntityId>)>=BTreeMap::new();
            for (id,at,enemy) in flee {
                let key=(at.x.div_euclid(9),at.y.div_euclid(9));
                if paths.len()>=6 && !paths.contains_key(&key) {continue;}
                if !self.due_unit(id,t.now,9*t.hz) {continue;}
                let entry=paths.entry(key).or_insert_with(||{
                    let escape=if near(at,enemy,1) {home} else {toward(at,enemy,-14)};
                    let safe=roofs.iter().filter(|b| !near(b.center(),enemy,13) && near(at,b.center(),38))
                        .min_by_key(|b|distance_squared(b.center(),escape))
                        .map_or(escape,|b|b.center());
                    (self.standable(w,safe),Vec::new())
                });
                busy.insert(id);
                entry.1.push(id);
            }
            for (to,units) in paths.into_values() {
                for unit in units {
                    if t.sent>=38 {break;}
                    self.send(t, Order::Move{unit,to}, Ask::Goal(to));
                }
            }
        }
        // A safe farmer near a Castle is worth an extra arrow even before the
        // attacker gets into range. Do not ring a town-wide bell for one scout.
        fire.sort_by_key(|(b,n)|(b.kind()!=B::Castle,std::cmp::Reverse(*n)));
        for (b,n) in fire {
            let cap=match b.kind(){B::Castle=>16,B::TownCenter=>10,_=>5};
            let need=(2+n*2).min(cap).saturating_sub(usize::from(b.garrison_capacity())-room[&b.id()]);
            if need==0 {continue;}
            let mut hands:Vec<_>=workers.iter().filter(|v|near(v.tile(),b.center(),9)
                && !busy.contains(&v.id()) && !self.guard.denied.contains_key(&(v.id(),b.id()))
                && !matches!(v.state.task,UnitTask::Building|UnitTask::Seeding)).collect();
            hands.sort_by_key(|v|distance_squared(v.tile(),b.center()));
            for v in hands.into_iter().take(need) {
                if t.sent>=38 {break;}
                busy.insert(v.id());
                self.admit(t,v.id(),b.id());
            }
        }
        self.crossfire(t,&roofs,&foes);
        self.guard.repairs.retain(|_,until|*until>t.now);
        for b in roofs {
            if b.state.hp as u32*100>=b.state.max_hp as u32*94 || self.guard.repairs.contains_key(&b.id()) {continue;}
            let mut hands:Vec<_>=workers.iter().filter(|v|!busy.contains(&v.id()) && near(v.tile(),b.center(),10)
                && !matches!(v.state.task,UnitTask::Building|UnitTask::Seeding)
                && !foes.iter().take(80).any(|e|near(e.tile(),v.tile(),4))).collect();
            hands.sort_by_key(|v|distance_squared(v.tile(),b.center()));
            let builders:Vec<_>=hands.into_iter().take(if foes.is_empty(){1}else{3}).map(Unit::id).collect();
            if !builders.is_empty() {
                self.guard.repairs.insert(b.id(),t.now+25*t.hz);
                busy.extend(builders.iter().copied());
                self.send(t,Order::Construct{builders,building:b.id()},Ask::Other("repair"));
            }
        }
    }

    /// A tower's automatic choice is the closest military unit, commonly a ram.
    /// Have it fire over the ram at its escort. The command sticks until the
    /// target dies or moves out of range, so no change for small score shifts.
    fn crossfire(&mut self, t: &mut Turn<'_>, roofs: &[&Building], foes: &[Unit]) {
        if foes.is_empty() {return;}
        let extra = [Tech::Fletching, Tech::BodkinArrow, Tech::Bracer]
            .iter().filter(|k| t.research.contains(k)).count() as i32;
        let murder = t.research.contains(&Tech::MurderHoles);
        let mut assigned = BTreeSet::new();
        for b in roofs {
            if t.sent>=46 {break;}
            let town = b.kind()==B::TownCenter;
            if town && b.garrison().is_empty() {continue;}
            let range = match b.kind() {
                B::TownCenter => 6,
                B::WatchTower => 7+extra,
                _ => 8+extra,
            };
            let rect = b.footprint();
            let mut best = None;
            let mut score = i64::MAX;
            let mut ram = false;
            for e in foes {
                let p = e.tile();
                let edge = TileCoord::new(p.x.clamp(rect.min.x,rect.max.x-1),
                    p.y.clamp(rect.min.y,rect.max.y-1));
                let d = distance_squared(p,edge);
                if d > i64::from(range*range) {continue;}
                let kind = self.profile(e.kind());
                if kind.siege && !kind.ranged {
                    ram = true;
                    continue;
                }
                if !town && !murder && d<4 {continue;}
                let same = self.guard.mark.get(&b.id())==Some(&e.id());
                let priority = d/4 + i64::from((e.health()*20.0) as i32)
                    + if assigned.contains(&e.id()) {40} else {0}
                    - if kind.ranged {12} else {0}
                    - if same {35} else {0};
                if priority<score {
                    best=Some(e.id());
                    score=priority;
                }
            }
            if let Some(target)=best {
                assigned.insert(target);
                if (ram || foes.len()>=4)
                    && self.guard.mark.insert(b.id(),target)!=Some(target) {
                    self.send(t,Order::Attack{unit:b.id(),target},Ask::Volley(b.id()));
                }
            } else {
                self.guard.mark.remove(&b.id());
            }
        }
    }

    fn admit(&mut self, t:&mut Turn<'_>, unit:EntityId, building:EntityId) {
        self.guard.entering.insert(unit,(building,t.now+32*t.hz));
        self.send(t,Order::Garrison{unit,building},Ask::Shelter(unit,building));
    }

    pub fn fortify(&mut self,t:&mut Turn<'_>,home:TileCoord,n:usize,castle:bool,workers:&[Unit],bs:&[Building],busy:&mut Busy) {
        let towers:Vec<_>=bs.iter().filter(|b|b.kind().is_tower()).collect();
        let forts:Vec<_>=bs.iter().filter(|b|b.kind()==B::Castle).collect();
        let towns:Vec<_>=bs.iter().filter(|b|b.kind()==B::TownCenter && b.complete()).collect();
        let pressured=self.guard.peak(t)>0 || self.start.foe.is_some_and(|d|d<80);
        if castle && n>=36 && forts.len()<towns.len().max(1) && t.has(t.building_cost(B::Castle)) && forts.iter().all(|b|b.complete())
            && let Some(v)=towns.iter().filter(|v|!forts.iter().any(|b|near(b.center(),v.center(),16)))
                                .min_by_key(|v| {
                    let p = v.center();
                    let labor = workers.iter().filter(|w|near(w.tile(),p,17)).count().min(20);
                    super::gap(p,self.approach_from(t,p)) as i64
                        + super::gap(p,home) as i64/3 - 2*labor as i64
                }) {
            let at=toward(v.center(),self.approach_from(t,v.center()),9);
            self.build(t,B::Castle,at,9,11,workers,busy);
            return;
        }
        if n<20 || !t.has(t.building_cost(B::WatchTower)) || towers.iter().any(|b|!b.complete()) {return;}
        // Preserve the second town and then the first Castle unless under siege.
        if towns.len()<2 && t.bank.stone<250 && self.worker_losses.len()<3 {return;}
        if forts.is_empty() && !pressured && t.bank.stone<790 && self.worker_losses.len()<3 {return;}
        if forts.is_empty() && self.guard.peak(t)<4 && t.bank.stone<300 && self.worker_losses.len()<3 {return;}
        // Defend the working side of a town. A threatened mine beyond
        // arrow range is more valuable than a second tower by the gate.
        let urgent=self.guard.peak(t)>=4 || self.worker_losses.len()>=3;
        let limit=(towns.len()+1).min(7);
        if towers.len()>=limit || !self.due("outpost",t.now,15*t.hz) {return;}
        if !towers.is_empty() && (!urgent && (forts.is_empty() || t.bank.stone<425)
            || t.bank.stone<245 || n<55) {return;}
        let raid=self.approach_from(t,home);
        let mut best=None;
        let mut score=0_i64;
        for depot in bs.iter().filter(|b|b.complete() &&
            matches!(b.kind(),B::Mill|B::LumberCamp|B::MiningCamp)) {
            let at=depot.center();
            if !towns.iter().any(|b|near(at,b.center(),31))
                || self.guard.posts.iter().any(|p|near(at,*p,10))
                || self.is_deadly(at)
                || self.known.values().any(|k|roof(k.kind) && near(k.center(),at,15)) {continue;}
            let hands=workers.iter().filter(|v|near(v.tile(),at,8)).count();
            if hands<4 {continue;}
            let frontage=if near(raid,at,15) {10} else {0};
            let deaths=self.worker_losses.iter().filter(|(_,p)|near(*p,at,12)).count();
            let value=(hands.min(18) + frontage + 4*deaths) as i64
                - (super::gap(at,raid).min(70.0) as i64/12);
            if value>score {
                score=value;
                best=Some(toward(at,raid,3));
            }
        }
        let Some(at)=best.or_else(||towers.is_empty().then_some(toward(home,raid,10))) else {return;};
        if !towers.iter().any(|b|near(b.center(),at,8))
            && !t.enemies.iter().any(|u|u.is_military() && near(u.tile(),at,6)) {
            self.build(t,B::WatchTower,at,4,4,workers,busy);
        }
    }
}
