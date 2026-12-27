//! A short line across the route into town. The public gate footprint
//! runs east-west, so for a north-south wall the two ends are staggered.
use super::{Ai,Ask,Turn,around,near};
use aoe_sdk::{Building,BuildingKind as B,EntityId,Order,TileCoord as Tile,Unit,UnitTask,Visibility,distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone,Copy)]
pub struct Line {
    pub gate:Tile,
    // horizontal gate connects the left and right arms, or upper and lower arms
    slope:i32,
}
impl Line {
    fn at(self,i:i32)->Tile {
        if self.slope==0 {
            Tile::new(self.gate.x+i+if i>0 {3}else{0},self.gate.y)
        } else {
            Tile::new(self.gate.x+if i*self.slope>0 {3}else{0},self.gate.y+i)
        }
    }
}

impl Ai {
    pub fn close_gap(&mut self,t:&mut Turn<'_>,home:Tile,workers:&[Unit],bs:&[Building],busy:&mut BTreeSet<EntityId>) {
        if workers.len()<26 || t.sent>=22 || (t.bank.stone<10 && t.bank.wood<110) ||
            !self.due("walls",t.now,10*t.hz) {return;}
        let world=t.world;
        // Dense farms make four empty tiles scarce by Castle Age. Claim
        // the passage early, then lay the arms from later surpluses.
        let available = |k| world.civilisation().is_none_or(|c| c.building_available(k))
            && !self.no_site.get(&k).is_some_and(|until| *until > t.now)
            && t.has(t.building_cost(k));
        let stone_gate = available(B::StoneGate);
        let timber_gate = available(B::PalisadeGate);
        let stone_wall = available(B::StoneWall);
        let timber_wall = available(B::PalisadeWall);
        let mut lines=std::mem::take(&mut self.guard.lines);
        let mut done=0;
        let mut ignored=BTreeSet::new();
        // Lines are anchored on working towers. Replan if the door has fallen.
        lines.retain(|id,l|bs.iter().any(|b|b.id()==*id) &&
            bs.iter().any(|b|b.kind().is_gate() && b.footprint().min==l.gate));
        for tower in bs.iter().filter(|b| b.complete() && (b.kind().is_tower() || b.kind()==B::Castle) && near(b.center(),home,36)).take(3) {
            let at=tower.center();
            if t.enemies.iter().any(|e|e.is_military() && near(e.tile(),at,9)) {continue;}
            let mut blocked:BTreeMap<Tile,i32>=BTreeMap::new();
            for node in world.resources_in(None,around(at,22)) {
                blocked.insert(node.tile,2);
            }
            for b in bs.iter().filter(|b| near(b.center(),at,25)) {
                let r=b.footprint();
                let cost=match b.kind() {
                    B::Farm|B::Road|B::Bridge|B::TownCenter=>-4,
                    _=>3,
                };
                for y in r.min.y..r.max.y {
                    for x in r.min.x..r.max.x { blocked.insert(Tile::new(x,y),cost); }
                }
            }
            let cell=|p:Tile|->i32 {
                if let Some(&v)=blocked.get(&p) {return v;}
                if world.visibility(p)==Visibility::Unexplored {return -5;}
                if world.passable(p)==Some(true) && !world.known_water(p) {0} else {4}
            };
            let mut hands:Vec<_>=workers.iter().filter(|v|near(v.tile(),at,19) &&
                !busy.contains(&v.id()) && !matches!(v.state.task,UnitTask::Building|UnitTask::Seeding))
                .collect();
            hands.sort_by_key(|v|(v.state.task==UnitTask::Farming,distance_squared(v.tile(),at),v.id()));
            if hands.is_empty() {continue;}
            if let Some(line)=lines.get(&tower.id()).copied() {
                if !bs.iter().any(|b|b.kind().is_gate() && b.complete() && b.footprint().min==line.gate) {continue;}
                let unfinished=bs.iter().filter(|b|b.kind().is_wall() && !b.complete() && near(b.center(),at,15)).count();
                if unfinished>6 {continue;}
                let room=t.bank.stone.saturating_sub(if !bs.iter().any(|b|b.kind()==B::Castle) {750}else{125});
                let (kind,limit) = if stone_wall && room>=15 {
                    (B::StoneWall,(room/t.building_cost(B::StoneWall).stone.max(1)).min(6) as i32)
                } else if timber_wall && t.bank.wood>=95 {
                    (B::PalisadeWall,6)
                } else {continue;};
                for sign in [-1,1] {
                    let free=|i:i32| {
                        let p=line.at(sign*i);
                        cell(p)==0 && !self.bad_sites.iter().any(|(q,_)|*q==p)
                    };
                    let Some(i)=(1..=8).find(|j|free(*j)) else {continue};
                    let mut end=i;
                    while end<8 && end-i+1<limit && free(end+1) {end+=1;}
                    let (from,to)=(line.at(sign*i),line.at(sign*end));
                    let builders:Vec<_>=hands.iter().filter(|v|!ignored.contains(&v.id()))
                        .take(if end>i+2 {2}else{1}).map(|v|v.id()).collect();
                    if builders.is_empty() {break;}
                    busy.extend(builders.iter().copied());
                    ignored.extend(builders.iter().copied());
                    self.send(t,Order::BuildWall{builders,kind,from,to},Ask::Site(kind,from));
                    done+=1;
                    break;
                }
            } else {
                let kind = if stone_gate && bs.iter().any(|b|b.kind()==B::Castle) && (t.bank.stone>=135 ||
                    (t.bank.stone>=60 && bs.iter().filter(|b|b.kind()==B::TownCenter).count()>=3)) {
                    B::StoneGate
                } else if timber_gate && t.bank.wood>=130 && workers.len()>=30 {
                    B::PalisadeGate
                } else {continue;};
                let (dx,dy)=(at.x-home.x,at.y-home.y);
                let mut best=None;
                for x in at.x-11..=at.x+8 {
                    for y in at.y-9..=at.y+9 {
                        let gate=Tile::new(x,y);
                        let mid=Tile::new(x+2,y);
                        let d=distance_squared(mid,at);
                        if !(6..=87).contains(&d) || (x+2-at.x)*dx+(y-at.y)*dy<5
                            || self.bad_sites.iter().any(|(q,_)|near(*q,gate,1))
                            || !(0..4).all(|j|cell(Tile::new(x+j,y))==0)
                            || ![-1,1].iter().all(|off|(1..=2).any(|j|cell(Tile::new(x+j,y+off))==0)) {continue;}
                        for slope in [0,-1,1] {
                            let line=Line{gate,slope};
                            let aligned=(slope==0)==(dy.abs()>=dx.abs());
                            let mut score=if aligned {24} else {0} - (d as i32-17).abs()/2;
                            let mut wall=0;
                            for sign in [-1,1] {
                                for j in 1..=8 {
                                    let p=line.at(sign*j);
                                    let c=cell(p);
                                    score+=c;
                                    if c==0 {wall+=1;}
                                    if near(p,home,6) {score-=6;}
                                    if c>0 && j>=4 {score+=3; }
                                }
                            }
                            if wall>=2 && best.is_none_or(|(v,_)|score>v) {best=Some((score,line));}
                        }
                    }
                }
                if let Some((_,line))=best {
                    let builders:Vec<_>=hands.iter().take(3).map(|v|v.id()).collect();
                    busy.extend(builders.iter().copied());
                    self.send(t,Order::Build{builders,kind,origin:line.gate},Ask::Site(kind,line.gate));
                    lines.insert(tower.id(),line);
                    done+=1;
                }
            }
            if done!=0 {break;}
        }
        self.guard.lines=lines;
    }
}
