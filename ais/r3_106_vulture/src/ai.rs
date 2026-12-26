//! Carrion Counterpunch: a Steward town with reserved age prices and counter-picked
//! producers, plus confirmed-casualty hunts and colonies on fallen Town Centers.
mod hills;
mod vulture;
use aoe_sdk::{Age,Building,BuildingKind as B,CommandResult,EntityId,Event,Order,ResourceKind as R,ResourceNode,Stockpile,Tech,TileCoord,Unit,UnitKind as U,World,distance_squared as dist,program::{Orders,Player},rules};
use std::collections::BTreeMap;

pub fn new()->impl Player{Counter::default()}
#[derive(Clone,Copy)]struct Wave{target:TileCoord,ordered:u64,peak:usize}
#[derive(Default)]pub struct Counter{
 now:u64,home:Option<TileCoord>,avoid:Vec<TileCoord>,sites:BTreeMap<u64,TileCoord>,gathers:BTreeMap<u64,u64>,held:BTreeMap<u64,u64>,
 last_build:u64,last_steward:u64,last_construct:u64,last_scout:u64,last_ram:u64,seen:BTreeMap<u16,(U,u32,u64)>,wave:Option<Wave>,
 recall_until:u64,visited:Vec<TileCoord>,lost:u32,hills:hills::Hills,vulture:vulture::Vulture,
}
#[derive(Clone,Copy)]struct Budget{food:i64,wood:i64,gold:i64,stone:i64}
impl Budget{fn of(s:Stockpile)->Self{Self{food:s.food as i64,wood:s.wood as i64,gold:s.gold as i64,stone:s.stone as i64}}
fn afford(&self,p:Stockpile)->bool{self.food>=p.food as i64&&self.wood>=p.wood as i64&&self.gold>=p.gold as i64&&self.stone>=p.stone as i64}
fn pay(&mut self,p:Stockpile){self.food-=p.food as i64;self.wood-=p.wood as i64;self.gold-=p.gold as i64;self.stone-=p.stone as i64}}
fn fighter(k:U)->bool{let p=rules::unit_profile(k);p.armed&&!p.siege&&!p.naval&&!matches!(k,U::Villager|U::Scout|U::Steward|U::Vassal|U::Governor|U::Abbot|U::Ranger|U::Captain|U::Merchant|U::Pioneer|U::Chancellor|U::Marshal|U::Admiral|U::Spymaster|U::HighChaplain|U::MasterOfCoin|U::Spy|U::TradeCart|U::TradeCog|U::FishingShip|U::TransportShip)}
fn siege(k:U)->bool{rules::unit_profile(k).siege}
fn is_producer(k:B)->bool{matches!(k,B::TownCenter|B::Barracks|B::ArcheryRange|B::Stable|B::SiegeWorkshop|B::Castle|B::Market|B::Wonder|B::Dock|B::Monastery)}
fn is_wall(k:B)->bool{matches!(k,B::Road|B::Bridge|B::PalisadeWall|B::StoneWall|B::PalisadeGate|B::StoneGate)}
fn rank(a:Age)->u8{match a{Age::Dark=>0,Age::Feudal=>1,Age::Castle=>2,Age::Imperial=>3}}
fn total(s:Stockpile)->f64{(s.food+s.wood+s.gold+s.stone)as f64}
fn uprice(w:&World,k:U,r:&[Tech])->Stockpile{w.civilisation().map_or_else(||rules::unit_cost(k),|c|c.unit_cost(k,r))}
fn bprice(w:&World,k:B,r:&[Tech])->Stockpile{w.civilisation().map_or_else(||rules::building_cost(k),|c|c.building_cost(k,r))}
fn tprice(w:&World,t:Tech,r:&[Tech])->Stockpile{w.civilisation().map_or_else(||rules::tech_cost(t),|c|c.tech_cost(t,r))}
fn options(w:&World,k:B,a:Age,r:&[Tech])->Vec<U>{w.civilisation().map_or_else(||rules::trainable(k),|c|c.training_options(k,a,r))}
fn available(w:&World,k:B)->bool{w.civilisation().is_none_or(|c|c.building_available(k))}
fn tech_ready(t:Tech,age:Age,all:&[Building],researched:&[Tech])->bool{let Some(rule)=rules::technologies().into_iter().find(|r|r.tech==t)else{return false};if rank(age)<rank(rule.age)||rule.prerequisite.is_some_and(|p|!researched.contains(&p)){return false}if rule.building_count==0{return true}let mut kinds=all.iter().filter(|b|b.complete()&&rule.building_kinds.contains(&b.kind())).map(|b|b.kind()).collect::<Vec<_>>();kinds.sort();kinds.dedup();kinds.len()>=rule.building_count}
fn unit_ready(k:U,age:Age,all:&[Building],researched:&[Tech])->bool{rules::technologies().into_iter().filter(|r|r.unlocks.contains(&k)).all(|r|researched.contains(&r.tech)&&tech_ready(r.tech,age,all,researched))}
fn ri(r:R)->usize{match r{R::Food=>0,R::Wood=>1,R::Gold=>2,_=>3}}
fn effectiveness(a:U,f:U)->f64{let(pa,pf)=(rules::unit_profile(a),rules::unit_profile(f));let mut v=1.0+f64::from(rules::unit_counter_bonus(a,f))/12.0;if pa.range>=3&&pf.range<3{v*=1.3}if pa.range<3&&pf.range>=3{v*=1.2}v}

