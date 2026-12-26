use super::{Ai,Ask,Turn,harmless,mean,near,trains,toward};
use aoe_sdk::{BuildingKind as B,EntityId,Formation,Order,TileCoord,Unit,UnitKind as U,Visibility,distance_squared,rules};
use std::collections::BTreeMap;

pub(super) fn run(ai:&mut Ai,turn:&mut Turn<'_>){
    let world=turn.world;let Some(home)=ai.home else{return};let front=ai.front_tile(world);
    let starting=world.civilisation().map_or(U::Scout,|c|c.starting_scout());
    let mut soldiers:Vec<Unit>=world.my_units(None).into_iter().filter(|u|(u.is_military()||u.kind()==starting)&&!rules::unit_profile(u.kind()).naval).collect();
    let spy=soldiers.iter().find(|u|u.kind()==starting).copied();let spy_id=spy.map(|u|u.id());
    soldiers.retain(|u|Some(u.id())!=spy_id&&u.kind()!=U::Scout);
    let alive:std::collections::BTreeSet<EntityId>=soldiers.iter().map(Unit::id).collect();ai.host.retain(|id|alive.contains(id));
    if let Some(scout)=spy{if ai.due("scout",turn.now,8*turn.hz)&&!scout.state.auto_scout{ai.send(turn,Order::AutoScout{unit:scout.id(),enabled:true},Ask::Other);}}
    let enemies=world.visible_enemies();
    let holdings:Vec<TileCoord>=world.my_buildings(None).iter().map(aoe_sdk::Building::center).collect();
    let raiders:Vec<Unit>=enemies.iter().filter(|e|e.is_military()&&(near(e.tile(),home,25)||holdings.iter().any(|h|near(e.tile(),*h,12)))).take(80).copied().collect();
    let has_fort=world.my_complete_buildings(None).iter().any(|b|b.kind()==B::Castle||b.kind().is_tower());
    if has_fort&&ai.due("fort_garrison",turn.now,7*turn.hz){
        for fort in world.my_complete_buildings(None).into_iter().filter(|b|(b.kind()==B::Castle||b.kind().is_tower())&&near(b.center(),front,20)){
            let danger=raiders.iter().any(|e|near(e.tile(),fort.center(),20));
            if danger{
                let room=usize::from(fort.garrison_capacity()).saturating_sub(fort.garrison().len());let take=room.min(if fort.kind()==B::Castle{8}else{4});
                let ids:Vec<EntityId>=soldiers.iter().filter(|u|near(u.tile(),fort.center(),15)&&rules::unit_profile(u.kind()).range>=3).take(take).map(Unit::id).collect();
                for id in ids{ai.send(turn,Order::Garrison{unit:id,building:fort.id()},Ask::Other);}
            }else if fort.garrison().iter().any(|g|g.kind!=U::Steward&&g.kind!=U::Villager){ai.send(turn,Order::Ungarrison{building:fort.id(),unit:None},Ask::Other);}
        }
    }

    // Before the first fort there is no suicidal march: only a home guard fights.
    if !has_fort{
        ai.host.clear();ai.fight(turn,&soldiers,&raiders,home);ai.look(turn,home,spy.map(|u|u.tile()));return;
    }
    if ai.host.len()<6&&raiders.is_empty(){
        let mut sorted=soldiers.clone();sorted.sort_by_key(|u|(distance_squared(u.tile(),home),u.id()));
        let guard=(sorted.len()/4).clamp(4,24);ai.host=sorted.into_iter().skip(guard).map(|u|u.id()).collect();
    }
    let host:Vec<Unit>=soldiers.iter().filter(|u|ai.host.contains(&u.id())).copied().collect();
    let reserve:Vec<Unit>=soldiers.iter().filter(|u|!ai.host.contains(&u.id())).copied().collect();
    if !raiders.is_empty(){
        let threat=raiders.iter().any(|e|near(e.tile(),home,24));
        if threat||raiders.len()>reserve.len()/2{
            // A real raid changes the anchor to the fort nearest the danger; the host
            // does not watch from a distant forward Castle while home is overrun.
            let raid=mean(&raiders);
            let defense=world.my_complete_buildings(None).into_iter().filter(|b|b.kind()==B::TownCenter||b.kind()==B::Castle||b.kind().is_tower())
                .min_by_key(|b|distance_squared(b.center(),raid)).map(|b|b.center()).unwrap_or(home);
            ai.march(turn,&soldiers,ai.standable(world,defense),3*turn.hz);
            ai.fight(turn,&soldiers,&raiders,raid);ai.look(turn,defense,spy.map(|u|u.tile()));return;
        }
        ai.fight(turn,&reserve,&raiders,home);
    }
    // Reinforcements walk to the foremost arrows, never to an unprotected objective.
    if raiders.is_empty()&&!host.is_empty()&&ai.due("reinforce",turn.now,8*turn.hz){
        let arrivals:Vec<Unit>=reserve.iter().filter(|u|!near(u.tile(),front,10)).copied().collect();
        let stay=8.min(reserve.len()/3);ai.march(turn,&arrivals.into_iter().skip(stay).collect::<Vec<_>>(),ai.standable(world,front),8*turn.hz);
        let present:Vec<EntityId>=reserve.iter().filter(|u|near(u.tile(),front,12)).skip(8).map(Unit::id).collect();ai.host.extend(present);
    }
    if host.is_empty(){ai.look(turn,front,spy.map(|u|u.tile()));return;}
    let center=mean(&host);
    let umbrella=ai.front.and_then(|id|world.building(id)).map_or(10,|b|if b.kind()==B::Castle{13}else{10});
    let close:Vec<Unit>=enemies.iter().filter(|e|near(e.tile(),center,17)&&near(e.tile(),front,umbrella+3)).copied().collect();
    if close.iter().any(|e|e.is_military()){
        // The host may skirmish only inside the fort's protective umbrella.
        ai.fight(turn,&host,&close,center);ai.look(turn,center,spy.map(|u|u.tile()));return;
    }
    if raiders.is_empty()&&ai.due("host_march",turn.now,7*turn.hz)&&!near(center,front,9){ai.march(turn,&host,ai.standable(world,front),7*turn.hz);}

    // Strike production first, but only a building already covered by our foremost fort.
    let target=ai.known.iter().filter(|(id,k)|{
        world.building(**id).is_some_and(|b|b.visible)&&near(k.at,front,umbrella)&&near(k.at,center,umbrella+5)&&!harmless(k.kind)
    }).min_by_key(|(id,k)|{
        let rank=if trains(k.kind)&&k.kind!=B::TownCenter{0}else if k.kind==B::TownCenter{1}else if k.kind==B::Castle||k.kind.is_tower(){2}else{3};
        (rank,distance_squared(k.at,center),**id)
    }).map(|(id,k)|(*id,*k));
    if let Some((id,k))=target{
        if ai.due("strike",turn.now,3*turn.hz){for part in host.chunks(50){let ids:Vec<EntityId>=part.iter().map(Unit::id).collect();ai.send(turn,Order::AttackSelection{units:ids,target:id},Ask::Other);}}
        // Castles themselves receive an explicit target; their garrison adds arrows.
        for castle in world.my_complete_buildings(Some(B::Castle)).into_iter().filter(|b|near(b.center(),k.at,12)){
            if ai.due("castle_strike",turn.now,4*turn.hz){ai.send(turn,Order::Attack{unit:castle.id(),target:id},Ask::Other);}
        }
        let _=k;
    }else if ai.known.is_empty()&&ai.due("last_search",turn.now,15*turn.hz){
        // Only a small seeking party leaves the fort; the main host keeps its firing line.
        let(w,h)=world.map_size();let n=ai.search as i32;ai.search+=1;
        let raw=if n==0{TileCoord::new(w-1-home.x,h-1-home.y)}else{TileCoord::new((2*(n%5)+1)*w/10,(2*((n/5)%5)+1)*h/10)};
        let seekers:Vec<Unit>=host.iter().take(4).copied().collect();let to=ai.standable(world,raw);ai.march(turn,&seekers,to,15*turn.hz);
    }
    ai.look(turn,front,spy.map(|u|u.tile()));
}

