use aoe_sdk::{*, program::{Player, Orders}, BuildingKind::*, UnitKind as U, Tech as T, TileCoord as P, distance_squared as d};
use std::collections::{BTreeMap,BTreeSet};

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
    hunt: u64,
    reseed: u64,
    attacks: BTreeMap<u64,EntityId>,
    swept: BTreeMap<P,u64>,
    search_leg: u64,
    search_goal: Option<P>,
    no_site: BTreeMap<BuildingKind,u64>,
}

fn ram(u:&Unit)->bool {u.kind()==U::BatteringRam}
fn build_site(w:&World,kind:BuildingKind,anchor:P,v:&[Unit],avoid:&mut Vec<P>)->Option<P>{
    let walker=v.iter().min_by_key(|u|d(u.tile(),anchor))?.tile();
    for (radius,gap) in [(20,1),(32,0),(60,0)] {
        for _ in 0..4 {
            let Some(at)=w.find_build_site(kind,anchor,radius,gap,avoid) else{break};
            let beside=[P::new(at.x-1,at.y),P::new(at.x+kind.side(),at.y),P::new(at.x,at.y-1),P::new(at.x,at.y+kind.depth())];
            if !w.land_known(walker)||beside.iter().any(|p|w.land_reachable(walker,*p)){return Some(at)}
            avoid.push(at);
        }
    }
    None
}
fn line_unit(w:&World,e:&aoe_sdk::Economy,b:BuildingKind,line:U)->Option<U>{
    let known:Vec<_>=e.researched().collect();
    let options=match w.civilisation(){
        Some(c)=>c.training_options(b,e.age(),&known),
        None=>rules::training_options(b,e.age(),&known),
    };
    options.into_iter().find(|k|rules::unit_profile(*k).line==line)
}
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
                    let attacked=self.attacks.remove(sequence);
                    if *result!=CommandResult::Accepted {
                        if let Some(p)=site {self.avoid.push(p)}
                        if let Some(id)=attacked {
                            self.cooldown.insert(id,now+if matches!(result,CommandResult::RejectedInvalidTarget|CommandResult::RejectedUnknownEntity){600}else{20});
                            if matches!(result,CommandResult::RejectedInvalidTarget|CommandResult::RejectedUnknownEntity){self.towns.remove(&id);}
                        }
                        self.rejects+=1;
                        if self.rejects<=5 {eprintln!("{} refused {:?} site{:?} attack{:?}",now,result,site,attacked)}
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
        let mix=if dark {[64,36,0,0]} else if !castle {[52,26,22,0]} else {[46,25,29,0]};
        let steward_seated=tc.is_some_and(|b|b.garrison().iter().any(|g|g.kind==U::Steward));
        if let Some(g)=tc.and_then(|b|b.garrison().iter().find(|g|g.kind==U::Steward)){
            if self.mix!=Some(mix)||now%90==1 {
                self.mix=Some(mix);
                o.send(Order::StewardSettings{unit:g.id,weights:mix,cap:100,training:false});
            }
        }
        // The seated Steward owns routine job allocation and replacement farms.
        // Manual quotas used to pull food workers onto wood and starve both ages.
        let mut reserved=BTreeSet::new();
        self.hunt(w,o,&v,home,now,&mut reserved);
        if now>=self.work && !steward_seated {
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
                    for (i,u) in crew.iter().filter(|u|!reserved.contains(&u.id())).take(need.min(3)).enumerate(){
                        o.send(Order::Gather{unit:u.id(),resource:nodes[(now as usize/6+i)%n].id});
                    }
                }
            }
        }
        let dark_req=[Barracks,Mill,LumberCamp,MiningCamp].iter().filter(|&&k|done(k)).count()>=2;
        let pop=v.len()+tc.map_or(0,|b|b.garrison().iter().filter(|g|g.kind==U::Villager).count());
        let age=if dark && dark_req && pop>=16 {Some(T::FeudalAge)}
            else if !dark&&!castle&&done(Blacksmith)&&done(ArcheryRange)&&done(Market)&&pop>=25&&army.len()>=8 {Some(T::CastleAge)}
            else if matches!(e.age(),Age::Castle)&&pop>=55&&army.len()>=40&&done(University) {Some(T::ImperialAge)}
            else {None};
        let saving_age=age.is_some();
        if let Some(building)=idle(TownCenter) {
            if let Some(tech)=age.filter(|&t|e.can_afford(rules::tech_cost(t))) {
                o.send(Order::Research{building,tech});
            } else if !saving_age && !e.has_researched(T::Loom) && s.gold>=50 && v.len()>=6 && s.food>250 {
                o.send(Order::Research{building,tech:T::Loom});
            } else if !saving_age && e.free_population()>0 && s.food>=50 && pop<if dark{22}else if castle{90}else{55} {
                o.send(Order::Train{building,kind:U::Villager});
            }
        }
        let house_pending=buildings.iter().any(|b|b.kind()==House&&!b.complete());
        let mut plan=if e.free_population()==0 && !house_pending {Some(House)}
            else if now<60 && count(LumberCamp)==0 {Some(LumberCamp)}
            else if count(Barracks)==0 && (v.len()>=9||!dark) {Some(Barracks)}
            else if dark && !dark_req && pop>=13 && count(Mill)==0 {Some(Mill)}
            else if dark && !dark_req && pop>=13 && count(MiningCamp)==0 {Some(MiningCamp)}
            else if dark {None}
            else if done(Barracks)&&count(Mill)==0 {Some(Mill)}
            else if done(Barracks)&&count(ArcheryRange)==0 {Some(ArcheryRange)}
            else if count(Market)==0 && done(Mill) {Some(Market)}
            else if count(Blacksmith)==0 {Some(Blacksmith)}
            else if !castle && done(Mill) && s.food<260 && count(Farm)<pop/3+1 && w.civilisation().is_none_or(|c|c.building_available(Farm)) {Some(Farm)}
            else if castle && done(Blacksmith)&&count(SiegeWorkshop)==0 {Some(SiegeWorkshop)}
            else if done(Barracks)&&count(ArcheryRange)<if castle{6}else{3} {Some(ArcheryRange)}
            else if castle && count(University)==0 && rams>=2 {Some(University)}
            else if castle && count(TownCenter)<2 && pop>=40 {Some(TownCenter)}
            else {None};
        if saving_age {plan=None;}
        if let Some(kind)=plan && self.no_site.get(&kind).is_some_and(|until|*until>now) {
            plan=[House,LumberCamp,Barracks,Mill,MiningCamp].into_iter().find(|alt|{
                *alt!=kind && !self.no_site.get(alt).is_some_and(|until|*until>now)
                    && (if *alt==House{e.free_population()==0&&!house_pending}else{count(*alt)==0})
            });
        }
        if let Some(kind)=plan && now>=self.next_build && e.can_afford(rules::building_cost(kind)) && !v.is_empty(){
            self.next_build=now+3;
            if self.avoid.len()>80 {self.avoid.clear()}
            let anchor=match kind {
                LumberCamp=>w.nearest_resource(ResourceKind::Wood,home).map_or(home,|n|n.tile),
                MiningCamp=>w.nearest_resource(ResourceKind::Gold,home).map_or(home,|n|n.tile),
                Mill=>w.nearest_resource(ResourceKind::Food,home).map_or(home,|n|n.tile),
                _=>home,
            };
            if let Some(origin)=build_site(w,kind,anchor,&v,&mut self.avoid).or_else(||build_site(w,kind,home,&v,&mut self.avoid)){
                v.sort_by_key(|u|(reserved.contains(&u.id()),u.state.task==UnitTask::Building,d(u.tile(),origin)));
                let builders:Vec<_>=v.iter().filter(|u|!reserved.contains(&u.id())).take(if kind==LumberCamp{1}else{3}).map(Unit::id).collect();
                reserved.extend(builders.iter().copied());
                if !builders.is_empty(){
                    self.no_site.remove(&kind);
                    self.sites.insert(o.send(Order::Build{builders,kind,origin}),origin);
                }
            } else {
                self.no_site.insert(kind,now+20);
                self.next_build=now+1;
            }
        }
        // Convert persistent surpluses without spending the siege reserve.
        if !dark && now>=self.reseed && s.wood>170 && let Some(mill)=buildings.iter().find(|b|b.kind()==Mill&&b.complete()&&b.state.farm_reseeds<3) {
            self.reseed=now+8;
            o.send(Order::FarmReseed{building:mill.id(),add:true});
        }
        if !saving_age && now%4==0 && let Some(building)=idle(Market) {
            let prices=e.market_prices();
            if s.gold<450 && s.stone>=100 {
                o.send(Order::MarketSell{building,resource:TradeResource::Stone});
            } else if s.gold<180 && s.food>1100 {
                o.send(Order::MarketSell{building,resource:TradeResource::Food});
            } else if s.gold<450 && s.wood>450 {
                o.send(Order::MarketSell{building,resource:TradeResource::Wood});
            } else if (s.food<if castle{500}else{800}) && s.gold>200+rules::market_quote(prices.food,true) {
                o.send(Order::MarketBuy{building,resource:TradeResource::Food});
            } else if s.wood<200 && s.gold>380+rules::market_quote(prices.wood,true) {
                o.send(Order::MarketBuy{building,resource:TradeResource::Wood});
            }
        }
        let mut busy=None;
        let mut techs=vec![];
        if !saving_age && castle {
            techs.extend([(ArcheryRange,T::Crossbowman),(Blacksmith,T::Fletching),(Blacksmith,T::BodkinArrow),
                (Blacksmith,T::PaddedArcherArmor),(Blacksmith,T::LeatherArcherArmor),(LumberCamp,T::DoubleBitAxe),
                (MiningCamp,T::GoldMining),(Mill,T::HorseCollar),(LumberCamp,T::BowSaw),(MiningCamp,T::GoldShaftMining),(University,T::Ballistics)]);
        } else if !saving_age && !dark && (army.len()>=5 || near>0) {techs.push((Blacksmith,T::Fletching))}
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
        if !saving_age && want_ram && s.food>=160 && let Some(building)=idle(SiegeWorkshop) && wood>=160 && gold>=75 {
            if let Some(kind)=line_unit(w,&e,SiegeWorkshop,U::BatteringRam){
                o.send(Order::Train{building,kind});
                wood-=160;
                gold-=75;
            }
        }
        let save_wood=if want_ram&&rams<2 {200}else{0};
        let save_gold=if castle&&!e.has_researched(T::Crossbowman){100}else{0};
        let bow=line_unit(w,&e,ArcheryRange,U::Archer);
        let food_short=s.food<70||e.state.food_upkeep_shortage;
        let army_cap=(20+pop*3).min(240);
        if !saving_age && !food_short {
            for b in buildings.iter().filter(|b|b.kind()==ArcheryRange&&b.idle()&&Some(b.id())!=busy).take(6){
                if let Some(kind)=bow && wood>=25+save_wood && gold>=45+save_gold && e.free_population()>0 && army.len()<army_cap {
                    o.send(Order::Train{building:b.id(),kind});
                    wood-=25; gold-=45;
                }
            }
            let archers=army.iter().filter(|u|rules::unit_profile(u.kind()).line==U::Archer).count();
            let screen=army.iter().filter(|u|matches!(rules::unit_profile(u.kind()).line,U::Militia|U::Spearman)).count();
            let riders=enemies.iter().filter(|u|rules::unit_counter_bonus(U::Spearman,u.kind())>5).count();
            let want_screen=(2+archers/3+riders).min(18);
            for b in buildings.iter().filter(|b|b.kind()==Barracks&&b.idle()&&!dark).take(2){
                if screen<want_screen && s.food>=100 && e.free_population()>0 {
                    let line=if riders>0{U::Spearman}else{U::Militia};
                    if let Some(kind)=line_unit(w,&e,Barracks,line){o.send(Order::Train{building:b.id(),kind});}
                }
            }
        }
        for u in w.idle_units(Some(U::Scout)).iter().filter(|u|!u.state.auto_scout).take(2){
            o.send(Order::AutoScout{unit:u.id(),enabled:true});
        }
        if now>=self.last_log+180 {
            self.last_log=now;
            eprintln!("{} {:?} {:?} v{} army{} r{} ranges{} pos{:?} goal{:?} known{} refused{}",now,e.age(),s,v.len(),army.len(),rams,count(ArcheryRange),if army.is_empty(){home}else{center(&army)},self.destination,self.towns.len(),self.rejects);
        }
        self.fight(w,o,&army,&enemies,home,castle,dark);
    }
}