impl Player for Counter{fn decide(&mut self,w:&World,events:&[Event],o:&mut Orders){
 self.learn(events);let Some(e)=w.economy()else{return};let now=w.seconds();self.now=now;let minute=now/60;let researched:Vec<Tech>=e.researched().collect();let age=e.age();let mut budget=Budget::of(e.stockpile());
 let tc=w.town_center();if let Some(t)=&tc{self.home=Some(t.center())}let Some(home)=self.home else{return};let all=w.my_buildings(None);let villagers=w.my_units(Some(U::Villager));
 let fighters:Vec<Unit>=w.my_units(None).into_iter().filter(|u|fighter(u.kind())).collect();let rams:Vec<Unit>=w.my_units(None).into_iter().filter(|u|siege(u.kind())).collect();
 let visible:Vec<Unit>=w.visible_enemies().into_iter().filter(|u|fighter(u.kind())||siege(u.kind())).collect();self.census(now,&visible);let mine=w.my_units(None);self.hills.observe(w,events,&mine,&visible,now);
 let foes=self.foes();let enemy_buildings=w.known_enemy_buildings();self.steward(o,tc.as_ref(),&all,&e,villagers.len(),now);
 let saving=self.research(w,o,&all,&mut budget,&researched,age,villagers.len(),fighters.len());
 let mut builders=villagers.clone();self.build(w,o,&all,&e,&mut builders,home,&mut budget,&researched,age,now,saving);self.construct(o,&all,&villagers,now);
 self.train(w,o,&all,&mut budget,&researched,age,villagers.len(),&fighters,&rams,&foes,&enemy_buildings,saving,minute);self.gather(w,o,&villagers,home,&e);
 self.hills.command(w,o,home,&fighters,&rams,&foes,&visible,&enemy_buildings,now,minute,&mut self.wave,&mut self.recall_until,&mut self.last_ram);
 self.vulture.command(w,events,o,home,&fighters,&rams,now);
 self.scouts(w,o,now);
 if minute>0&&now%300==0{eprintln!("{}m v{} army{} age{:?} stock{:?} wave{:?} {}",minute,villagers.len(),fighters.len()+rams.len(),age,e.stockpile(),self.wave.map(|v|(v.target,v.peak)),self.hills.describe());}
}}
impl Counter{
fn learn(&mut self,events:&[Event]){for event in events{match event{Event::OrderResult{sequence,result}=>{if let Some(s)=self.sites.remove(sequence)&&*result!=CommandResult::Accepted{self.avoid.push(s)}if let Some(n)=self.gathers.remove(sequence)&&*result!=CommandResult::Accepted{self.held.insert(n,self.now+45);}}Event::UnitDied{mine:true,..}=>self.lost+=1,_=>{}}}if self.avoid.len()>150{self.avoid.drain(..50);}self.held.retain(|_,t|*t>self.now);}
fn census(&mut self,now:u64,foes:&[Unit]){let mut here=BTreeMap::<u16,(U,u32)>::new();for f in foes{here.entry(f.kind()as u16).or_insert((f.kind(),0)).1+=1;}for(k,(kind,n))in here{self.seen.insert(k,(kind,n,now));}self.seen.retain(|_,(_,_,t)|now-*t<90);}
fn foes(&self)->Vec<(U,u32)>{self.seen.values().map(|(k,n,_)|(*k,*n)).collect()}
fn steward(&mut self,o:&mut Orders,tc:Option<&Building>,all:&[Building],e:&aoe_sdk::Economy,n:usize,now:u64){if now<self.last_steward+10{return}let Some(tc)=tc else{return};self.last_steward=now;let s=e.stockpile();let done=|k:B|all.iter().any(|b|b.kind()==k&&b.complete());let essential=!done(B::LumberCamp)||!done(B::Mill)||!done(B::Barracks)||(e.age()!=Age::Dark&&(!done(B::ArcheryRange)||!done(B::Market)||!done(B::Blacksmith)));
 let weights=if s.food<150&&s.wood<100{[50,45,5,0]}else if s.food<150{[75,20,5,0]}else if essential&&s.wood<190{[4,92,4,0]}else if s.wood<80{[30,60,10,0]}else{[45,30,15,10]};
 let due=match e.age(){Age::Dark=>n>=18,Age::Feudal=>n>=28,Age::Castle=>n>=65,_=>false};let training=!due||n<20;
 for g in tc.garrison(){if let Some(r)=g.steward&&(r.weights!=weights||r.training!=training){o.send(Order::StewardSettings{unit:g.id,weights,cap:100,training});}}}
fn research(&mut self,w:&World,o:&mut Orders,all:&[Building],budget:&mut Budget,researched:&[Tech],age:Age,n:usize,army:usize)->bool{let done=|k:B|all.iter().any(|b|b.kind()==k&&b.complete());let r=rank(age);let next=if r==0&&n>=18{Some(Tech::FeudalAge)}else if r==1&&n>=28&&done(B::Barracks)&&(done(B::ArcheryRange)||done(B::Market)||done(B::Blacksmith)){Some(Tech::CastleAge)}else if r==2&&n>=65&&army>=20{Some(Tech::ImperialAge)}else{None};
 if let Some(tech)=next{if !tech_ready(tech,age,all,researched){return false}let price=tprice(w,tech,researched);
 if tech==Tech::CastleAge&&budget.food<price.food as i64{
  if let Some(market)=all.iter().find(|b|b.kind()==B::Market&&b.complete()){
   let eco=w.economy().unwrap();let quote=rules::market_quote(eco.market_prices().food,true);
   let lots=((price.food as i64-budget.food+99)/100).clamp(1,5) as usize;
   for _ in 0..lots{if budget.gold<quote as i64+80{break}o.send(Order::MarketBuy{building:market.id(),resource:aoe_sdk::TradeResource::Food});budget.gold-=quote as i64;budget.food+=100;}
  }
 }
 let tc=all.iter().filter(|b|b.kind()==B::TownCenter&&b.complete()&&b.state.researching().is_none()&&b.state.production_queue.len()<5).min_by_key(|b|b.state.production_queue.len());if let Some(tc)=tc{if budget.afford(price){for entry in tc.state.production_queue.iter().filter(|q|q.kind.unit()==Some(U::Villager)){o.send(Order::CancelProduction{building:tc.id(),entry_id:entry.id,batch:false});}o.send(Order::Research{building:tc.id(),tech});budget.pay(price);return false}}return true}
 let list=[(B::TownCenter,Tech::Loom,0),(B::LumberCamp,Tech::DoubleBitAxe,0),(B::ArcheryRange,Tech::Fletching,1),(B::Blacksmith,Tech::Forging,1),(B::ArcheryRange,Tech::Crossbowman,1),(B::Barracks,Tech::ManAtArms,1)];
 for(k,t,min)in list{if r<min||researched.contains(&t)||!tech_ready(t,age,all,researched)||all.iter().any(|b|b.state.researching()==Some(t)){continue}if let Some(b)=all.iter().find(|b|b.kind()==k&&b.complete()&&b.state.researching().is_none()&&b.state.production_queue.is_empty()){let p=tprice(w,t,researched);if budget.afford(p){o.send(Order::Research{building:b.id(),tech:t});budget.pay(p);break}}}false}
#[allow(clippy::too_many_arguments)]fn build(&mut self,w:&World,o:&mut Orders,all:&[Building],e:&aoe_sdk::Economy,builders:&mut Vec<Unit>,home:TileCoord,budget:&mut Budget,researched:&[Tech],age:Age,now:u64,saving:bool){if now<self.last_build+3||all.iter().filter(|b|!b.complete()).count()>=5{return}let count=|k:B|all.iter().filter(|b|b.kind()==k).count();let n=builders.len();if saving&&e.free_population()>=8{return}let r=rank(age);let mut wants:Vec<(B,TileCoord,i32)>=Vec::new();let wood=w.nearest_resource(R::Wood,home).map_or(home,|n|n.tile);let gold=w.nearest_resource(R::Gold,home).or_else(||w.nearest_resource(R::Stone,home)).map_or(home,|n|n.tile);
 if count(B::LumberCamp)==0&&n>=3{wants.push((B::LumberCamp,wood,12))}if count(B::Barracks)==0&&n>=12{wants.push((B::Barracks,home,18))}if count(B::Mill)==0&&n>=8{wants.push((B::Mill,home,18))}if r>=1&&n>=18&&count(B::Market)==0{wants.push((B::Market,home,18))}if r>=1&&count(B::ArcheryRange)==0&&n>=16{wants.push((B::ArcheryRange,home,18))}if r>=1&&n>=24&&count(B::Blacksmith)==0{wants.push((B::Blacksmith,home,18))}if e.free_population()<8&&!all.iter().any(|b|b.kind()==B::House&&!b.complete()){wants.push((B::House,home,16))}if count(B::MiningCamp)==0&&n>=14{wants.push((B::MiningCamp,gold,14))}
 if n>=22&&count(B::LumberCamp)<(2+n/30).min(5){wants.push((B::LumberCamp,wood,14))}if n>=26&&count(B::Barracks)<(1+n/30).min(6){wants.push((B::Barracks,home,20))}if n>=26&&count(B::ArcheryRange)<(1+n/30).min(6){wants.push((B::ArcheryRange,home,20))}if r>=1&&n>=35&&count(B::Stable)==0{wants.push((B::Stable,home,18))}if r>=2&&n>=35&&count(B::University)==0{wants.push((B::University,home,18))}if r>=2&&n>=40&&count(B::SiegeWorkshop)==0{wants.push((B::SiegeWorkshop,home,18))}if r>=2&&n>=45&&count(B::Castle)<2{wants.push((B::Castle,home,22))}if r>=2&&n>=55&&count(B::TownCenter)<3{wants.push((B::TownCenter,home,36))}
 for(k,at,radius)in wants{if !available(w,k)||r<rank(rules::building_required_age(k)){continue}let p=bprice(w,k,researched);if !budget.afford(p){break}if self.place(w,o,k,at,radius,builders){budget.pay(p);self.last_build=now;break}}}
