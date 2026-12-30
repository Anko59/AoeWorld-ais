//! Bridge between the original village and the Steward's large economy.
//! Newly founded towns have their own workforce before they have farms.
//! Route assignments through the drop sites and fit wood and gold needs
//! to the next big bill. Release the economy to the offices if it stalls.
use super::{Ai,View,Out,NODE,NONE,near,around};
use aoe_sdk::{
    Age,BuildingKind as B,EntityId,Order,ResourceKind as R,TileCoord,Tech,UnitTask,
    distance_squared,
};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Labor {
    ended: bool,
    pub direct: bool,
    poor_since: Option<u64>,
    next: BTreeMap<EntityId,u64>,
    hires: BTreeMap<u64,(u64,i64)>,
    pending: BTreeMap<u64,EntityId>,
    misses: BTreeMap<EntityId,(u8,u64)>,
    pub protect: BTreeMap<EntityId,u64>,
    pub sites: BTreeMap<EntityId,TileCoord>,
}

impl Labor {
    pub fn record(&mut self, sequence:u64, worker:EntityId) {
        self.pending.insert(sequence,worker);
    }
    pub fn result(&mut self, sequence:u64, ok:bool, now:u64)->bool {
        let Some(id)=self.pending.remove(&sequence) else {return false;};
        if ok {
            self.misses.remove(&id);
            return false;
        }
        let failure=self.misses.entry(id).or_default();
        failure.0=failure.0.saturating_add(1);
        failure.1=now+match failure.0 {1=>4,2=>8,3=>20,_=>50};
        // A trapped worker shouldn't blacklist an entire stand of trees.
        failure.0>=3
    }
    pub fn resting(&self,id:EntityId,now:u64)->bool {
        self.misses.get(&id).is_some_and(|(_,until)|*until>now)
    }
}

#[derive(Clone,Copy)]
struct Job {
    kind:usize,
    node:u64,
    at:TileCoord,
    cost:i64,
}

const KINDS:[R;4]=[R::Food,R::Wood,R::Gold,R::Stone];

impl Ai {
    pub fn labor_phase(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        self.labor.protect.retain(|_,t|v.now<*t);
        self.labor.sites.retain(|id,_|self.labor.protect.contains_key(id));
        for u in &v.v {
            if !self.labor.protect.contains_key(&u.id()) {continue;}
            if u.idle() || u.state.gathering.is_some() {
                self.labor.sites.remove(&u.id());
                self.labor.protect.remove(&u.id());
            } else {o.busy.insert(u.id());}
        }
        if self.due("hiring records",v.now,90) {
            self.labor.misses.retain(|_,(_,until)|*until+120>v.now);
        }
        if self.labor.ended {return;}
        let n=v.count;
        let r=v.eco.state.recent_deliveries;
        if v.age==Age::Imperial || n>=92 || v.now>2320 || v.studying(Tech::ImperialAge)
            || v.towns.is_empty() || self.losses.len()>=4 || self.war.danger()>7.0
            || !v.can(B::Farm) || v.done(B::Dock)>0
            || (v.castle() || v.studying(Tech::CastleAge)) &&
                v.b.iter().any(|b|b.garrison().iter().any(|g|g.steward.is_some()))
        {
            self.labor.ended=true;
        }
        if v.castle() && (r.iter().sum::<u64>() < 9*n as u64 ||
            v.v.iter().filter(|u|u.idle()).count()*6>n || r[0]<65 ||
            r[1]<40 && v.eco.stockpile().wood<110) {
            let since=*self.labor.poor_since.get_or_insert(v.now);
            if v.now>=since+40 {self.labor.ended=true;}
        } else {self.labor.poor_since=None;}
        self.labor.direct=!self.labor.ended && (v.studying(Tech::CastleAge) || v.castle());
    }

    /// Keep a payment for fields about to run out even while the town
    /// competes for the same wood. Losing a farmer costs a second walk.
    pub fn seed_stock(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if !self.due("early reseed",v.now,6) {return;}
        let Some(mill)=v.b.iter().find(|b|b.complete() && b.kind()==B::Mill) else {return;};
        let cost=v.building_cost(B::Farm);
        let held=Self::timber(v)/cost.wood.max(1);
        let urgent=v.b.iter().filter(|b|b.kind()==B::Farm && b.complete()
            && b.state.food_remaining.is_some_and(|x|x<=13)).count() as u32;
        for _ in held..urgent.min(held+2) {
            if o.bank.wood<cost.wood+25 || !o.pay(cost) {break;}
            self.send(o,Order::FarmReseed{building:mill.id(),add:true},"seed stock",NONE,0);
        }
    }

    fn proportions(&self,v:&View<'_>)->[usize;4] {
        let s=v.eco.stockpile();
        let n=v.count;
        let r=v.eco.state.recent_deliveries;
        let bidding=self.town.bullion>s.gold;
        let want_wood=if s.wood>660 {15} else if !v.castle() {46}
            else if s.wood<145 && (v.towns.len()<3 || v.total(B::Farm)*5<n*2) {39}
            else if s.wood<150 || self.town.works.is_some() {33} else {28};
        let stone=if !v.castle() || s.stone>460 {0}
            else if s.stone<115 && n>30 {9} else {5};
        let ore=if s.gold>=850 {6} else if bidding {30}
            else if n<40 {if s.gold>235 {9} else {15}}
            else if s.gold<180 {21} else {17};
        let gold=(n*ore/100).min(self.land.gold_room.max(4));
        let rock=(n*stone/100).min(self.land.stone_room);
        let food_floor=if s.food>520 || !v.castle() {n/3}
            else if r[0]<7*n as u64 && s.food<130 {n*49/100} else {n*42/100};
        let wood=(n*want_wood/100).min(n.saturating_sub(food_floor+gold+rock)).max(n/5);
        [n.saturating_sub(wood+gold+rock),wood,gold,rock]
    }

