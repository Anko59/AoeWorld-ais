//! An order assigns a full round trip, including the return with the goods.
//! Keep those trips short. Reserve the good fields across deliveries and
//! pay for the next crop just before today's farmer finishes harvesting.
use super::{Ai, View, Out, NONE, NODE, FOE, SITE, around, key, land::beside, near, gap};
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
    scan:Vec<Post>,
    /// The last survey of each third of the camps.
    parts:Vec<Vec<Post>>,
    pub target:[usize;4],
    pub census:[usize;4],
    // A depot that ran out of land.
    full:BTreeMap<EntityId,u64>,
    pub growth:usize,
    /// Fields laid by the dozen.
    planted:usize,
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
        let direct=self.work.growth<155;
        if !self.due("office",v.now,if direct {8}else{22}) {return;}
        let s=v.eco.stockpile();
        for b in v.b.iter().filter(|b|b.kind()==B::TownCenter) {
            for g in b.garrison().iter().filter(|g|g.kind==U::Steward){
                if direct {
                    self.send(o,Order::Ungarrison{building:b.id(),unit:Some(g.id)},"office",NONE,0);
                } else {
                    let weights=if s.wood>1600 {[74,4,20,2]} else if s.wood<180 {[49,32,15,4]} else if s.gold>1500 {[64,26,6,4]} else {[56,22,18,4]};
                    if g.steward.as_ref().is_none_or(|r|r.weights!=weights || r.training) {
                        self.send(o,Order::StewardSettings{unit:g.id,weights,cap:100,training:false},"delegate",NONE,0);
                    }
                }
            }
        }
        if !direct {
            for u in v.w.my_units(Some(U::Steward)).iter().filter(|u|u.idle()).take(3) {
                if let Some(b)=v.b.iter().filter(|b|b.complete() && b.kind()==B::TownCenter
                    && !b.garrison().iter().any(|g|g.kind==U::Steward))
                    .min_by_key(|b|distance_squared(u.tile(),b.center())) {
                    self.send(o,Order::Garrison{unit:u.id(),building:b.id()},"delegate",NONE,0);
                }
            }
        }
    }

    /// The budget in worker equivalents. Use the actual age price (including
    /// diffusion) to size the mining party. At Castle, new fields take over
    /// from berries and hunters, so growers need a wood allowance too.
    pub fn quotas(&mut self,v:&View<'_>) {
        let n=v.v.len();
        let s=v.eco.stockpile();
        let mut jobs=[0;4];
        for u in &v.v { if let Some(i)=employed(u) {jobs[i]+=1;} }
        self.work.census=jobs;
        let mut gold=0;
        let mut stone=0;
        let wood;
        let castle=v.castle();
        let advancing=v.studying(Tech::CastleAge);
        if !castle && !advancing {
            if v.age==Age::Feudal || v.studying(Tech::FeudalAge) || n>=23 {
                let need=v.tech_cost(Tech::CastleAge).gold;
                gold=if s.gold>=need+15 {0}
                    else if v.age==Age::Dark {2}
                    else if s.food>560 && s.gold+90<need {5} else {3};
            }
            wood=if self.town.boxed && s.food>200 {n*2/3}
                else if n<=5 {usize::from(n>=4)}
                else if n<=8 {2}
                else if v.age==Age::Dark && !v.studying(Tech::FeudalAge) {
                    if s.wood>230 {n/5} else {(n*32/100).max(3)}
                } else if v.total(B::Blacksmith)==0 && s.wood<320 {n*43/100}
                else if s.wood<165 {n/3} else {n/4};
        } else {
            let mine=self.land.gold_room;
            let share=if s.gold>1600 {4}
                else if v.age==Age::Castle && n>=68 && s.gold<790 {24}
                else if s.gold>650 {8}
                else if s.wood>1500 {22}
                else if n>=110 {17}
                else if n<50 {13} else {18};
            gold=(n*share/100).min(mine.max(4));
            let reserve=if n>80 && v.total(B::Castle)==0 {740}
                else if self.threatened(v,80) {520} else {320};
            if s.stone < reserve && (castle || s.stone<100) && (self.land.stone_room>0 || s.stone<150) {
                stone=if s.stone<160 {(n/12).max(3)} else {(n/23).max(2)};
                stone=stone.min(self.land.stone_room.max(3));
            }
            let timber=if s.wood>2200 {4} else if s.wood>1100 {12}
                else if s.wood>550 && !advancing {20}
                else if advancing || n<55 {39}
                else if n<110 {34}
                else if s.wood<140 {35} else {28};
            wood=n*timber/100;
        }
        let food=n.saturating_sub(wood+gold+stone);
        self.work.target=[food,wood,gold,stone];
        if self.due("employment",v.now,if v.now<1500 {60} else {300}) {
            eprintln!("{} jobs {:?} want {:?} planted {} idle {} crops {} mills {} stock {:?} in {:?}",
                v.now,jobs,self.work.target,self.work.planted,v.v.iter().filter(|u|u.idle()).count(),v.done(B::Farm),v.done(B::Mill),s,v.eco.state.recent_deliveries);
        }
    }

    // One forward survey for each drop. A distant node with a camp is
    // preferred to a nearer one whose whole yield must be carried home.
    fn offers(&mut self,v:&View<'_>){
        let n=v.count;
        let mut posts=Vec::new();
        let mut found=[false;4];
        // A great realm surveys a third of its camps at a time.
        let parts:usize=if v.b.len()>900 {3} else {1};
        let turn=(v.now/6) as usize%parts;
        for b in v.b.iter().filter(|b|b.complete()) {
            if b.id().0 as usize%parts!=turn {continue;}
            let at=b.center();
            let kinds:&[R]=match b.kind(){
                B::TownCenter=>&[R::Gold,R::Wood,R::Stone,R::Food],
                B::Mill=>&[R::Food],
                B::LumberCamp=>&[R::Wood],
                B::MiningCamp=>&[R::Gold,R::Stone],
                _=>continue
            };
            for &kind in kinds {
                let k=resource(kind);
                let reach=if b.kind()==B::TownCenter && n<45 {17} else if k==WOOD {12} else {9};
                let mut nodes=v.w.resources_in(Some(kind),around(at,reach));
                nodes.retain(|p|p.remaining>0 && !v.w.known_water(p.tile) && !self.banned(NODE,p.id));
                nodes.sort_unstable_by_key(|p|(distance_squared(at,p.tile),p.id));
                for p in nodes.into_iter().take(if k==WOOD {14} else {8}) {
                    let distance=(gap(p.tile,at) as i32 - b.kind().side()/2-1).max(0);
                    if distance>reach || k==FOOD && distance>10 {continue;}
                    if self.losses.iter().rev().take(20).any(|(_,t)|near(*t,p.tile,7))
                        || v.foes.iter().take(50).any(|f|self.armed(v,f) && near(f.tile(),p.tile,8)) {continue;}
                    let fog=v.w.visibility(p.tile)!=Visibility::Visible;
                    let detour=self.detour(p.tile);
                    let walk=distance+if fog {3} else {0}
                        +if b.kind()==B::TownCenter {detour} else {detour.min(3)};
                    posts.push(Post{id:p.id,field:None,at:p.tile,good:k,walk,
                        places:if k==WOOD {2} else if k==GOLD {5} else {6}});
                    found[k]=true;
                }
            }
        }
        if turn==0 && (posts.iter().filter(|p|p.good==WOOD).count()<4 || !found[GOLD]) {
            for (kind,k) in [(R::Wood,WOOD),(R::Gold,GOLD)] {
                if k==GOLD && (n<15 || found[k]) {continue;}
                let at=v.towns.get((v.now/14) as usize%v.towns.len().max(1)).copied().unwrap_or(v.home);
                let mut spare=v.w.resources_in(Some(kind),around(at,90));
                spare.retain(|p|!self.banned(NODE,p.id));
                spare.sort_unstable_by_key(|p|(distance_squared(at,p.tile),p.id));
                for p in spare.into_iter().take(20) {
                    if !self.covered(p.tile,14) {
                        posts.push(Post{id:p.id,field:None,at:p.tile,good:k,walk:gap(p.tile,at) as i32,places:3});
                    }
                }
            }
        }
        if parts>1 {
            self.work.parts.resize_with(parts,Vec::new);
            self.work.parts[turn]=posts;
            posts=self.work.parts.iter().flatten().cloned().collect();
        }
        posts.sort_unstable_by_key(|p|(p.id,p.walk));
        posts.dedup_by_key(|p|p.id);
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
                *until=v.now+26;
                *last=remaining;
            }
            if *until>v.now {continue;}
            if farmers.iter().any(|at|b.footprint().contains(*at)) {
                *until=v.now+18;
                continue;
            }
            if !self.banned(FOE,u64::from(id.0)) {
                posts.push(Post{id:0,field:Some(id),at:b.center(),good:FOOD,walk:-3,places:1});
            }
        }
    }

    pub fn dispatch(&mut self,v:&View<'_>,o:&mut Out<'_>){
        let now=v.now;
        let n=v.v.len();
        if self.due("staff review",now,50) {
            self.work.hires.retain(|_,(_,t)|*t>now);
            self.work.delay.retain(|_,(t,_)|*t+120>now);
        }
        let mut jobs=self.work.census;
        let want=self.work.target;
        let shift=self.due("rebalance",now,if n<36 {6} else if n<110 {12} else {20});
        let mut pool=Vec::new();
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
                && jobs[k]>want[k]+1 && u.state.carried.is_none_or(|c|c.amount<=1)
                && u.state.hunt_target.is_none() && u.state.task!=Task::Farming
                && self.work.hires.get(&u.id()).is_none_or(|(_,t)|*t<=now) {
                    pool.push((1,u,Some(k)));
            }
        }
        if pool.is_empty() && !shift {return;}
        if self.due("resources",now,if n<75 || v.b.len()>900 {6} else {18}) { self.offers(v); }
        let mut posts=self.work.scan.clone();
        let mut crowd=BTreeMap::new();
        for &(id,t) in self.work.hires.values() {
            if t>now { *crowd.entry(id).or_insert(0)+=1; }
        }
        for p in &mut posts {
            if let Some(hired)=crowd.get(&p.id){p.places-=*hired;}
        }
        posts.retain(|p| p.places>0 && !self.banned(NODE,p.id));
        self.crops(v,&mut posts);
        let mut moved=0;
        let mut sent=0;
        pool.sort_by_key(|(idle,u,_)|(*idle,self.work.delay.get(&u.id()).map_or(0,|x|x.1),u.id()));
        // With hundreds of idle hands a decision looks at a part of them, or it would take too long.
        let idle=pool.iter().filter(|p|p.0==0).count();
        if idle>150 {
            pool.truncate(idle);
            pool.rotate_left((now/2*150) as usize%idle);
            pool.truncate(150);
        }
        for (_,u,old) in pool {
            if sent>=14+n.min(350)/20 || o.sent>=57 {break;}
            if let Some(k)=old {
                if moved>=1+n/76 || jobs[k]<=want[k]+1 {continue;}
            }
            let urge:[i32;4]=std::array::from_fn(|k|{
                let diff=want[k] as i32-jobs[k] as i32;
                let norm=diff*90/(want[k] as i32+3);
                let extra=if k==WOOD && jobs[k]<want[k] {16} else if k==GOLD && diff>0 {19} else if k==STONE && diff>0 && v.eco.stockpile().stone<100 {24} else {0};
                norm.clamp(-90,90)+extra+if diff>0 {32} else if want[k]==0 {-100} else {0}
            });
            let mut best=None;
            let mut low=i32::MAX;
            for (i,p) in posts.iter().enumerate() {
                let k=p.good;
                if p.places<=0 || old==Some(k) || old.is_some() && jobs[k]>=want[k] {continue;}
                if k==STONE && (want[k]==0 || jobs[k]>=want[k]) {continue;}
                if !v.castle() && k==GOLD && (want[k]==0 || jobs[k]>=want[k]+1) {continue;}
                let walk=gap(u.tile(),p.at) as i32;
                // An idle hand need not cross the whole realm just
                // to improve one resource quota by one worker.
                let trip = if n < 35 { walk } else {
                    walk + (walk-9).max(0)*2 + (walk-24).max(0)*3
                };
                let cost=trip+6*p.walk-urge[k]+if p.places==1 && p.field.is_none(){6}else{0};
                if cost>=low || (old.is_some() && walk>45) {continue;}
                if !v.reach(u.tile(),p.at){continue;}
                low=cost;
                best=Some(i);
            }
            let Some(i)=best else {continue};
            let p=&mut posts[i];
            let unit=u.id();
            if let Some(farm)=p.field {
                self.work.fields.insert(farm,(v.w.building(farm).and_then(|b|b.state.food_remaining).unwrap_or(0),now+48));
                self.send(o,Order::Farm{unit,farm},"cropland",FOE,u64::from(farm.0));
            } else {
                self.work.hires.insert(unit,(p.id,now+36));
                self.send(o,Order::Gather{unit,resource:p.id},"hire",NODE,p.id);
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
        let mut demand=soon.min(2+v.count/45).saturating_sub(held).min(5);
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
            || !v.can(B::Farm) || self.banned(super::KIND,B::Farm as u64) {return false;}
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
        let r=if n<28 {10} else if n<75 {7} else {6};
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
        let rich=n>=300 && v.eco.stockpile().wood>1200;
        if let Some(done)=self.clearing(v,o,usize::from(rich),6) {return done;}
        // Even a long trip beats a food stall where precious little fits.
        if let Some(drop)=v.b.iter().filter(|b|b.complete() && matches!(b.kind(),B::Mill|B::TownCenter))
            .nth((v.now/4) as usize % (v.done(B::Mill)+v.towns.len()).max(1))
            && let Some(origin)=self.plot(v,drop.center(),17) {
            return self.break_ground(v,o,B::Farm,origin,1);
        }
        self.ban(super::KIND,B::Farm as u64,v.now+6);
        false
    }

    /// Ground for more fields: a Mill beside a proven clearing round one of the towns. Wood lies
    /// about in a grown realm, and what it lacks is such ground.
    fn clearing(&mut self,v:&View<'_>,o:&mut Out<'_>,spare:usize,every:u64)->Option<bool> {
        let n=v.count;
        let wood=v.eco.stockpile().wood;
        let mills=v.total(B::Mill);
        let farms=v.total(B::Farm);
        let rich=n>=300 && wood>1200;
        if mills>v.done(B::Mill)+spare || n<25 && wood<=480
            || mills>=if rich {4+farms*3/10} else {2+farms/5} || v.total(B::TownCenter)==0
            || !self.due("clearing",v.now,every) {return None;}
        let towns=v.towns.len().max(1);
        let start=(v.now/every) as usize;
        const DIR:[(i32,i32);8]=[(1,0),(0,1),(-1,0),(0,-1),(-1,1),(1,-1),(-1,-1),(1,1)];
        for i in 0..6 {
            let t=v.towns.get((start+i)%towns).copied().unwrap_or(v.home);
            let (x,y)=DIR[(start/towns+i*3)%8];
            let far=if rich && start/8%2==1 {21} else {14};
            let aim=TileCoord::new(t.x+x*far,t.y+y*far);
            let Some(origin)=self.plot(v,aim,11) else {continue};
            let side=TileCoord::new(origin.x-2,origin.y+2);
            if v.b.iter().any(|b|matches!(b.kind(),B::Mill | B::TownCenter) && near(side,b.center(),7))
                || self.covered(side,17) {continue;}
            return Some(self.build(v,o,B::Mill,side,5,1));
        }
        None
    }

    /// A realm that has inherited another one has hundreds of hands without a field, and wood for
    /// all of them: 27,000 lay there once while nobody had anything to eat. One field every other
    /// second takes a quarter of an hour; so several at once, at one Mill after the other, each by
    /// the nearest man who is not at a harvest.
    pub fn plant(&mut self,v:&View<'_>,o:&mut Out<'_>,goal:usize) {
        let price=v.building_cost(B::Farm);
        let laid=self.land.pending.iter().filter(|(k,_)|*k==B::Farm).count();
        let farms=v.total(B::Farm)+laid;
        let open=farms.saturating_sub(v.done(B::Farm));
        let owed=goal.saturating_sub(farms);
        if v.count<150 || o.bank.wood<900 || owed<8 || open>20+v.count/12
            || v.done(B::Mill)==0 || !v.can(B::Farm) {return;}
        let mut most=(owed/8).clamp(2,8).min(((o.bank.wood-600)/price.wood.max(1)) as usize);
        let drops=||v.b.iter().filter(|b|b.complete() && matches!(b.kind(),B::Mill|B::TownCenter));
        let free:Vec<(EntityId,TileCoord)>=drops()
            .filter(|b|self.work.full.get(&b.id()).is_none_or(|t|*t<=v.now))
            .map(|b|(b.id(),b.center())).collect();
        if free.len()*3<drops().count() {
            self.clearing(v,o,2+v.count/150,2);
        }
        let start=(v.now/2) as usize*5;
        for i in 0..free.len().min(5) {
            let (id,at)=free[(start+i)%free.len()];
            let mut hands:Vec<(i64,EntityId,TileCoord)>=v.v.iter()
                .filter(|u|near(u.tile(),at,34) && !o.busy.contains(&u.id())
                    && !matches!(u.state.task,Task::Seeding|Task::Farming|Task::Building)
                    && !matches!(employed(u),Some(FOOD)|Some(GOLD)))
                .map(|u|{
                    let load=u.state.carried.map_or(0,|c|i64::from(c.amount));
                    (distance_squared(u.tile(),at)+load*20-if u.idle() {200} else {0},u.id(),u.tile())
                }).collect();
            hands.sort_unstable();
            for _ in 0..3 {
                if most==0 || o.sent>=75 {return;}
                if hands.is_empty() {break;}
                let Some(origin)=self.plot(v,at,7) else {
                    self.work.full.insert(id,v.now+120);
                    break;
                };
                let sides=beside(B::Farm,origin);
                let Some(k)=hands.iter().take(10).position(|h|sides.iter().any(|t|v.walk(h.2,*t))) else {break};
                let unit=hands.remove(k).1;
                if !o.pay(price) {return;}
                self.land.pending.push((B::Farm,origin));
                o.busy.insert(unit);
                let order=Order::Build{builders:vec![unit],kind:B::Farm,origin};
                self.send(o,order,"site",SITE,key(origin));
                self.work.planted+=1;
                most-=1;
            }
        }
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
