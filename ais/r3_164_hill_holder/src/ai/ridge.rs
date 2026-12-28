use super::*;
use aoe_sdk::Unit;

#[derive(Default)]
pub struct Map {
    cells: BTreeMap<(i32,i32),(i32,u64)>,
    hp: BTreeMap<EntityId,u16>,
    samples: BTreeMap<(u16,u16,u16,u16),Vec<u16>>,
}

impl Map {
    fn mark(&mut self, p:TileCoord, delta:i32, now:u64) {
        let c=self.cells.entry((p.x/3,p.y/3)).or_default();
        c.0=(c.0+delta).clamp(-16,16);
        c.1=now;
    }
    pub fn value(&self,p:TileCoord)->i32 {
        self.cells.get(&(p.x/3,p.y/3)).map_or(0,|c|c.0)
    }
    pub fn casualty(&mut self,t:&Turn,id:EntityId,p:TileCoord) {
        if let Some(h)=t.world.unit(id).and_then(|u|u.state.last_hit)
            && let Some(a)=t.world.unit(h.attacker)
            && a.is_military() && near(a.tile(),p,10) {
            self.mark(a.tile(),2,t.now);
            self.mark(p,-2,t.now);
        }
    }
    pub fn survey(&mut self,t:&Turn, ours:&[Unit], foes:&[Unit]) {
        if foes.is_empty() {self.hp.clear();return}
        let mut next=BTreeMap::new();
        for v in foes.iter().chain(ours).filter(|v|v.is_military()).take(800) {
            next.insert(v.id(),v.state.hp);
            let Some(old)=self.hp.get(&v.id()) else {continue};
            let d=old.saturating_sub(v.state.hp);
            if d<2 || d>35 {continue}
            let Some(a)=v.state.last_hit.and_then(|h|t.world.unit(h.attacker)) else {continue};
            if !a.is_military() || !near(a.tile(),v.tile(),10) {continue}
            let key=(a.owner().0,v.owner().0,a.kind() as u16,v.kind() as u16);
            let s=self.samples.entry(key).or_default();
            if s.len()==31 {s.remove(0);}
            s.push(d);
            if s.len()<7 {continue}
            // Lower median discounts simultaneous hits attributed to one attacker.
            let mut sorted=s.clone();
            sorted.sort_unstable();
            let base=sorted[sorted.len()*2/5];
            if d>base*17/10 || d*2<base || d.abs_diff(base)*6<base {continue}
            let sign=if d>base {1}else{-1};
            self.mark(a.tile(),sign,t.now);
            self.mark(v.tile(),-sign,t.now);
        }
        self.hp=next;
        if self.cells.len()>4096 {self.cells.retain(|_,c|c.1+300*t.hz>t.now);}
    }

    pub fn post(&self,w:&World,c:TileCoord,enemy:TileCoord)->TileCoord {
        let back=toward(c,enemy,-5);
        let mut best=(i32::MIN,c);
        for i in -3..=3 {
            for j in -3..=3 {
                let p=TileCoord::new(back.x+i*2,back.y+j*2);
                if w.passable(p)!=Some(true) || !w.land_reachable(c,p) {continue}
                let mut score=self.value(p)*4-gap(p,back) as i32*2;
                // Prefer a broad pocket immediately behind a constriction.
                let mouth=toward(p,enemy,4);
                for side in [-3,3] {
                    let dx=((mouth.y-p.y)*side)/4;
                    let dy=((p.x-mouth.x)*side)/4;
                    if w.passable(TileCoord::new(mouth.x+dx,mouth.y+dy))==Some(false){score+=7;}
                    if w.passable(TileCoord::new(p.x+dx,p.y+dy))==Some(false){score-=5;}
                }
                best=best.max((score,p));
            }
        }
        best.1
    }
}