fn place(&mut self,w:&World,o:&mut Orders,k:B,at:TileCoord,radius:i32,builders:&mut Vec<Unit>)->bool{
 let mut avoid=self.avoid.clone();
 for _ in 0..16{
  let Some(site)=[radius,radius+12,34].into_iter().find_map(|r|w.find_build_site(k,at,r,1,&avoid))else{return false};
  let sides=[TileCoord::new(site.x-1,site.y),TileCoord::new(site.x+k.side(),site.y),TileCoord::new(site.x,site.y-1),TileCoord::new(site.x,site.y+k.depth())];
  builders.sort_by_key(|v|dist(v.tile(),site));
  let crew=if builders.len()<8{1}else if matches!(k,B::TownCenter|B::Castle){7}else{3};
  let able:Vec<EntityId>=builders.iter().filter(|v|!w.land_known(v.tile())||sides.iter().any(|t|w.land_reachable(v.tile(),*t))).take(crew).map(Unit::id).collect();
  if able.is_empty(){avoid.push(site);self.avoid.push(site);continue}
  builders.retain(|v|!able.contains(&v.id()));
  let seq=o.send(Order::Build{builders:able,kind:k,origin:site});self.sites.insert(seq,site);self.last_construct=self.now;return true
 }
 false
}
fn construct(&mut self,o:&mut Orders,all:&[Building],villagers:&[Unit],now:u64){
 if now<self.last_construct+8{return}self.last_construct=now;
 for site in all.iter().filter(|b|!b.complete()).take(3){
  let working=villagers.iter().filter(|v|v.state.task==aoe_sdk::UnitTask::Building&&dist(v.tile(),site.center())<144).count();
  let want=if matches!(site.kind(),B::TownCenter|B::Castle){6}else{2};
  if working>=want{continue}
  let mut pool:Vec<Unit>=villagers.iter().filter(|v|v.state.task!=aoe_sdk::UnitTask::Building).copied().collect();
  pool.sort_by_key(|v|dist(v.tile(),site.center()));
  let builders:Vec<EntityId>=pool.iter().take(want-working).map(Unit::id).collect();
  if !builders.is_empty(){o.send(Order::Construct{builders,building:site.id()});}
 }
}
#[allow(clippy::too_many_arguments)]fn train(&mut self,w:&World,o:&mut Orders,all:&[Building],budget:&mut Budget,researched:&[Tech],age:Age,n:usize,fighters:&[Unit],rams:&[Unit],foes:&[(U,u32)],enemy_buildings:&[Building],saving:bool,minute:u64){let army=fighters.len()+rams.len();let cap=(45+minute as usize*5).min(190);let rich=budget.food>600&&budget.gold>200;let qc=if rich{4}else{2};let age_price=if saving{match age{Age::Dark=>tprice(w,Tech::FeudalAge,researched),Age::Feudal=>tprice(w,Tech::CastleAge,researched),_=>tprice(w,Tech::ImperialAge,researched)}}else{Stockpile::default()};let mut counts=BTreeMap::<u16,usize>::new();for f in fighters{*counts.entry(f.kind()as u16).or_insert(0)+=1;}let default=[(U::Spearman,1),(U::Archer,1),(U::Militia,1)];let foes=if foes.is_empty(){&default}else{foes};let ram_goal=(2+minute as usize/5).min(10);
 for b in all.iter().filter(|b|b.complete()&&b.state.production_queue.len()<qc){match b.kind(){B::TownCenter=>{if n<18||(saving&&n>=20){continue}let p=uprice(w,U::Villager,researched);if n<cap&&b.state.production_queue.len()<1&&budget.afford(p){o.send(Order::Train{building:b.id(),kind:U::Villager});budget.pay(p);}},B::SiegeWorkshop=>{if age==Age::Dark&&army>=4||saving&&army>=12&&(budget.food<age_price.food as i64+300||budget.gold<age_price.gold as i64+200){continue}let opts=options(w,b.kind(),age,researched).into_iter().filter(|k|unit_ready(*k,age,all,researched)).collect::<Vec<_>>();let pick=if rams.len()<ram_goal&&opts.contains(&U::BatteringRam){Some(U::BatteringRam)}else{opts.into_iter().find(|k|siege(*k)&&budget.afford(uprice(w,*k,researched)))};if let Some(k)=pick{let p=uprice(w,k,researched);if budget.afford(p){o.send(Order::Train{building:b.id(),kind:k});budget.pay(p);}}},B::Barracks|B::ArcheryRange|B::Stable|B::Castle=>{if army>n+20||(age==Age::Feudal&&army>n/3+4)||(age==Age::Dark&&army>=3)||(age==Age::Feudal&&n<28&&army>=8)||(saving&&army>=12&&(budget.food<age_price.food as i64+300||budget.gold<age_price.gold as i64+200)){continue}let mut best:Option<(U,f64)>=None;for k in options(w,b.kind(),age,researched){if !fighter(k)||!unit_ready(k,age,all,researched){continue}let p=uprice(w,k,researched);if !budget.afford(p){continue}let share=counts.get(&(k as u16)).copied().unwrap_or(0)as f64/army.max(1)as f64;let mut score=0.0;let mut count=0.0;for&(f,c)in foes{score+=f64::from(c)*effectiveness(k,f);count+=f64::from(c)}if count>0.0{score/=count}else{score=1.0}score/=total(p).max(1.0).powf(0.8)*(1.0+2.0*share);if best.is_none_or(|(_,s)|score>s){best=Some((k,score))}}if let Some((k,_))=best{let p=uprice(w,k,researched);o.send(Order::Train{building:b.id(),kind:k});budget.pay(p);*counts.entry(k as u16).or_insert(0)+=1;}},_=>{}}}}
