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
    cursor:usize,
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
        U::Monk=>if atonement {260}else{return 0},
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
        if self.land.pending.iter().any(|(b,_)|*b==B::Monastery) || done!=v.total(B::Monastery) || (done!=0 && self.lumber_short(v) && s.wood<310){return;}
        let close=self.war.front().is_some_and(|p|near(p,v.home,133));
        let active=self.chapter.last_contact+120>v.now;
        let need=if done==0 {
            (v.towns.len()>=2 || pressed || v.now>=1580) && (close || n>=38 || pressed)
        }else if done==1 {
            (n>=50 && (s.gold>225 || r[2]>225)) ||
                (active || pressed || close) && r[2]>178 && n>=40
        }else{
            n>=72 && (v.studying(Tech::ImperialAge)||v.age==Age::Imperial ||
                active && r[2]>=350 && done<4) &&
                done<(1+n/35+usize::from(active)*2).min(17) &&
                (r[2]>done as u64*105+140 || s.gold>=510 || (active && s.wood>730))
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
        let size=if imp {
            12+crew/if rich||active {2} else {4}
        }else if n<53 {if urgent || active {8} else {5}}
        else if active || rich {15} else {9};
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
        let studies=[
            (Tech::Illumination,m>=2),
            (Tech::BlockPrinting,m>=2),
            (Tech::Atonement,enemy_monks && m>=2),
            (Tech::Sanctity,m>=4 && (active||imp)),
            (Tech::Redemption,m>=6 && (active || rich) && (imp || gold>1080)),
            (Tech::Fervor,m>=5 && (imp || active && gold>420)),
            (Tech::Heresy,enemy_monks && crew>=60 && gold>1450),
        ];
        for (tech,want) in studies {
            if !want || reserve && !urgent {continue;}
            if let Some(building)=self.desk(v,tech,0) {
                let cost=v.tech_cost(tech);
                if o.pay(cost) {
                    self.send(o,Order::Research{building,tech},"clergy",TECH,tech as u64);
                    o.busy.insert(building);
                    break;
                }else if matches!(tech,Tech::BlockPrinting|Tech::Illumination) && rate>200 && !urgent {
                    o.save(cost);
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
        let guard=if urgent || replace {0} else if reserve {180}
            else if m<4 || (active||rich) && m<9 {10}
            else if !imp && n>=52 && m>=6 {295}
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
        if v.foes.iter().any(|e|e.kind()==U::Monk){self.chapter.hostile=v.now;}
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
            v.w.enemy_buildings().filter(|b|b.visible && b.complete()).filter_map(|b|{
                let points=match b.kind(){
                    B::SiegeWorkshop|B::Barracks|B::Stable|B::ArcheryRange=>150,
                    B::Keep|B::WatchTower|B::GuardTower=>245,
                    B::MiningCamp|B::LumberCamp|B::Mill=>73,
                    B::House=>64,
                    B::Blacksmith|B::Market|B::University=>48,
                    _=>return None,
                };
                Some((b.id(),b.center(),points))
            }).take(85).collect()
        }else{Vec::new()};
        let mut goals=self.fronts(v);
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
                        if d>reach {
                            if d<375*1024 && prey.is_none_or(|(f,_)|d<f) {prey=Some((d,e.tile()));}
                        }else{
                            let score=weight+if e.state.attack_target==Some(id){92}else{0}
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
            let retreat=threat.is_some_and(|(d,_)|d<if ready {20*1024}else{64*1024});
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
