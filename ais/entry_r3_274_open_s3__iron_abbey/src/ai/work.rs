//! An order assigns a full round trip, including the return with the goods.
//! Keep those trips short. Reserve the good fields across deliveries and
//! pay for the next crop just before today's farmer finishes harvesting.
use super::{Ai, View, Out, NONE, NODE, FOE, SITE, around, key, near, gap};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Unit, Order, UnitKind as U, UnitTask as Task,
    TileCoord, ResourceKind as R, CommandResult, Tech, distance_squared, Visibility,
};
use std::collections::{BTreeMap,BTreeSet};

const FOOD:usize=0;
const WOOD:usize=1;
const GOLD:usize=2;
const STONE:usize=3;
fn resource(r:R)->usize {
    match r {R::Gold=>GOLD,R::Stone=>STONE,R::Food=>FOOD,R::Wood=>WOOD}
}

fn employed(u:&Unit) -> Option<usize> {
    u.state.gathering.map(resource).or_else(||
        (u.state.hunt_target.is_some() || matches!(u.state.task,Task::Seeding|Task::Farming|Task::Hunting|Task::Shepherding)).then_some(FOOD))
}

#[derive(Default)]
pub struct Work {
    // When the last harvest was observed, and any lease on the next one.
    fields:BTreeMap<EntityId,(u16,u64)>,
    // Manual orders cannot identify resources from the unit record.
    // Remember our own hires and age out old reservations.
    hires:BTreeMap<EntityId,(u64,u64)>,
    pending:BTreeMap<u64,EntityId>,
    delay:BTreeMap<EntityId,(u64,u32)>,
    // Gold jobs never deplete. Remember their target until a worker
    // receives another task. The engine can redirect a crowded mine.
    miners:BTreeMap<EntityId,u64>,
    scan:Vec<Post>,
    pub capacity:[usize;4],
    pub target:[usize;4],
    pub census:[usize;4],
    // A depot that ran out of land.
    full:BTreeMap<EntityId,u64>,
    pub growth:usize,
    pub timber:usize,
    // At recent rates, how long the local logging jobs can last.
    pub wood_stock:u32,
    pub idle:usize,
    pub idle_since:u64,
    pub rush:bool,
    refusals:BTreeMap<(EntityId,u64),u64>,
}

#[derive(Clone,Copy)]
struct Post {
    id:u64,
    field:Option<EntityId>,
    at:TileCoord,
    good:usize,
    walk:i32,
    places:i32,
    stock:u16,
}

impl Work {
    pub fn result(&mut self, sequence:u64, verdict:CommandResult, now:u64) {
        let Some(id)=self.pending.remove(&sequence) else{return};
        if verdict == CommandResult::Accepted {
            self.delay.remove(&id);
        } else {
            if let Some((resource,_))=self.hires.remove(&id) {
                let delay=if verdict==CommandResult::RejectedUnreachable {320} else {72};
                self.refusals.insert((id,resource),now+delay);
            }
            self.miners.remove(&id);
            let d=self.delay.entry(id).or_default();
            d.1+=1;
            d.0=now+if d.1<=2 {2} else {(d.1 as u64*3).min(60)};
        }
    }
}

