//! Conversions turn gold into mobile defence. Use a single choice of
//! frontline for a group of monks, but assign each its own enemy.
//! The closest monk to danger, or the one with the least choice, casts
//! first. Estimate recovery from a new friendly appearing at the mark.
use super::{Ai,View,Out,NONE,TECH,GOAL,near,gap,fort,key,toward};
use aoe_sdk::{Age,BuildingKind as B,EntityId,Order,TileCoord,Unit,UnitKind as U,Tech,distance_squared};
use std::collections::{BTreeMap,BTreeSet};
use std::cmp::Reverse;

#[derive(Default)]
pub struct Chapter {
    prior:BTreeMap<EntityId,Cast>,
    next:BTreeMap<EntityId,u64>,
    sent:BTreeMap<EntityId,(TileCoord,u64)>,
    pub lead:Option<(TileCoord,u64)>,
    pub taken:u32,
    orders:u32,
    last_contact:u64,
    pub hostile:u64,
    pub mob:u64,
    pub project:Option<(Tech,u64)>,
    rest_until:u64,
    fund:u32,
    cursor:usize,
}
impl Chapter {
    pub fn seeking(&self,id:EntityId)->bool {
        self.prior.values().any(|c|c.target==id)
    }
}
#[derive(Clone, Copy)]
struct Cast {
    target:EntityId,
    tile:TileCoord,
    kind:Option<U>,
    time:u64,
}

fn price(e:&Unit,redeem:bool,atonement:bool)->i32 {
    let base=match e.kind(){
        U::Monk=>if atonement {760}else{return 0},
        U::Villager=>72,
        U::TradeCart=>58,
        U::Captain=>return 0,
        U::Scout=>71,
        U::Knight|U::Cavalier|U::Paladin=>163,
        U::Spearman|U::Pikeman|U::Halberdier=>73,
        U::Scorpion|U::HeavyScorpion|U::Mangonel|U::Onager|U::SiegeOnager|
        U::BatteringRam|U::CappedRam|U::SiegeRam|U::Trebuchet|U::TrebuchetUnpacked|
        U::BombardCannon|U::Petard=>if redeem {228}else{return 0},
        _ if e.is_military()=>117,
        _=>return 0,
    };
    base + i32::from(e.state.hp.min(290))/2 + (35.*e.health()) as i32
}
fn square(a:&Unit,b:&Unit)->i64 {
    let x=i64::from(a.position().x)-i64::from(b.position().x);
    let y=i64::from(a.position().y)-i64::from(b.position().y);
    (x*x+y*y)/1024
}
fn reserve(used:&mut BTreeSet<EntityId>,c:Cast,me:EntityId,o:&mut Out<'_>,ai:&mut Ai) {
    used.insert(c.target);
    ai.chapter.prior.insert(me,c);
    ai.chapter.orders+=1;
    ai.send(o,Order::Attack{unit:me,target:c.target},"convert",NONE,0);
}

impl Ai {
    /// A monastery counts towards the next age. A second one lets us
    /// research range and recovery together under pressure.
    pub fn chapels(&mut self,v:&View<'_>,o:&mut Out<'_>,pressed:bool) {
        let n=v.count;
        if !v.castle() || !v.can(B::Monastery) || n<26 {return;}
        let s=v.eco.stockpile();
        let r=v.eco.state.recent_deliveries;
        let done=v.done(B::Monastery);
        if self.land.pending.iter().any(|(b,_)|*b==B::Monastery) || done!=v.total(B::Monastery) || (done!=0 && self.lumber_short(v) && s.wood<240 &&
            (done>=3 || self.chapter.hostile+140<=v.now || r[2]<225)){return;}
        let close=self.war.front().is_some_and(|p|near(p,v.home,133));
        let active=self.chapter.last_contact+120>v.now;
        let need=if done==0 {
            (v.towns.len()>=2 || pressed || v.now>=1580) && (close || n>=38 || pressed)
        }else if done==1 {
            (n>=50 && (s.gold>195 || r[2]>176)) ||
                (active || pressed || close) && r[2]>178 && n>=40
        }else{
            n>=72 && (v.studying(Tech::ImperialAge)||v.age==Age::Imperial ||
                active && r[2]>=248 && done<4) &&
                done<(1+n/35+usize::from(active)*2).min(17) &&
                (r[2]>done as u64*96+73 || s.gold>=510 || (active && s.wood>730))
        };
        if need {
            let from=self.war.front().unwrap_or(v.home);
            let mut towns=v.towns.clone();
            towns.sort_unstable_by_key(|t|(distance_squared(*t,from),*t));
            let base=towns.get(done%towns.len().clamp(1,4)).copied().unwrap_or(v.home);
            let aim=if !pressed && !near(base,from,25){toward(base,from,9)}else{base};
            self.build(v,o,B::Monastery,aim,18,3);
        }
    }

