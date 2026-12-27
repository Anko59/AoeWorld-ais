//! Match people to actual work. Keep the verdict of an order with the hand that
//! tried it. One boxed woodcutter mustn't send the whole crew looking elsewhere.
use super::{Ai, Ask, Turn, near};
use aoe_sdk::{Age, Building, BuildingKind as B, CommandResult, Economy, EntityId,
    Order, ResourceKind as R, Tech, TileCoord, Unit, UnitKind as U, UnitTask, Visibility,
    distance_squared as d2};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub(super) struct Jobs {
    pending: BTreeMap<u64,Vec<EntityId>>,
    cooldown: BTreeMap<EntityId,u64>,
    failures: BTreeMap<EntityId,(u8,u64)>,
    fields: BTreeMap<EntityId,(u16,u64)>,
    reserved: BTreeMap<u64,u64>,
}

impl Jobs {
    pub fn book(&mut self, seq: u64, order: &Order, turn: &Turn<'_>) {
        let until = |s| turn.now + s * turn.hz;
        match order {
            Order::Build { builders, .. } | Order::Construct { builders, .. } => {
                self.pending.insert(seq, builders.clone());
            }
            Order::Gather { unit, resource } => {
                self.pending.insert(seq, vec![*unit]);
                self.cooldown.insert(*unit, until(25));
                self.reserved.insert(*resource, until(8));
            }
            Order::Farm { unit, .. } => {
                self.cooldown.insert(*unit, until(28));
            }
            Order::Hunt { units, .. } => {
                for &id in units { self.cooldown.insert(id, until(12)); }
            }
            _ => {}
        }
    }

    pub fn verdict(&mut self, seq: u64, result: CommandResult, turn: &Turn<'_>) {
        let Some(ids) = self.pending.remove(&seq) else {return};
        for id in ids {
            if result == CommandResult::Accepted {
                self.failures.remove(&id);
            } else if matches!(result, CommandResult::RejectedUnreachable | CommandResult::RejectedInvalidResource) {
                let (n, until) = self.failures.entry(id).or_default();
                if turn.now > *until + 90 * turn.hz { *n = 0; }
                *n = n.saturating_add(1);
                // A failed team may have just one bad member. Rotate them briefly.
                *until = turn.now + turn.hz * match *n {1 => 8, 2 => 35, 3 => 100, _ => 240};
            }
        }
    }
    pub fn stuck(&self, id: EntityId) -> bool {
        self.failures.get(&id).is_some_and(|(n,_)| *n >= 2)
    }
    pub fn blocked(&self, now:u64) -> BTreeSet<EntityId> {
        self.failures.iter().filter(|(_,(_,t))| *t > now).map(|(id,_)| *id).collect()
    }
    pub fn resting(&self, id: EntityId, now:u64) -> bool {
        self.cooldown.get(&id).is_some_and(|t| *t > now)
    }
}

#[derive(Default)]
pub(super) struct Plan {
    pub mix: [u8;4],
    pub schools: usize,
    pub floor: usize,
}

fn work(u: &Unit) -> usize {
    if u.state.hunt_target.is_some() || u.state.task == UnitTask::Farming {return 0}
    match u.state.gathering {
        Some(R::Food) => 0,
        Some(R::Wood) => 1,
        Some(R::Gold) => 2,
        Some(R::Stone) => 3,
        _ => 4,
    }
}