impl Ai {
    // During growth the office's unplanned camps delay the age and towns.
    // Let the steward take idle hands again in a large, scattered kingdom.
    pub fn office(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        self.work.growth=self.work.growth.max(v.count);
        let direct=self.work.growth<425;
        if !self.due("office",v.now,if direct {8}else{22}) {return;}
        let s=v.eco.stockpile();
        let town_alarm=|at|v.foes.iter().filter(|e|near(e.tile(),at,25) && e.is_military()).take(20).count();
        let held=|b:&aoe_sdk::Building|b.garrison().iter().any(|g|
            matches!(g.kind,U::King|U::Governor|U::Steward|U::Vassal));
        for b in v.b.iter().filter(|b|b.kind()==B::TownCenter) {
            for g in b.garrison().iter().filter(|g|g.kind==U::Steward){
                let siege=town_alarm(b.center())>=2 || v.castle() && 100*u32::from(b.state.hp)<58*u32::from(b.state.max_hp);
                if direct && !siege {
                    self.send(o,Order::Ungarrison{building:b.id(),unit:Some(g.id)},"office",NONE,0);
                } else {
                    let weights=if s.wood>1600 {[74,4,20,2]} else if s.wood<180 {[49,32,15,4]} else if s.gold>1500 {[64,26,6,4]} else {[56,22,18,4]};
                    if g.steward.as_ref().is_none_or(|r|r.weights!=weights || r.training) {
                        self.send(o,Order::StewardSettings{unit:g.id,weights,cap:if direct {0} else {100},training:false},"delegate",NONE,0);
                    }
                }
            }
        }
        // The officer survey ends well before Castle. An exposed
        // or recaptured town with a manager holds until the last hit.
        if direct && v.castle() && v.now>=960 && v.towns.len()>=2 {
            let mut posts=Vec::new();
            for b in v.b.iter().filter(|b|b.complete() && b.kind()==B::TownCenter
                && b.garrison().len()<usize::from(b.garrison_capacity()) && !held(b)
                && self.court.goal!=Some(b.id())) {
                let pressure=town_alarm(b.center());
                let weak=100*u32::from(b.state.hp)<58*u32::from(b.state.max_hp);
                if pressure>=2 || weak {
                    posts.push((b.id(),b.center(),pressure as i32,weak));
                }
            }
            let mut claimed=BTreeSet::new();
            for u in v.w.my_units(Some(U::Steward)).iter().take(3) {
                let Some(&(building,_,_,_))=posts.iter()
                    .filter(|(id,at,_,_)|!claimed.contains(id) && near(*at,u.tile(),64))
                    .min_by_key(|(id,at,n,weak)|(gap(*at,u.tile()) as i32-2*n-16*i32::from(*weak),*id))
                    else {continue;};
                claimed.insert(building);
                self.send(o,Order::StewardSettings{unit:u.id(),weights:[53,24,18,5],cap:0,training:false},"caretaker",NONE,0);
                self.send(o,Order::Garrison{unit:u.id(),building},"hold seat",NONE,0);
            }
        } else if !direct {
            for u in v.w.my_units(Some(U::Steward)).iter().filter(|u|u.idle()).take(3) {
                if let Some(b)=v.b.iter().filter(|b|b.complete() && b.kind()==B::TownCenter
                    && !b.garrison().iter().any(|g|g.kind==U::Steward))
                    .min_by_key(|b|distance_squared(u.tile(),b.center())) {
                    self.send(o,Order::Garrison{unit:u.id(),building:b.id()},"delegate",NONE,0);
                }
            }
        }
    }