    /// One converted Monk can immediately take another. A monastery
    /// working full time also doubles its impact with Illumination.
    /// Fund these from gold only, releasing a stalled pledge.
    pub fn council(&mut self,v:&View<'_>,o:&mut Out<'_>)->u32 {
        let n=v.monks.len();
        let now=v.now;
        let rate=v.eco.state.recent_deliveries[2].min(20000) as u32;
        let active=now<self.chapter.last_contact+170;
        let enemy=now<self.chapter.hostile+190;
        let contest=now<self.chapter.mob+180;
        if let Some((_,started))=self.chapter.project && (now>=started+264 ||
            now>=started+68 && rate<45 && !contest) {
            self.chapter.project=None;
            self.chapter.rest_until=now+95;
        }
        if n<3 || self.chapter.rest_until>now || v.done(B::Monastery)==0 {
            self.chapter.project=None;
            return 0;
        }
        let options=[
            (Tech::Atonement,enemy && (contest || n>=7 || active),if contest{5}else{3}),
            (Tech::Illumination,n>=7 && (active || n>=11),if active{4}else{2}),
            (Tech::BlockPrinting,n>=10 && (active || n>=18),if contest{4}else{2}),
            (Tech::Sanctity,n>=10 && (active || n>=16),2),
            (Tech::Redemption,n>=16 && active && v.men.len()>=25,2),
        ];
        for (tech,want,minutes) in options {
            let committed=self.chapter.project.is_some_and(|(t,_)|t==tech);
            if !want && !committed {continue;}
            let Some(building)=self.desk(v,tech,2) else {continue};
            let cost=v.tech_cost(tech);
            let short=cost.gold.saturating_sub(o.bank.gold);
            if !committed && (short>rate*minutes || v.men.len()<10 && n<6 ||
                self.treeless(v) && !contest && short>rate ||
                !contest && v.count<58 && short>rate) {continue;}
            if o.pay(cost) {
                self.send(o,Order::Research{building,tech},"council",TECH,tech as u64);
                o.busy.insert(building);
                self.chapter.project=None;
                self.chapter.rest_until=now+if tech==Tech::Atonement {18} else {40};
            }else{
                if !committed {
                    self.chapter.project=Some((tech,now));
                    self.chapter.fund=o.bank.gold;
                }
                // Dedicate most new receipts. Let some through to buy
                // reinforcements while waiting for an expensive technology.
                let saved=self.chapter.fund.min(o.bank.gold);
                let priority=contest && tech==Tech::Atonement || short<=rate/3;
                let fraction=if priority {100} else if self.war.danger()>7. {67}else{84};
                self.chapter.fund=saved+(o.bank.gold-saved).min(cost.gold)*fraction/100;
                o.bank.gold-=self.chapter.fund;
            }
            return cost.gold;
        }
        self.chapter.project=None;
        0
    }

