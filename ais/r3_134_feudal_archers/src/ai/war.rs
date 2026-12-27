//! Economic raid cells and reload-aware archer micro. A small cell tithe workers and drop-offs;
//! the main host follows only when it can fight without walking into fort arrows.
use super::{centre, is_economic_site as economic, is_military_site as trainer, near, ranged, soldier, Sink};
use aoe_sdk::{Building, BuildingKind as B, EntityId, Event, Formation, Order, TileCoord, Unit, UnitKind as U, World, distance_squared as d2, rules};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct War {
    shots: BTreeMap<EntityId,u64>,
    evading: BTreeMap<EntityId,u64>,
    next_order: u64,
    next_raid: u64,
    target: Option<EntityId>,
    target_at: Option<TileCoord>,
    peak: usize,
    retreating_until: u64,
    pub steps: u32,
}
impl War { pub fn describe(&self)->String{format!("target {:?} peak {} steps {} evade {}",self.target_at,self.peak,self.steps,self.evading.len())} }

fn fort(k:B)->i32{match k{B::Castle=>13,B::TownCenter|B::WatchTower|B::GuardTower|B::Keep=>11,_=>0}}
fn covered(known:&BTreeMap<EntityId,(u16,B,TileCoord)>,at:TileCoord)->bool{known.values().any(|(_,k,c)|fort(*k)>0&&near(*c,at,fort(*k)))}
fn pos(u:&Unit)->(f64,f64){let p=u.position();(f64::from(p.x)/1024.0,f64::from(p.y)/1024.0)}
fn apart(a:(f64,f64),b:(f64,f64))->f64{((a.0-b.0).powi(2)+(a.1-b.1).powi(2)).sqrt()}