    /// Desired distribution of outside labour. Natural resources are limited by
    /// *sites*, even the permanent mines: five miners at most for each node.
    /// Price changes make importing the first planks cheap, the last expensive.
    pub fn quotas(&mut self, v: &View<'_>) {
        let n = v.v.len();
        let s = v.eco.stockpile();
        let flow = v.eco.state.recent_deliveries;
        let mut jobs = [0; 4];
        for u in &v.v {
            if let Some(k) = employed(u) { jobs[k] += 1; }
        }
        let idle = v.v.iter().filter(|u| u.idle()).count();
        self.work.census = jobs;
        self.work.idle=idle;
        if idle*9<n || idle<4 {self.work.idle_since=v.now;}
        self.work.rush=v.castle() && idle>=4 && v.now>self.work.idle_since+18;
        // New settlements need wood for both their fields and the houses
        // of the extra workers. Plan for those before the first shortage.
        let advancing = v.studying(Tech::CastleAge);
        let smith = v.total(B::Blacksmith)>0;
        let (wood, gold, stone) = if !v.castle() && !advancing {
            let preparing = v.age == Age::Feudal || v.studying(Tech::FeudalAge);
            let wood = match n {
                _ if self.town.boxed && s.food>160 => n/2,
                ..=5 => 0,
                6 => 1,
                7..=8 => 2,
                9..=10 => 3,
                _ if preparing && !smith && s.wood<310 => n*47/100,
                _ if preparing && !smith => n/4,
                _ if s.wood>320 => n/5,
                _ if s.wood<100 && smith => n/3,
                _ if smith => n/5,
                _ => (n*36/100).max(3),
            };
            let gold = if !preparing {0}
                else if s.gold>=v.tech_cost(Tech::CastleAge).gold+105 {1}
                else if s.gold>=v.tech_cost(Tech::CastleAge).gold && self.land.wood>1800 {2}
                else if v.done(B::MiningCamp)>0 && (self.land.wood<1600 || s.food>470 && flow[2]<55) {5}
                else {3};
            (wood,gold,0)
        } else {
            let age=v.age==Age::Castle && !v.studying(Tech::ImperialAge);
            let hungry=s.food<155 && flow[0]<n as u64*7;
            let young=advancing || n<57;
            let sparse=(self.land.treeless || self.work.capacity[WOOD]<n/6)
                && flow[1]<n as u64*3 && self.work.timber<n/5+5;
            let trees=if s.wood>1700 {5}
                else if s.wood>980 {13}
                else if s.wood>460 && !advancing {20}
                else if advancing {45}
                else if young && !hungry {39}
                else if young || n<105 && s.wood<185 {34}
                else if hungry && s.wood>=195 {22}
                else if s.food>550 && s.wood<250 {32}
                else if s.wood<135 {29} else {25};
            let mut wood=n*trees/100;
            if sparse {
                wood=wood.min(jobs[WOOD].max(self.work.capacity[WOOD]).max(4));
            }
            // After a forest runs out, buying the next field for gold
            // generally takes fewer worker trips than selling food for it.
            let metal=if s.gold>1500 {8} else if s.gold>850 && !sparse {13}
                else if sparse && self.market.timber<390 {39}
                else if sparse {33}
                else if age && n>=44 && s.gold<680 {25}
                else if self.town.cavalry && s.gold<490 {30}
                else if advancing {23} else if n<44 {18}
                else if s.gold>510 {16}
                else if s.gold<145 || flow[2]<n as u64*3 {26} else {22};
            let mines=self.land.gold_room.max(self.work.capacity[GOLD]);
            let gold=(n*metal/100).min(mines.max(5)).min(n*2/5);
            let first=v.total(B::Castle)==0 && n>=46;
            let room=if first || n>95 && v.total(B::Castle)<1+n/130 {760} else if n<70 {255} else {425};
            let stone=if s.stone>room || advancing && s.stone>=200 {0}
                else if s.stone<115 || first && !sparse {(n/14).clamp(3,19)}
                else if room>=700 {(n/20).clamp(3,24)}
                else {(n/34).clamp(1,14)};
            let stone=stone.min(self.land.stone_room.max(2));
            (wood,gold,stone)
        };
        self.work.target = [n.saturating_sub(wood+gold+stone),wood,gold,stone];
        if self.due("employment",v.now,if v.now<1500 {60} else {300}) {
            eprintln!("{} jobs {:?} want {:?} idle {} crops {} mills {} stock {:?} in {:?}",
                v.now,jobs,self.work.target,idle,v.done(B::Farm),v.done(B::Mill),s,flow);
        }
    }

