use super::{Ai,Ask,Turn,along,dist,harmless,near,trains,toward};
use aoe_sdk::{Age,BuildingKind as B,EntityId,Order,RallyTarget,TileCoord,Unit,UnitKind as U,WorldPosition,distance_squared,rules};
use std::collections::BTreeSet;

pub(super) fn run(ai:&mut Ai,turn:&mut Turn<'_>){
    let world=turn.world;let Some(home)=ai.home else{return};
    if world.economy().is_none_or(|e|e.age()==Age::Dark){return;}
    if !ai.due("creep",turn.now,2*turn.hz){return;}
    ai.update_route(world,home);if ai.route.is_empty(){return;}
    let target=ai.route_to.unwrap_or(home);let villagers=world.my_units(Some(U::Villager));
    let soldiers=world.my_units(None).iter().filter(|u|u.is_military()).count();
    let strong:Vec<_>=world.my_buildings(None).into_iter().filter(|b|b.kind()==B::Castle||b.kind().is_tower()).collect();
    if (strong.is_empty()&&soldiers<12)||(!strong.is_empty()&&soldiers<8){ai.crew.clear();return;}
    let open=strong.iter().find(|b|!b.complete()).cloned();
    let castles=strong.iter().filter(|b|b.kind()==B::Castle).count();let towers=strong.len()-castles;
    let front=ai.front_tile(world);
    let wanted=if open.as_ref().is_some_and(|b|b.kind()==B::Castle){8}else if world.economy().is_some_and(|e|e.age()>=Age::Castle){8}else{5};
    if strong.len()>=14&&open.is_none(){ai.crew.clear();ai.rally(turn,front);return;}
    ai.crew.retain(|id|villagers.iter().any(|v|v.id()==*id));
    while ai.crew.len()>wanted{if let Some(id)=ai.crew.pop_first(){let _=id;}}
    if !open.is_some()&&turn.bank.stone<125&&turn.bank.wood<175{ai.crew.clear();}
    while ai.crew.len()<wanted.min(villagers.len().saturating_sub(12)/2){
        let Some(v)=villagers.iter().filter(|v|!ai.crew.contains(&v.id())).min_by_key(|v|(distance_squared(v.tile(),front),v.id()))else{break};
        ai.crew.insert(v.id());
    }
    let crew:Vec<Unit>=villagers.iter().filter(|v|ai.crew.contains(&v.id())).copied().collect();
    if crew.is_empty(){return;}
    if let Some(foundation)=open{
        // Every hand finishes the current link before another foundation is paid for.
        if ai.due("fort_construct",turn.now,5*turn.hz){let ids:Vec<EntityId>=crew.iter().map(Unit::id).collect();ai.send(turn,Order::Construct{builders:ids,building:foundation.id()},Ask::Other);}
        ai.rally(turn,front);return;
    }

    // A school at the foremost fort makes reinforcements arrive where the arrows are.
    let nearby=world.my_buildings(None).iter().filter(|b|near(b.center(),front,18)&&trains(b.kind())&&b.kind()!=B::TownCenter).count();
    let stock=world.economy().map(|e|e.stockpile()).unwrap_or(turn.bank);
    if !strong.is_empty()&&nearby<1+strong.iter().filter(|b|near(b.center(),front,18)&&b.kind()==B::Castle).count()
        &&stock.wood>420&&ai.due("front_school",turn.now,20*turn.hz){
        let kind=if nearby%2==0{B::Barracks}else{B::ArcheryRange};
        if ai.crew_build(turn,kind,toward(front,home,5),10,&crew){ai.rally(turn,front);return;}
    }

    let age=world.economy().map(|e|e.age()).unwrap_or(Age::Dark);
    let castle_due=age>=Age::Castle&&castles<(towers/2+1).min(8);
    let kind=if castle_due{B::Castle}else{B::WatchTower};
    if (castle_due&&turn.bank.stone<650)||(!castle_due&&(turn.bank.stone<125||turn.bank.wood<35)){
        // Reserve the link and gather whichever input is actually missing.
        turn.save(turn.building_cost(kind));
        if ai.due("crew_stone",turn.now,7*turn.hz){
            let resource=if !castle_due&&turn.bank.wood<35{aoe_sdk::ResourceKind::Wood}else{aoe_sdk::ResourceKind::Stone};
            let mut nodes=world.resources(Some(resource));nodes.sort_by_key(|n|distance_squared(n.tile,front));
            for(i,v)in crew.iter().filter(|v|!matches!(v.state.task,aoe_sdk::UnitTask::Building|aoe_sdk::UnitTask::Seeding)&&(v.idle()||v.state.gathering.is_some_and(|r|r!=resource))).enumerate(){if let Some(n)=nodes.get(i%nodes.len().max(1)){ai.send(turn,Order::Gather{unit:v.id(),resource:n.id},Ask::Other);}}
        }
        ai.rally(turn,front);return;
    }
    // Never leave a new fort beyond the army: the next link waits for an escort.
    if !strong.is_empty(){
        let escort=world.my_units(None).iter().filter(|u|u.is_military()&&near(u.tile(),front,18)).count();
        if escort<8{turn.save(turn.building_cost(kind));ai.rally(turn,front);return;}
    }
    let stand=if kind==B::Castle{10}else{8};
    let stand_index=(0..ai.route.len()).find(|i|dist(ai.route[*i],target)<=stand).unwrap_or(ai.route.len().saturating_sub(1));
    let anchor=strong.iter().filter(|b|b.complete()).map(|b|ai.progress(b.center())).max().unwrap_or(0);
    let already=strong.iter().filter(|b|b.complete()).any(|b|dist(b.center(),target)<=stand+2);
    if already{ai.rally(turn,front);return;}
    // A link is built inside the previous fort's firing umbrella, not a march
    // twenty tiles beyond it with the builders exposed on their own.
    let step=if anchor==0{8.min(stand_index)}else{(anchor+10).min(stand_index)};
    if step<=anchor&&anchor>0{ai.rally(turn,front);return;}
    let point=ai.route[step];
    // Do not walk the crew into any fort's arrows except the intended objective.
    if ai.known.values().any(|k|(k.kind==B::TownCenter||k.kind==B::Castle||k.kind.is_tower())&&k.at!=target&&dist(k.at,point)<13){ai.rally(turn,front);return;}
    if ai.known.values().any(|k|k.at==target&&(k.kind==B::TownCenter||k.kind==B::Castle||k.kind.is_tower())&&dist(k.at,point)+2<stand){return;}
    let assembled=crew.iter().filter(|v|dist(v.tile(),point)<=10).count();
    if assembled*2<crew.len(){
        if ai.due("crew_move",turn.now,7*turn.hz){for v in &crew{if dist(v.tile(),point)>4{let to=ai.standable(world,point);ai.send(turn,Order::Move{unit:v.id(),to},Ask::Goal(to));}}}
        return;
    }
    if ai.crew_build(turn,kind,point,12,&crew){ai.rally(turn,front);}
}