impl Ai{
    fn fight(&mut self,turn:&mut Turn<'_>,units:&[Unit],enemies:&[Unit],from:TileCoord){
        if units.is_empty()||enemies.is_empty()||!self.due("fight",turn.now,2*turn.hz){return;}
        let armed:Vec<Unit>=enemies.iter().filter(|e|e.is_military()).copied().collect();let targets=if armed.is_empty(){enemies}else{&armed};let mut volleys=BTreeMap::<EntityId,Vec<EntityId>>::new();
        for u in units.iter().take(300){if rules::unit_profile(u.kind()).siege{continue;}if let Some(e)=targets.iter().filter(|e|near(e.tile(),u.tile(),18)||near(e.tile(),from,24)).min_by_key(|e|(distance_squared(e.tile(),u.tile()),e.id())){if u.state.attack_target!=Some(e.id()){volleys.entry(e.id()).or_default().push(u.id());}}}
        for(target,ids)in volleys.into_iter().take(12){for part in ids.chunks(50){self.send(turn,Order::AttackSelection{units:part.to_vec(),target},Ask::Other);}}
    }
    fn march(&mut self,turn:&mut Turn<'_>,units:&[Unit],to:TileCoord,wait:u64){
        if !self.due("march",turn.now,wait){return;}let mut parties=BTreeMap::<(bool,i32,i32),Vec<EntityId>>::new();
        for u in units.iter().take(500){if near(u.tile(),to,4){continue;}let siege=rules::unit_profile(u.kind()).siege;parties.entry((siege,u.tile().x.div_euclid(24),u.tile().y.div_euclid(24))).or_default().push(u.id());}
        for ids in parties.into_values().take(12){for part in ids.chunks(50){self.send(turn,Order::FormationMove{units:part.to_vec(),formation:Formation::Box,to,queued:false,attack_move:false},Ask::Goal(to));}}
    }
    fn look(&mut self,turn:&mut Turn<'_>,front:TileCoord,scout:Option<TileCoord>){
        if !self.due("look",turn.now,4*turn.hz){return;}let phase=turn.world.seconds()%16;let at=if phase<10{front}else if phase<13{self.home.unwrap_or(front)}else{scout.unwrap_or(front)};turn.orders.focus_view(Some(at));
    }
}