    // One forward survey for each drop. A distant node with a camp is
    // preferred to a nearer one whose whole yield must be carried home.
    fn offers(&mut self,v:&View<'_>){
        let n=v.count;
        let mut posts=Vec::new();
        let mut found=[false;4];
        for b in v.b.iter().filter(|b|b.complete()) {
            let at=b.center();
            let kinds:&[R]=match b.kind(){
                B::TownCenter=>&[R::Gold,R::Wood,R::Stone,R::Food],
                B::Mill|B::Dock=>&[R::Food],
                B::LumberCamp=>&[R::Wood],
                B::MiningCamp=>&[R::Gold,R::Stone],
                _=>continue
            };
            for &kind in kinds {
                let k=resource(kind);
                let reach=if b.kind()==B::TownCenter && n<45 {17} else if k==WOOD {11} else if k==GOLD {12} else {8};
                let mut nodes=v.w.resources_in(Some(kind),around(at,reach));
                nodes.retain(|p|p.remaining>0 && !self.banned(NODE,p.id)
                    && if v.w.known_water(p.tile) {k==FOOD && Self::bank(v,p.tile).is_some()} else {b.kind()!=B::Dock});
                nodes.sort_unstable_by_key(|p|(distance_squared(at,p.tile),p.id));
                for p in nodes.into_iter().take(if k==WOOD {14} else {8}) {
                    let distance=(gap(p.tile,at) as i32 - b.kind().side()/2-1).max(0);
                    if distance>reach || k==FOOD && distance>10 {continue;}
                    if self.losses.iter().rev().take(20).any(|(_,t)|near(*t,p.tile,7))
                        || v.foes.iter().take(50).any(|f|self.armed(v,f) && near(f.tile(),p.tile,8)) {continue;}
                    let fog=v.w.visibility(p.tile)!=Visibility::Visible;
                    let detour=self.detour(p.tile);
                    let walk=distance+if fog {3} else if k==FOOD && v.w.known_water(p.tile) {-4} else {0}
                        +if b.kind()==B::TownCenter {detour} else {detour.min(3)};
                    posts.push(Post{id:p.id,field:None,at:p.tile,good:k,walk,
                        stock:p.remaining,places:if k==WOOD {if p.remaining<28 {1} else {3}} else if k==GOLD {5}
                            else if k==FOOD && p.remaining<40 {2} else {6}});
                    found[k]=true;
                }
            }
        }
        let close=posts.iter().filter(|p|p.good==WOOD && p.walk<=6).count();
        let fallback=self.work.rush || n>=36 && self.land.treeless;
        if close<4 || n>=15 && !found[GOLD] || fallback {
            for (kind,k) in [(R::Wood,WOOD),(R::Gold,GOLD)] {
                if k==GOLD && (n<15 || found[k] && !fallback) ||
                    k==WOOD && (close>=4 && !fallback || n>=24 && self.work.timber>n/3+10) {continue;}
                let at=v.towns.get((v.now/14) as usize%v.towns.len().max(1)).copied().unwrap_or(v.home);
                let offered:BTreeSet<_>=posts.iter().filter(|p|p.good==k).map(|p|p.id).collect();
                let mut spare=v.w.resources_in(Some(kind),around(at,if fallback {122} else {68}));
                spare.retain(|p|!self.banned(NODE,p.id) && !self.cursed(p.tile,6)
                    && (!fallback || !offered.contains(&p.id)));
                spare.sort_unstable_by_key(|p|(distance_squared(at,p.tile),p.id));
                for p in spare.into_iter().take(16) {
                    if !self.covered(p.tile,16) && !self.losses.iter().rev().take(12).any(|l|near(l.1,p.tile,10))
                        && !v.foes.iter().take(80).any(|e|near(e.tile(),p.tile,12) && self.armed(v,e)) {
                        let trip=gap(p.tile,v.hold(p.tile)) as i32;
                        if n<22 && trip>if k==WOOD {38} else {31} && !posts.is_empty() {continue;}
                        posts.push(Post{id:p.id,field:None,at:p.tile,good:k,walk:trip,stock:p.remaining,places:if k==GOLD {4} else {2}});
                    }
                }
            }
        }
        posts.sort_unstable_by_key(|p|(p.id,p.walk));
        posts.dedup_by_key(|p|p.id);
        let close=posts.iter().filter(|p|p.good==WOOD && p.walk<=6);
        self.work.timber=close.clone().map(|p|p.places as usize).sum();
        self.work.wood_stock=close.map(|p|u32::from(p.stock)).sum();
        self.work.capacity = [0; 4];
        for p in &posts {
            if p.walk<=10 {self.work.capacity[p.good]+=p.places as usize;}
        }
        self.work.scan=posts;
    }

    /// A growing field has no 'occupied' bit in the player's view. Changes in
    /// the remaining crop identify productive fields, even while the farmer
    /// is dropping food. Try stalled fields again after a grace period.
    fn crops(&mut self,v:&View<'_>,posts:&mut Vec<Post>) {
        if self.due("clean crops",v.now,90) {
            self.work.fields.retain(|id,_|v.w.building(*id).is_some_and(|b|b.mine));
        }
        let farmers:Vec<_>=v.v.iter().filter(|u| u.state.task==Task::Farming).map(Unit::tile).collect();
        for b in v.b.iter().filter(|b|b.kind()==B::Farm && b.complete()){
            let id=b.id();
            let remaining=b.state.food_remaining.unwrap_or(0);
            let (last,until)=self.work.fields.entry(id).or_insert((remaining,v.now+20));
            if remaining==0 {continue;}
            if remaining!=*last {
                *until=v.now+if v.count<70 {32} else {46};
                *last=remaining;
            }
            if *until>v.now {continue;}
            if farmers.iter().any(|at|b.footprint().contains(*at)) {
                *until=v.now+37;
                continue;
            }
            if !self.banned(FOE,u64::from(id.0)) {
                posts.push(Post{id:0,field:Some(id),at:b.center(),good:FOOD,walk:-3,places:1,stock:remaining});
            }
        }
    }

