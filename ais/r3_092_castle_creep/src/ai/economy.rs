use super::{Ai,Ask,Turn,around,free_hand,near,trains};
use aoe_sdk::{Age,Building,BuildingKind as B,Economy,EntityId,Order,ResourceKind as R,Tech,TileCoord,TradeResource,Unit,UnitKind as U,UnitTask,distance_squared,rules};
use std::collections::BTreeSet;

pub(super) fn run(ai:&mut Ai,turn:&mut Turn<'_>,eco:&Economy){
    let world=turn.world;let Some(home)=ai.home else{return};
    let buildings=world.my_buildings(None);let villagers=world.my_units(Some(U::Villager));
    // Keep a small fishing recovery fleet, not a second navy economy.
    let ships=world.my_units(Some(U::FishingShip));let docks=buildings.iter().filter(|b|b.kind()==B::Dock).count();
    let mills=buildings.iter().filter(|b|b.kind()==B::Mill).count();let camps=buildings.iter().filter(|b|b.kind()==B::LumberCamp).count();
    let manual_ready=eco.age()!=Age::Dark&&buildings.iter().any(|b|b.kind()==B::Barracks&&b.complete())&&(buildings.iter().any(|b|b.kind()==B::MiningCamp)||villagers.len()>=24);
    if !ai.steward_off&&(ships.len()>4||docks>1||mills>1||camps>2||manual_ready||villagers.len()>=30){
        // The opening Steward does not know our fort reserve and otherwise keeps
        // founding houses and fields after Feudal. Manual balancing takes over.
        ai.steward_off=true;
        for town in buildings.iter().filter(|b|b.kind()==B::TownCenter){for g in town.garrison(){if g.kind==U::Steward{ai.send(turn,Order::Ungarrison{building:town.id(),unit:Some(g.id)},Ask::Other);}}}
    }
    if ai.steward_off&&ships.len()>4&&ai.due("cull_ships",turn.now,10*turn.hz){let ids:Vec<EntityId>=ships.iter().skip(4).map(Unit::id).collect();ai.send(turn,Order::Delete{entities:ids},Ask::Other);}
    let hidden=buildings.iter().flat_map(|b|b.garrison()).filter(|g|g.kind==U::Villager).count();
    let count=villagers.len()+hidden;
    let soldiers=world.my_units(None).iter().filter(|u|u.is_military()&&!rules::unit_profile(u.kind()).naval).count();
    let total=|k:B|buildings.iter().filter(|b|b.kind()==k).count();
    let done=|k:B|buildings.iter().filter(|b|b.kind()==k&&b.complete()).count();
    let studying=|t:Tech|buildings.iter().any(|b|b.state.queued_technologies().any(|q|q==t));
    let ready=|t:Tech|rules::technologies().iter().find(|r|r.tech==t).is_some_and(|r|r.building_kinds.iter().filter(|k|done(**k)>0).count()>=r.building_count);
    let stock=eco.stockpile();let towns=total(B::TownCenter);
    let cap=match eco.age(){Age::Dark=>24,Age::Feudal=>80,_=>(240+40*towns.saturating_sub(1)).min(400)};
    let age_wanted=match eco.age(){Age::Dark if count>=20=>Some(Tech::FeudalAge),Age::Feudal if count>=32=>Some(Tech::CastleAge),Age::Castle if count>=70&&soldiers>=20=>Some(Tech::ImperialAge),_=>None};
    let age_ready=age_wanted.is_some_and(|t|ready(t));let age_queued=age_wanted.is_some_and(|t|studying(t));
    let saving=age_ready&&!age_queued;
    ai.stewards(turn,&buildings,saving,count,cap,age_wanted.is_some()&&!age_ready);

    let age_price=age_wanted.filter(|_|age_ready&&!age_queued).map(|t|turn.tech_cost(t));
    let mut clicked=false;
    if let(Some(tech),Some(cost))=(age_wanted,age_price){
        for town in buildings.iter().filter(|b|b.kind()==B::TownCenter&&b.complete()){
            if town.state.production_queue.is_empty()&&turn.pay(cost){ai.send(turn,Order::Research{building:town.id(),tech},Ask::Other);clicked=true;break;}
        }
    }
    let queued:usize=buildings.iter().map(|b|b.state.queued_units().filter(|k|*k==U::Villager).count()).sum();
    for town in buildings.iter().filter(|b|b.kind()==B::TownCenter&&b.complete()){
        if count+queued>=cap{break;}let q=town.state.production_queue.len();
        let drain=saving&&age_price.is_some_and(|c|turn.bank.food>=c.food.saturating_sub(180));
        let food_floor=if count>=20{300}else{50};
        if !saving&&!drain&&q<2&&turn.bank.food>=food_floor&&turn.pay(turn.unit_cost(U::Villager)){ai.send(turn,Order::Train{building:town.id(),kind:U::Villager},Ask::Other);}
    }
    if saving&&!clicked&&let Some(cost)=age_price{turn.save(cost);}

    let mut busy=BTreeSet::new();ai.finish(turn,&villagers,&buildings,&mut busy);
    let mut placed=false;
    let mut place=|ai:&mut Ai,kind:B,at:TileCoord,radius:i32,hands:usize|{
        if !placed{placed=ai.build(turn,kind,at,radius,hands,&villagers,&mut busy);}
    };
    if towns==0{place(ai,B::TownCenter,home,40,7);}
    if count>=4&&total(B::LumberCamp)==0{if let Some(n)=world.nearest_resource(R::Wood,home){place(ai,B::LumberCamp,n.tile,10,2);}}
    if count>=6&&total(B::Mill)==0{place(ai,B::Mill,home,16,2);}
    if (eco.age()!=Age::Dark||count>=8)&&total(B::Barracks)==0{place(ai,B::Barracks,home,32,3);}
    // Stone is an opening investment, not a late Castle afterthought.
    if count>=12&&total(B::MiningCamp)==0{if let Some(n)=world.nearest_resource(R::Stone,home).filter(|n|near(n.tile,home,65)){place(ai,B::MiningCamp,n.tile,10,2);}}
    if eco.age()!=Age::Dark&&done(B::Barracks)>0&&total(B::ArcheryRange)==0{place(ai,B::ArcheryRange,home,32,3);}
    if eco.age()!=Age::Dark&&done(B::ArcheryRange)>0&&total(B::Blacksmith)==0{place(ai,B::Blacksmith,home,30,2);}
    if eco.age()!=Age::Dark&&done(B::Blacksmith)>0&&total(B::Market)==0{place(ai,B::Market,home,32,2);}
    let open_houses=buildings.iter().filter(|b|b.kind()==B::House&&!b.complete()).count();
    let makers=done(B::TownCenter)+done(B::Barracks)+done(B::ArcheryRange)+done(B::Stable)+done(B::Castle);
    if eco.free_population()+5*open_houses as u32<=3+2*makers as u32&&open_houses<5{place(ai,B::House,home,34,2);}
    drop(place);

    let farm_floor=match eco.age(){Age::Dark=>2,Age::Feudal=>12,_=>20+5*towns.saturating_sub(1)};
    if world.civilisation().is_none_or(|c|c.building_available(B::Farm))&&total(B::Farm)<farm_floor.min(count/2+3)
        &&done(B::Mill)>0&&(stock.food<350||total(B::Farm)<2)&&ai.due("field",turn.now,3*turn.hz){
        let at=buildings.iter().find(|b|b.complete()&&matches!(b.kind(),B::Mill|B::TownCenter)).map_or(home,Building::center);
        ai.build(turn,B::Farm,at,15,1,&villagers,&mut busy);
    }
    ai.trade(turn,eco,&buildings,saving);
    if stock.wood<140&&eco.state.recent_deliveries[1]<(count*2)as u64&&ai.due("wide_wood",turn.now,12*turn.hz){
        let ats:Vec<TileCoord>=buildings.iter().filter(|b|b.kind()==B::TownCenter&&b.complete()).map(Building::center).collect();
        let node=ats.iter().flat_map(|t|world.resources_in(Some(R::Wood),around(*t,125))).filter(|n|ats.iter().any(|t|near(*t,n.tile,125))&&!buildings.iter().any(|b|b.kind()==B::LumberCamp&&near(b.center(),n.tile,10))).min_by_key(|n|distance_squared(n.tile,home)).map(|n|n.tile);
        if let Some(at)=node{ai.build(turn,B::LumberCamp,at,14,3,&villagers,&mut busy);}
    }

    if matches!(eco.age(),Age::Castle|Age::Imperial){
        let mut placed=false;
        macro_rules! optional{($k:expr,$at:expr,$r:expr,$h:expr)=>{if !placed{placed=ai.build(turn,$k,$at,$r,$h,&villagers,&mut busy);}}}
        if total(B::Stable)==0&&world.civilisation().is_none_or(|c|c.building_available(B::Stable)){optional!(B::Stable,home,32,3);}
        if total(B::SiegeWorkshop)==0&&soldiers>=10&&done(B::Blacksmith)>0{optional!(B::SiegeWorkshop,home,34,3);}
        if total(B::University)==0&&count>=45{optional!(B::University,home,34,3);}
        let military=total(B::Barracks)+total(B::ArcheryRange)+total(B::Stable);
        let wanted=(count/10).clamp(4,22);
        if military<wanted&&turn.bank.wood>=100{let kind=[B::ArcheryRange,B::Barracks,B::Stable][military%3];if world.civilisation().is_none_or(|c|c.building_available(kind)){optional!(kind,home,38,3);}}
        let town_goal=match count{0..=29=>1,30..=49=>2,50..=79=>3,80..=119=>4,_=>6};
        if towns<town_goal&&towns==done(B::TownCenter)&&soldiers>=20&&count>=30&&done(B::Castle)>0&&stock.stone>=turn.building_cost(B::TownCenter).stone+650{
            let price=turn.building_cost(B::TownCenter);if stock.stone<price.stone{ai.buy_stone(turn,&buildings,price.stone);}
            if turn.bank.stone>=price.stone{let at=ai.expansion(turn,home,&buildings);optional!(B::TownCenter,at,24,7);}
        }
        if let Some(&(ruin,at))=ai.fallen.first(){if turn.now>at+8*turn.hz&&soldiers>=16&&towns<8{optional!(B::TownCenter,ruin,12,7);}}
    }
    ai.research(turn,eco,&buildings,count);
    ai.train(turn,eco,&buildings,count,soldiers);
    ai.stone_crew(turn,home,&villagers,count);
    ai.balance(turn,home,&villagers,eco.age());
    if ai.steward_off{ai.wildlife(turn,home,&villagers,&mut busy);}
    ai.hands(turn,home,&villagers,&buildings,&mut busy);
    ai.shelter(turn,home,&buildings);
}

