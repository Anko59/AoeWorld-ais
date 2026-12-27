//! One expedition, a mobile reserve and a separate column of engines.
//! Orders stand until a destination changes, a fight breaks out or men go idle.
use super::{Ai,Ask,Turn,Known,near,gap,toward,trains,book::Contact};
use aoe_sdk::{BuildingKind as B,EntityId,Formation,Order,TileCoord as P,Unit,UnitKind as U,World,distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone,Copy,PartialEq,Eq,PartialOrd,Ord)]
enum Job { Go(P,bool), Hit(EntityId) }

#[derive(Default)]
pub struct War {
    pub goal:Option<P>,
    pub alarm:f32,
    pub no_auto:bool,
    scouts:BTreeSet<EntityId>,
    riders:BTreeMap<EntityId,(usize,u64)>,
    siege_started:bool,
    staging:Option<P>,
    orders:BTreeMap<EntityId,(Job,u64)>,
    target:Option<usize>,
    since:u64,
    objective:Option<EntityId>,
    best:i32,
    last_progress:u64,
    launched:usize,
    raids:u32,
    path:usize,
    hold_until:u64,
}
impl War {
    pub fn remove(&mut self,id:EntityId) {
        self.orders.remove(&id);
        self.scouts.remove(&id);
    }
    pub fn describe(&self)->String {
        format!("sorties {} enemy {:?} at {:?} danger {:.1}",self.raids,self.target,self.goal,self.alarm)
    }
}
fn priority(k:B)->i32 {
    match k {
        B::TownCenter=>0, B::Castle=>13, B::SiegeWorkshop|B::Stable|B::Barracks|B::ArcheryRange=>30,
        B::WatchTower|B::GuardTower|B::Keep=>43, B::Market|B::Dock|B::Monastery=>54,_=>90
    }
}
impl Ai {
    // Keep an eye on their marches. AutoScout explores new terrain but will
    // never return to look behind a mill we found twenty minutes ago.
    fn patrol(&mut self, t: &mut Turn<'_>, units: &[Unit], home: P) {
        let w = t.world;
        let now = t.now;
        self.war.riders.retain(|id, (_, end)| *end > now && w.unit(*id).is_some_and(|u| u.alive()));
        let size = (self.men.len() / 35 + 1).min(5);
        if self.men.len() < 10 || self.war.riders.len() >= size || self.war.alarm > 5. {
            return;
        }
        let Some(u) = units.iter()
            .filter(|u| !u.state.auto_scout && u.state.can_auto_scout && !self.book.traits(u.kind()).naval
                && !self.war.scouts.contains(&u.id()) && !self.war.riders.contains_key(&u.id())
                && u.state.attack_target.is_none())
            .min_by_key(|u| (!matches!(u.kind(), U::Hussar | U::Scout | U::LightCavalry),
                !u.idle(), distance_squared(u.tile(), home))) else { return };
        let page = self.book.pages.iter().enumerate()
            .filter(|(i, r)| r.anchor.is_some() && self.war.target != Some(*i)
                && r.blocked <= now && now > r.patrol + 900 && now > r.seen + 240)
            .min_by_key(|(_, r)| (r.distance as u64 + r.patrol/14 + r.seen/25, r.seen));
        let Some((i, r)) = page else {return};
        let base = r.anchor.unwrap_or(home);
        let side = if r.patrol/900%2 == 0 {1} else {-1};
        let point = toward(base, home, 10);
        let dx = point.x-base.x;
        let dy = point.y-base.y;
        let aim = if r.towns == 0 {
            // From an outlying work camp, search the country behind it.
            P::new(base.x-dx-side*dy/2, base.y-dy+side*dx/2)
        } else {
            // Pass obliquely to see through the approach, clear of the arrows.
            P::new(base.x+dx/2-side*dy, base.y+dy/2+side*dx)
        };
        let p = self.standable(w, aim);
        self.book.pages[i].patrol = now;
        let end = now + (20+gap(u.tile(),p) as u64)*t.hz;
        self.send(t,Order::Move {unit:u.id(),to:p},Ask::Goal(p));
        self.war.riders.insert(u.id(),(i,end));
    }

