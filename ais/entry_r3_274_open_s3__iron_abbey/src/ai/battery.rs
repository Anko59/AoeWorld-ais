//! Keep artillery on the friendly side of a melee. An engine follows the
//! soldiers covering it, independently of their formation, so it can stop
//! and engage without slowing down a march.
use super::{Ai, View, Out, NONE, GOAL, key, near, gap, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, Unit, Order, UnitKind as U, TileCoord,
    WorldPosition, Formation, distance_squared,
};
use std::collections::BTreeMap;

pub fn bolt(k: U) -> bool {
    matches!(k, U::Scorpion | U::HeavyScorpion)
}

#[derive(Default)]
pub struct Battery {
    previous: BTreeMap<EntityId, WorldPosition>,
    sample: u64,
    support: Vec<(TileCoord,f64)>,
    pub screen: BTreeMap<EntityId, TileCoord>,
    marching: BTreeMap<EntityId, (TileCoord, u64)>,
}

impl Battery {
    /// Count only artillery close enough to participate in this action.
    pub fn near(&self, at: TileCoord, radius: i32) -> f64 {
        self.support.iter().filter(|(p,_)|near(*p,at,radius)).map(|(_,x)|*x).sum()
    }
}

#[derive(Default)]
struct Line {
    x: i64,
    y: i64,
    count: i32,
    engaged: i32,
    escorting: i32,
}

impl Line {
    fn centre(&self) -> TileCoord {
        TileCoord::new((self.x/i64::from(self.count)) as i32, (self.y/i64::from(self.count)) as i32)
    }
}

struct Body {
    id: EntityId,
    x: f32, y: f32,
    vx: f32, vy: f32,
    value: f32,
    hp: u16,
}

impl Ai {
    // Match each piece to a concentration of friendly infantry. Soft
    // capacity prevents fifty pieces supporting the same ten soldiers.
    fn screens(&mut self, v: &View<'_>, guns: &[Unit]) {
        let mut blocks: BTreeMap<(i32,i32),Line> = BTreeMap::new();
        for u in &v.men {
            let t = self.of(u.kind());
            if t.siege || t.ranged {continue;}
            let p = u.tile();
            let block = blocks.entry((p.x/14,p.y/14)).or_default();
            block.count+=1;
            block.x+=i64::from(p.x);
            block.y+=i64::from(p.y);
            block.engaged+=i32::from(u.state.attack_target.is_some());
        }
        let mut groups:Vec<_> = blocks.into_values()
            .filter(|b|b.count>=if v.men.len()<32 {2} else {4})
            .map(|b|(b.centre(),b)).collect();
        groups.sort_unstable_by_key(|(at,b)| (-(b.engaged*2+b.count),*at));
        groups.truncate(80);
        let last=std::mem::take(&mut self.battery.screen);
        for gun in guns.iter().chain(&v.monks) {
            let from=gun.tile();
            let prior=last.get(&gun.id());
            let next=groups.iter_mut().min_by_key(|(p,b)|{
                let d=gap(from,*p) as i32;
                let busy=(b.escorting*5-b.count).max(0);
                let stick=if prior.is_some_and(|t|near(*t,*p,13)) {11} else {0};
                d + busy*2 + (d-60).max(0) - b.count.min(27)/2
                    - b.engaged.min(9)*3 - stick
            });
            let duty=if let Some((at,b))=next {
                b.escorting+=1;
                *at
            } else {v.hold(from)};
            self.battery.screen.insert(gun.id(),duty);
        }
    }

    fn fire_line(&self, v:&View<'_>, gun:&Unit,
                 booked:&BTreeMap<EntityId,u16>) -> Option<EntityId> {
        let from=gun.position();
        let delta=v.now.saturating_sub(self.battery.sample);
        let mut targets=Vec::new();
        for e in v.opponents(gun.tile(),10).filter(|u|u.is_military() || u.kind()==U::King) {
            let p=e.position();
            let x=(p.x-from.x) as f32/1024.;
            let y=(p.y-from.y) as f32/1024.;
            let (mut vx,mut vy)=(0.,0.);
            if e.state.moving && (1..=4).contains(&delta)
                && let Some(q)=self.battery.previous.get(&e.id()) {
                let scale=0.8/(1024.*delta as f32);
                vx=((p.x-q.x) as f32*scale).clamp(-1.3,1.3);
                vy=((p.y-q.y) as f32*scale).clamp(-1.3,1.3);
            }
            let value=if e.kind()==U::King {20.} else if self.of(e.kind()).siege {0.12}
                else if bolt(e.kind()) {0.5} else if e.kind()==U::Villager {0.42}
                else if e.state.attack_target==Some(gun.id()) {1.6} else {1.};
            targets.push(Body{id:e.id(),x,y,vx,vy,value,hp:e.state.hp});
        }
        if targets.len()>64 {
            targets.select_nth_unstable_by_key(64,|p|((p.x*p.x+p.y*p.y) as u32,p.id));
            targets.truncate(64);
        }
        let mut best=None;
        let mut score=0.;
        for aim in &targets {
            let d=aim.x*aim.x+aim.y*aim.y;
            if !(4.0..=50.4).contains(&d) {continue;}
            let shot=super::plan::Shot::aim(aim.x,aim.y);
            let damage=booked.get(&aim.id).copied().unwrap_or(0);
            let mut weight=if damage>=aim.hp { -0.75 } else if aim.hp-damage<=13 {0.42} else {0.};
            if Some(aim.id)==gun.state.attack_target {weight+=1.15;}
            for body in &targets {
                weight+=shot.hit(body.x,body.y,body.vx,body.vy)*body.value;
            }
            if weight>score {
                score=weight;
                best=Some(aim.id);
            }
        }
        best
    }