    pub fn monks(&mut self,v:&View<'_>,o:&mut Out<'_>,reserve:bool) {
        if v.done(B::Monastery)==0 || o.sent>55 {return;}
        let m=v.monks.len();
        let n=v.count;
        let rate=v.eco.state.recent_deliveries[2] as usize;
        let gold=o.bank.gold;
        let imp=v.age==Age::Imperial || v.studying(Tech::ImperialAge);
        let rich=rate>n*5 || gold>650;
        let enemy_monks=self.chapter.hostile+200>v.now;
        let active=self.chapter.last_contact+110>v.now;
        let urgent=self.war.danger()>3.;
        let crew=v.men.len();
        let size=if enemy_monks && active {
            12+crew/2+n.min(350)/12
        }else if imp {
            12+crew/if rich||active {2} else {4}
        }else if n<53 {if urgent || active {8} else {5}}
        else if active || rich {17+n.min(220)/22} else {10};
        let goal=size.min(122);
        let mut planned=m;
        let mut places=Vec::new();
        for b in v.b.iter().filter(|b|b.kind()==B::Monastery && b.complete()){
            planned+=b.state.queued_units().filter(|u|*u==U::Monk).count();
            if b.idle(){places.push(b);}
        }
        if places.is_empty(){return;}
        let aim=self.war.front().unwrap_or(v.home);
        places.sort_unstable_by_key(|b|(distance_squared(aim,b.center()),b.id()));
        if !reserve && !urgent && gold>730 {
            for tech in [Tech::Fervor,Tech::Heresy] {
                if tech==Tech::Heresy && (!enemy_monks || crew<65) {continue;}
                let Some(building)=self.desk(v,tech,0) else {continue};
                let cost=v.tech_cost(tech);
                if gold>=cost.gold+345 && o.pay(cost) {
                    self.send(o,Order::Research{building,tech},"clergy",TECH,tech as u64);
                    o.busy.insert(building);
                    break;
                }
            }
        }
        if v.eco.state.food_upkeep_shortage || !v.options(B::Monastery).contains(&U::Monk){return;}
        let cost=v.unit_cost(U::Monk);
        let mut room=v.eco.free_population();
        // Keep one production slot funded on an active front. At low
        // stocks uninterrupted sword queues can spend every delivery
        // before there are 100 pieces of gold in the treasury.
        let replace = imp && active && !reserve && crew>=22 && rate>=165
            && planned<(5+crew/6).min(47) && planned<goal && room>0
            && (v.eco.has_researched(Tech::Champion) || crew>=42)
            && (!self.treeless(v) || o.bank.wood>120);
        let guard=if urgent || replace || active && m<8 {0} else if reserve {180}
            else if m<4 || (active||rich) && m<9 {10}
            else if !imp && n>=52 && m>=8 && !active {180}
            else if rich || active {55} else {115};
        for b in places{
            if room==0 || planned>=goal {break;}
            if o.bank.gold<guard+cost.gold {
                if replace && planned==m && v.now%38<22 {o.save(cost);}
                break;
            }
            if !o.busy.contains(&b.id()) && o.pay(cost){
                self.send(o,Order::Train{building:b.id(),kind:U::Monk},"monk",NONE,0);
                room-=1;
                planned+=1;
            }
        }
    }
    fn resolve_casts(&mut self,v:&View<'_>)->BTreeSet<EntityId> {
        let mut busy=BTreeSet::new();
        let ch=&mut self.chapter;
        let rest=if v.eco.has_researched(Tech::Illumination){31}else{62};
        for (id,c) in std::mem::take(&mut ch.prior) {
            let Some(u)=v.w.unit(id).filter(|u|u.mine && u.alive()) else{continue};
            let still=if c.kind.is_some(){
                v.w.unit(c.target).is_some_and(|u|u.alive() && !u.mine)
            }else{v.w.building(c.target).is_some_and(|b|!b.mine)};
            if still && u.state.attack_target==Some(c.target) && v.now<=c.time+6{
                busy.insert(c.target);
                ch.prior.insert(id,c);
                continue;
            }
            if !still {
                let hit=match c.kind {
                    None=>v.b.iter().any(|b|near(b.center(),c.tile,1)),
                    Some(k)=>v.w.own_units(Some(k)).any(|u|near(u.tile(),c.tile,4)),
                };
                if hit {
                    ch.taken+=1;
                    // Converted men are replaced by new units. Forget
                    // the earlier identity in estimates of enemy power.
                    self.war.dead(c.target);
                }
                ch.next.insert(id,v.now+if hit {rest-1}else{4});
            }
        }
        busy
    }

