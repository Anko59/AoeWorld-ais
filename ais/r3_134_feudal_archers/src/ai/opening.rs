//! Military payments in front of the generic town: no civilian micro, just the archer opening.
use aoe_sdk::{Age,Building,BuildingKind as B,CommandResult,EntityId,Event,Order,ResourceKind as R,Stockpile,Tech,TileCoord,Unit,UnitKind as U,World,distance_squared as d2,program::Orders,rules};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Opening {
    sites:BTreeMap<u64,(B,TileCoord)>,
    bad:BTreeMap<B,Vec<TileCoord>>,
    last_build:u64,
}
fn near(a:TileCoord,b:TileCoord,r:i32)->bool{d2(a,b)<=i64::from(r)*i64::from(r)}
fn cost(w:&World,k:B,r:&[Tech])->Stockpile{w.civilisation().map_or_else(||rules::building_cost(k),|c|c.building_cost(k,r))}
fn ucost(w:&World,k:U,r:&[Tech])->Stockpile{w.civilisation().map_or_else(||rules::unit_cost(k),|c|c.unit_cost(k,r))}
fn afford(s:Stockpile,p:Stockpile)->bool{s.food>=p.food&&s.wood>=p.wood&&s.gold>=p.gold&&s.stone>=p.stone}
fn pay(s:&mut Stockpile,p:Stockpile){s.food=s.food.saturating_sub(p.food);s.wood=s.wood.saturating_sub(p.wood);s.gold=s.gold.saturating_sub(p.gold);s.stone=s.stone.saturating_sub(p.stone);}

