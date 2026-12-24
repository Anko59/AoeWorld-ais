use aoe_sdk::{*, program::{Player, Orders}, BuildingKind::*, UnitKind as U, Tech as T, TileCoord as P, distance_squared as d};
use std::collections::BTreeMap;

pub fn new() -> impl Player { Hedge::default() }

#[derive(Default)]
struct Hedge {
    home: Option<P>,
    sites: BTreeMap<u64,P>,
    avoid: Vec<P>,
    next_build: u64,
    mix: Option<[u8;4]>,
    towns: BTreeMap<EntityId,(PlayerId,BuildingKind,P)>,
    victim: Option<PlayerId>,
    marching: bool,
    destination: Option<P>,
    next_move: u64,
    last_log: u64,
    rejects: u32,
    shelter: u64,
    cooldown: BTreeMap<EntityId,u64>,
    mark: Option<EntityId>,
    best: i64,
    progress: u64,
    work: u64,
}

fn ram(u:&Unit)->bool {u.kind()==U::BatteringRam}
fn priority(k:BuildingKind)->i64 {
    match k {
        TownCenter=>0, Castle=>1,
        ArcheryRange|Barracks|Stable|SiegeWorkshop|Monastery=>2,
        Dock=>3, _=>9
    }
}
fn center(units:&[Unit])->P {
    let mut xs:Vec<_>=units.iter().map(|u|u.tile().x).collect();
    let mut ys:Vec<_>=units.iter().map(|u|u.tile().y).collect();
    let i=xs.len()/2;
    P::new(*xs.select_nth_unstable(i).1,*ys.select_nth_unstable(i).1)
}