impl Hedge {
    /// The Steward deliberately never hunts. Take the rich food beside the start
    /// with coordinated parties, then leave replacement farms to the Steward.
    fn hunt(&mut self,w:&World,o:&mut Orders,v:&[Unit],home:P,now:u64,reserved:&mut BTreeSet<EntityId>){
        if now<self.hunt{return}
        self.hunt=now+4;
        let me=w.me();
        let animals=w.animals();
        let mut prey:Vec<_>=animals.iter().filter(|a|{
            let at=a.position.tile_floor();
            matches!(a.kind,AnimalKind::Sheep|AnimalKind::Boar|AnimalKind::Deer)
                && a.food_remaining>0 && d(at,home)<24*24
                && (a.owner.is_none()||a.owner==me)
        }).collect();
        prey.sort_by_key(|a|((if a.hp==0{0}else{100})+d(a.position.tile_floor(),home),a.id));
        for a in prey {
            let want=match a.kind{AnimalKind::Boar if a.hp>0=>7,AnimalKind::Deer=>4,_=>6};
            let already=v.iter().filter(|u|u.state.hunt_target==Some(a.id)).count();
            if already>=want{continue}
            let need=want-already;
            let at=a.position.tile_floor();
            let mut hands:Vec<_>=v.iter().filter(|u|{
                !reserved.contains(&u.id()) && u.state.hunt_target.is_none()
                    && !matches!(u.state.task,UnitTask::Building|UnitTask::Seeding|UnitTask::Farming)
                    && u.state.carried.is_none_or(|c|c.amount<3)
                    && (u.idle()||u.state.gathering!=Some(ResourceKind::Wood))
            }).collect();
            hands.sort_by_key(|u|(!u.idle(),d(u.tile(),at)));
            // A boar must meet one group, not seven successive individual victims.
            if a.kind==AnimalKind::Boar && a.hp>0 && (already>0||hands.len()<need){continue}
            let units:Vec<_>=hands.iter().take(need).map(|u|u.id()).collect();
            if units.is_empty(){continue}
            reserved.extend(units.iter().copied());
            o.send(Order::Hunt{units,animal:a.id});
        }
    }