impl Opening {
    pub fn run(&mut self,w:&World,o:&mut Orders,events:&[Event],home:TileCoord){
        let now=w.tick();let hz=u64::from(w.tick_hz().max(1));
        for event in events{if let Event::OrderResult{sequence,result}=*event{
            if let Some((kind,site))=self.sites.remove(&sequence)&&result!=CommandResult::Accepted{self.bad.entry(kind).or_default().push(site);}
        }}
        let Some(eco)=w.economy()else{return};let researched:Vec<Tech>=eco.researched().collect();
        let all=w.my_buildings(None);let villagers=w.my_units(Some(U::Villager));let army=w.my_units(None);
        let mut bank=eco.stockpile();let count=|k|all.iter().filter(|b|b.kind()==k).count();let done=|k|all.iter().filter(|b|b.kind()==k&&b.complete()).count();
        // Click Feudal before the generic recruiter can spend the reserve on one more Villager.
        if eco.age()==Age::Dark&&villagers.len()>=16&&done(B::Barracks)>0&&done(B::LumberCamp)+done(B::Mill)+done(B::MiningCamp)>=1{
            if let Some(tc)=all.iter().find(|b|b.kind()==B::TownCenter&&b.complete()&&b.state.production_queue.is_empty()){
                let p=w.civilisation().map_or_else(||rules::tech_cost(Tech::FeudalAge),|c|c.tech_cost(Tech::FeudalAge,&researched));
                if afford(bank,p){o.send(Order::Research{building:tc.id(),tech:Tech::FeudalAge});pay(&mut bank,p);}
            }
        }
        if now>=self.last_build+2*hz&&all.iter().filter(|b|!b.complete()).count()<4{
            let wood=w.nearest_resource(R::Wood,home).map_or(home,|n|n.tile);let gold=w.nearest_resource(R::Gold,home).map_or(home,|n|n.tile);
            let mut wants:Vec<(B,TileCoord,i32)>=Vec::new();
            if count(B::Barracks)==0&&villagers.len()>=3{wants.push((B::Barracks,home,20));}
            if eco.age()!=Age::Dark&&count(B::ArcheryRange)==0{wants.push((B::ArcheryRange,home,22));}
            if eco.age()!=Age::Dark&&done(B::ArcheryRange)>0&&count(B::MiningCamp)==0{wants.push((B::MiningCamp,gold,14));}
            if eco.age()!=Age::Dark&&villagers.len()>=26&&count(B::ArcheryRange)<2{wants.push((B::ArcheryRange,home,24));}
            if eco.age()!=Age::Dark&&villagers.len()>=40&&count(B::ArcheryRange)<4{wants.push((B::ArcheryRange,home,26));}
            for(k,at,radius)in wants{
                let p=cost(w,k,&researched);if !afford(bank,p){break;}
                if self.place(w,o,k,at,radius,&villagers,&researched){pay(&mut bank,p);self.last_build=now;break;}
            }
        }
        let mut workers=villagers.len();
        let worker_cap=match eco.age(){Age::Dark=>16,Age::Feudal=>60,Age::Castle=>100,Age::Imperial=>140};
        let bows=army.iter().filter(|u|{let p=rules::unit_profile(u.kind());p.armed&&p.range>=3&&!p.siege}).count();
        let screen=army.iter().filter(|u|{let p=rules::unit_profile(u.kind());p.armed&&p.range<3&&!p.siege&&!p.naval}).count();
        for b in all.iter().filter(|b|b.complete()){
            match b.kind(){
                B::TownCenter if workers<worker_cap&&b.state.production_queue.len()<1=>{
                    let p=ucost(w,U::Villager,&researched);if afford(bank,p){o.send(Order::Train{building:b.id(),kind:U::Villager});pay(&mut bank,p);workers+=1;}
                }
                B::ArcheryRange if b.state.production_queue.len()<2=>{
                    let opts=w.civilisation().map_or_else(||rules::training_options(b.kind(),eco.age(),&researched),|c|c.training_options(b.kind(),eco.age(),&researched));
                    let pick=opts.iter().copied().find(|k|rules::unit_profile(*k).line==U::Archer).or_else(||opts.iter().copied().find(|k|{let p=rules::unit_profile(*k);p.range>=3&&p.line!=U::Skirmisher}));
                    if let Some(k)=pick{let p=ucost(w,k,&researched);if afford(bank,p){o.send(Order::Train{building:b.id(),kind:k});pay(&mut bank,p);}}
                }
                B::Barracks if eco.age()!=Age::Dark&&screen<(2+bows/8).min(12)&&b.state.production_queue.is_empty()=>{
                    let opts=w.civilisation().map_or_else(||rules::training_options(b.kind(),eco.age(),&researched),|c|c.training_options(b.kind(),eco.age(),&researched));
                    if let Some(k)=opts.iter().copied().find(|k|rules::unit_profile(*k).line==U::Spearman){let p=ucost(w,k,&researched);if afford(bank,p){o.send(Order::Train{building:b.id(),kind:k});pay(&mut bank,p);}}
                }
                _=>{}
            }
        }
    }
    fn place(&mut self,w:&World,o:&mut Orders,k:B,at:TileCoord,radius:i32,villagers:&[Unit],_r:&[Tech])->bool{
        let mut avoid=self.bad.get(&k).cloned().unwrap_or_default();
        for _ in 0..8{
            let Some(site)=[radius,radius+10,32].into_iter().find_map(|r|w.find_build_site(k,at,r,1,&avoid))else{return false};
            let side=k.side();let depth=k.depth();let sides=[TileCoord::new(site.x-1,site.y),TileCoord::new(site.x+side,site.y),TileCoord::new(site.x,site.y-1),TileCoord::new(site.x,site.y+depth)];
            let mut pool:Vec<Unit>=villagers.iter().copied().filter(|v|!w.land_known(v.tile())||sides.iter().any(|t|w.land_reachable(v.tile(),*t))).collect();pool.sort_by_key(|v|(d2(v.tile(),site),v.id()));
            let ids:Vec<EntityId>=pool.iter().take(if villagers.len()<10{1}else{2}).map(Unit::id).collect();if ids.is_empty(){avoid.push(site);continue;}
            let seq=o.send(Order::Build{builders:ids,kind:k,origin:site});self.sites.insert(seq,(k,site));return true;
        }false
    }
}