    pub fn dispatch(&mut self,v:&View<'_>,o:&mut Out<'_>){
        let now=v.now;
        let n=v.v.len();
        if self.due("staff review",now,50) {
            self.work.hires.retain(|_,(_,t)|*t>now);
            self.work.delay.retain(|_,(t,_)|*t+120>now);
            self.work.refusals.retain(|_,t|*t>now);
        }
        let mut jobs=self.work.census;
        let want=self.work.target;
        let shift=self.due("rebalance",now,if n<36 {5} else if n<110 {7} else {10});
        let mut pool=Vec::new();
        let switching = n>=13 && n<38 && (v.studying(Tech::CastleAge) ||
            jobs[WOOD]+2<want[WOOD] && v.eco.stockpile().wood<215);
        for u in &v.v {
            let job=employed(u);
            if o.busy.contains(&u.id()) || matches!(u.state.task,Task::Building | Task::Seeding) {
                if let Some(k)=job {jobs[k]=jobs[k].saturating_sub(1);}
                continue;
            }
            if self.work.delay.get(&u.id()).is_some_and(|d|d.0>now) {continue;}
            if u.idle() || (job.is_none() && !u.state.moving && !u.state.planning && u.state.task==Task::Carrying) {
                pool.push((0,u,None));
            } else if shift && let Some(k)=job
                && jobs[k]>want[k]+1 && u.state.carried.is_none_or(|c|c.amount<=if switching {4} else {1})
                && (u.state.hunt_target.is_none() || switching && k==FOOD)
                && (u.state.task!=Task::Farming || switching && jobs[FOOD]>want[FOOD]+3)
                && self.work.hires.get(&u.id()).is_none_or(|(_,t)|*t<=now) {
                    pool.push((1,u,Some(k)));
            }
        }
        if pool.is_empty() && !shift {return;}
        if self.due("resources",now,if n<75 {6} else if n<260 {12} else {20}) { self.offers(v); }
        if pool.is_empty(){return;}
        let mut posts=self.work.scan.clone();
        let mut crowd=BTreeMap::new();
        if self.due("mine check",now,12) {
            self.work.miners.retain(|id,_|v.w.unit(*id).is_some_and(|u|u.mine && u.state.gathering==Some(R::Gold)));
        }
        // Miners from a conquest, a Steward or an engine redirection
        // occupy real slots too. Reconcile near the face of each mine.
        if jobs[GOLD]>0 && v.castle() && self.due("faces",now,16) {
            let faces:Vec<_>=posts.iter().filter(|p|p.good==GOLD).collect();
            for u in &v.v {
                if u.state.gathering!=Some(R::Gold) || u.state.task!=Task::Gathering {continue;}
                let old=self.work.miners.get(&u.id());
                if let Some(p)=faces.iter().filter(|p|near(u.tile(),p.at,2))
                    .min_by_key(|p|(Some(&p.id)!=old,distance_squared(p.at,u.tile()),p.id)) {
                    self.work.miners.insert(u.id(),p.id);
                }
            }
        }
        for &id in self.work.miners.values() {
            *crowd.entry(id).or_insert(0)+=1;
        }
        for (worker,&(id,t)) in &self.work.hires {
            if t>now && !self.work.miners.contains_key(worker) { *crowd.entry(id).or_insert(0)+=1; }
        }
        for p in &mut posts {
            if let Some(hired)=crowd.get(&p.id){p.places-=*hired;}
            // One fresh trial per decision at a vein which refused
            // workers recently, until we see an accepted order there.
            if p.good==GOLD && self.strikes.contains_key(&(NODE,p.id)) {p.places=p.places.min(1);}
        }
        posts.retain(|p| p.places>0 && !self.banned(NODE,p.id));
        self.crops(v,&mut posts);
        let migrate=self.work.timber>=6 && v.count>=15 &&
            (v.castle() || v.studying(Tech::CastleAge)) && v.eco.stockpile().wood<390
            && v.eco.state.recent_deliveries[1]<4*n as u64;
        let mut moved=0;
        let mut sent=0;
        if posts.is_empty(){return;}
        pool.sort_by_key(|(idle,u,_)|(*idle,self.work.delay.get(&u.id()).map_or(0,|x|x.1),u.id()));
        // Rotate the queue when many workers are idle. A cluster of
        // unreachable workers must not consume the search every cycle.
        let available=pool.partition_point(|p|p.0==0);
        if available>40 {pool[..available].rotate_left((now as usize*19)%available);}
        let war=self.war.danger()>3. || v.foes.iter().filter(|e|e.is_military()).take(9).count()>=9;
        let mut tested=0;
        let idle_migration=self.work.rush && available>=4;
        let relief=idle_migration && v.eco.stockpile().gold<680;
        let mut long_hires=0;
        let mut checked=0;
        for (_,u,old) in pool {
            if sent>=14+n.min(350)/20 || o.sent>=if war {41} else {56} {break;}
            if let Some(k)=old {
                if moved>=1+n/76+usize::from(switching) || jobs[k]<=want[k]+1 {continue;}
            }
            tested+=1;
            if tested>85 {break;}
            let urge:[i32;4]=std::array::from_fn(|k|{
                let diff=want[k] as i32-jobs[k] as i32;
                let norm=diff*90/(want[k] as i32+3);
                let extra=if k==WOOD && jobs[k]<want[k] {16} else if k==GOLD && diff>0 {19} else if k==STONE && diff>0 && v.eco.stockpile().stone<100 {24} else {0};
                norm.clamp(-90,90)+extra+if diff>0 {if n<35 {60} else {32}} else if want[k]==0 {-100} else {0}
            });
            let mut best=None;
            let mut low=i32::MAX;
            for (i,p) in posts.iter().enumerate() {
                let k=p.good;
                if p.places<=0 || old==Some(k) || old.is_some() && jobs[k]>=want[k] {continue;}
                if k==STONE && (want[k]==0 || jobs[k]>=want[k]) && (!v.castle() || old.is_some() || v.eco.stockpile().stone>480 || jobs[k]>=want[k]+(n/30).max(2)) {continue;}
                if !v.castle() && k==GOLD && (want[k]==0 || jobs[k]>=want[k]+1) {continue;}
                let walk=(distance_squared(u.tile(),p.at) as f32).sqrt() as i32;
                // An idle hand need not cross the whole realm just
                // to improve one resource quota by one worker.
                let frontier=migrate && k==WOOD && p.walk<=6 && jobs[WOOD]<want[WOOD]
                    && walk<=126 && (old.is_none() || jobs[WOOD]*5<want[WOOD]*4)
                    || relief && k==GOLD && p.walk<=8 && old.is_none() && walk<=132 && jobs[GOLD]*5<2*n;
                let distant=idle_migration && old.is_none() && (k==GOLD || k==WOOD)
                    && long_hires<3 && walk<=135 && self.work.delay.get(&u.id()).is_none_or(|d|d.1<5);
                let trip = if frontier {walk.min(35)} else if n < 24 { walk } else if n<72 {
                    walk + (walk-8).max(0)*3 + (walk-20).max(0)*5
                } else {
                    walk*3 + (walk-9).max(0)*5 + (walk-25).max(0)*3
                };
                let extra = if frontier {65} else if k==GOLD && jobs[k]<want[k] && v.castle() { 16 }
                    else if k==WOOD && jobs[k]<want[k] && n>=6 && v.eco.stockpile().wood<110 {28}
                    else if k==STONE && jobs[k]>=want[k] {-110}
                    else if p.field.is_some() && jobs[k]<want[k] {48} else {0};
                let cost=trip+6*p.walk-urge[k]-extra+if p.places==1 && p.field.is_none(){6}else{0};
                if cost>=low || !frontier && !distant && ((old.is_some() && walk>if n>80 {29} else {42})
                    || n>60 && (walk>98 || walk>46 && (k==STONE || p.field.is_some() || p.walk>9))) {continue;}
                if self.work.refusals.get(&(u.id(),p.id)).is_some_and(|&t|t>now) {continue;}
                if checked>140 && !near(u.tile(),p.at,12) {continue;}
                checked+=1;
                if !v.reach(u.tile(),p.at){continue;}
                low=cost;
                best=Some(i);
            }
            let Some(i)=best else {continue};
            let p=&mut posts[i];
            let unit=u.id();
            if !near(u.tile(),p.at,47) {long_hires+=1;}
            self.work.miners.remove(&unit);
            if let Some(farm)=p.field {
                self.work.fields.insert(farm,(v.w.building(farm).and_then(|b|b.state.food_remaining).unwrap_or(0),now+48));
                self.send(o,Order::Farm{unit,farm},"cropland",FOE,u64::from(farm.0));
            } else {
                self.work.hires.insert(unit,(p.id,now+36));
                if p.good==GOLD {self.work.miners.insert(unit,p.id);}
                self.send(o,Order::Gather{unit,resource:p.id},if p.good==WOOD {"timber"} else if p.good==GOLD {"ore"} else {"hire"},NODE,p.id);
            }
            if let Some(&seq)=self.asked.keys().next_back() {self.work.pending.insert(seq,unit);}
            o.busy.insert(unit);
            if let Some(k)=old {jobs[k]=jobs[k].saturating_sub(1);moved+=1;}
            jobs[p.good]+=1;
            p.places-=1;
            sent+=1;
        }
    }