impl Player for Hedge {
    fn decide(&mut self,w:&World,events:&[Event],o:&mut Orders){
        let Some(e)=w.economy() else{return};
        let now=w.seconds();
        for ev in events {
            match ev {
                Event::OrderResult{sequence,result}=>{
                    let site=self.sites.remove(sequence);
                    if *result!=CommandResult::Accepted {
                        if let Some(p)=site {self.avoid.push(p)}
                        self.rejects+=1;
                        if self.rejects<=5 {eprintln!("{} refused {:?} {:?}",now,result,site)}
                    }
                }
                Event::BuildingDestroyed{id,..}=>{self.towns.remove(id);}
                _=>{}
            }
        }
        let buildings=w.my_buildings(None);
        let tc=buildings.iter().find(|b|b.kind()==TownCenter&&b.complete());
        if let Some(b)=tc {self.home=Some(b.center())}
        let Some(home)=self.home else{return};
        let enemies=w.visible_enemies();
        let army:Vec<_>=w.my_units(None).into_iter().filter(|u|u.is_military()).collect();
        let rams=army.iter().filter(|u|ram(u)).count();
        let mut v=w.my_units(Some(U::Villager));
        let near=enemies.iter().filter(|u|u.is_military()&&d(u.tile(),home)<121).count();
        if let Some(tc)=tc {
            if near>0 {
                self.shelter=now+7;
                if now%3==0 {
                    v.sort_by_key(|u|d(u.tile(),home));
                    for u in v.iter().filter(|u|d(u.tile(),home)<100).take((near*3+2).min(9).saturating_sub(tc.garrison().len())) {
                        o.send(Order::Garrison{unit:u.id(),building:tc.id()});
                    }
                }
            } else if now>=self.shelter {
                for g in tc.garrison().iter().filter(|g|g.kind==U::Villager).take(8){
                    o.send(Order::Ungarrison{building:tc.id(),unit:Some(g.id)});
                }
            }
        }
        let dark=e.age()==Age::Dark;
        let castle=matches!(e.age(),Age::Castle|Age::Imperial);
        let s=e.stockpile();
        let count=|k|buildings.iter().filter(|b|b.kind()==k).count();
        let done=|k|buildings.iter().any(|b|b.kind()==k&&b.complete());
        let idle=|k|buildings.iter().find(|b|b.kind()==k&&b.idle()).map(Building::id);
        let mix=if dark {[69,31,0,0]} else if !castle {[55,24,21,0]} else {[39,28,33,0]};
        if let Some(g)=tc.and_then(|b|b.garrison().iter().find(|g|g.kind==U::Steward)){
            if self.mix!=Some(mix)||now%90==1 {
                self.mix=Some(mix);
                o.send(Order::StewardSettings{unit:g.id,weights:mix,cap:100,training:false});
            }
        }
        // Use actual jobs for quotas. A full gold store does no good if
        // all the lumberjacks were pulled away to sow replacement farms.
        if now>=self.work {
            self.work=now+6;
            let jobs=|r|v.iter().filter(|u|u.state.gathering==Some(r)).count();
            let lumber=jobs(ResourceKind::Wood);
            let miners=jobs(ResourceKind::Gold);
            let wood_goal=if s.wood>600 {0} else if dark {v.len()*24/100} else {v.len()*(if castle{34}else{23})/100};
            let gold_goal=if dark || s.gold>650 {0} else {v.len()*(if castle{34}else{22})/100};
            let (kind,need)=if wood_goal>lumber {
                (ResourceKind::Wood,wood_goal-lumber)
            } else if gold_goal>miners {
                (ResourceKind::Gold,gold_goal-miners)
            } else {(ResourceKind::Food,v.iter().filter(|u|u.idle()).count())};
            if need>0 {
                let mut nodes=w.resources_in(Some(kind),TileRect::from_xywh(home.x-32,home.y-32,65,65));
                nodes.sort_by_key(|t|d(t.tile,home));
                let n=nodes.len().min(if kind==ResourceKind::Wood{10}else{3});
                if n>0 {
                    let mut crew:Vec<_>=v.iter().filter(|u|u.idle() || (u.state.carried.is_none()
                        && u.state.task==UnitTask::Gathering && u.state.gathering!=Some(kind)
                        && match u.state.gathering {
                            Some(ResourceKind::Wood)=>lumber>wood_goal+1,
                            Some(ResourceKind::Gold)=>miners>gold_goal+1,
                            Some(ResourceKind::Food)=>s.food>130,
                            _=>true,
                        })).collect();
                    crew.sort_by_key(|u|(!u.idle(),d(u.tile(),nodes[0].tile)));
                    for (i,u) in crew.iter().take(need.min(3)).enumerate(){
                        o.send(Order::Gather{unit:u.id(),resource:nodes[(now as usize/6+i)%n].id});
                    }
                }
            }
        }
        let dark_req=[Barracks,Mill,LumberCamp,MiningCamp].iter().filter(|&&k|done(k)).count()>=2;
        let pop=v.len()+tc.map_or(0,|b|b.garrison().iter().filter(|g|g.kind==U::Villager).count());
        let age=if dark && dark_req && v.len()>=14 {Some(T::FeudalAge)}
            else if !dark&&!castle&&done(Blacksmith)&&done(ArcheryRange)&&pop>=21 {Some(T::CastleAge)}
            else {None};
        if let Some(building)=idle(TownCenter) {
            if !e.has_researched(T::Loom) && s.gold>=50 && v.len()>=6 {
                o.send(Order::Research{building,tech:T::Loom});
            } else if let Some(tech)=age.filter(|&t|e.can_afford(rules::tech_cost(t))) {
                o.send(Order::Research{building,tech});
            } else if e.free_population()>0 && s.food>=50 && (!castle || s.food>=230 || pop<32) && v.len()<83 &&
                (age.is_none() || (v.len()<if dark{16}else{22} && s.food<if dark{300}else{550})) {
                o.send(Order::Train{building,kind:U::Villager});
            }
        }
        let plan=if now<60 && count(LumberCamp)==0 {Some(LumberCamp)}
            else if count(Barracks)==0 && (v.len()>=9||!dark) {Some(Barracks)}
            else if dark && !dark_req && v.len()>=13 && count(Mill)==0 {Some(Mill)}
            else if dark {None}
            else if done(Barracks)&&count(ArcheryRange)==0 {Some(ArcheryRange)}
            else if count(Blacksmith)==0 {Some(Blacksmith)}
            else if castle && done(Blacksmith)&&count(SiegeWorkshop)==0 {Some(SiegeWorkshop)}
            else if count(Market)==0 && done(Mill) {Some(Market)}
            else if done(Barracks)&&count(ArcheryRange)<if castle{6}else{2} {Some(ArcheryRange)}
            else if castle && count(Market)==0 {Some(Market)}
            else if castle && count(University)==0 && rams>=2 {Some(University)}
            else {None};
        if let Some(kind)=plan && now>=self.next_build && e.can_afford(rules::building_cost(kind)) && !v.is_empty(){
            self.next_build=now+3;
            if self.avoid.len()>80 {self.avoid.clear()}
            let anchor=if kind==LumberCamp {
                w.nearest_resource(ResourceKind::Wood,home).map_or(home,|n|n.tile)
            }else{home};
            if let Some(origin)=w.find_build_site(kind,anchor,20,1,&self.avoid).or_else(||w.find_build_site(kind,home,60,0,&self.avoid)){
                v.sort_by_key(|u|(u.state.task==UnitTask::Building,d(u.tile(),origin)));
                let builders=v.iter().take(if kind==LumberCamp{1}else{3}).map(Unit::id).collect();
                self.sites.insert(o.send(Order::Build{builders,kind,origin}),origin);
            }
        }
        // Convert persistent surpluses without spending the siege reserve.
        if now%4==0 && let Some(building)=idle(Market) {
            let prices=e.market_prices();
            if s.gold<450 && s.stone>=100 {
                o.send(Order::MarketSell{building,resource:TradeResource::Stone});
            } else if s.gold<180 && s.food>1100 {
                o.send(Order::MarketSell{building,resource:TradeResource::Food});
            } else if s.gold<450 && s.wood>450 {
                o.send(Order::MarketSell{building,resource:TradeResource::Wood});
            } else if (s.food<100 || (!castle && s.food<800)) && s.gold>200+rules::market_quote(prices.food,true) {
                o.send(Order::MarketBuy{building,resource:TradeResource::Food});
            } else if s.wood<200 && s.gold>380+rules::market_quote(prices.wood,true) {
                o.send(Order::MarketBuy{building,resource:TradeResource::Wood});
            }
        }
        let mut busy=None;
        let mut techs=vec![];
        if castle {
            techs.extend([(ArcheryRange,T::Crossbowman),(Blacksmith,T::Fletching),(Blacksmith,T::BodkinArrow),
                (Blacksmith,T::PaddedArcherArmor),(Blacksmith,T::LeatherArcherArmor),(LumberCamp,T::DoubleBitAxe),
                (MiningCamp,T::GoldMining),(Mill,T::HorseCollar),(LumberCamp,T::BowSaw),(MiningCamp,T::GoldShaftMining),(University,T::Ballistics)]);
        } else if !dark && (army.len()>=5 || near>0) {techs.push((Blacksmith,T::Fletching))}
        for (k,tech) in techs {
            if !e.has_researched(tech) && !buildings.iter().any(|b|b.state.production_queue.iter()
                .any(|q|q.kind==ProductionKind::Technology(tech))) && e.can_afford(rules::tech_cost(tech)) && let Some(building)=idle(k) {
                o.send(Order::Research{building,tech});
                busy=Some(building);
                break
            }
        }
        let mut wood=s.wood;
        let mut gold=s.gold;
        let want_ram=castle && rams<3+army.len()/40;
        if want_ram && let Some(building)=idle(SiegeWorkshop) && wood>=160 && gold>=75 {
            o.send(Order::Train{building,kind:U::BatteringRam});
            wood-=160;
            gold-=75;
        }
        let save_wood=if want_ram&&rams<2 {200} else if plan.is_some() && army.len()>=7 {175} else {0};
        let save_gold=if !castle && army.len()>=6 && near==0 {200} else if castle&&!e.has_researched(T::Crossbowman){100}else{0};
        let bow=if e.has_researched(T::Crossbowman){U::Crossbowman}else{U::Archer};
        for b in buildings.iter().filter(|b|b.kind()==ArcheryRange&&b.idle()&&Some(b.id())!=busy).take(6){
            if wood>=25+save_wood && gold>=45+save_gold && e.free_population()>0 && army.len()<120 {
                o.send(Order::Train{building:b.id(),kind:bow});
                wood-=25; gold-=45;
            }
        }
        for u in w.idle_units(Some(U::Scout)).iter().filter(|u|!u.state.auto_scout).take(2){
            o.send(Order::AutoScout{unit:u.id(),enabled:true});
        }
        if now>=self.last_log+180 {
            self.last_log=now;
            eprintln!("{} {:?} {:?} v{} army{} r{} ranges{} pos{:?} goal{:?} known{} refused{}",now,e.age(),s,v.len(),army.len(),rams,count(ArcheryRange),if army.is_empty(){home}else{center(&army)},self.destination,self.towns.len(),self.rejects);
        }
        self.fight(w,o,&army,&enemies,home,castle);
    }
}