    pub fn batteries(&mut self,v:&mut View<'_>,o:&mut Out<'_>) {
        let mut guns=Vec::new();
        v.men.retain(|u|{
            if !bolt(u.kind()) {return true;}
            guns.push(*u);
            false
        });
        self.battery.support.clear();
        if guns.is_empty() && v.monks.is_empty() {return;}
        self.battery.support.extend(guns.iter().map(|g| {
            let weight=if g.kind()==U::HeavyScorpion {2.65} else {1.65};
            (g.tile(),weight*f64::from(g.health()))
        }));
        if self.due("cover",v.now,6) {
            self.screens(v,&guns);
            self.battery.marching.retain(|_,(_,t)|*t+45>v.now);
        }
        if guns.is_empty() {return;}
        let enemy:Vec<_>=v.foes.iter().filter(|e|e.is_military() || e.kind()==U::King).collect();
        let exposed:Vec<_>=v.w.enemy_buildings().filter(|b|b.visible && b.complete()
            && matches!(b.kind(),B::TownCenter|B::Castle)
            && u32::from(b.state.hp)*2<=u32::from(b.state.max_hp)).collect();
        let mut booked=BTreeMap::<EntityId,u16>::new();
        let mut volleys=BTreeMap::<EntityId,Vec<EntityId>>::new();
        let mut moves=BTreeMap::<(bool,TileCoord),Vec<EntityId>>::new();
        let mut aimed=0;
        let turn=v.now as usize*7%guns.len();
        guns.rotate_left(turn);
        for g in &guns {
            let id=g.id();
            let here=g.tile();
            let escort=self.battery.screen.get(&id).copied().unwrap_or_else(||v.hold(here));
            let nearest=v.opponents(here,17).filter(|e|e.is_military() || e.kind()==U::King)
                .min_by_key(|e|distance_squared(e.tile(),here));
            let mut flee=false;
            if let Some(e)=nearest {
                let p=e.tile();
                if near(p,here,4) && !self.of(e.kind()).ranged {
                    let friends=v.men.iter().filter(|f|near(here,f.tile(),5)).take(5).count();
                    flee=friends<2 && !near(escort,here,3) && gap(p,escort)>gap(p,here);
                }
                if !flee && near(here,p,9) && aimed<32 {
                    aimed+=1;
                    if let Some(target)=self.fire_line(v,g,&booked) {
                        *booked.entry(target).or_default()+=if g.kind()==U::HeavyScorpion {14} else {10};
                        if g.state.attack_target!=Some(target) {
                            volleys.entry(target).or_default().push(id);
                        }
                        self.battery.marching.remove(&id);
                        continue;
                    }
                }
            }
            // An unopposed gun can seize a weakened fort from outside the scrum.
            if !flee && let Some(b)=exposed.iter().find(|b|near(here,b.center(),9)) {
                if g.state.attack_target!=Some(b.id()) {volleys.entry(b.id()).or_default().push(id);}
                continue;
            }
            if !flee && g.state.attack_target.is_some() && (near(here,escort,11)
                || nearest.is_some_and(|e|near(here,e.tile(),8))) {continue;}
            let enemy_at=nearest.map(|u|u.tile());
            let aim=match enemy_at {
                Some(p) if !flee && near(p,escort,10) && !near(p,escort,1)=>toward(p,escort,5),
                _=>escort,
            };
            if !flee && near(here,aim,if nearest.is_some() {2} else {4}) {continue;}
            if self.battery.marching.get(&id).is_some_and(|(to,t)|
                near(*to,aim,4) && v.now<t+if g.idle() || flee {4} else {18}) {continue;}
            moves.entry((flee,aim)).or_default().push(id);
        }
        self.battery.sample=v.now;
        self.battery.previous=enemy.iter().map(|e|(e.id(),e.position())).collect();
        let cap=(o.sent+24).min(73);
        for (target,units) in volleys {
            if o.sent>=cap {break;}
            for group in units.chunks(48) {
                if o.sent>=cap {break;}
                self.send(o,Order::AttackSelection{units:group.to_vec(),target},"battery",NONE,0);
            }
        }
        for ((flee,at),group) in moves.into_iter().rev() {
            if o.sent>=cap {break;}
            let to=self.standable(v,at);
            for part in group.chunks(20) {
                if o.sent>=cap {break;}
                for &id in part {self.battery.marching.insert(id,(at,v.now));}
                self.send(o,Order::FormationMove{units:part.to_vec(),formation:Formation::Box,
                    to,queued:false,attack_move:!flee},"cover",GOAL,key(to));
            }
        }
    }
}