impl War {
    #[allow(clippy::too_many_arguments)]
    pub fn command(&mut self,w:&World,o:&mut dyn Sink,events:&[Event],home:TileCoord,army:&[Unit],known:&BTreeMap<EntityId,(u16,B,TileCoord)>,own:&[Building]){
        let now=w.tick();let hz=u64::from(w.tick_hz().max(1));
        for p in w.projectiles(){if let Some(from)=p.attacker{let at=self.shots.entry(from).or_insert(0);*at=(*at).max(p.launched.0);}}
        self.shots.retain(|_,at|now<*at+100);
        for event in events{if let Event::UnitDied{id,..}=*event{self.shots.remove(&id);self.evading.remove(&id);}}
        let enemies:Vec<Unit>=w.visible_enemies().into_iter().filter(|e|e.alive()&&(soldier(e.kind())||e.kind()==U::Villager)).collect();
        let bows:Vec<Unit>=army.iter().copied().filter(|u|ranged(u.kind())).collect();
        let blades:Vec<Unit>=army.iter().copied().filter(|u|!ranged(u.kind())&&!rules::unit_profile(u.kind()).siege).collect();
        let rams=army.len()-bows.len()-blades.len();
        let home_threat:Vec<Unit>=enemies.iter().copied().filter(|e|near(e.tile(),home,30)).collect();
        let alarmed=!home_threat.is_empty()||self.alarm_at(events,home,now,hz);
        if alarmed{self.retreating_until=now+12*hz;self.target=None;self.target_at=None;}
        if army.is_empty(){return;}

        // Kiting is done before campaign orders, so a march cannot cancel a life-saving step.
        self.kite(w,o,now,hz,home,&bows,&enemies,known);
        // FormationMove is a standing order. Refresh a campaign road only occasionally;
        // a home fight gets a faster response.
        if now<self.next_order&&!alarmed{return;}
        self.next_order=now+if alarmed{20}else{200};

        if alarmed {
            let visible:Vec<Unit>=army.iter().copied().filter(|u|near(u.tile(),home,150)).collect();
            if !visible.is_empty(){
                let threat=centre(&home_threat,home);
                let target=home_threat.iter().filter(|e|soldier(e.kind())).min_by_key(|e|d2(e.tile(),threat)).or_else(||home_threat.first());
                if let Some(target)=target{self.attack_groups(o,&visible,target.id());}
                else{self.march(o,&visible,threat,true);}
                o.focus(threat);
            }
            self.screen(o,&blades,&home_threat,home);
            return;
        }

        // Keep a real reserve rather than recalling an army that is already at home.
        let at=centre(army,home);
        let reserve=if bows.len()<20{bows.len()/4}else{(bows.len()/5).clamp(5,30)};
        let mut ordered=army.to_vec();ordered.sort_by_key(|u|(d2(u.tile(),home),u.id()));
        let split=reserve.min(ordered.len());let(home_guard,field)=ordered.split_at(split);
        let home_guard=home_guard.to_vec();let field=field.to_vec();
        let available=bows.len().saturating_sub(reserve);
        if available<6 {
            if !home_guard.is_empty(){self.march(o,&home_guard,home,true);}
            return;
        }

        // Choose one victim and stay on it. Economic buildings come before its Town Center.
        if self.target.is_none()||now>self.next_raid||self.target_at.is_none(){
            let candidate=known.iter().filter(|(id,(owner,k,c))|{
                if !economic(*k)&&!trainer(*k){return false;}
                if fort(*k)>=11&&rams<2{return false;}
                !covered(known,*c)||economic(*k)||rams>=2
            }).min_by_key(|(id,(owner,k,c))|{
                let priority=if economic(*k){0}else if matches!(k,B::Barracks|B::ArcheryRange|B::Stable|B::SiegeWorkshop){1}else{2};
                let defenders=enemies.iter().filter(|e|e.owner().0 as u16==*owner&&near(e.tile(),*c,28)).count();
                (priority,defenders*40,d2(*c,at)+d2(*c,home)/3,**id)
            }).map(|(id,(_,_,c))|(*id,*c));
            if let Some((id,c))=candidate{self.target=Some(id);self.target_at=Some(c);self.next_raid=now+45*hz;self.peak=army.len();}
            else if self.target_at.is_none(){
                let (width,height)=w.map_size();let c=TileCoord::new(width-1-home.x,height-1-home.y);self.target_at=Some(c);self.next_raid=now+30*hz;
            }
        }
        let Some(goal)=self.target_at else{return};
        if army.len()*2<self.peak&&now>self.retreating_until{
            self.retreating_until=now+20*hz;self.target=None;self.target_at=None;self.march(o,&field,home,false);return;
        }
        if now<self.retreating_until{self.march(o,&field,home,false);return;}

        // A small cell raids workers; the rest pressure the same economic district.
        let cell_size=if bows.len()<24{6}else{(bows.len()/3).clamp(8,24)};
        let mut cell:Vec<Unit>=field.iter().copied().filter(|u|ranged(u.kind())).collect();
        cell.sort_by_key(|u|(d2(u.tile(),goal),u.id()));cell.truncate(cell_size);
        let workers:Vec<Unit>=enemies.iter().copied().filter(|e|e.kind()==U::Villager&&near(e.tile(),goal,38)).collect();
        if !cell.is_empty(){
            if let Some(worker)=workers.iter().min_by_key(|e|d2(e.tile(),centre(&cell,goal))){
                self.attack_groups(o,&cell,worker.id());
            }else if let Some(id)=self.target{
                // Do not order a stale target every half second; attack-move retains its goal.
                if now% (40*hz) < 8 {self.attack_groups(o,&cell,id);}else{self.march(o,&cell,goal,true);}
            }else{self.march(o,&cell,goal,true);}
        }
        let main:Vec<Unit>=field.iter().copied().filter(|u|!cell.iter().any(|c|c.id()==u.id())).collect();
        if !main.is_empty(){
            if let Some(id)=self.target.filter(|id|rams>=2||known.get(id).is_some_and(|(_,k,_)|fort(*k)<11)){
                if now%(60*hz)<8{self.attack_groups(o,&main,id);}else{self.march(o,&main,goal,true);}
            }else{self.march(o,&main,goal,true);}
        }
        let foes_near:Vec<Unit>=enemies.iter().copied().filter(|e|near(e.tile(),at,35)).collect();
        self.screen(o,&blades,&foes_near,goal);
        o.focus(goal);
    }

    fn alarm_at(&self,events:&[Event],home:TileCoord,now:u64,hz:u64)->bool{
        let _=(now,hz);
        events.iter().any(|e|matches!(*e,Event::UnderAttack{tile,..} if near(tile,home,35)))
    }