impl Hedge {
    fn fight(&mut self,w:&World,o:&mut Orders,a:&[Unit],foes:&[Unit],home:P,castle:bool){
        let now=w.seconds();
        let seen=w.known_enemy_buildings();
        for b in &seen {
            if priority(b.kind())<9 || matches!(b.kind(),Mill|MiningCamp|LumberCamp) {
                self.towns.insert(b.id(),(b.owner(),b.kind(),b.center()));
            }
        }
        if a.is_empty(){self.marching=false;o.focus_view(None);return}
        let mid=center(a);
        if self.marching {o.focus_view(Some(mid))} else {o.focus_view(None)}
        let mass=a.iter().filter(|u|d(u.tile(),mid)<400&&!ram(u)).count();
        let siege=a.iter().any(|u|ram(u)&&d(u.tile(),mid)<400);
        let danger:usize=foes.iter().filter(|f|f.is_military()&&d(f.tile(),mid)<900)
            .map(|f|if f.kind()==U::Knight{3}else{1}).sum();
        if !self.marching && castle && (mass>=19&&siege||mass>=38) && mass*3>danger*4 {
            self.marching=true;
            self.next_move=0;
        }
        if self.marching && (a.len()<8||mass.max(a.len()/2)*5<danger*4) {
            self.marching=false;
            self.next_move=0;
        }
        // A forgotten barracks can survive a whole war. Revisit uncertain
        // sites, but rotate away from an approach which makes no progress.
        self.cooldown.retain(|_,until|*until>now);
        let target=self.towns.iter().filter(|(id,_)|!self.cooldown.contains_key(*id))
            .min_by_key(|(_, (owner,k,p))|{
                i64::from(Some(*owner)!=self.victim)*1000000+priority(*k)*3000+d(*p,mid)
            }).map(|(&id,&(owner,_,p))|(id,owner,p));
        let mut building=None;
        let alarm=foes.iter().filter(|f|f.is_military() && d(f.tile(),home)<324).min_by_key(|f|d(f.tile(),home));
        let goal=if self.marching {
            let quarry=foes.iter().filter(|f|Some(f.owner())==self.victim && d(f.tile(),mid)<900)
                .min_by_key(|f|d(f.tile(),mid));
            if let Some(f)=quarry && target.is_none_or(|(_,owner,_)|Some(owner)!=self.victim) {
                f.tile()
            } else if let Some((id,owner,p))=target {
                self.victim=Some(owner);
                if seen.iter().any(|b|b.id()==id&&b.visible){building=Some(id)}
                let distance=d(mid,p);
                if self.mark!=Some(id) || distance+25<self.best {
                    self.mark=Some(id);
                    self.best=distance;
                    self.progress=now;
                } else if now>self.progress+100 || (distance<16 && building.is_none() && now>self.progress+10) {
                    self.cooldown.insert(id,now+160);
                    self.mark=None;
                }
                p
            } else if let Some(f)=foes.iter().min_by_key(|f|d(f.tile(),mid)) {f.tile()}
            else {
                let (x,y)=w.map_size();
                if now%480<360 {P::new(x-1-home.x,y-1-home.y)}
                else {P::new((now/480*73%x as u64) as i32,(now/480*113%y as u64) as i32)}
            }
        } else if let Some(f)=alarm.filter(|_|mass>=5 && mass*2>=danger) {f.tile()} else {home};
        let change=self.destination!=Some(goal);
        self.destination=Some(goal);
        // Assign enough shots for a kill before starting another volley.
        let mut shots=vec![0u32;foes.len()];
        let mut sent=0;
        // Only muster the rear echelon around itself. A formation containing
        // new recruits and veterans would send both towards the midpoint.
        let mut moving=vec![];
        let mut join=vec![];
        for u in a {
            let pos=u.tile();
            let range=if castle{8}else{6};
            let enemy=if ram(u){None}else{
                foes.iter().enumerate().filter(|(_,f)|d(f.tile(),pos)<=range*range)
                    .min_by_key(|(i,f)|(!f.is_military(),shots[*i]>=u32::from(f.state.hp),d(f.tile(),pos)))
                    .map(|(i,f)|{shots[i]+=if castle{6}else{4}; f.id()})
            };
            if let Some(target)=enemy.or(building.filter(|_|d(pos,goal)<324)) {
                if u.state.attack_target!=Some(target)&&sent<12 && (u.state.attack_target.is_none() || now%3==0) {
                    o.send(Order::Attack{unit:u.id(),target});
                    sent+=1;
                }
            } else if d(pos,mid)>625 && self.marching {
                if now%12==0 {join.push(u.id())}
            } else if d(pos,goal)>if self.marching || alarm.is_some(){16}else{36} && (change||now>=self.next_move|| (u.idle() && now%5==0)) {
                moving.push(u.id());
            }
        }
        if change||now>=self.next_move {self.next_move=now+28}
        for (group,to) in [(moving,goal),(join,mid)] {
            for units in group.chunks(60).take(4) {
                o.send(Order::FormationMove{units:units.to_vec(),formation:Formation::Box,to,queued:false,attack_move:false});
            }
        }
    }
}