impl Ai {
    /// Compare four-minute budgets. Predict how many blades the economy can
    /// actually replace after paying for expansion, housing, fields and steel.
    pub fn forecast(&mut self, t: &Turn<'_>, eco: &Economy, bs: &[Building], vs: &[Unit]) {
        let n = vs.len() as f64;
        let s = eco.stockpile();
        let count = |k| bs.iter().filter(|b| b.kind()==k).count();
        let towns = count(B::TownCenter);
        let schools = count(B::Barracks);
        let fields = count(B::Farm);
        let army = self.men.len();
        let pressure = self.war.alarm_now(t.now,t.hz).max(self.foe_strength(None)*0.45);
        let secure = pressure < 0.6 * army as f64 && self.worker_losses.len()<3;
        let grow = towns < 3 || (towns<7 && n > 23.0*towns as f64 && secure);
        let new = (towns as f64 * 8.8).min((460.0-n).max(0.0)) * if secure {1.0} else {0.55};
        let mut bill = [new*50.0 + army as f64*4.2,
            new*5.0 + if grow {315.0} else {90.0}, 0.0];
        let castle = eco.age() == Age::Castle;
        let mut techs = vec![Tech::LongSwordsman,Tech::ScaleMailArmor,Tech::Forging,Tech::BowSaw];
        if castle && n >= 48.0 {techs.push(Tech::ImperialAge);}
        if !castle {
            techs.extend([Tech::TwoHandedSwordsman,Tech::Champion,Tech::PlateMailArmor,Tech::BlastFurnace]);
        }
        for tech in techs {
            if self.lacks(t,tech) || eco.has_researched(tech) || bs.iter().any(|b| b.state.queued_technologies().any(|x| x==tech)){continue}
            let cost=t.tech_cost(tech);
            bill[0]+=f64::from(cost.food);
            bill[1]+=f64::from(cost.wood);
            bill[2]+=f64::from(cost.gold);
        }
        let stock=[s.food,s.wood,s.gold].map(f64::from);
        let yields=[0,1,2].map(|i|{
            let workers=vs.iter().filter(|v|work(v)==i).count();
            let nom = [18.,21.,20.][i];
            ((eco.state.recent_deliveries[i] as f64 + 10.*nom)/(workers+10) as f64).clamp(nom*0.68,nom*1.24)
        });
        let unit=t.unit_cost(U::Militia);
        let food=f64::from(unit.food.max(35));
        let gold=f64::from(unit.gold.max(10));
        let stone=if s.stone>800 {1} else if grow || count(B::Castle)<towns {6} else {3};
        let mut best=f64::NEG_INFINITY;
        let mut mix=[54,24,17,5];
        let mut capacity=0.0;
        for lumber in (10..=43).step_by(3) {
            for mine in (4..=34).step_by(3) {
                let farm = 100-lumber-mine-stone;
                if !(30..=72).contains(&farm){continue}
                let people=(n*0.89+new*0.4)/100.;
                let miners=(people*mine as f64).min(self.gold_room.max(6) as f64 + if self.lode.is_some(){6.0}else{0.0});
                let farmers=people*farm as f64;
                let need_farms=(farmers-fields as f64).max(0.);
                let mut a=[farmers,people*lumber as f64,miners];
                for i in 0..3 {
                    a[i]=a[i]*yields[i]*4.0+stock[i]-bill[i];
                }
                a[1]-=need_farms*60.+farmers*13.;
                // Sell only what remains after reserving the next wave's houses.
                let extra=(a[1]-n*6.).max(0.)*0.14;
                a[2]+=extra;
                let swords=(a[0]/food).min(a[2]/gold).min(a[1]/6.0);
                let mut score=swords.max(0.)*1.4;
                for i in 0..3 {
                    let surplus=a[i]-swords.max(0.)*[food,6.,gold][i];
                    score+=surplus.min(0.)/[42.,42.,24.][i]+surplus.clamp(0.,320.)/300.;
                }
                // Value future capacity when a single cost cannot be covered.
                score+=0.12*((a[0]/food).min(n)+(a[2]/gold).min(n)+(a[1]/19.).min(n));
                if score > best {
                    best=score;
                    mix=[farm,lumber,mine,stone];
                    capacity=swords;
                }
            }
        }
        let target = ((capacity.max(0.)/10.0).ceil() as usize + 2).max((n/11.) as usize);
        let floor = ((n * if secure && n<80. {0.22} else {0.42}) as usize)
            .max((pressure*1.22) as usize).min((n*1.4) as usize);
        self.plan=Plan{mix,schools:target.clamp(3,55).max(schools.min(6)),floor};
    }