    fn explore(&mut self,t:&mut Turn<'_>,home:P,units:&[Unit]) {
        let w=t.world;
        if !self.due("scouts",t.now,4*t.hz) {return}
        let quota=if self.known.is_empty() {1+(units.len()/20).min(9)} else {1+(self.men.len()/70).min(5)};
        self.war.scouts.retain(|id| w.unit(*id).is_some_and(|u|u.alive() && u.mine));
        for u in units.iter().filter(|u| u.state.can_auto_scout || u.id()==w.primary_unit_id()) {
            if self.war.scouts.len()>=quota {break}
            if u.state.can_auto_scout && u.kind()!=U::Villager
                && (self.men.len()>12 || u.kind()==U::Scout || w.seconds()<900) {
                self.war.scouts.insert(u.id());
            }
        }
        for id in self.war.scouts.clone() {
            if w.unit(id).is_some_and(|u| !u.state.auto_scout) && !self.war.no_auto {
                self.send(t,Order::AutoScout{unit:id,enabled:true},Ask::Other("autoscout"));
            }
        }
        if self.war.scouts.is_empty() && w.seconds()<1000 &&
            let Some(u)=units.iter().find(|u|u.is_military() && u.idle()) {
            const DIR:[(i32,i32);8]=[(1,0),(1,1),(0,1),(-1,1),(-1,0),(-1,-1),(0,-1),(1,-1)];
            let d=DIR[self.war.path%8];
            let r=14+10*(self.war.path/8%8) as i32;
            self.war.path+=1;
            let to=self.standable(w,P::new(home.x+d.0*r,home.y+d.1*r));
            self.send(t,Order::Move{unit:u.id(),to},Ask::Goal(to));
        }
    }

    fn objective(&self,i:usize,from:P)->Option<(EntityId,Known)> {
        self.known.iter().filter(|(id,k)|k.owner==i as u64 && !self.bad_target(**id))
            .min_by_key(|(id,k)| (priority(k.kind)*4+gap(from,k.center()) as i32,**id))
            .map(|(id,k)|(*id,*k))
    }

    fn choose(&mut self,w:&World,home:P,power:f32,contacts:&[Contact]) {
        let now=w.tick();
        if let Some(i)=self.war.target {
            let at=self.war.goal.unwrap_or(home);
            let remaining=self.objective(i,at);
            let last=&self.book.pages[i];
            let witness=last.witness.filter(|(_,seen)|*seen+400>=now);
            let overrun=self.war.launched>14 && self.men.len()*2<self.war.launched &&
                (last.power>power || self.men.len()<10);
            let stalled=now>self.war.last_progress+1700;
            if stalled || overrun || (remaining.is_none() && witness.is_none()) {
                self.book.pages[i].blocked=now+if stalled || overrun {2450} else {320};
                if overrun || stalled {
                    self.war.hold_until=now+420;
                }
                self.war.target=None;
                self.war.objective=None;
                self.war.goal=None;
            }
        }
        if self.war.target.is_none() && power>=25. && self.men.len()>=19 && self.war.alarm<power*0.52 && now>=self.war.hold_until {
            let mut candidates=Vec::new();
            for (i,p) in self.book.pages.iter().enumerate() {
                if p.blocked>now {continue}
                let Some(place)=p.anchor.or_else(||p.witness.filter(|(_,t)|*t+380>now).map(|v|v.0)) else {continue};
                let (score,risk)=p.bid(now,w.me(),self.rams>0);
                let free=power-self.war.alarm*1.1;
                // Do not feed the first dozen knights into a garrison. Fight
                // outside first, and launch the engines with the main army.
                if (p.towns>0 || p.castles>0) && self.rams==0 && free<66. {continue}
                if p.castles>0 && self.rams<2 && free<86. {continue}
                if free<34. && p.losses(now)<5. && p.towns>1 {continue}
                if free<risk*1.24+4. && free<105. || p.castles>0 && self.rams==0 && free<48. {continue}
                candidates.push((score as i32,i,place));
            }
            candidates.sort_unstable();
            for (_,i,at) in candidates.into_iter().take(5) {
                let to=self.standable(w,at);
                if w.land_known(home) && w.land_known(to) && !w.land_reachable(home,to) {
                    self.book.pages[i].blocked=now+900;
                    continue
                }
                self.war.target=Some(i);
                self.war.goal=Some(at);
                self.war.since=now;
                self.war.last_progress=now;
                self.war.launched=self.men.len();
                self.war.raids+=1;
                break
            }
        }
        if let Some(i)=self.war.target {
            let old=self.war.goal.unwrap_or(home);
            let mut site=self.objective(i,old);
            // A castle on the approach must fall before the town behind it.
            if let Some((_,k))=site {
                let goal=k.center();
                let approach=self.towns.iter().copied().min_by_key(|x| distance_squared(*x,goal)).unwrap_or(home);
                let d=gap(approach,goal);
                if d>14. {
                    let screen=self.known.iter().filter(|(id,b)| b.owner==i as u64 && !self.bad_target(**id)
                        && b.kind==B::Castle && gap(approach,b.center())+4.<d
                        && gap(approach,b.center())+gap(b.center(),goal)<d+8.)
                        .min_by_key(|(_,b)|distance_squared(approach,b.center()));
                    if let Some((id,b))=screen {site=Some((*id,*b))}
                }
            }
            let id=site.map(|s|s.0);
            if id!=self.war.objective {
                self.war.last_progress=now;
                self.war.best=i32::MAX;
                self.war.siege_started=false;
                self.war.staging=None;
            }
            self.war.objective=id;
            self.war.goal=site.map(|s|s.1.center())
                .or_else(||self.book.pages[i].witness.map(|s|s.0))
                .or_else(||contacts.iter().find(|c|c.i==i).map(|c|c.tile));
        }
    }

