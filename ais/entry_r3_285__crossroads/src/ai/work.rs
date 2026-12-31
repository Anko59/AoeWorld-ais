//! An order assigns a full round trip, including the return with the goods.
//! Keep those trips short. Reserve the good fields across deliveries and
//! pay for the next crop just before today's farmer finishes harvesting.
use super::{Ai, View, Out, NONE, NODE, FOE, SITE, around, key, near, gap};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Unit, Order, UnitKind as U, UnitTask as Task,
    TileCoord, ResourceKind as R, CommandResult, Tech, distance_squared, Visibility,
};
use std::collections::BTreeMap;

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
    active:BTreeMap<EntityId,(u16,u64)>,
    scan:Vec<Post>,
    pub capacity:[usize;4],
    pub target:[usize;4],
    pub census:[usize;4],
    // A depot that ran out of land.
    full:BTreeMap<EntityId,u64>,
    pub growth:usize,
    pub timber:usize,
    pub barren:bool,
}

#[derive(Clone,Copy)]
struct Post {
    id:u64,
    field:Option<EntityId>,
    at:TileCoord,
    good:usize,
    walk:i32,
    places:i32,
}

impl Work {
    pub fn result(&mut self, sequence:u64, verdict:CommandResult, now:u64) {
        let Some(id)=self.pending.remove(&sequence) else{return};
        if verdict == CommandResult::Accepted {
            self.delay.remove(&id);
        } else {
            self.hires.remove(&id);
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
        // A Steward can hold a town to its last hit point while still
        // leaving all of the local workers under direct orders (cap zero).
        let guard=v.now>=1250 && v.towns.len()>=2 &&
            (self.work.growth>=83 || self.war.danger()>=5.0 || self.watch.distress.is_some());
        let capital=self.court.seat.unwrap_or(v.home);
        for b in v.b.iter().filter(|b|b.kind()==B::TownCenter) {
            for g in b.garrison().iter().filter(|g|g.kind==U::Steward){
                if direct && (!guard || near(b.center(),capital,4) && self.war.danger()<5.) {
                    self.send(o,Order::Ungarrison{building:b.id(),unit:Some(g.id)},"office",NONE,0);
                } else {
                    let weights=if s.wood>1600 {[74,4,20,2]} else if s.wood<180 {[49,32,15,4]} else if s.gold>1500 {[64,26,6,4]} else {[56,22,18,4]};
                    let cap=if direct {0} else {100};
                    if g.steward.as_ref().is_none_or(|r|r.cap!=cap || r.weights!=weights || r.training) {
                        self.send(o,Order::StewardSettings{unit:g.id,weights,cap,training:false},"delegate",NONE,0);
                    }
                }
            }
        }
        if !direct || guard {
            let mut reserved=Vec::new();
            let front=self.watch.distress.map(|p|p.0).or(self.war.front()).unwrap_or(v.home);
            for u in v.w.own_units(Some(U::Steward)).filter(|u|u.idle()).take(3) {
                if let Some(b)=v.b.iter().filter(|b|b.complete() && b.kind()==B::TownCenter
                    && b.garrison().len()<b.garrison_capacity() as usize
                    && !b.garrison().iter().any(|g|g.kind==U::Steward)
                    && !reserved.contains(&b.id()) && (!direct || !near(b.center(),capital,4)))
                    .min_by_key(|b|{
                        let d=gap(u.tile(),b.center()) as i32;
                        if direct {d+gap(front,b.center()) as i32*2} else {d}
                    }) {
                    reserved.push(b.id());
                    o.busy.insert(u.id());
                    self.send(o,Order::Garrison{unit:u.id(),building:b.id()},"delegate",NONE,0);
                }
            }
        }
    }

    // Stock buffers are measured against the next two minutes of bills.
    // In particular, advancing closes the villager queue and re-opens it
    // at *two* towns. Buy timber during the pause and food as it ends.
    pub fn quotas(&mut self,v:&View<'_>) {
        let n=v.v.len();
        let s=v.eco.stockpile();
        let flow=v.eco.state.recent_deliveries.map(|x|x as usize);
        let mut jobs=[0usize;4];
        let mut idle=0;
        for u in &v.v {
            if let Some(k)=employed(u) {jobs[k]+=1;}
            idle+=usize::from(u.idle());
        }
        self.work.census=jobs;
        self.timber_balance(v,idle);
        let feudal=v.studying(Tech::FeudalAge);
        let castle=v.studying(Tech::CastleAge);
        let short=self.work.barren;
        let yards=v.total(B::TownCenter);
        let fields=v.total(B::Farm);
        let early=v.age==Age::Dark && !feudal;
        let (wood,gold,stone)=if early {
            let wood=match n {
                _ if self.town.boxed && s.food>145 => n/2,
                ..=5 => 0,
                6..=7 => 1,
                8..=10 if s.food<100 => 2,
                8..=11 => 3,
                _ if s.wood>=300 => n/6,
                _ if s.food<140 && s.wood>=105 && self.land.wild>600 => n/5,
                _ if s.wood>=165 => n/4,
                _ if self.land.wild<400 => (n*36/100).max(4),
                _ => (n*31/100).max(3)
            };
            // Gold near the Town Center needs no camp. A single miner
            // can have a large fraction of the advance paid for by Feudal.
            let miner=usize::from(n>=15 && self.land.gold_room>0 && s.gold<130 && s.wood>=105);
            (wood,miner,0)
        } else if !castle && !v.castle() {
            let goal=v.tech_cost(Tech::CastleAge);
            let hungry=flow[0]<170 && s.food<300;
            let bill=75 + if v.total(B::Market)==0 {v.building_cost(B::Market).wood}else{0}
                + if v.total(B::Blacksmith)==0 {v.building_cost(B::Blacksmith).wood}else{0};
            let wood=if s.wood>=bill+190 {n/7}
                else if s.wood>=bill {n/4}
                else if hungry && v.total(B::Market)>0 {n*30/100}
                else if s.wood+100<bill {n*44/100}
                else {n*34/100};
            let gold=if s.gold>=goal.gold+100 {1}
                else if s.gold>=goal.gold {2}
                else if s.food>goal.food/2 || self.land.wood<600 {5}
                else if feudal && s.gold<95 {4} else {3};
            (wood,gold,0)
        } else {
            // Increasing returns from a working forestry or mining upgrade
            // are reflected in the observed flow. Limit new commitments to
            // actual short trips when the resource frontier is far away.
            let food_buffer=if castle {320} else {(95*yards as u32).min(700)};
            let fed=s.food>food_buffer+100;
            let poor=s.food<food_buffer/2 && flow[0]<125*yards;
            let wood_share=match s.wood {
                1800.. =>5,
                1000.. =>11,
                650.. =>17,
                _ if castle && s.wood<360=>47,
                _ if castle=>34,
                _ if n<64 && fed && s.wood<205=>41,
                _ if n<39 && fields<n/2=>36,
                _ if n<70=>32,
                _ if n<120 && s.wood<350=>29,
                _ if s.wood<180=>27,
                _ if s.wood>450=>19,
                _=>23,
            };
            let mut wood=n*wood_share/100;
            let thin=flow[WOOD]<n*3 && self.work.capacity[WOOD]<wood;
            if thin && n>=24 {wood=wood.min(jobs[WOOD].max(self.work.capacity[WOOD]).max(3));}
            let rich=if n<80 {700} else {1350};
            let gold_share=if s.gold>2*rich {6}
                else if s.gold>rich && !short {12}
                else if short || thin {if short {43} else {34}}
                else if self.frontier.imports {31}
                else if castle {21}
                else if n<35 && s.gold>240 {13}
                else if n<48 {17}
                else if s.gold<450 && (self.town.cavalry || fed) {30}
                else if s.gold<590 && (n>=75 || v.age==Age::Castle) {24}
                else {19};
            let mine=self.work.capacity[GOLD].max(self.land.gold_room).max(5);
            let gold=(n*gold_share/100+if short || thin {idle/2} else {0}).min(n/2).min(mine);
            let quarry=self.land.stone_room.max(self.work.capacity[STONE]);
            let keep=v.can(B::Castle) && v.total(B::Castle)<1+n/155;
            let stone_goal=if keep && yards>=2 {v.building_cost(B::Castle).stone+140}
                else if yards<4 {230} else {420};
            let stone=if n==0 || s.stone>=stone_goal || castle && s.stone>=200 {0}
                else if short && idle>=5 {(idle/3).clamp(3,19)}
                else if s.stone<100 && yards<4 {4}
                else if yards<2 && n<31 {2}
                else if keep && v.total(B::Castle)==0 && !self.passage(v) && n<60 {if yards<4 {3}else{4}}
                else if keep && v.total(B::Castle)==0 {(n/8+1).clamp(5,9)}
                else if keep {(n/21).clamp(4,26)} else {(n/40).clamp(1,12)};
            let stone=stone.min(quarry.max(if s.stone<100 {3}else{1}));
            let min_food=if poor && !short && !castle {n*44/100}else{n*30/100};
            let gold=gold.min(n.saturating_sub(wood+stone+min_food).max(2));
            (wood,gold,stone)
        };
        self.work.target=[n.saturating_sub(wood+gold+stone),wood,gold,stone];
        if self.due("employment",v.now,if v.now<2400 {120} else {300}) {
            eprintln!("{} jobs {:?} want {:?} idle {} depots {:?} crops {} stock {:?} in {:?}",
                v.now,jobs,self.work.target,idle,self.work.capacity,fields,s,flow);
        }
    }

    /// Publish jobs at actual drops. Cache these across decisions. Empty and
    /// full nodes are filtered again when filling the jobs.
    fn offers(&mut self,v:&View<'_>){
        let n=v.count;
        let mut posts=Vec::new();
        let mut count=[0usize;4];
        let danger:Vec<_>=v.foes.iter().filter(|u|self.armed(v,u)).take(100).map(Unit::tile).collect();
        for b in v.b.iter().filter(|b|b.complete()) {
            let at=b.center();
            let yard=b.kind()==B::TownCenter;
            let kinds:&[R]=match b.kind(){
                B::TownCenter=>&[R::Gold,R::Wood,R::Stone,R::Food],
                B::Mill|B::Dock=>&[R::Food],
                B::LumberCamp=>&[R::Wood],
                B::MiningCamp=>&[R::Gold,R::Stone],
                _=>continue
            };
            for &kind in kinds {
                let k=resource(kind);
                let reach=if yard && n<28 {17} else if k==GOLD || k==WOOD {12} else {10};
                let mut sites=v.w.resources_in(Some(kind),around(at,reach));
                let take=if k==WOOD {13} else if k==GOLD {10} else {6};
                sites.retain(|p|p.remaining>0 && !self.banned(NODE,p.id));
                if sites.len()>take {
                    sites.select_nth_unstable_by_key(take,|p|(distance_squared(p.tile,at),p.id));
                    sites.truncate(take);
                }
                for p in sites {
                    let distance=(gap(p.tile,at) as i32-b.kind().side()/2-1).max(0);
                    if distance>reach || k==FOOD && distance>10 {continue;}
                    let fish=v.w.known_water(p.tile);
                    if fish && (k!=FOOD || Self::bank(v,p.tile).is_none()) ||
                        !fish && b.kind()==B::Dock {continue;}
                    if self.losses.iter().rev().take(20).any(|p1|near(p1.1,p.tile,7))
                        || danger.iter().any(|&f|near(f,p.tile,8)) {continue;}
                    let fog=v.w.visibility(p.tile)!=Visibility::Visible;
                    let detour=self.detour(p.tile);
                    let walk=distance+if fog {3} else if fish {-4} else {0}
                        +if yard {detour} else {detour.min(3)};
                    let places=match k {
                        GOLD=>5, WOOD if fog=>1,WOOD=>if p.remaining<22 {2}else{4}, _=>7
                    };
                    count[k]+=places;
                    posts.push(Post{id:p.id,field:None,at:p.tile,good:k,walk,places:places as i32});
                }
            }
        }
        // Some steppe starts do not have a forest within sight of a town.
        // Do not wait for a complete building before sending the first wave.
        for kind in [R::Wood,R::Gold,R::Food,R::Stone] {
            let k=resource(kind);
            if count[k]>=self.work.target[k].clamp(2,12) || self.work.target[k]==0 && k!=WOOD ||
                k==FOOD && v.castle() && !self.work.barren {continue;}
            let base=v.towns.get((v.now/12) as usize%v.towns.len().max(1)).copied().unwrap_or(v.home);
            let mut list=v.w.resources_in(Some(kind),around(base,if k==FOOD {30} else {74}));
            list.retain(|p|!self.banned(NODE,p.id) && !v.w.known_water(p.tile));
            list.sort_unstable_by_key(|p|(distance_squared(p.tile,base),p.id));
            for p in list.into_iter().take(24) {
                if self.covered(p.tile,15) || self.cursed(p.tile,8) ||
                    danger.iter().any(|&f|near(f,p.tile,12)) {continue;}
                let fog=v.w.visibility(p.tile)!=Visibility::Visible;
                posts.push(Post{id:p.id,field:None,at:p.tile,good:k,
                    walk:gap(p.tile,base) as i32+3,places:if fog {1}else if k==GOLD {5}else{4}});
            }
        }
        posts.sort_unstable_by_key(|p|(p.id,p.walk));
        posts.dedup_by_key(|p|p.id);
        self.work.timber=posts.iter().filter(|p|p.good==WOOD && p.walk<=5).count()*3;
        self.work.capacity=[0;4];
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
                posts.push(Post{id:0,field:Some(id),at:b.center(),good:FOOD,walk:-3,places:1});
            }
        }
    }

    // Estimate a worker's last productive moment even if he was transferred
    // to us in a conquest. Carrying and harvesting change his load. A long
    // approach alone never does. Avoid recalling anyone carrying a full load.
    fn applicants<'a>(&mut self,v:&'a View<'_>,o:&Out<'_>,jobs:&mut [usize;4],shuffle:bool)
        ->Vec<(usize,&'a Unit,Option<usize>)>
    {
        let n=v.count;
        let mut pool=vec![];
        let want=self.work.target;
        let now=v.now;
        let pivot=v.studying(Tech::CastleAge) || v.studying(Tech::FeudalAge);
        for u in &v.v {
            let uid=u.id();
            let job=employed(u);
            let load=u.state.carried.map_or(0,|x|x.amount);
            let task=u.state.task;
            if o.busy.contains(&uid) || matches!(task,Task::Building|Task::Seeding) {
                if let Some(k)=job {jobs[k]=jobs[k].saturating_sub(1);}
                continue;
            }
            if self.work.delay.get(&uid).is_some_and(|p|p.0>now) {continue;}
            if u.idle() || task==Task::Carrying && !u.state.moving && !u.state.planning {
                self.work.active.remove(&uid);
                pool.push((0,u,None));
                continue;
            }
            let Some(k)=job else {continue;};
            if n>165 && !shuffle {continue;}
            let last=self.work.active.entry(uid).or_insert((load,now));
            if last.0!=load {*last=(load,now);}
            if !shuffle || self.work.hires.get(&uid).is_some_and(|p|now<p.1) {continue;}
            let stale=load==0 && now>=last.1+if n>150 {113}else{73};
            if stale && task!=Task::Farming {
                pool.push((1,u,Some(k)));
                continue;
            }
            if load>if pivot {4}else{1} || jobs[k]<=want[k]+1 {continue;}
            if k==FOOD && (task==Task::Farming || u.state.hunt_target.is_some()) &&
                (!pivot || jobs[k]<=want[k]+4) {continue;}
            pool.push((2,u,Some(k)));
        }
        let offset=(now as u32).wrapping_mul(2654435761);
        pool.sort_unstable_by_key(|(status,u,_)|(*status,self.work.delay.get(&u.id()).map_or(0,|x|x.1),
            if n<70 {u.id().0 as u32} else {(u.id().0 as u32).wrapping_mul(174197853).wrapping_add(offset)}));
        pool.truncate(if n<90 {40}else{62});
        pool
    }

    /// For every idle villager keep a few bids per commodity. Re-price
    /// after every hire. Match short journeys first at the current prices.
    pub fn dispatch(&mut self,v:&View<'_>,o:&mut Out<'_>){
        let now=v.now;
        let n=v.v.len();
        if self.due("staff review",now,50) {
            self.work.hires.retain(|_,(_,t)|*t>now);
            self.work.delay.retain(|_,(t,_)|*t+120>now);
            self.work.active.retain(|id,_|v.w.unit(*id).is_some_and(|u|u.mine));
        }
        let shift=!self.town.boxed && self.due("rebalance",now,if n<36 {6} else if n<96 {8} else {14});
        let mut jobs=self.work.census;
        let want=self.work.target;
        let mut pool=self.applicants(v,o,&mut jobs,shift);
        if pool.is_empty() && !shift {return;}
        if self.due("resources",now,if n<75 {6} else if n<240 {12} else {22}) { self.offers(v); }
        if pool.is_empty() {return;}
        let mut posts=self.work.scan.clone();
        let mut crowd=BTreeMap::new();
        if self.due("mine check",now,10) {
            self.work.miners.retain(|id,_|v.w.unit(*id).is_some_and(|u|u.mine && u.state.gathering==Some(R::Gold)));
        }
        for &id in self.work.miners.values() {
            *crowd.entry(id).or_insert(0)+=1;
        }
        for (worker,&(id,t)) in &self.work.hires {
            if t>now && !self.work.miners.contains_key(worker) { *crowd.entry(id).or_insert(0)+=1; }
        }
        for p in &mut posts {
            if let Some(hired)=crowd.get(&p.id){p.places-=*hired;}
        }
        posts.retain(|p| p.places>0 && !self.banned(NODE,p.id));
        self.crops(v,&mut posts);
        if posts.is_empty(){return;}
        let s=v.eco.stockpile();
        let flow=v.eco.state.recent_deliveries;
        let urgent=[
            s.food<130 && n>=6,
            s.wood<180 && (flow[1]<4*n as u64 || v.total(B::TownCenter)<3),
            s.gold<170 && n>=15 || self.frontier.imports,
            s.stone<105 || n>=44 && v.total(B::Castle)==0
        ];
        let advancing=v.studying(Tech::CastleAge);
        let mut choices=Vec::with_capacity(pool.len());
        // Small integer distance metric. Bound the total bid generation when
        // a conquest transfers several hundred people in a single decision.
        pool.truncate((28_000/posts.len()).clamp(16,62));
        let longhaul=self.work.barren || self.frontier.imports;
        for &(status,u,old) in &pool {
            let mut list:[Vec<(i32,usize)>;4]=std::array::from_fn(|_|vec![]);
            let here=u.tile();
            for (i,p) in posts.iter().enumerate() {
                let k=p.good;
                if old==Some(k) && status==2 || want[k]==0 && k>=GOLD && !v.castle(){continue;}
                let dx=(here.x-p.at.x).abs();
                let dy=(here.y-p.at.y).abs();
                let d=dx.max(dy)+dx.min(dy)*3/8;
                let migrate=urgent[k] && (k==GOLD || k==WOOD) && p.walk<=7 && (v.castle() || advancing);
                let limit=if status==2 {if n<45 {38}else if migrate && jobs[k]*2<want[k] {51}else{25}}
                    else if migrate || longhaul && k!=STONE {113} else if k==STONE {46}else{71};
                if d>limit && (n>=34 || d>85) {continue;}
                let travel=if migrate && jobs[k]*3<want[k]*2 {
                    d+d.saturating_sub(43).max(0)
                } else if n<24 {d*2} else {
                    2*d+(d-11).max(0)*if n<90 {2} else {3}+(d-29).max(0)*3
                };
                let rate=if p.field.is_some(){-41}else{p.walk*9+if p.places==1 {4}else{0}};
                let cost=travel+rate+if migrate {-19}else{0};
                let options=&mut list[k];
                if options.len()==5 && options[4].0<=cost {continue;}
                let index=options.partition_point(|q|q.0<=cost);
                options.insert(index,(cost,i));
                options.truncate(5);
            }
            choices.push(list);
        }

        let mut moves=if shift {1+usize::from(advancing)+n.min(360)/60}else{0};
        let limit=(13+n.min(350)/21).min(55usize.saturating_sub(o.sent));
        for _ in 0..limit {
            if pool.is_empty(){break;}
            let value:[i32;4]=std::array::from_fn(|k|{
                let missing=want[k] as i32-jobs[k] as i32;
                let scarcity=missing*105/(want[k] as i32+3);
                let base=if missing>0 {
                    (if n<30 {70} else {42}) + if urgent[k] {36} else {0}
                        +if k==GOLD && longhaul {36}else{0}
                } else if want[k]==0 {-155} else if k==STONE {-145} else {0};
                base+scarcity.clamp(-90,105)
            });
            let mut result=None;
            for (j,&(status,u,old)) in pool.iter().enumerate() {
                if let Some(k)=old && status==2 && (moves==0 || jobs[k]<=want[k]+1) {continue;}
                for k in 0..4 {
                    if status==2 && jobs[k]>=want[k] ||
                        k>=GOLD && !v.castle() && (want[k]==0 || jobs[k]>want[k]) ||
                        k==STONE && jobs[k]>=want[k] && (s.stone>640 || jobs[k]>=want[k]+(n/25).max(3)) {continue;}
                    for &(cost,i) in &choices[j][k] {
                        if posts[i].places<=0 {continue;}
                        let score=value[k]-cost-(status as i32)*87;
                        if status==2 && score< -171 {break;}
                        if result.is_some_and(|(best,_,_)|best>=score) {break;}
                        if !v.reach(u.tile(),posts[i].at) {continue;}
                        result=Some((score,j,i));
                        break;
                    }
                }
            }
            let Some((_,j,i))=result else {break;};
            let (status,u,old)=pool.swap_remove(j);
            choices.swap_remove(j);
            let unit=u.id();
            let p=&mut posts[i];
            self.work.active.remove(&unit);
            self.work.miners.remove(&unit);
            if let Some(farm)=p.field {
                self.work.fields.insert(farm,(v.w.building(farm).and_then(|b|b.state.food_remaining).unwrap_or(0),now+53));
                self.send(o,Order::Farm{unit,farm},"cropland",FOE,u64::from(farm.0));
            } else {
                let journey=gap(u.tile(),p.at) as u64;
                self.work.hires.insert(unit,(p.id,now+if n<26 {33} else {46}+journey));
                if p.good==GOLD {self.work.miners.insert(unit,p.id);}
                let label=match p.good {WOOD=>"timber",GOLD=>"ore",STONE=>"quarry",_=>"hire"};
                self.send(o,Order::Gather{unit,resource:p.id},label,NODE,p.id);
            }
            if let Some(&seq)=self.asked.keys().next_back() {self.work.pending.insert(seq,unit);}
            o.busy.insert(unit);
            if let Some(k)=old {jobs[k]=jobs[k].saturating_sub(1);}
            if status==2 {moves=moves.saturating_sub(1);}
            jobs[p.good]+=1;
            p.places-=1;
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
            self.build(v,o,building,at,7,1);
        }
    }
}