    fn kite(&mut self,w:&World,o:&mut dyn Sink,now:u64,hz:u64,home:TileCoord,bows:&[Unit],enemies:&[Unit],known:&BTreeMap<EntityId,(u16,B,TileCoord)>){
        let blades:Vec<(f64,f64)>=enemies.iter().filter(|e|{let p=rules::unit_profile(e.kind());soldier(e.kind())&&p.range<3&&!p.siege}).map(pos).collect();
        if blades.is_empty(){self.evading.clear();return;}
        let mut turned=Vec::new();
        for u in bows{
            if let Some(until)=self.evading.get(&u.id()).copied(){if now<until{continue;}self.evading.remove(&u.id());turned.push(*u);continue;}
            let Some(shot)=self.shots.get(&u.id()).copied()else{continue};
            let reload=if rules::unit_profile(u.kind()).line==U::Skirmisher{30}else{20};
            let free=shot+reload-2;
            if now+4>=free{continue;}
            let at=pos(u);let close=blades.iter().map(|b|apart(*b,at)).fold(f64::MAX,f64::min);
            if close<if u.health()<0.5{4.3}else{3.2}{
                let here=u.tile();let mut best:Option<(f64,TileCoord)>=None;
                for turns in 0..8{
                    let angle=f64::from(turns)*std::f64::consts::FRAC_PI_4;
                    let tile=TileCoord::new((at.0+angle.cos()*2.4).floor()as i32,(at.1+angle.sin()*2.4).floor()as i32);
                    if tile==here||w.passable(tile)!=Some(true)||(!covered(known,here)&&covered(known,tile)){continue;}
                    let room=blades.iter().map(|b|apart(*b,(f64::from(tile.x),f64::from(tile.y)))).fold(f64::MAX,f64::min)-d2(tile,home)as f64*0.0002;
                    if best.is_none_or(|(old,_)|room>old){best=Some((room,tile));}
                }
                if let Some((room,to))=best&&room>close+0.3{self.evading.insert(u.id(),free);self.steps+=1;o.send(Order::Move{unit:u.id(),to});}
            }
        }
        // Focus fire after the step: workers first, then the closest armed target.
        let mut parties:BTreeMap<EntityId,Vec<EntityId>>=BTreeMap::new();
        for u in turned{
            let target=enemies.iter().filter(|e|apart(pos(e),pos(&u))<8.0).min_by_key(|e|(if e.kind()==U::Villager{0}else{1},d2(e.tile(),u.tile()),e.id()));
            if let Some(e)=target{parties.entry(e.id()).or_default().push(u.id());}
        }
        for(ids_target,ids)in parties.into_iter().take(10){if ids.len()>0{o.send(Order::AttackSelection{units:ids,target:ids_target});}}
    }

    fn screen(&self,o:&mut dyn Sink,blades:&[Unit],enemies:&[Unit],fallback:TileCoord){
        if blades.is_empty()||enemies.is_empty(){return;}
        let foe=centre(enemies,fallback);let own=centre(blades,fallback);
        let dx=own.x-foe.x;let dy=own.y-foe.y;let len=(dx*dx+dy*dy)as f64;
        let to=if len>1.0{TileCoord::new(foe.x+(dx as f64*5.0/len.sqrt())as i32,foe.y+(dy as f64*5.0/len.sqrt())as i32)}else{own};
        self.march(o,blades,to,true);
    }
    fn attack_groups(&self,o:&mut dyn Sink,units:&[Unit],target:EntityId){for part in units.chunks(40){o.send(Order::AttackSelection{units:part.iter().map(Unit::id).collect(),target});}}
    fn march(&self,o:&mut dyn Sink,units:&[Unit],to:TileCoord,attack:bool){
        let(w,h)=(0,0);let _=(w,h);
        let mut groups:BTreeMap<(i32,i32),Vec<EntityId>>=BTreeMap::new();
        for u in units{if near(u.tile(),to,3){continue;}groups.entry((u.tile().x.div_euclid(25),u.tile().y.div_euclid(25))).or_default().push(u.id());}
        for ids in groups.into_values(){for part in ids.chunks(45){o.send(Order::FormationMove{units:part.to_vec(),formation:Formation::Box,to,queued:false,attack_move:attack});}}
    }
}