impl Ai{
    fn stewards(&mut self,turn:&mut Turn<'_>,buildings:&[Building],saving:bool,count:usize,cap:usize,needs:bool){
        if self.steward_off{return;}
        let s=turn.world.economy().map(|e|e.stockpile()).unwrap_or(turn.bank);
        let weights=if needs||s.wood<150{[38,42,15,5]}else if saving{[60,23,12,5]}else if s.stone<300{[48,30,17,5]}else if s.food<250&&s.gold>400{[65,20,10,5]}else if s.food>2500&&s.gold<600{[15,30,50,5]}else if s.wood>1200{[48,10,34,8]}else{[46,29,20,5]};
        let towns:Vec<&Building>=buildings.iter().filter(|b|b.kind()==B::TownCenter&&b.complete()).collect();
        for town in &towns{for seat in town.garrison(){if let Some(report)=seat.steward{let training=!saving&&count<cap;if(report.weights!=weights||report.training!=training||report.cap!=cap.min(100)as u8)&&self.due("steward_settings",turn.now,2*turn.hz){self.send(turn,Order::StewardSettings{unit:seat.id,weights,cap:cap.min(100)as u8,training},Ask::Other);}}}}
        let empty:Vec<&&Building>=towns.iter().filter(|t|!t.garrison().iter().any(|g|g.kind==U::Steward)).collect();let roaming=turn.world.my_units(Some(U::Steward));
        if let Some(steward)=roaming.iter().find(|u|u.idle()){if let Some(town)=empty.iter().min_by_key(|t|distance_squared(t.center(),steward.tile())){if self.due("seat",turn.now,5*turn.hz){self.send(turn,Order::Garrison{unit:steward.id(),building:town.id()},Ask::Other);}}}
        let queued=buildings.iter().any(|b|b.state.queued_units().any(|k|k==U::Steward));
        if matches!(turn.world.economy().map(|e|e.age()),Some(Age::Castle|Age::Imperial))&&!empty.is_empty()&&roaming.is_empty()&&!queued&&!saving&&count>=40{
            let cost=turn.unit_cost(U::Steward);if let Some(town)=empty.iter().min_by_key(|t|t.state.production_queue.len()){if turn.pay(cost){self.send(turn,Order::Train{building:town.id(),kind:U::Steward},Ask::Other);}}
        }
    }
    fn finish(&mut self,turn:&mut Turn<'_>,villagers:&[Unit],buildings:&[Building],busy:&mut BTreeSet<EntityId>){
        if !self.due("foundations",turn.now,8*turn.hz){return;}let mut progress=std::collections::BTreeMap::new();
        for b in buildings.iter().filter(|b|!b.complete()){
            let p=b.state.progress_permille;progress.insert(b.id(),p);
            if self.progress.get(&b.id())!=Some(&p){continue;}
            let mut ids=Vec::new();for _ in 0..if b.kind()==B::TownCenter||b.kind()==B::Castle{6}else{2}{if let Some(v)=free_hand(turn.world,villagers,b.center(),busy,&self.crew){busy.insert(v.id());ids.push(v.id());}}
            if !ids.is_empty(){self.send(turn,Order::Construct{builders:ids,building:b.id()},Ask::Other);}
        }
        self.progress=progress;
    }

