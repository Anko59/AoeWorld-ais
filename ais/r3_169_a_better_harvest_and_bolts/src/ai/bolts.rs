//! A bolt keeps flying through every unit it hits. Shoot into the depth
//! of a formation instead of concentrating on a single front man.
use aoe_sdk::{Unit, UnitKind as U, EntityId};

pub(super) fn bolt(k:U)->bool {matches!(k,U::Scorpion|U::HeavyScorpion)}

const TILE:i64=1024;
pub(super) fn aim(engine:&Unit,enemies:&[Unit])->Option<EntityId>{
    let p=engine.position();
    let mut local=Vec::with_capacity(48);
    for e in enemies {
        if !e.alive() || !e.is_military() {continue}
        let q=e.position();
        let x=i64::from(q.x)-i64::from(p.x);
        let y=i64::from(q.y)-i64::from(p.y);
        let d=x*x+y*y;
        if d<64*TILE*TILE {
            local.push((e.id(),x,y,d,e.state.moving));
            if local.len()>=48 {break}
        }
    }
    let mut choice=None;
    let mut best=0;
    for &(id,x,y,d,moving) in &local {
        if d<4*TILE*TILE || d>49*TILE*TILE {continue}
        let mut points=if moving {3} else {7};
        if engine.state.attack_target==Some(id) {points+=4;}
        for &(_,a,b,_,walk) in &local {
            let along=x*a+y*b;
            let cross=x*b-y*a;
            if along>0 && (along<=d || (along-d).pow(2)<=d*TILE*TILE) &&
                cross*cross<=d*307*307 {points+=if walk {3} else {8};}
        }
        let score=points*100+d/(TILE*TILE);
        if score>best {best=score;choice=Some(id);}
    }
    choice
}