    fn unseen(&mut self,w:&World,from:P)->Option<P>{
        let (width,height)=w.map_size();
        let step=(width.max(height)/7).max(8);
        let mut spots=vec![];
        for y in (step/2..height).step_by(step as usize){
            for x in (step/2..width).step_by(step as usize){
                let at=P::new(x,y);
                let fog=match w.visibility(at){Visibility::Unexplored=>0,Visibility::Explored=>800,Visibility::Visible=>5000};
                let last=self.swept.get(&at).copied().unwrap_or(0);
                spots.push((fog+last+(d(at,from)/3) as u64,at));
            }
        }
        spots.sort();
        for (_,at) in spots.into_iter().take(10){
            self.swept.insert(at,w.seconds());
            if !w.land_known(from)||w.land_reachable(from,at){return Some(at)}
            if let Some(edge)=w.land_frontier(from,at){if d(edge,from)>16{return Some(edge)}}
        }
        None
    }

    fn fight(&mut self,w:&World,o:&mut Orders,a:&[Unit],foes:&[Unit],home:P,castle:bool,dark:bool){
        let now=w.seconds();
        let seen=w.known_enemy_buildings();
        for b in &seen {
            if priority(b.kind())<9 || matches!(b.kind(),Mill|MiningCamp|LumberCamp) {
                self.towns.insert(b.id(),(b.owner(),b.kind(),b.center()));
            }
        }
        if a.is_empty(){self.marching=false;o.focus_view(None);return}
        // If fog hides a ruin while we are standing on it, it is no longer a goal.
        self.towns.retain(|id,(_,_,p)|seen.iter().any(|b|b.id()==*id)||!a.iter().any(|u|d(u.tile(),*p)<20));
        let mid=center(a);
        let mass=a.iter().filter(|u|d(u.tile(),mid)<400&&!ram(u)).count();
        let siege=a.iter().any(|u|ram(u)&&d(u.tile(),mid)<400);
        let danger:usize=foes.iter().filter(|f|f.is_military()&&d(f.tile(),mid)<900)
            .map(|f|if f.kind()==U::Knight{3}else{1}).sum();
        let home_threat=foes.iter().filter(|f|f.is_military()&&d(f.tile(),home)<24*24).count();
        let ready=if dark{false}else if castle{(mass>=16&&siege)||mass>=34}else{mass>=9};
        if !self.marching && ready && (mass*3>danger*4||(castle&&siege&&mass>=16)) && home_threat<3 {
            self.marching=true;
            self.next_move=0;
        }
        if self.marching && (a.len()<5||mass.max(a.len()/2)*5<danger*4||(home_threat>=3&&d(mid,home)>30*30)) {
            self.marching=false;
            self.next_move=0;
        }
        // A forgotten barracks can survive a whole war. Revisit uncertain
        // sites, but rotate away from an approach which makes no progress.
        self.cooldown.retain(|_,until|*until>now);
        let target=self.towns.iter().filter(|(id,(owner,k,p))|{
            if self.cooldown.contains_key(*id){return false}
            let fortified=matches!(k,TownCenter|Castle|WatchTower|GuardTower|Keep);
            if fortified && (!castle||mass<if siege{16}else{34}){return false}
            if !castle && seen.iter().any(|b|Some(b.owner())==Some(*owner)&&matches!(b.kind(),TownCenter|Castle)&&d(b.center(),*p)<11*11){return false}
            true
        }).min_by_key(|(_, (owner,k,p))|{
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
            } else if let Some(f)=foes.iter().filter(|f|f.is_military()&&d(f.tile(),mid)<20*20).min_by_key(|f|d(f.tile(),mid)) {f.tile()}
            else {
                let leg=now/30;
                if self.search_leg!=leg||self.search_goal.is_none(){
                    self.search_leg=leg;
                    self.search_goal=self.unseen(w,mid);
                }
                self.search_goal.unwrap_or(mid)
            }
        } else if let Some(f)=alarm.filter(|_|mass>=5 && mass*2>=danger) {f.tile()} else {home};
        // The view window is the AI's memory: alternate the Scout and the army,
        // and look at a distant objective rather than only at our own feet.
        let scout=w.my_units(Some(U::Scout)).first().map(Unit::tile);
        let look=if now%20<8{scout.unwrap_or(if self.marching{goal}else{home})}else if self.marching{if d(mid,goal)>20*20{mid}else{goal}}else{home};
        o.focus_view(Some(look));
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
                    let sequence=o.send(Order::Attack{unit:u.id(),target});
                    self.attacks.insert(sequence,target);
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