    fn train(&mut self,turn:&mut Turn<'_>,eco:&Economy,buildings:&[Building],count:usize,soldiers:usize){
        let known=turn.research.clone();let front=self.front_tile(turn.world);let mut makers:Vec<&Building>=buildings.iter().filter(|b|b.complete()&&matches!(b.kind(),B::Barracks|B::ArcheryRange|B::Stable|B::SiegeWorkshop|B::Castle)).collect();
        makers.sort_by_key(|b|(distance_squared(b.center(),front),b.state.production_queue.len(),b.id()));
        for b in makers{
            if eco.age()==Age::Dark&&!(turn.now<self.home_hit+15*turn.hz&&soldiers<4){continue;}
            let queue=b.state.production_queue.len();let deep=if turn.bank.food>1200&&turn.bank.gold>500{5}else if turn.bank.food>500{3}else{2};if queue>=deep{continue;}
            let options=turn.world.civilisation().map_or_else(||rules::training_options(b.kind(),eco.age(),&known),|c|c.training_options(b.kind(),eco.age(),&known));
            let mut best:Option<(U,i64)>=None;
            for kind in options{
                let p=rules::unit_profile(kind);if p.naval||(!p.armed&&!p.siege)||kind==U::Scout{continue;}
                if b.kind()==B::SiegeWorkshop&&!p.siege{continue;}if b.kind()!=B::SiegeWorkshop&&p.siege&&b.kind()!=B::Castle{continue;}
                if b.kind()==B::Barracks&&!matches!(p.line,U::Militia|U::Spearman){continue;}
                if b.kind()==B::ArcheryRange&&!matches!(p.line,U::Archer|U::Skirmisher){continue;}
                if b.kind()==B::Stable&&p.line==U::Spearman{continue;}
                let cost=turn.unit_cost(kind);if cost.gold>turn.bank.gold||cost.food>turn.bank.food||cost.wood>turn.bank.wood{continue;}
                let mut score=(cost.food+cost.wood+2*cost.gold)as i64/20;
                if b.kind()==B::Barracks&&p.line==U::Spearman{score+=15;}if b.kind()==B::ArcheryRange&&p.line==U::Skirmisher&&turn.bank.wood<80{score+=100;}
                if b.kind()==B::Stable&&cost.gold==0{score+=30;}if p.siege{score+=40;}
                if best.is_none_or(|(old,os)|score>os||score==os&&(kind as u16)<(old as u16)){best=Some((kind,score));}
            }
            let Some((kind,_))=best else{continue};let cost=turn.unit_cost(kind);
            if eco.state.food_upkeep_shortage&&soldiers>25&&!rules::unit_profile(kind).siege{continue;}
            if soldiers>=6&&turn.bank.food<180{continue;}
            if count<40&&soldiers>=match eco.age(){Age::Dark=>0,Age::Feudal=>8,_=>16}&&turn.bank.food<cost.food+50{continue;}
            if queue>0&&((cost.gold>0&&turn.bank.gold<160)||(cost.food>0&&turn.bank.food<250)){continue;}
            if turn.pay(cost){self.send(turn,Order::Train{building:b.id(),kind},Ask::Other);}
        }
    }
    fn research(&mut self,turn:&mut Turn<'_>,eco:&Economy,buildings:&[Building],count:usize){
        const WANTED:&[Tech]=&[Tech::Pikeman,Tech::LongSwordsman,Tech::Crossbowman,Tech::DoubleBitAxe,Tech::HorseCollar,Tech::Fletching,Tech::Wheelbarrow,Tech::GoldMining,Tech::Forging,Tech::ScaleMailArmor,Tech::PaddedArcherArmor,Tech::Crossbowman,Tech::Arbalester,Tech::Bloodlines,Tech::BowSaw,Tech::HeavyPlow,Tech::BodkinArrow,Tech::IronCasting,Tech::ChainMailArmor,Tech::HandCart,Tech::GoldShaftMining,Tech::Cavalier,Tech::CappedRam,Tech::CropRotation,Tech::TwoHandedSwordsman,Tech::TwoManSaw,Tech::Halberdier,Tech::SiegeRam,Tech::PlateBardingArmor,Tech::Masonry,Tech::Arrowslits,Tech::GuardTower];
        if eco.age()==Age::Dark||count<18||turn.bank.food<500||!self.due("research",turn.now,5*turn.hz){return;}
        let table=rules::technologies();
        for &tech in WANTED{
            if eco.has_researched(tech)||buildings.iter().any(|b|b.state.queued_technologies().any(|t|t==tech)){continue;}
            let Some(row)=table.iter().find(|r|r.tech==tech)else{continue};
            if row.age>eco.age()||row.prerequisite.is_some_and(|p|!eco.has_researched(p))||turn.world.civilisation().is_some_and(|c|!c.technologies().iter().any(|r|r.tech==tech)){continue;}
            if row.building_kinds.iter().filter(|k|buildings.iter().any(|b|b.complete()&&b.kind()==**k)).count()<row.building_count{continue;}
            let Some(place)=buildings.iter().filter(|b|row.building_kinds.contains(&b.kind())&&b.complete()).min_by_key(|b|(b.state.production_queue.len(),b.id()))else{continue};
            if turn.bank.food<350&&turn.tech_cost(tech).food>0{continue;}
            if turn.pay(turn.tech_cost(tech)){self.send(turn,Order::Research{building:place.id(),tech},Ask::Other);break;}
        }
    }
    fn buy_stone(&mut self,turn:&mut Turn<'_>,buildings:&[Building],wanted:u32){
        let Some(market)=buildings.iter().find(|b|b.kind()==B::Market&&b.complete())else{return};let s=turn.world.economy().map(|e|e.stockpile()).unwrap_or(turn.bank);
        if s.stone<wanted&&turn.bank.gold>260&&self.due("buy_stone",turn.now,3*turn.hz){self.send(turn,Order::MarketBuy{building:market.id(),resource:TradeResource::Stone},Ask::Other);turn.bank.gold=turn.bank.gold.saturating_sub(190);turn.bank.stone=turn.bank.stone.saturating_add(100);}
    }
    fn trade(&mut self,turn:&mut Turn<'_>,eco:&Economy,buildings:&[Building],saving:bool){
        let Some(market)=buildings.iter().find(|b|b.kind()==B::Market&&b.complete())else{return};if !self.due("market",turn.now,10*turn.hz){return;}let s=turn.bank;
        if s.stone<650&&s.gold>300&&eco.age()>=Age::Feudal{self.buy_stone(turn,buildings,650);return;}
        let order=if s.wood<150&&s.gold>180{Some(Order::MarketBuy{building:market.id(),resource:TradeResource::Wood})}else if s.gold<180&&s.food>450{Some(Order::MarketSell{building:market.id(),resource:TradeResource::Food})}else if s.gold<250&&s.stone>350{Some(Order::MarketSell{building:market.id(),resource:TradeResource::Stone})}else if s.food<if saving{850}else{250}&&s.gold>350{Some(Order::MarketBuy{building:market.id(),resource:TradeResource::Food})}else if s.food>2400&&s.gold<800{Some(Order::MarketSell{building:market.id(),resource:TradeResource::Food})}else if s.wood>1500&&s.gold<700{Some(Order::MarketSell{building:market.id(),resource:TradeResource::Wood})}else{None};
        if let Some(order)=order{match &order{Order::MarketBuy{resource,..}=>{let p=eco.market_prices();let q=match resource{TradeResource::Wood=>p.wood,TradeResource::Food=>p.food,TradeResource::Stone=>p.stone,_=>100};turn.bank.gold=turn.bank.gold.saturating_sub(u32::from(q)*4/3+5);},Order::MarketSell{resource,..}=>{match resource{TradeResource::Wood=>turn.bank.wood=turn.bank.wood.saturating_sub(100),TradeResource::Food=>turn.bank.food=turn.bank.food.saturating_sub(100),TradeResource::Stone=>turn.bank.stone=turn.bank.stone.saturating_sub(100),_=>{}}turn.bank.gold=turn.bank.gold.saturating_add(60);},_=>{}}self.send(turn,order,Ask::Other);}
    }
    fn expansion(&self,turn:&Turn<'_>,home:TileCoord,buildings:&[Building])->TileCoord{
        let towns:Vec<TileCoord>=buildings.iter().filter(|b|b.kind()==B::TownCenter).map(Building::center).collect();
        turn.world.resources_in(Some(R::Wood),around(home,80)).into_iter().chain(turn.world.resources_in(Some(R::Gold),around(home,80))).filter(|n|towns.iter().all(|t|!near(*t,n.tile,18))&&self.known.values().all(|k|!near(k.at,n.tile,28))).min_by_key(|n|distance_squared(n.tile,home)).map_or(home,|n|n.tile)
    }
    fn stone_crew(&mut self,turn:&mut Turn<'_>,home:TileCoord,villagers:&[Unit],count:usize){
        if count<10||!self.due("stone_crew",turn.now,6*turn.hz){return;}let stock=turn.world.economy().map(|e|e.stockpile()).unwrap_or(turn.bank);
        let age=turn.world.economy().map(|e|e.age()).unwrap_or(Age::Dark);let target=if age>=Age::Castle{700}else{300};
        let wanted=if stock.stone>=target{0}else if age>=Age::Castle{8}else{2};let have=villagers.iter().filter(|v|v.state.gathering==Some(R::Stone)).count();if have>=wanted{return;}
        let mut nodes=turn.world.resources(Some(R::Stone));nodes.sort_by_key(|n|(distance_squared(n.tile,home),n.id));if nodes.is_empty(){return;}
        let ids:Vec<EntityId>=villagers.iter().filter(|v|!self.crew.contains(&v.id())&&(v.idle()||v.state.gathering==Some(R::Wood))&&!matches!(v.state.task,UnitTask::Building|UnitTask::Seeding|UnitTask::Farming)).take(wanted-have).map(Unit::id).collect();
        for(i,id)in ids.into_iter().enumerate(){self.send(turn,Order::Gather{unit:id,resource:nodes[i%nodes.len().min(5)].id},Ask::Other);}
    }
    fn balance(&mut self,turn:&mut Turn<'_>,home:TileCoord,villagers:&[Unit],age:Age){
        if !self.due("balance",turn.now,6*turn.hz){return;}let s=turn.world.economy().map(|e|e.stockpile()).unwrap_or(turn.bank);
        let food_goal=match age{Age::Feudal=>900,Age::Castle=>1200,_=>550};
        let target=if s.food<food_goal{R::Food}else if s.wood<180{R::Wood}else{return};
        let desperate=s.food<250;
        let sources:[R;3]=if target==R::Food{[R::Gold,R::Stone,R::Wood]}else{[R::Gold,R::Stone,R::Food]};
        let mut moved=0;
        for source in sources{
            let surplus=match source{R::Gold=>s.gold>if desperate{150}else{400},R::Stone=>s.stone>if desperate{250}else{500},R::Wood=>s.wood>450,R::Food=>s.food>650,_=>false};
            if !surplus{continue;}
            let candidates:Vec<Unit>=villagers.iter().filter(|v|!self.crew.contains(&v.id())&&v.state.gathering==Some(source)&&!matches!(v.state.task,UnitTask::Building|UnitTask::Seeding|UnitTask::Farming)).take(4-moved).copied().collect();
            for v in candidates{
                if target==R::Food{
                    let farmers:Vec<TileCoord>=villagers.iter().filter(|v|v.state.task==UnitTask::Farming).map(Unit::tile).collect();
                    let field=turn.world.my_complete_buildings(Some(B::Farm)).into_iter().filter(|f|self.farm_wait.get(&f.id()).is_none_or(|t|*t<turn.now)&&!farmers.iter().any(|at|near(*at,f.center(),10))).min_by_key(|f|distance_squared(f.center(),v.tile()));
                    if let Some(f)=field{self.farm_wait.insert(f.id(),turn.now+60*turn.hz);self.send(turn,Order::Farm{unit:v.id(),farm:f.id()},Ask::Farm(f.id()));moved+=1;continue;}
                    if let Some(node)=turn.world.nearest_resource(R::Food,v.tile()){self.send(turn,Order::Gather{unit:v.id(),resource:node.id},Ask::Other);moved+=1;continue;}
                    let prey=turn.world.animals().into_iter().filter(|a|a.food_remaining>0&&a.hp==0||a.food_remaining>0&&matches!(a.kind,aoe_sdk::AnimalKind::Sheep|aoe_sdk::AnimalKind::Deer)).min_by_key(|a|distance_squared(a.position.tile_floor(),home));
                    if let Some(a)=prey{self.send(turn,Order::Hunt{units:vec![v.id()],animal:a.id},Ask::Other);moved+=1;}
                }else{
                    let mut nodes=turn.world.resources(Some(R::Wood));nodes.sort_by_key(|n|distance_squared(n.tile,v.tile()));
                    if let Some(node)=nodes.first(){self.send(turn,Order::Gather{unit:v.id(),resource:node.id},Ask::Other);moved+=1;}
                }
                if moved>=4{break;}
            }
            if moved>=4{break;}
        }
        let _=home;
    }
    fn wildlife(&mut self,turn:&mut Turn<'_>,home:TileCoord,villagers:&[Unit],busy:&mut BTreeSet<EntityId>){
        let stock=turn.world.economy().map(|e|e.stockpile()).unwrap_or(turn.bank);if stock.food>550||!self.due("wildlife",turn.now,5*turn.hz){return;}
        let animals=turn.world.animals();let prey=animals.iter().filter(|a|{
            let at=a.position.tile_floor();near(at,home,42)&&a.food_remaining>0&&!matches!(a.kind,aoe_sdk::AnimalKind::Wolf)&&self.hunt_wait.get(&a.id).is_none_or(|t|*t<turn.now)&&(a.hp==0||matches!(a.kind,aoe_sdk::AnimalKind::Sheep|aoe_sdk::AnimalKind::Deer))
        }).min_by_key(|a|(a.hp>0,distance_squared(a.position.tile_floor(),home))).map(|a|(a.id,a.position.tile_floor()));
        let Some((id,at))=prey else{return};let hunting=villagers.iter().filter(|v|v.state.hunt_target==Some(id)).count();if hunting>=4{return;}
        let mut party:Vec<Unit>=villagers.iter().filter(|v|!busy.contains(&v.id())&&!self.crew.contains(&v.id())&&v.state.hunt_target.is_none()&&!matches!(v.state.task,UnitTask::Building|UnitTask::Seeding|UnitTask::Farming)&&(v.idle()||stock.food<260&&v.state.gathering==Some(R::Wood))).copied().collect();
        party.sort_by_key(|v|(!v.idle(),distance_squared(v.tile(),at),v.id()));let ids:Vec<EntityId>=party.into_iter().take(4-hunting).map(|v|v.id()).collect();if ids.is_empty(){return;}
        busy.extend(ids.iter().copied());self.hunt_wait.insert(id,turn.now+15*turn.hz);self.send(turn,Order::Hunt{units:ids,animal:id},Ask::Other);
    }
    fn hands(&mut self,turn:&mut Turn<'_>,home:TileCoord,villagers:&[Unit],buildings:&[Building],busy:&mut BTreeSet<EntityId>){
        if !self.due("hands",turn.now,5*turn.hz){return;}
        let fields:Vec<(EntityId,TileCoord)>=buildings.iter().filter(|b|b.kind()==B::Farm&&b.complete()).map(|b|(b.id(),b.center())).collect();let farmers:Vec<TileCoord>=villagers.iter().filter(|v|v.state.task==UnitTask::Farming).map(Unit::tile).collect();let mut assigned=0;
        for(farm,at)in fields{if assigned>=3{break;}if self.farm_wait.get(&farm).is_some_and(|t|*t>turn.now)||farmers.iter().any(|f|near(*f,at,10)){continue;}if let Some(v)=villagers.iter().find(|v|v.idle()&&!busy.contains(&v.id())&&!self.crew.contains(&v.id())&&near(v.tile(),at,35)){busy.insert(v.id());assigned+=1;self.farm_wait.insert(farm,turn.now+60*turn.hz);self.send(turn,Order::Farm{unit:v.id(),farm},Ask::Farm(farm));}}
        let idle:Vec<Unit>=villagers.iter().filter(|v|v.idle()&&!busy.contains(&v.id())&&!self.crew.contains(&v.id())).take(10).copied().collect();let s=turn.world.economy().map(|e|e.stockpile()).unwrap_or(turn.bank);
        for(i,v)in idle.iter().enumerate(){let first=if s.food<300{R::Food}else if s.wood<250{R::Wood}else if s.stone<700{R::Stone}else if s.gold<400{R::Gold}else{R::Food};let kind=match i%5{0|1|2=>first,3=>R::Wood,_=>R::Gold};let node=[kind,R::Food,R::Wood,R::Stone].into_iter().find_map(|k|turn.world.resources_in(Some(k),around(v.tile(),80)).into_iter().min_by_key(|n|distance_squared(n.tile,v.tile())));if let Some(n)=node{self.send(turn,Order::Gather{unit:v.id(),resource:n.id},Ask::Other);}}
        let _=home;
    }
    fn shelter(&mut self,turn:&mut Turn<'_>,home:TileCoord,buildings:&[Building]){
        let raiders=turn.world.visible_enemies().iter().filter(|e|e.is_military()&&near(e.tile(),home,18)).count();let Some(town)=buildings.iter().find(|b|b.kind()==B::TownCenter&&b.complete()&&near(b.center(),home,5))else{return};
        if raiders>0&&self.due("bell",turn.now,10*turn.hz){self.send(turn,Order::TownBell{building:town.id()},Ask::Other);}else if raiders==0&&town.garrison().iter().any(|g|g.kind==U::Villager)&&self.due("work",turn.now,12*turn.hz){self.send(turn,Order::BackToWork{building:town.id()},Ask::Other);}
    }
}