    /// Keep a small pool of paid seeds, proportional to how many crops
    /// might end in the next minute, not to the total number of growers.
    pub fn renew(&mut self,v:&View<'_>,o:&mut Out<'_>){
        if v.b.iter().all(|b|b.kind()!=B::Farm) {return;}
        let soon=v.b.iter().filter(|b| b.kind()==B::Farm && b.complete()
            && b.state.food_remaining.is_some_and(|x|x<=if v.count<60 {10} else {18})).count();
        let held:usize=v.b.iter().map(|b|b.state.farm_reseeds as usize).sum();
        let mut demand=(soon+usize::from(v.count>=85 && soon>0)).min(2+v.count/45).saturating_sub(held).min(5);
        if demand==0 {return;}
        let cost=v.building_cost(B::Farm);
        if let Some(b)=v.b.iter().find(|b|b.kind()==B::Mill && b.complete() && b.state.farm_reseeds<85) {
            while demand>0 && o.pay(cost) {
                self.send(o,Order::FarmReseed{building:b.id(),add:true},"renew",NONE,0);
                demand-=1;
                if o.sent>42 {break;}
            }
        }
    }

    /// Site search is over top-left corners. Centre it on the depot
    /// minus half a plot to avoid a bias towards the south-east.
    fn plot(&self,v:&View<'_>, at:TileCoord, r:i32)->Option<TileCoord>{
        let w=B::Farm.side();
        let h=B::Farm.depth();
        let center=TileCoord::new(at.x-w/2,at.y-h/2);
        let mut avoid=Vec::new();
        for _ in 0..8 {
            let site=v.w.find_build_site(B::Farm,center,r,0,&avoid)?;
            if self.detour(site)>8 || self.banned(SITE,key(site)) || self.land.pending.iter().any(|(b,t)|
                site.x<t.x+b.side() && site.x+w>t.x && site.y<t.y+b.depth() && site.y+h>t.y)
                || !v.approach(site) || v.w.known_water(site) {
                avoid.push(site);
            } else {
                return Some(site);
            }
        }
        None
    }