fn gather(&mut self,w:&World,o:&mut Orders,villagers:&[Unit],home:TileCoord,e:&aoe_sdk::Economy){let s=e.stockpile();let shares=[if s.food>1500{0.25}else{0.45},if s.wood>1200{0.15}else{0.35},if s.gold>1200{0.05}else{0.15},0.08];let kinds=[R::Food,R::Wood,R::Gold,R::Stone];let mut have=[0usize;4];for v in villagers{if let Some(r)=v.state.gathering{have[ri(r)]+=1}}for v in villagers.iter().filter(|v|v.idle()).take(12){let mut best=0;let mut deficit=f64::MIN;for i in 0..4{let d=shares[i]*villagers.len().max(1)as f64-have[i]as f64;if d>deficit{deficit=d;best=i}}let node=self.node(w,kinds[best],home).or_else(||self.node(w,R::Wood,home));if let Some(id)=node{let seq=o.send(Order::Gather{unit:v.id(),resource:id});self.gathers.insert(seq,id);have[best]+=1;}}}
fn node(&self,w:&World,k:R,from:TileCoord)->Option<u64>{let free=|r:&ResourceNode|self.held.get(&r.id).is_none_or(|t|self.now>=*t);if let Some(n)=w.nearest_resource(k,from)&&free(&n){return Some(n.id)}w.resources(Some(k)).into_iter().filter(|r|free(r)).min_by_key(|r|(dist(r.tile,from),r.id)).map(|r|r.id)}
fn scouts(&mut self,w:&World,o:&mut Orders,now:u64){if now<self.last_scout+4{return}self.last_scout=now;for s in w.idle_units(Some(U::Scout)){o.send(Order::AutoScout{unit:s.id(),enabled:true});}}
}