    /// The front is a group of soldiers in contact, an endangered town
    /// or, before the first battle, the side of the nearest work camp
    /// facing us. Follow the soldiers most likely to see convertible units.
    fn fronts(&mut self,v:&View<'_>)->Vec<(TileCoord,i32)> {
        let mut cells=BTreeMap::new();
        for u in &v.men {
            let t=u.tile();
            let e=cells.entry((t.x/12,t.y/12)).or_insert((0,0,0,0));
            e.0+=t.x;
            e.1+=t.y;
            e.2+=1;
            if u.state.attack_target.is_some() {e.3+=1;}
        }
        let mut out=Vec::new();
        for (_, (x,y,n,f)) in cells {
            if n<4 && f==0 {continue;}
            let p=TileCoord::new(x/n,y/n);
            let attack=f>0;
            let home=v.hold(p);
            let t=if attack && !near(home,p,7){toward(p,home,4)}else{p};
            out.push((t,n.min(24)+f.min(6)*4+if attack{24}else{0}));
        }
        if let Some((at,_))=self.watch.alarm {out.push((at,83));}
        if let Some(target)=self.raid.focus && !near(v.home,target,34) {
            out.push((toward(target,v.home,6),46));
        }
        if v.now<2400 && self.chapter.lead.is_none_or(|(_,t)|v.now>=t) && self.due("mission",v.now,12) {
            let mut workplaces=Vec::new();
            for k in self.known.values() {
                if !matches!(k.kind,B::LumberCamp|B::MiningCamp|B::Mill|B::Farm) {continue;}
                let at=k.at();
                let home=v.hold(at);
                let d=gap(at,home) as i32;
                if !(19..=142).contains(&d){continue;}
                let p=toward(at,home,7);
                if self.covered(p,10) || self.losses.iter().any(|(_,t)|near(*t,p,12)){continue;}
                let workers=v.foes.iter().filter(|e|e.kind()==U::Villager && near(e.tile(),at,9)).take(5).count();
                workplaces.push((d-12*workers as i32,p));
            }
            self.chapter.lead=workplaces.into_iter().min().map(|(_,p)|(p,v.now+60));
        }
        if let Some((p,_))=self.chapter.lead && v.now<2400 && self.war.danger()<2. {out.push((p,78));}
        if out.len()>60 {
            out.sort_unstable_by_key(|(t,p)|(Reverse(*p),*t));
            out.truncate(60);
        }
        out
    }
    pub fn convert(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        let clergy=v.foes.iter().filter(|e|e.kind()==U::Monk).take(3).count();
        if clergy>0 {self.chapter.hostile=v.now;}
        if clergy>=3 {self.chapter.mob=v.now;}
        if v.monks.is_empty(){return;}
        let now=v.now;
        let mut used=self.resolve_casts(v);
        let away=self.collect(v,o);
        let radius:i32=if v.eco.has_researched(Tech::BlockPrinting){12}else{9};
        let reach=i64::from(radius*radius)*1024;
        let has=v.eco.has_researched(Tech::Redemption);
        let can=v.eco.has_researched(Tech::Atonement);
        let mut rivals=BTreeMap::new();
        for e in &v.foes {
            let at=e.tile();
            let score=price(e,has,can);
            if score>0 || e.is_military(){
                rivals.entry((at.x/22,at.y/22)).or_insert_with(Vec::new).push((e,score));
            }
        }
        let sites:Vec<_>=if has {
            self.known.iter().filter_map(|(&id,k)|{
                let points=match k.kind{
                    B::SiegeWorkshop|B::Barracks|B::Stable|B::ArcheryRange=>150,
                    B::Keep|B::WatchTower|B::GuardTower=>245,
                    B::MiningCamp|B::LumberCamp|B::Mill=>73,
                    B::House=>64,
                    B::Blacksmith|B::Market|B::University=>48,
                    _=>return None,
                };
                if v.w.visibility(k.at())!=aoe_sdk::Visibility::Visible {return None;}
                let b=v.w.building(id).filter(|b|b.visible && !b.mine && b.complete())?;
                Some((id,b.center(),points))
            }).take(85).collect()
        }else{Vec::new()};
        let mut goals=self.fronts(v);
        if can && clergy>0 {
            for u in v.foes.iter().filter(|u|u.kind()==U::Monk).take(9) {
                let t=u.tile();
                goals.push((toward(t,v.hold(t),radius-2),93));
            }
        }
        let mut choices=Vec::new();
        let start=self.chapter.cursor%v.monks.len();
        self.chapter.cursor+=11;
        for u in v.monks.iter().cycle().skip(start).take(v.monks.len().min(128)) {
            let id=u.id();
            if away.contains(&id) || self.chapter.prior.contains_key(&id) {continue;}
            let at=u.tile();
            let ready=self.chapter.next.get(&id).is_none_or(|t|*t<=now);
            let mut list=Vec::new();
            let mut threat=None;
            let mut crowd=(0,0,0);
            let mut prey=None;
            for x in at.x/22-1..=at.x/22+1 {
                for y in at.y/22-1..=at.y/22+1 {
                    let Some(cell)=rivals.get(&(x,y)) else {continue};
                    for &(e,weight) in cell {
                        let d=square(u,e);
                        if !matches!(e.kind(),U::Villager|U::TradeCart) && d<110*1024 {
                            if threat.is_none_or(|(p,_)|d<p) {threat=Some((d,e.tile()));}
                            let mass=if d<26*1024 {3} else {1};
                            crowd.0+=e.tile().x*mass;
                            crowd.1+=e.tile().y*mass;
                            crowd.2+=mass;
                        }
                        if !ready || weight==0 || used.contains(&e.id()){continue;}
                        if d>reach && !(can && e.kind()==U::Monk && d<reach+30*1024) {
                            if d<375*1024 {
                                let approach=d-if e.kind()==U::Monk {300*1024} else {0};
                                if prey.is_none_or(|(f,_)|approach<f){prey=Some((approach,e.tile()));}
                            }
                        }else{
                            let score=weight+if e.state.attack_target==Some(id){92}else{0}
                                - if d>reach {180}else{0}
                                - (d/4500) as i32;
                            list.push((Reverse(score),e.id(),e.tile(),Some(e.kind())));
                        }
                    }
                }
            }
            if ready && threat.is_none_or(|(d,_)|d>16*1024) {
                for &(target,p,w) in &sites {
                    if near(p,at,radius) && !used.contains(&target){
                        list.push((Reverse(w),target,p,None));
                    }
                }
            }
            list.sort_unstable();
            if crowd.2>=4 {
                if let Some((_,e))=&mut threat {
                    e.x=(e.x+2*crowd.0/crowd.2)/3;
                    e.y=(e.y+2*crowd.1/crowd.2)/3;
                }
            }
            choices.push((u,list,threat,prey,ready));
        }
        choices.sort_by_key(|(u,list,threat,_,_)|
            (threat.is_none_or(|(d,_)|d>16*1024),list.len(),u.id()));
        let mut travel=Vec::new();
        for (u,list,threat,prey,ready) in choices {
            let id=u.id();
            let at=u.tile();
            if let Some((_,target,tile,kind))=list.into_iter().find(|p|!used.contains(&p.1)) {
                if o.sent>=72 {break;}
                reserve(&mut used,Cast{target,tile,kind,time:now},id,o,self);
                self.chapter.last_contact=now;
                continue;
            }
            let retreat=threat.is_some_and(|(d,_)|d<if ready {20*1024}
                else if clergy>0 {108*1024} else {70*1024});
            let home=v.hold(at);
            let dest=if retreat && let Some((d,e))=threat {
                if e==at || d<1400 {home}else{
                    let escape=toward(e,at,13);
                    if self.covered(escape,10) {home} else {escape}
                }
            }else if ready && let Some((_,e))=prey {
                let t=toward(e,at,radius-1);
                if self.covered(t,9) {home}else{t}
            }else if let Some((goal,w))=goals.iter_mut()
                .min_by_key(|(p,w)| (gap(at,*p) as i32-*w*2,*p)){
                *w-=if *w>=50 {6}else{3};
                *goal
            }else{home};
            // An unoccupied Monk heals wounded neighbours in a
            // four-tile radius. During recovery wait with the injured.
            if !retreat && !ready && u.idle() && v.men.iter().any(|m|
                m.health()<0.90 && near(m.tile(),at,4)) {continue;}
            if !retreat && near(at,dest,4){continue;}
            if retreat && !u.idle() && self.chapter.sent.get(&id)
                .is_some_and(|(p,t)|now<t+4 && near(dest,*p,4)) {continue;}
            if !retreat && !u.idle() && self.chapter.sent.get(&id)
                .is_some_and(|(p,t)|now<t+6 || near(dest,*p,6) && now<t+26){continue;}
            travel.push((!retreat,id,dest));
        }
        travel.sort_by_key(|r|r.0);
        for (_,unit,p) in travel.into_iter().take(13) {
            if o.sent>=64 {break;}
            let to=self.standable(v,p);
            self.chapter.sent.insert(unit,(p,now));
            self.send(o,Order::Move{unit,to},"position",GOAL,key(to));
        }
        if self.due("cast report",now,240) {
            eprintln!("{now}s monks {} of {} chapels, {} apparent conversions / {}, relics {}",v.monks.len(),
                v.done(B::Monastery),self.chapter.taken,self.chapter.orders,self.collection.stored);
            self.chapter.next.retain(|_,t|*t>now);
            self.chapter.sent.retain(|_,(_,t)|*t+45>now);
        }
    }
}