    /// Compare real plots by length of delivery and proximity of a
    /// worker we can spare. Place the next mill beside a proven clearing.
    pub fn field(&mut self,v:&View<'_>,o:&mut Out<'_>)->bool {
        let n=v.count;
        let price=v.building_cost(B::Farm);
        let open=v.total(B::Farm)-v.done(B::Farm);
        if v.done(B::Mill)==0 || open>=3+n/20 || !o.has(price)
            || !v.can(B::Farm) || self.banned(super::KIND,B::Farm as u64) && !self.land.pending.iter().any(|(b,_)|*b==B::Farm) {return false;}
        let hands:Vec<_>=v.v.iter().filter(|u|!o.busy.contains(&u.id())
            && !matches!(u.state.task,Task::Seeding|Task::Farming|Task::Building))
            .map(|u|(u.tile(),if u.idle(){0}else if employed(u)==Some(FOOD){180}else{60})).collect();
        if hands.is_empty(){return false;}
        let mut drops:Vec<_>=v.b.iter().rev().filter(|b|b.complete() && matches!(b.kind(),B::Mill|B::TownCenter))
            .filter(|b|self.work.full.get(&b.id()).is_none_or(|t|*t<=v.now))
            .take(20)
            .map(|b|{
                let d=hands.iter().map(|(p,extra)|distance_squared(*p,b.center())+extra).min().unwrap_or(2000);
                (d,b)
            }).collect();
        drops.sort_unstable_by_key(|(d,b)|(*d,b.id()));
        let mut best=None;
        let r=if n<28 {10} else if n<75 {8} else {7};
        for (cost,drop) in drops.iter().take(6) {
            let at=drop.center();
            if let Some(origin)=self.plot(v,at,r){
                let middle=TileCoord::new(origin.x+B::Farm.side()/2,origin.y+B::Farm.depth()/2);
                let walk=(gap(at,middle)-f64::from(drop.kind().side())/2.).max(0.);
                let rank=*cost+(walk*walk*15.) as i64;
                if best.is_none_or(|(x,_)|x>rank) {best=Some((rank,origin));}
            } else {
                self.work.full.insert(drop.id(),v.now+if n>60 {120} else {38});
            }
        }
        if let Some((_,origin))=best{
            return self.break_ground(v,o,B::Farm,origin,1);
        }
        let mills=v.total(B::Mill);
        let farms=v.total(B::Farm);
        if mills==v.done(B::Mill) && (n>=25 || v.eco.stockpile().wood>480) && mills<2+farms/5 && v.total(B::TownCenter)>0
            && self.due("clearing",v.now,6) {
            let towns=v.towns.len().max(1);
            let start=(v.now/6) as usize;
            const DIR:[(i32,i32);8]=[(1,0),(0,1),(-1,0),(0,-1),(-1,1),(1,-1),(-1,-1),(1,1)];
            for i in 0..6 {
                let t=v.towns.get((start+i)%towns).copied().unwrap_or(v.home);
                let (x,y)=DIR[(start/towns+i*3)%8];
                let aim=TileCoord::new(t.x+x*14,t.y+y*14);
                let Some(origin)=self.plot(v,aim,11) else {continue};
                let side=TileCoord::new(origin.x-2,origin.y+2);
                if v.b.iter().any(|b|matches!(b.kind(),B::Mill | B::TownCenter) && near(side,b.center(),7))
                    || self.covered(side,17) {continue;}
                return self.build(v,o,B::Mill,side,5,1);
            }
        }
        // Even a long trip beats a food stall where precious little fits.
        if let Some(drop)=v.b.iter().filter(|b|b.complete() && matches!(b.kind(),B::Mill|B::TownCenter))
            .nth((v.now/4) as usize % (v.done(B::Mill)+v.towns.len()).max(1))
            && let Some(origin)=self.plot(v,drop.center(),17) {
            return self.break_ground(v,o,B::Farm,origin,1);
        }
        self.ban(super::KIND,B::Farm as u64,v.now+6);
        false
    }

