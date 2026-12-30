//! Direct the first village by hand. The Steward is very good at spreading
//! an economy over many towns, but he doesn't know our building schedule.
//! The first settlements take over when Castle Age is paid for.
use super::{Ai, Out, View, TECH, NODE, NONE, FOE, GOAL, key, around, gap, near, toward};
use aoe_sdk::{Age, Order, ResourceKind as R, UnitKind as U, BuildingKind as B, UnitTask,
              Tech, EntityId, TileCoord, Building, TradeResource as T, distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Orchard {
    restored: bool,
    assigned: BTreeMap<EntityId, u64>,
    // Farm food at the last inspection, and time of last harvest.
    crops: BTreeMap<EntityId, (u16,u64)>,
}

impl Ai {
    pub fn first_village(&mut self, v: &View<'_>, o: &mut Out<'_>) -> bool {
        let n = v.count;
        let s = v.eco.stockpile();
        let dark = v.age == Age::Dark;
        let r = v.eco.state.recent_deliveries;
        if self.orchard.restored { return false; }
        let siege = v.foes.iter().filter(|e| self.armed(v,e) && near(e.tile(),v.home,19)).count();
        if v.castle() || v.studying(Tech::CastleAge) || v.now > 1510 || n >= 36
            || siege >= 3 || v.towns.len() != 1
        {
            self.orchard.restored = true;
            return false;
        }
        let hall = v.b.iter().find(|b| b.kind()==B::TownCenter && b.complete()).unwrap();
        if let Some(steward) = hall.garrison().iter().find(|g| g.kind==U::Steward)
            && self.due("rest",v.now,8)
        {
            let order = Order::Ungarrison { building: hall.id(), unit: Some(steward.id) };
            self.send(o,order,"rest",NONE,0);
        }
        self.survey(v);
        // Map the gaps left by the mounted patrol. He may already
        // be three towns away when we exhaust our first stand of wood.
        if (35..470).contains(&v.now) && self.due("survey walk",v.now,22)
            && let Some(man)=v.w.own_units(Some(U::Steward)).next()
        {
            let turn=(v.now/22) as i32;
            let radius=if self.land.wood<1700 {32} else {22};
            let (w,h)=v.w.map_size();
            let spot=(0..24).map(|i|{
                let a=f64::from((i+turn)%24)*std::f64::consts::PI/12.;
                TileCoord::new(v.home.x+(a.cos()*radius as f64) as i32,v.home.y+(a.sin()*radius as f64) as i32)
            }).filter(|p|p.x>=5 && p.y>=5 && p.x<w-5 && p.y<h-5 && !self.covered(*p,22)
                && !self.banned(GOAL,key(*p)) && !v.w.known_water(*p)
                && v.w.passable(*p)!=Some(false) && v.w.visibility(*p)==aoe_sdk::Visibility::Unexplored)
                .min_by_key(|p|distance_squared(man.tile(),*p));
            if let Some(to)=spot {
                self.ban(GOAL,key(to),v.now+165);
                let from=man.tile();
                let edge=v.w.land_frontier(from,to).filter(|p|!near(*p,from,2))
                    .map(|p|self.standable(v,p)).unwrap_or(to);
                self.send(o,Order::Move{unit:man.id(),to:edge},"survey walk",GOAL,key(edge));
            } else if !near(man.tile(),v.home,6) {
                let to=self.standable(v,v.home);
                self.send(o,Order::Move{unit:man.id(),to},"surveyor home",NONE,0);
            }
        }
        if v.now>=470 && self.due("survey return",v.now,36)
            && let Some(man)=v.w.own_units(Some(U::Steward)).next()
            && !near(man.tile(),v.home,7) {
            let to=self.standable(v,v.home);
            self.send(o,Order::Move{unit:man.id(),to},"surveyor home",NONE,0);
        }
        self.shelter(v,o);
        self.finish(v,o);
        self.orchard.assigned.retain(|_,t| *t > v.now);
        for u in &v.v {
            if !u.idle() && self.orchard.assigned.contains_key(&u.id()) {
                o.busy.insert(u.id());
            }
        }
        let free = v.eco.free_population();
        let age = if dark { Tech::FeudalAge } else { Tech::CastleAge };
        let ageing = v.studying(age);
        let price = v.tech_cost(age);
        let ready = aoe_sdk::rules::technology(age).is_some_and(|row| {
            row.building_kinds.iter().filter(|k| v.done(**k) != 0).count() >= row.building_count
        });
        // Wait just long enough for the next order to go through on an empty queue.
        let wait = !ageing && ready && !self.banned(TECH,age as u64)
            && (n >= if dark {18} else {22} || s.food >= price.food)
            && (s.food >= price.food * 3/5 || n >= if dark {21} else {25});
        if wait && hall.idle() && o.pay(price) {
            eprintln!("{}s {age:?} with {n} villagers",v.now);
            self.send(o, Order::Research{building:hall.id(),tech:age},"advance",TECH,age as u64);
        } else if !wait && !ageing && n < if dark {25} else {if v.total(B::Market)>0 && s.food>=380 {25} else {32}}
            && hall.state.production_queue.len() < 1 + usize::from(n < 16 || (!ready && n < 21))
            && o.pay(v.unit_cost(U::Villager))
        {
            self.send(o,Order::Train{building:hall.id(),kind:U::Villager},"hand",NONE,0);
        }
        let housed = v.done(B::House);
        let shore = self.town.boxed;
        if free <= 2 && v.total(B::House)==housed {
            let side = match housed % 4 { 0=>(5,0), 1=>(0,6), 2=>(-7,1), _=>(0,-7) };
            let at = TileCoord::new(v.home.x+side.0, v.home.y+side.1);
            let ok = self.build(v,o,B::House,at,13,if free==0 {2} else {1});
            if !ok && self.land.no_site && free==0 { self.town.boxed = true; }
        }
        if free>0 { self.town.boxed = false; }
        if shore {
            self.bridge_out(v,o);
            if dark && self.due("opening",v.now,12)
                && let Some(u)=v.v.iter().find(|u|u.idle() && !o.busy.contains(&u.id()))
            {
                let from=u.tile();
                let (w,h)=v.w.map_size();
                for i in 0..8 {
                    let a=((v.now/12) as usize+i*3) as f64*std::f64::consts::FRAC_PI_4;
                    let p=TileCoord::new((from.x+(a.cos()*26.) as i32).clamp(2,w-3),
                        (from.y+(a.sin()*26.) as i32).clamp(2,h-3));
                    if let Some(edge)=v.w.land_frontier(from,p) && !near(edge,from,4)
                        && v.w.visibility(p)==aoe_sdk::Visibility::Unexplored {
                        let to=self.standable(v,edge);
                        if !v.walk(from,to) || self.covered(to,14) {continue;}
                        self.send(o,Order::Move{unit:u.id(),to},"find clearing",GOAL,key(to));
                        o.busy.insert(u.id());
                        break;
                    }
                }
            }
        }
        self.hunt(v,o);
        self.harvest(v,o);
        if v.total(B::LumberCamp)==0 && n>=5 {
            if let Some(t) = self.first_grove(v) {
                self.build(v,o,B::LumberCamp,t,6,1);
            }
        }
        if v.total(B::Mill)==0 && (n>=7 || (r[0]==0 && v.now>105)) {
            let t = v.w.resources_in(Some(R::Food),around(v.home,16)).into_iter()
                .filter(|f| !v.w.known_water(f.tile))
                .min_by_key(|f| (distance_squared(f.tile,v.home),f.id))
                .map_or(v.home,|f| f.tile);
            self.build(v,o,B::Mill,t,9,1);
        }

        // Two Feudal buildings right away. Keep the centre clear for fields.
        if !dark {
            if v.total(B::Market)==0 && v.done(B::Mill)>0 {
                self.build(v,o,B::Market,TileCoord::new(v.home.x+6,v.home.y-7),17,4);
            }
            if v.total(B::Blacksmith)==0 {
                self.build(v,o,B::Blacksmith,TileCoord::new(v.home.x-9,v.home.y+5),17,3);
            }
        }

        let ore = v.w.resources_in(Some(R::Gold),around(v.home,24)).into_iter()
            .min_by_key(|f| (distance_squared(f.tile,v.home),f.id));
        let want_ore = v.tech_cost(Tech::CastleAge).gold;
        let can_mine = ore.is_some();
        if (ageing || !dark) && s.gold < want_ore+45 && v.total(B::MiningCamp)==0
            && let Some(lode) = ore && !near(lode.tile,v.home,6)
            && (!dark || o.bank.wood>=240 || s.gold<60)
        {
            self.build(v,o,B::MiningCamp,lode.tile,5,2);
        }
        let farms = v.total(B::Farm);
        // Keep enough timber on the way up to start work on both age
        // buildings immediately. Rich wild starts can wait for Horse Collar.
        let target = if !v.can(B::Farm) {0}
            else if dark && self.land.wild>420 && r[0]>=130 {n.saturating_sub(13)/3}
            else if dark && self.land.wild>100 {n.saturating_sub(8)/2}
            else {n*55/100};
        let reserved = if ageing && (farms>=3 || self.land.wild>300) {
            v.building_cost(B::Market).wood + v.building_cost(B::Blacksmith).wood
        } else {0};
        if v.done(B::Mill)>0 && farms < target && o.bank.wood >= reserved + v.building_cost(B::Farm).wood {
            self.field(v,o);
        }
        if n>13 && !ageing && s.wood<220 && r[1]<n as u64*5 && v.total(B::LumberCamp)<2
            && self.due("new cut",v.now,22) && o.bank.wood>=100+reserved
        {
            self.camps(v,o,R::Wood);
        }
        if farms>0 && o.bank.wood>=reserved+v.building_cost(B::Farm).wood+30 {
            self.seed_stock(v,o);
        }
        if v.done(B::Market)>0 {
            self.barter(v,o,wait,can_mine);
        }
        for u in &o.busy { self.orchard.assigned.entry(*u).or_insert(v.now+18); }
        self.put_to_work(v,o,ageing,can_mine);
        if self.due("seedling",v.now,60) {
            let jobs = |k| v.v.iter().filter(|u| u.state.gathering == Some(k)).count();
            eprintln!("{}s n{} food{} wood{} ore{} idle{} plots{} in{:?} store{:?}",v.now,n,jobs(R::Food),jobs(R::Wood),jobs(R::Gold),v.v.iter().filter(|u|u.idle()).count(),farms,r,s);
        }
        true
    }

    /// Remember the last crop change. An empty-looking field often
    /// just has a farmer walking to a Mill with the harvest.
    pub fn harvest(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if !self.due("harvest",v.now,6) {return;}
        let s=v.eco.stockpile();
        let mut idle = Vec::new();
        let mut expiring=0;
        for b in v.b.iter().filter(|b| b.kind()==B::Farm && b.complete()) {
            let Some(left)=b.state.food_remaining else {continue};
            let last=self.orchard.crops.entry(b.id()).or_insert((left,v.now));
            if left!=last.0 { *last=(left,v.now); }
            if left<20 { expiring+=1; }
            let when=last.1;
            if s.food<1000 && left>0 && v.now>=when+32 && !self.banned(FOE,u64::from(b.id().0)) {
                idle.push((when,b.id(),b.center()));
            }
        }
        // A manual farmer may be beyond the Steward's territory. Buy
        // his next crop in advance when wood is plentiful.
        if expiring>0 && !self.labor.direct && v.towns.len()>=3 && o.bank.wood>300
            && let Some(mill)=v.b.iter().find(|b| b.kind()==B::Mill && b.complete())
        {
            let cost=v.building_cost(B::Farm);
            let held=Self::timber(v)/cost.wood.max(1);
            for _ in held..expiring.min(held+3) {
                if o.bank.wood<230 || !o.pay(cost) { break; }
                self.send(o,Order::FarmReseed{building:mill.id(),add:true},"renew",NONE,0);
            }
        }
        if idle.is_empty() {return;}
        idle.sort_unstable();
        let jobs = |k| v.v.iter().filter(|u|u.state.gathering==Some(k)).count();
        let mut wood = jobs(R::Wood).saturating_sub(v.count/if s.wood>500 {6} else {4});
        let mut gold = jobs(R::Gold).saturating_sub(if v.castle() {v.count/4} else {3});
        for (_,farm,p) in idle.into_iter().take(6) {
            if v.v.iter().any(|u| u.state.task==UnitTask::Farming && near(u.tile(),p,2)) {continue;}
            let builder=v.v.iter().filter(|u| !o.busy.contains(&u.id()) && near(u.tile(),p,33))
                .filter(|u|u.idle() || (u.state.carried.is_none_or(|c|c.amount<=2)
                    && match u.state.gathering {
                        Some(R::Wood)=>wood>0,
                        Some(R::Gold)=>gold>0,
                        Some(R::Stone)=>s.stone>400,
                        Some(R::Food)=>!v.castle() && u.state.hunt_target.is_none()
                            && u.state.task==UnitTask::Gathering,
                        None=>false
                    }))
                .min_by_key(|u| (distance_squared(u.tile(),p)+if u.idle(){0}else{250},u.id()));
            if let Some(u)=builder {
                if u.state.gathering==Some(R::Wood) {wood=wood.saturating_sub(1);}
                if u.state.gathering==Some(R::Gold) {gold=gold.saturating_sub(1);}
                o.busy.insert(u.id());
                self.orchard.crops.insert(farm,(v.w.building(farm).and_then(|b|b.state.food_remaining).unwrap_or(0),v.now));
                self.send(o,Order::Farm{unit:u.id(),farm},"restore farm",FOE,u64::from(farm.0));
            }
        }
    }

    // Work on a thick edge rather than a lone tree near the town.
    fn first_grove(&self, v:&View<'_>) -> Option<TileCoord> {
        let mut wood = v.w.resources_in(Some(R::Wood),around(v.home,18));
        if wood.len()<5 {wood=v.w.resources_in(Some(R::Wood),around(v.home,37));}
        wood.sort_unstable_by_key(|t|(distance_squared(t.tile,v.home),t.id));
        wood.iter().take(40).filter(|t| v.approach(t.tile)).min_by_key(|t| {
            let neighbours = wood.iter().filter(|a| near(a.tile,t.tile,4)).take(10).count();
            (gap(v.home,t.tile) as i32 - neighbours as i32*2, t.id)
        }).map(|t|toward(t.tile,v.home,2))
    }

    fn barter(&mut self, v:&View<'_>,o:&mut Out<'_>,wait:bool,can_mine:bool) {
        let price = v.tech_cost(Tech::CastleAge);
        let s = o.bank;
        let r = v.eco.state.recent_deliveries;
        let market = v.b.iter().find(|b| b.kind()==B::Market && b.complete()).unwrap().id();
        let has_smith = v.total(B::Blacksmith)>0;
        let order = if s.gold < price.gold && (wait || !can_mine || r[2]==0 && s.food>400) {
            if s.wood >= if has_smith {225} else {330} { Some((T::Wood,false)) }
            else if s.stone >= 100 + v.building_cost(B::TownCenter).stone
                 && s.food+100>=price.food { Some((T::Stone,false)) }
            else if s.food>=price.food+100 { Some((T::Food,false)) } else {None}
        } else if !has_smith && s.wood<150 && r[1]<100 && s.food > price.food.saturating_sub(100) {
            if s.gold>=135 {Some((T::Wood,true))}
            else if s.food>price.food+100 {Some((T::Food,false))}
            else {None}
        } else if has_smith && s.food < price.food {
            if s.gold>=price.gold+140 { Some((T::Food,true)) }
            else if s.wood >= 540 { Some((T::Wood,false)) } else {None}
        } else {None};
        if let Some((resource,buy)) = order {
            self.send(o, Order::MarketTrade {building:market, resource,buy,lots:1},"barter", NONE,0);
        }
    }

    fn put_to_work(&mut self,v:&View<'_>,o:&mut Out<'_>,ageing:bool,can_mine:bool) {
        let n = v.count;
        let dark = v.age == Age::Dark;
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let count = |k| v.v.iter().filter(|u| u.state.gathering == Some(k)).count();
        let mut wood = count(R::Wood);
        let mut gold = count(R::Gold);
        let mut crew = if n<=5 {0} else if n<=9 {n-5} else if ageing {n*46/100}
            else if dark {n*36/100} else if v.total(B::Blacksmith)==0 {n*42/100} else {n*35/100};
        if s.wood>460 || self.town.boxed && s.wood>210 { crew = n/6; }
        if s.wood<75 && r[1] < n as u64*4 && n>=10 { crew+=1; }
        let ore = if !can_mine || (dark && !ageing) || s.gold>=265 {0}
            else if s.gold>=v.tech_cost(Tech::CastleAge).gold {1} else {3};
        let mut idle = Vec::new();
        let mut jobs = Vec::new();
        for u in &v.v {
            if o.busy.contains(&u.id()) || self.labor.resting(u.id(),v.now) { continue; }
            if u.idle() {
                idle.push(u);
            } else if u.state.carried.is_none_or(|c|c.amount<=1) && u.state.hunt_target.is_none()
                && matches!(u.state.task,UnitTask::Gathering|UnitTask::Moving)
            {
                let excess = match u.state.gathering {
                    Some(R::Gold) => gold>ore+1,
                    Some(R::Wood) => wood>crew+1,
                    Some(R::Food) => (wood+2<crew || gold+2<ore) && u.state.task==UnitTask::Gathering,
                    _=>false,
                };
                if excess { jobs.push(u); }
            }
        }
        if idle.is_empty() && jobs.is_empty() {return;}
        let market = v.done(B::Market)>0;
        let camps = [B::Mill,B::LumberCamp,B::MiningCamp];
        let kinds = [R::Food,R::Wood,R::Gold];
        let mut options = vec![];
        for (i,k) in kinds.into_iter().enumerate() {
            if k==R::Gold && ore==0 {continue;}
            let mut list = v.w.resources_in(Some(k),around(v.home, if n<15 {20} else {32}));
            if list.is_empty() && k==R::Wood { list = v.w.resources_in(Some(k),around(v.home,65)); }
            for node in list {
                if self.banned(NODE,node.id) || v.w.known_water(node.tile) {continue;}
                if self.town.boxed && !v.approach(node.tile) {continue;}
                let dist = v.b.iter().filter(|b| b.kind()==camps[i] || b.kind()==B::TownCenter)
                    .map(Building::center).map(|p|distance_squared(p,node.tile)).min().unwrap_or(10000);
                if k==R::Food && dist>144 && (market || v.done(B::Farm)>0) {continue;}
                options.push((i, node.tile, node.id, dist));
            }
        }
        // Spend a little walking time once to save it on each delivery.
        let mut calls = BTreeMap::<u64,usize>::new();
        for u in idle.into_iter().chain(jobs.into_iter().take(1)) {
            if !u.idle() && !self.due("swap",v.now,8) { break; }
            let need = if wood<crew && (s.wood<100 || gold>=ore || wood+2<crew) {1}
                else if gold<ore {2} else if wood<crew {1} else {0};
            let from = u.tile();
            let best = options.iter().filter(|(i,_,_,_)| {
                u.state.gathering!=Some(kinds[*i]) && (*i!=2 || gold<ore)
            }).min_by_key(|(i,at,id,d)| {
                let rank = if *i==need {0} else if *i==1 {1} else {2};
                let repeat = calls.get(id).copied().unwrap_or(0) as i64;
                (rank, 4*d + distance_squared(*at,from) + repeat*100, *id)
            });
            if let Some(&(i,_,resource,_))=best {
                if !u.idle() && need!=i {continue;}
                *calls.entry(resource).or_default()+=1;
                self.send(o,Order::Gather{unit:u.id(),resource},"local",NODE,resource);
                self.orchard.assigned.insert(u.id(),v.now+18);
                wood+=usize::from(i==1);
                gold+=usize::from(i==2);
            }
        }
    }
}