    /// Keep paying jobs. Find empty farms from the observed harvest, and use
    /// available places beside drop-offs to fill short crews or rescue idle hands.
    pub fn assign_jobs(&mut self,t:&mut Turn<'_>,eco:&Economy,vs:&[Unit],bs:&[Building],busy:&mut BTreeSet<EntityId>) {
        let n=vs.len();
        if n<4 || !self.due("jobs", t.now, if n<60 {4} else {6} *t.hz){return}
        let world=t.world;
        self.jobs.reserved.retain(|_,at| *at>t.now);
        self.jobs.cooldown.retain(|_,at| *at>t.now);
        self.jobs.failures.retain(|_,(_,at)| *at+95*t.hz>t.now);
        let mut census=[0usize;5];
        let mut free=Vec::new();
        for v in vs {
            let job=work(v);
            census[job]+=1;
            if !v.idle(){ self.idle_since.remove(&v.id()); }
            if busy.contains(&v.id()) || self.jobs.resting(v.id(),t.now) || !v.alive(){continue}
            if v.idle() {
                let since=*self.idle_since.entry(v.id()).or_insert(t.now);
                if v.managed_by().is_none() || t.now>=since+10*t.hz {free.push((*v,4));}
            } else if job<4 && v.state.hunt_target.is_none()
                && matches!(v.state.task,UnitTask::Gathering | UnitTask::Moving)
                && v.state.carried.is_none_or(|c|c.amount<=2) {
                free.push((*v,job));
            }
        }
        let s=eco.stockpile();
        let mut mix = match eco.age() {
            Age::Dark => [62,38,0,0],
            Age::Feudal if s.wood<170 => [41,43,16,0],
            Age::Feudal => [52,30,18,0],
            _=>self.plan.mix,
        };
        if self.dry {mix=[51,7,42,0];}
        let mut want=mix.map(|w| (w as usize * n+45)/100);
        if s.wood<125 && s.food>220 && !self.dry {want[1]=want[1].max(n*2/5);}
        if s.gold>1000 && s.food<500 {want[2]/=2;}
        if s.wood>850 && s.food<500 {want[1]/=2;}
        let mut fields=Vec::new();
        let mut fresh=BTreeMap::new();
        for b in bs.iter().filter(|b|b.complete() && b.kind()==B::Farm) {
            let food=b.state.food_remaining.unwrap_or(0);
            let mut last=*self.jobs.fields.get(&b.id()).unwrap_or(&(food,t.now));
            if last.0!=food {last=(food,t.now);}
            fresh.insert(b.id(),last);
            if food>0 && t.now>=last.1+23*t.hz && !self.bad_target(b.id()) {
                fields.push(b);
            }
        }
        self.jobs.fields=fresh;
        if free.is_empty(){return}
        let danger:Vec<_>=world.visible_enemies().iter().filter(|u|u.is_military()).map(Unit::tile).collect();
        let losses:Vec<_>=self.worker_losses.iter().rev().take(12).map(|(_,p)|*p).collect();
        let safe=|at|!danger.iter().any(|e|near(*e,at,10)) &&
            !losses.iter().any(|p|near(*p,at,7));
        let mut quota=(2+n/46).min(10);
        let eligible=|job:usize,census:[usize;5]| job==4 || census[job]>want[job]+(n/35).max(1);
        for b in fields {
            if quota==0 || (s.food>480 && census[0]>=want[0]) {break}
            let at=b.center();
            if !safe(at) || vs.iter().any(|v| v.state.task==UnitTask::Farming && near(v.tile(),at,2)) {continue}
            let Some((i,_))=free.iter().enumerate()
                .filter(|(_, (v,j))| near(v.tile(),at,26) &&
                    (eligible(*j,census) || (*j==1 && s.wood>180 && self.lean)))
                .min_by_key(|(_, (v,j))|(*j!=4,d2(v.tile(),at),v.id())) else {continue};
            let (v,j)=free.swap_remove(i);
            census[j]=census[j].saturating_sub(1);
            census[0]+=1;
            busy.insert(v.id());
            self.bad_targets.insert(b.id(),t.now+32*t.hz);
            self.send(t,Order::Farm{unit:v.id(),farm:b.id()},Ask::Animal(b.id()));
            quota-=1;
        }
        let mut kinds=[1usize,2,0];
        kinds.sort_by_key(|&i| census[i] as i32 - want[i] as i32);
        for i in kinds {
            if quota==0 || free.is_empty() {break}
            if i==2 && (eco.age()==Age::Dark || s.gold>1300) {continue}
            let needs=want[i].saturating_sub(census[i]);
            if needs==0 && !free.iter().any(|(_,j)|*j==4) {continue}
            if i==0 && n>50 {continue}
            let kind=[R::Food,R::Wood,R::Gold][i];
            let camp=[B::Mill,B::LumberCamp,B::MiningCamp][i];
            let mut spots=Vec::new();
            for b in bs.iter().filter(|b|b.complete() && (b.kind()==camp || b.kind()==B::TownCenter)).rev().take(32) {
                let center=b.center();
                if !safe(center){continue}
                let reach=if n<16 {15} else {10};
                let mut nodes=world.resources_in(Some(kind),super::around(center,reach));
                nodes.retain(|r| r.remaining>=6 && !self.bad_nodes.contains_key(&r.id)
                    && !self.jobs.reserved.contains_key(&r.id)
                    && world.visibility(r.tile)==Visibility::Visible && !world.known_water(r.tile));
                nodes.sort_unstable_by_key(|r|(d2(r.tile,center),r.id));
                for r in nodes.into_iter().take(12).filter(|r| safe(r.tile)
                    && vs.iter().filter(|v|v.state.gathering==Some(kind) && near(v.tile(),r.tile,2)).count()<if i==1 {3} else {5}
                    && [(0,1),(0,-1),(1,0),(-1,0)].iter().any(|&(dx,dy)| {
                        let p=TileCoord::new(r.tile.x+dx,r.tile.y+dy);
                        world.passable(p)==Some(true) && !self.plots.iter().any(|w|w.contains(p))
                    })).take(2) {
                    if !spots.iter().any(|&(_,_,id)|id==r.id) {spots.push((r.tile,d2(center,r.tile),r.id));}
                }
            }
            for _ in 0..quota {
                let mut best=None;
                for (idx,(v,j)) in free.iter().enumerate(){
                    if *j==i || !eligible(*j,census) || (*j!=4 && census[i]>=want[i]) {continue}
                    for (k,&(at,d,_)) in spots.iter().enumerate(){
                        let distance=d2(v.tile(),at);
                        if distance > if *j==4 {2500} else {676} {continue}
                        let score=distance+3*d+if *j==4 {0} else {95};
                        if best.is_none_or(|old|(score,idx,k)<old) {best=Some((score,idx,k));}
                    }
                }
                let Some((_,idx,k))=best else {break};
                let (v,j)=free.swap_remove(idx);
                let (at,_,resource)=spots.swap_remove(k);
                if !super::land::approach(t,v.tile(),at){continue}
                census[j]=census[j].saturating_sub(1);
                census[i]+=1;
                busy.insert(v.id());
                self.send(t,Order::Gather{unit:v.id(),resource},Ask::Node(resource,v.id()));
                quota-=1;
            }
        }
    }
}