    /// The nearest tree is commonly just one tree beside the Town
    /// Center. Invest the first camp at a stand with a long useful life.
    pub fn first_camp(&mut self,v:&View<'_>,o:&mut Out<'_>,kind:R) {
        let building=match kind {R::Wood=>B::LumberCamp,R::Food=>B::Mill,_=>B::MiningCamp};
        if !o.has(v.building_cost(building)) || !v.can(building) {return;}
        let mut nodes=v.w.resources_in(Some(kind),around(v.home,16));
        nodes.retain(|p|!v.w.known_water(p.tile));
        nodes.sort_unstable_by_key(|p|(distance_squared(p.tile,v.home),p.id));
        nodes.truncate(80);
        let mut ranked=Vec::new();
        for p in &nodes {
            let sum:i32=nodes.iter().take(40).map(|q|(6-gap(p.tile,q.tile) as i32).max(0)).sum();
            let d=gap(v.home,p.tile) as i32;
            ranked.push((4*d-2*sum.min(40)+6*self.detour(p.tile),p.tile));
        }
        ranked.sort();
        if let Some(at)=ranked.iter().map(|r|r.1).find(|at|v.approach(*at)).or_else(||
            if kind==R::Food {Some(v.home)} else {v.w.nearest_resource(kind,v.home).map(|node|node.tile)})
        {
            self.depot(v,o,kind,at,1,true);
        }
    }
}