    pub(super) fn run_war(&mut self,t:&mut Turn<'_>) {
        let Some(home)=self.home else {return};
        let w=t.world;
        if self.book.scanned==0 || t.now>=self.book.scanned+12*t.hz {self.remember(w)}
        let units=w.my_units(None);
        self.explore(t,home,&units);
        if w.seconds()<120 && self.worker_losses.is_empty() {return}
        let enemies=w.visible_enemies();
        let contacts=self.contacts(w,&enemies);
        if self.due("patrol",t.now,15*t.hz) {
            self.patrol(t,&units,home);
        }
        let mut danger=vec![0f32;self.towns.len()];
        let mut key=vec![None;self.towns.len()];
        for c in &contacts {
            if let Some(j)=c.town {
                let d=distance_squared(self.towns[j],c.tile);
                danger[j]+=if c.siege {3.} else {c.value} * if d<=400 {1.} else {0.72};
                let rank=if c.siege {d/4} else {d};
                if key[j].is_none_or(|(p,_)|rank<p) {key[j]=Some((rank,*c))}
            }
        }
        let mut raids:Vec<usize>=(0..danger.len()).filter(|j|danger[*j]>0.48).collect();
        raids.sort_by_key(|j|-(danger[*j]*10.) as i32);
        self.war.alarm=danger.iter().sum();
        let mut main=Vec::with_capacity(self.men.len());
        let mut siege=Vec::new();
        let mut power=0.;
        for u in &units {
            if (!u.is_military() && u.kind()!=U::Scout) || self.war.scouts.contains(&u.id()) || self.war.riders.contains_key(&u.id()) || u.state.auto_scout {continue}
            let p=self.book.traits(u.kind());
            if p.naval {continue}
            if p.siege {siege.push(u);continue}
            main.push(u);
            power+=p.value*(0.25+0.75*u.health());
        }
        if main.is_empty() && siege.is_empty() {return}
        if self.due("strategy",t.now,4*t.hz) || self.war.objective.is_some_and(|id| !self.known.contains_key(&id)) {
            self.choose(w,home,power,&contacts);
        }

        let mut jobs=Vec::with_capacity(main.len()+siege.len());
        let recall=self.war.alarm>power*0.52 || self.worker_losses.len()>=6 && self.war.alarm>power*0.22;
        if recall { self.war.hold_until=t.now+160; }
        let mut free=main.len();
        for j in raids.into_iter().take(3) {
            if free==0 {break}
            let Some((_,c))=key[j] else {continue};
            let town=self.towns[j];
            let at=c.tile;
            let intercept=if danger[j]>power*1.4 && !near(town,at,11) {toward(town,at,4)} else {at};
            let to=self.standable(w,intercept);
            let need=if recall && danger[j]*1.3>=self.war.alarm {free}
                else {((danger[j]*1.42).ceil() as usize+2).min(free)};
            if need<free {
                main[..free].select_nth_unstable_by_key(free-need,|u|
                    (std::cmp::Reverse(distance_squared(u.tile(),town)),u.id()));
            }
            for u in &main[free-need..free] {
                let job=if c.siege && near(u.tile(),at,10) {Job::Hit(c.id)} else {Job::Go(to,true)};
                jobs.push((*u,job));
            }
            free-=need;
        }
        let march=self.war.goal.filter(|_|!recall && t.now>=self.war.hold_until);
        let rally=self.towns.iter().copied().min_by_key(|p| distance_squared(*p,march.unwrap_or(home))).unwrap_or(home);
        let guard=if march.is_some() && free>=24 {(free/7).min(58)} else {0};
        if guard>0 {
            main[..free].select_nth_unstable_by_key(free-guard, |u|
                (std::cmp::Reverse(distance_squared(u.tile(),home)),u.id()));
            free-=guard;
            let to=self.standable(w,self.gate(home));
            for u in &main[free..free+guard] {
                if !near(u.tile(),to,10) {jobs.push((*u,Job::Go(to,true)))}
            }
        }
        let goal=march.unwrap_or_else(||self.gate(rally));
        let to=self.standable(w,goal);
        let mut near_army=0;
        let mut best=i32::MAX;
        for u in &main[..free] {
            let d=gap(goal,u.tile()) as i32;
            near_army+=usize::from(d<=17);
            best=best.min(d);
        }
        if march.is_some() && best.saturating_add(3)<self.war.best {
            self.war.best=best;
            self.war.last_progress=t.now;
        }
        let site=self.war.objective.filter(|_|march.is_some())
            .and_then(|id|w.building(id)).filter(|b|b.visible && !b.mine);
        let foe=contacts.iter().filter(|c| near(c.tile,goal,17)).min_by_key(|c|distance_squared(goal,c.tile));
        let engage=foe.map(|c|self.standable(w,c.tile)).unwrap_or(to);
        let ram_distance=siege.iter().map(|u|gap(u.tile(),goal) as i32).min().unwrap_or(10000);
        let fort=self.war.objective.and_then(|id|self.known.get(&id))
            .is_some_and(|k| matches!(k.kind,B::Castle|B::TownCenter|B::GuardTower|B::Keep|B::WatchTower));
        if march.is_some() && !self.war.siege_started {
            let close=main[..free].iter().filter(|u|near(u.tile(),goal,26)).count();
            let ready=close*3>=free && close>=8;
            let engines=ram_distance<=10 || !fort || site.as_ref().is_some_and(|b|
                b.kind()==B::TownCenter && b.garrison().is_empty());
            if ready && (engines || close>60 || t.now>self.war.last_progress+850 && close>=26)
                || near_army*2>=free && free>=12 {
                self.war.siege_started=true;
                self.war.last_progress=t.now;
            }
        }
        let wait=march.is_some() && fort && !self.war.siege_started;
        let camp=if wait {
            if let Some(p)=self.war.staging {p} else {
                let p=self.standable(w,toward(goal,rally,18));
                self.war.staging=Some(p);
                p
            }
        } else {to};
        for u in siege {
            let job=if let Some(b)=&site {Job::Hit(b.id())} else {Job::Go(to,false)};
            if march.is_some() || !near(u.tile(),to,12) {jobs.push((u,job))}
        }
        for u in &main[..free] {
            if march.is_none() && near(u.tile(),to,11) {continue}
            let at=u.tile();
            let job=if wait && !near(at,goal,9) {
                if near(at,camp,6) && !near(at,goal,13) {continue}
                Job::Go(camp,false)
            } else if foe.is_some() && near(at,goal,23) {
                Job::Go(engage,true)
            } else if let Some(b)=&site && near(at,goal,15)
                && (trains(b.kind()) || near_army>8) {
                Job::Hit(b.id())
            } else {Job::Go(to,true)};
            jobs.push((*u,job));
        }
        self.issue(t,jobs);
    }