impl Ai{
    fn crew_build(&mut self,turn:&mut Turn<'_>,kind:B,at:TileCoord,radius:i32,crew:&[Unit])->bool{
        if turn.world.civilisation().is_some_and(|c|!c.building_available(kind))||rules::building_required_age(kind)>turn.world.economy().map(|e|e.age()).unwrap_or(Age::Dark){return false;}
        let cost=turn.building_cost(kind);if !turn.has(cost){turn.save(cost);return false;}
        let avoid:Vec<TileCoord>=self.bad_sites.iter().map(|(at,_)|*at).collect();
        let Some(origin)=turn.world.find_build_site(kind,at,radius,0,&avoid).or_else(||turn.world.find_build_site(kind,at,radius+10,0,&avoid))else{return false};
        let builders:Vec<EntityId>=crew.iter().map(Unit::id).collect();if builders.is_empty()||!turn.pay(cost){return false;}
        self.send(turn,Order::Build{builders,kind,origin},Ask::Site(kind,origin));true
    }
    fn rally(&mut self,turn:&mut Turn<'_>,front:TileCoord){
        if !self.due("rally",turn.now,15*turn.hz){return;}let Ok(at)=WorldPosition::from_tile_center(front)else{return};
        for b in turn.world.my_complete_buildings(None).into_iter().filter(|b|trains(b.kind())&&b.kind()!=B::TownCenter){
            if self.rallies.get(&b.id())!=Some(&front){self.rallies.insert(b.id(),front);self.send(turn,Order::SetRally{building:b.id(),target:RallyTarget::Ground(at)},Ask::Other);}
        }
    }
}