    fn day_jobs(&self,v:&View<'_>,target:[usize;4])->Vec<Job> {
        let mut jobs=Vec::new();
        let mut seen=BTreeSet::new();
        for (i,k) in KINDS.into_iter().enumerate() {
            if target[i]==0 {continue;}
            let drop=match k {R::Wood=>B::LumberCamp,R::Food=>B::Mill,_=>B::MiningCamp};
            let before=jobs.len();
            for b in v.b.iter().rev().filter(|b|b.complete() && (b.kind()==B::TownCenter || b.kind()==drop)) {
                let p=b.center();
                let mut nearby=v.w.resources_in(Some(k),around(p,if i==0 {10} else {9}));
                nearby.sort_unstable_by_key(|r|(distance_squared(r.tile,p),r.id));
                for node in nearby.into_iter().take(12) {
                    if self.banned(NODE,node.id) || v.w.known_water(node.tile) {continue;}
                    let crowd=v.v.iter().filter(|u|u.state.gathering==Some(k)
                        && near(u.tile(),node.tile,2)).take(8).count() as i64;
                    let recent=self.labor.hires.get(&node.id).map_or(0,|x|x.1);
                    let d=distance_squared(p,node.tile);
                    let risk=if self.losses.iter().any(|(_,t)|near(*t,node.tile,10)) {950} else {0};
                    let value=if k==R::Wood {20} else {12};
                    let cost=5*d+crowd*value+recent*38+risk;
                    jobs.push(Job{kind:i,node:node.id,at:node.tile,cost});
                }
            }
            if jobs.len()==before && matches!(k,R::Wood|R::Gold) {
                let mut nodes=v.w.resources_in(Some(k),around(v.home,if k==R::Wood {70 } else {34}));
                nodes.sort_unstable_by_key(|r|(distance_squared(v.home,r.tile),r.id));
                for node in nodes.into_iter().filter(|r|!self.banned(NODE,r.id)).take(6) {
                    jobs.push(Job{kind:i,node:node.id,at:node.tile,cost:1300});
                }
            }
        }
        jobs.sort_unstable_by_key(|j|(j.cost,j.node));

        let mut counts=[0;4];
        jobs.retain(|j|{
            if counts[j.kind]>=18 || !seen.insert(j.node) || !v.approach(j.at) {return false;}
            counts[j.kind]+=1;
            true
        });
        jobs
    }

    pub fn allocate(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        self.harvest(v,o);
        self.labor.next.retain(|_,t|*t>v.now);
        self.labor.hires.retain(|_,(t,_)|*t>v.now);
        let mut assigned=[0usize;4];
        let target=self.proportions(v);
        let mut workers=Vec::new();
        let swap=self.due("crew transfer",v.now,6);
        for u in &v.v {
            let current=KINDS.iter().position(|k|Some(*k)==u.state.gathering);
            if let Some(i)=current {assigned[i]+=1;}
            if o.busy.contains(&u.id()) || self.labor.resting(u.id(),v.now) {continue;}
            let idle=u.idle() || u.state.task==UnitTask::Carrying && !u.state.moving && current.is_none();
            if idle || swap && current.is_some() && u.state.task==UnitTask::Gathering
                && u.state.carried.is_none_or(|c|c.amount<=1)
                && u.state.hunt_target.is_none() && !self.labor.next.contains_key(&u.id())
            {
                workers.push((!idle,u.id(),u.tile(),current));
            }
        }
        workers.retain(|(working,_,_,old)| !*working || old.is_some_and(|i|assigned[i]>target[i]+2)
            && assigned.iter().zip(target).any(|(&n,t)|n+2<t));
        if workers.is_empty() {return;}
        workers.sort_unstable();
        let mut jobs=self.day_jobs(v,target);
        let mut transfers=0;
        for (moving,id,at,old) in workers {
            if o.sent>=74 || moving && transfers>=2 {break;}
            if moving && old.is_none_or(|i|assigned[i]<=target[i]+2) {continue;}
            let best=jobs.iter().enumerate().filter(|(_,job)| {
                let i=job.kind;
                Some(i)!=old && (!moving || assigned[i]+1<target[i] && near(at,job.at,32))
            }).min_by_key(|(_,j)|{
                let i=j.kind;
                let missing=target[i].saturating_sub(assigned[i]) as i64;
                let weight=if missing==0 {if i==1 {600} else {1050}}
                    else {-1200*missing / (target[i] as i64).max(3)};
                let price=j.cost+distance_squared(at,j.at)+weight;
                (price,j.node)
            }).map(|(index,_)|index);
            let Some(index)=best else {continue;};
            let j=&mut jobs[index];
            self.send(o,Order::Gather{unit:id,resource:j.node},"district",NODE,j.node);
            o.busy.insert(id);
            if let Some(i)=old {assigned[i]=assigned[i].saturating_sub(1);}
            assigned[j.kind]+=1;
            j.cost+=150;
            let reserved=self.labor.hires.entry(j.node).or_default();
            *reserved=(v.now+15,(reserved.1+1).min(7));
            self.labor.next.insert(id,v.now+31);
            if moving {transfers+=1;}
        }
    }
}
