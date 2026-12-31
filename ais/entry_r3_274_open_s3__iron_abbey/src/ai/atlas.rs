//! Plan drop-off buildings using a rolling survey. Keep timber and ore
//! separate. A camp by stone shouldn't prevent a mine on nearby gold.
use super::{Ai, View, Out, NODE, GOAL, KIND, near, key, around, gap, fort};
use aoe_sdk::{BuildingKind as B, ResourceKind as R, TileCoord, Visibility, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Atlas {
    patches: BTreeMap<(i32,i32), Patch>,
    turn: usize,
    planned: [Option<TileCoord>;3],
    review: [u64;3],
    // Reserve new logging districts for settlers while the first
    // lumberjacks get there. Rank by usable timber, then distance.
    planting: Vec<(TileCoord,u64)>,
    scouted: Vec<(TileCoord,u64)>,
}

#[derive(Default)]
struct Patch {
    stock: [u32;3],
    spots: [Option<TileCoord>;3],
    count: [u32;3],
    // The part recently under direct observation.
    fresh: [u32;3],
}

fn cell(p: TileCoord) -> (i32,i32) {
    (p.x.div_euclid(8),p.y.div_euclid(8))
}

fn centre((x,y): (i32,i32)) -> TileCoord {
    TileCoord::new(8*x+4,8*y+4)
}

impl Ai {
    /// Each visit covers whole 8 by 8 patches. Even a kingdom with
    /// dozens of towns spends the same effort on one such visit.
    pub fn survey(&mut self, v: &View<'_>) {
        if self.due("survey",v.now,16) {
            let at = v.home;
            let nearby = v.w.resources_in(None, around(at,24));
            self.land.wood = nearby.iter().filter(|n|n.kind==R::Wood && !self.banned(NODE,n.id))
                .map(|n|u32::from(n.remaining)).sum();
            self.land.wild = if v.castle() {0} else {
                nearby.iter().filter(|n| n.kind==R::Food && !v.w.known_water(n.tile)
                    && near(at,n.tile,16) && !self.banned(NODE,n.id) && self.detour(n.tile)<10)
                    .map(|n|u32::from(n.remaining)).sum()
            };
            let mut mined = [BTreeSet::new(),BTreeSet::new()];
            for b in v.b.iter().filter(|b| b.complete() && matches!(b.kind(),B::TownCenter|B::MiningCamp)) {
                for (i,r) in [R::Gold,R::Stone].into_iter().enumerate() {
                    for p in v.w.resources_in(Some(r),around(b.center(),8)) {
                        if near(p.tile,b.center(),7) { mined[i].insert(p.id); }
                    }
                }
            }
            self.land.gold_room=5*mined[0].len();
            self.land.stone_room=5*mined[1].len();
        }
        let count = v.towns.len();
        if v.count<9 || count==0 || !self.due("atlas",v.now,if count<4 {18} else {8}) {return;}
        let at=v.towns[self.atlas.turn%count];
        self.atlas.turn+=1;
        let r=if self.land.wood<1800 && v.count<95 || self.work.rush && v.count<220 {119}
            else if self.work.rush {87} else {64};
        let area=around(at,r);
        self.atlas.patches.retain(|c,_| !area.contains(centre(*c)));
        for p in v.w.resources_in(None,around(at,r+4)) {
            let i=match p.kind {R::Wood=>0, R::Gold=>1, R::Stone=>2, _=>continue};
            let c=cell(p.tile);
            if !area.contains(centre(c)) || self.banned(NODE,p.id) && i!=1 {continue;}
            let visible = v.w.visibility(p.tile)==Visibility::Visible;
            let entry=self.atlas.patches.entry(c).or_default();
            entry.stock[i]+=u32::from(p.remaining);
            entry.count[i]+=1;
            entry.fresh[i]+=u32::from(visible);
            // Put a drop site on the near edge of a cluster.
            if entry.spots[i].is_none_or(|t|distance_squared(at,t)>distance_squared(at,p.tile)) {
                entry.spots[i]=Some(p.tile);
            }
        }
    }

    fn claim(&self, v:&View<'_>, i:usize, urgent:bool) -> Option<TileCoord> {
        let wood = i==0;
        let camp=if wood {B::LumberCamp} else {B::MiningCamp};
        let near_drop:Vec<_>=v.b.iter().filter(|b|b.kind()==camp || b.kind()==B::TownCenter)
            .map(|b|b.center()).collect();
        let idle:Vec<_>=v.v.iter().filter(|u|u.idle()).take(120).map(|u|u.tile()).collect();
        let mut candidates=Vec::new();
        for (c,p) in &self.atlas.patches {
            let Some(at)=p.spots[i] else {continue};
            if self.banned(GOAL,key(at)) || self.cursed(at,7) || self.detour(at)>12 { continue; }
            let away=gap(v.hold(at),at) as i32;
            if away>if urgent && self.work.rush {130} else if urgent {101} else if wood {61} else {55} {continue;}
            let previous=near_drop.iter().map(|d|distance_squared(at,*d)).min().unwrap_or(10000);
            if previous<if wood {if urgent {81} else {64}} else {29} {continue;}
            let mut amount=p.stock[i];
            let mut sites=p.count[i];
            for (dx,dy) in [(1,0),(0,1),(-1,0),(0,-1)] {
                if let Some(q)=self.atlas.patches.get(&(c.0+dx,c.1+dy)) {
                    amount+=q.stock[i]/3;
                    sites+=q.count[i]/3;
                }
            }
            if wood && amount<if urgent && self.work.rush {184} else if urgent {290} else {520} {continue;}
            if i==2 && amount<180 {continue;}
            let harvest=if wood {(amount/70).min(60)} else {(sites*11).min(55)};
            let available=idle.iter().filter(|t|near(**t,at,27)).take(8).count() as i32;
            let rank=away+(away-26).max(0)-harvest as i32-available*3
                -p.fresh[i].min(6) as i32*2 + self.detour(at)*2;
            candidates.push((rank,at));
        }
        candidates.sort_unstable();
        candidates.into_iter().take(40).map(|x|x.1).find(|at|{
            !self.known.values().any(|k|near(k.at(),*at,if fort(k.kind){18}else{8}))
                && !self.abroad(*at,8) && v.approach(*at)
                && !v.foes.iter().any(|f|near(f.tile(),*at,14) && self.armed(v,f))
                && self.losses.iter().filter(|(_,l)|near(*l,*at,16)).take(2).count()<2
        })
    }

    pub fn camps(&mut self, v:&View<'_>,o:&mut Out<'_>,kind:R) {
        let i=match kind { R::Wood=>0,R::Gold=>1,R::Stone=>2,_=>return };
        let wood=i==0;
        let camp=if wood {B::LumberCamp} else {B::MiningCamp};
        let count=v.total(camp);
        if wood && count>0 && !self.due_soon("more timber",v.now) {return;}
        let incoming=count-v.done(camp);
        let n=v.count;
        if n<12 || incoming>n/85 || self.banned(KIND,camp as u64) {return;}
        let flow=v.eco.state.recent_deliveries[i+1] as usize;
        let want=self.work.target[i+1];
        let employed=self.work.census[i+1];
        let idle=self.work.idle;
        let rush=self.work.rush;
        let timber_low=usize::try_from(self.work.wood_stock).unwrap_or(0)<(want*34).max(490)
            && self.work.timber<=want+12;
        let miners_short=employed*5<n && (flow<n*4 || self.land.treeless && flow<n*6);
        let remote_gold=rush && miners_short && v.eco.stockpile().gold<775;
        let s=v.eco.stockpile();
        let urgent=match kind {
            R::Wood=>s.wood<325 && (flow<n*3 || employed*2<want || flow<70 || idle*7>n || timber_low && count<2),
            R::Gold=>remote_gold || s.gold<340 && (flow<n*2 || employed*2<want),
            _=>s.stone<100 && v.castle() && flow<45,
        };
        let need=match kind {
            R::Wood=> s.wood<if n<50 {400}else{900}
                && (v.castle() || self.land.wood<980 || count==0 || v.studying(aoe_sdk::Tech::CastleAge) && timber_low)
                && (urgent || timber_low || self.work.capacity[1]<want+4 || employed>want/2 && flow<employed*17)
                && (urgent || count*17<n+12),
            R::Gold=>n>=30 && s.gold<950 && (self.land.gold_room<6+n/4 || remote_gold || urgent && (miners_short || flow<employed*16))
                && (urgent || count<n/12+2),
            _=>v.castle() && s.stone<if n>=58 {680}else{270} && self.land.stone_room<3+n/14,
        };
        if !need {return;}
        if wood && count>=1 {
            // Moving the camp along a forest edge costs more than a
            // villager's first three minutes of production. Staff what
            // we have before opening an entirely new district.
            let close:usize=self.work.timber;
            if !timber_low && close>=want.max(8)+6 && (count>=2 || employed*3 < want*2)
                && (employed*5<want*4 || count>=n/28+2 || flow>=employed*14) {return;}
            if !rush && count>=2 && close>=8 && employed<9 {return;}
        }
        if self.atlas.review[i]<=v.now {
            let best=self.claim(v,i,urgent);
            self.atlas.planned[i]=best;
            self.atlas.review[i]=v.now+if best.is_none() {20} else {12};
            if wood { self.land.treeless=best.is_none() && flow<n*2; }
        }
        let Some(at)=self.atlas.planned[i] else {return;};
        let cost=v.building_cost(camp);
        if !o.has(cost) {
            if urgent || v.castle() && count<2 {o.save(cost);}
            return;
        }
        let remote=wood && gap(at,v.hold(at))>26.;
        let hands=if urgent && remote { (n/7+2).clamp(4,8) }
            else if urgent { (3+idle/12).min(if wood {7} else {5}) } else {2};
        if self.depot(v,o,kind,at,hands,false) || self.land.no_site {
            if wood && !self.land.no_site {
                self.put_off("more timber",v.now+if remote {117} else if n<70 {82} else {40});
                if remote {
                    self.atlas.planting.retain(|p|p.1>v.now);
                    self.atlas.planting.push((at,v.now+480));
                }
            }
            self.atlas.planned[i]=None;
            self.ban(GOAL,key(at),v.now+if self.land.no_site {360} else {135});
        }
    }
}

impl Ai {
    /// A remote logging expedition can double as the next settlement.
    /// A town there delivers timber and produces its own workers.
    pub fn timber_town(&self,v:&View<'_>)->Option<TileCoord>{
        if self.land.wood>1800 || v.towns.len()>=6 {return None;}
        self.atlas.planting.iter().filter(|(t,until)|*until>v.now && !self.banned(GOAL,key(*t))
            && !v.b.iter().any(|b|b.kind()==B::TownCenter && near(*t,b.center(),18))
            && !self.grab.treks.iter().any(|e| near(*t,e.at,20))
            && !self.covered(*t,24) && !self.abroad(*t,15)
            && !v.foes.iter().any(|e|near(*t,e.tile(),20) && self.armed(v,e)))
            .map(|p|p.0).find(|at|{
                v.w.resources_in(Some(R::Wood),around(*at,14)).iter()
                    .filter(|n|!self.banned(NODE,n.id)).map(|n|u32::from(n.remaining)).sum::<u32>()>=950
                    && v.approach(*at)
            })
    }
}

impl Ai {
    /// A depleted region can stay depleted forever if the first scout
    /// is dead. Use a single surplus hand to extend a known route toward
    /// unexplored land. On arrival the normal hiring queue takes over.
    pub fn prospect(&mut self, v:&View<'_>, o:&mut Out<'_>) {
        if v.now<950 || v.towns.is_empty() || o.sent>=56 || self.war.danger()>3.
            || !self.due("prospect",v.now,22) {return;}
        let s=v.eco.stockpile();
        let r=v.eco.state.recent_deliveries;
        let need=v.count as u64;
        let timber=s.wood<210 && r[1]<need*2 && self.work.timber<v.count/4+5;
        let ore=s.gold<165 && r[2]<need*2 && self.land.gold_room<v.count/5+4;
        if !timber && !ore {return;}
        let hands:Vec<_>=v.v.iter().filter(|u|u.idle() && !o.busy.contains(&u.id())
            && u.state.carried.is_none_or(|c|c.amount<3)).collect();
        if hands.len()<3 {return;}
        let (w,h)=v.w.map_size();
        let round=(v.now/22) as usize;
        let origin=v.towns[round%v.towns.len()];
        let mut options=Vec::new();
        // Sweep out from each settlement over several visits. Look for
        // new territory with a reachable last stretch of known dry land.
        for j in 0..18 {
            let angle=(j*20+round*7%20) as f64*std::f64::consts::PI/180.;
            let (y,x)=angle.sin_cos();
            let at=|d:f64|TileCoord::new(origin.x+(x*d).round() as i32,origin.y+(y*d).round() as i32);
            let mut last=None;
            for step in (8..=78).step_by(5) {
                let p=at(f64::from(step));
                if p.x<4 || p.x>=w-4 || p.y<4 || p.y>=h-4 || v.w.known_water(p) {break;}
                if v.w.visibility(p)==Visibility::Unexplored {
                    if let Some(bank)=last && !self.banned(GOAL,key(p)) &&
                        !self.atlas.scouted.iter().any(|(q,end)|*end>v.now && near(*q,p,14)) {
                        options.push((step,p,bank));
                    }
                    break;
                }
                if v.w.land_known(p) {last=Some(p);}
            }
        }
        options.sort_unstable();
        self.atlas.scouted.retain(|(_,t)|*t>v.now);
        for (_,to,bank) in options {
            if self.covered(to,22) || self.abroad(to,13) ||
                self.losses.iter().any(|(_,t)|near(*t,to,17)) ||
                v.foes.iter().any(|f|near(f.tile(),to,20) && self.armed(v,f)) {continue;}
            if let Some(u)=hands.iter().min_by_key(|u|distance_squared(u.tile(),bank))
                && near(u.tile(),bank,85) && v.walk(u.tile(),bank) {
                self.atlas.scouted.push((to,v.now+480));
                self.send(o,aoe_sdk::Order::Move{unit:u.id(),to},"prospect",GOAL,key(to));
                break;
            }
        }
    }
}