    fn issue(&mut self,t:&mut Turn<'_>,jobs:Vec<(&Unit,Job)>) {
        let mut groups:BTreeMap<(Job,i32,i32),Vec<EntityId>>=BTreeMap::new();
        for (u,job) in jobs {
            let at=u.tile();
            if self.war.orders.get(&u.id()).is_some_and(|(old,when)| {
                let same=match (old,job) {
                    (Job::Go(a,x),Job::Go(b,y))=>*x==y && near(*a,b,4),
                    _=>*old==job
                };
                same && t.now<when+if u.idle() {52} else {620}
            }) {continue}
            if let Job::Go(to,_)=job && near(at,to,3) && u.idle() {continue}
            groups.entry((job,at.x/32,at.y/32)).or_default().push(u.id());
        }
        for ((job,_,_),ids) in groups {
            for group in ids.chunks(55) {
                if t.sent>=38 {return}
                let units=group.to_vec();
                for id in group {self.war.orders.insert(*id,(job,t.now));}
                match job {
                    Job::Go(to,attack_move)=>self.send(t,Order::FormationMove{
                        units,formation:Formation::Box,to,attack_move,queued:false
                    },Ask::Goal(to)),
                    Job::Hit(target)=>self.send(t,Order::AttackSelection{units,target},
                        if self.known.contains_key(&target) {Ask::Raze(target)} else {Ask::Foe(target)})
                }
            }
        }
    }
}
