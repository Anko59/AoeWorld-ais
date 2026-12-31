//! Look for a whole group of plots while there is still building
//! ground, and give underused labor near that ground the first option
//! on a field. Work outward from several towns instead of always
//! trying the last mill built in a crowded suburb.
use super::{Ai, B, EntityId, KIND, Out, SITE, TileCoord, View, distance_squared,
    key, near, prosperity::Flow};
use aoe_sdk::{ResourceKind as R, UnitTask};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Orchard {
    // Successful mills are revisited until the close land is used up.
    hubs:BTreeMap<EntityId,u64>,
    next:usize,
    last:usize,
    mill:u64,
}

fn shift(p:TileCoord,x:i32,y:i32)->TileCoord {
    TileCoord::new(p.x+x,p.y+y)
}

impl Ai {
    fn available_plot(&self, v:&View<'_>, k:B, t:TileCoord)->bool {
        if self.banned(SITE,key(t)) {return false;}
        if self.land.pending.iter().any(|(b,p)| t.x < p.x+b.side() && p.x<t.x+k.side()
            && t.y<p.y+b.depth() && p.y<t.y+k.depth()) {return false;}
        v.w.find_build_site(k,t,0,0,&[])==Some(t)
    }

    /// Check the eight immediate plots. Align opposite rows at the
    /// nearest edge of a two or four tile depot, allowing access by
    /// walking over the fields. Use a second ring on the open side.
    fn terraces(&self,v:&View<'_>, corner:TileCoord,kind:B, outer:bool)->Vec<TileCoord> {
        let w=B::Farm.side();
        let h=B::Farm.depth();
        let mut plots=Vec::new();
        let left=-w;
        let right=kind.side().max(w);
        let top=-h;
        let bottom=kind.depth().max(h);
        for (x,y) in [(0,top),(0,bottom),(left,0),(right,0),(left,top),(right,bottom),
                       (left,bottom),(right,top)] {
            let at=shift(corner,x,y);
            if self.available_plot(v,B::Farm,at) {plots.push(at);}
        }
        if outer && plots.len()<2 {
            for i in [0,left,right] {
                for (x,y) in [(i,top-h),(i,bottom+h),(left-w,i),(right+w,i)] {
                    let at=shift(corner,x,y);
                    if self.available_plot(v,B::Farm,at) {plots.push(at);}
                }
            }
        }
        plots
    }

    fn next_mill(&mut self,v:&View<'_>,o:&mut Out<'_>,labor:&[(TileCoord,i64)]) {
        let mills=v.total(B::Mill);
        let towns=v.towns.len();
        if self.orchard.mill>v.now || towns==0 || mills>=2+v.total(B::Farm)/6
            || mills>v.done(B::Mill)+v.count/320 || self.banned(KIND,B::Mill as u64)
            || o.bank.wood<v.building_cost(B::Mill).wood+v.building_cost(B::Farm).wood
            || !v.can(B::Mill) {return;}
        self.orchard.mill=v.now+10;
        let mut options=Vec::new();
        let (w,h)=v.w.map_size();
        // Alternate close clearings with land beyond the ring of
        // houses. A sawmill or mine can become a food district.
        let anchors:Vec<_>=v.b.iter().filter(|b|b.complete() &&
            matches!(b.kind(),B::TownCenter|B::LumberCamp|B::MiningCamp)).map(|b|b.center()).collect();
        if anchors.is_empty() {return;}
        for _ in 0..28 {
            let i=self.orchard.next;
            self.orchard.next+=1;
            let base=anchors[i%anchors.len()];
            let angle=(i/anchors.len()+i%anchors.len()*9) as f64 * 2.39996323;
            let d=[14.,23.,10.,30.,17.][(i/anchors.len()+i)%5];
            let t=shift(base,(angle.cos()*d) as i32,(angle.sin()*d) as i32);
            if t.x<7 || t.y<7 || t.x>w-9 || t.y>h-9 || self.covered(t,23)
                || v.w.passable(t)!=Some(true) || self.cursed(t,7)
                || self.losses.iter().rev().take(16).any(|l|near(t,l.1,15))
                || v.foes.iter().take(128).any(|u|self.armed(v,u)&&near(t,u.tile(),22))
                || v.b.iter().any(|b|matches!(b.kind(),B::TownCenter|B::Mill)&&near(t,b.center(),9))
                {continue;}
            let cost=labor.iter().map(|(p,extra)|distance_squared(*p,t)+extra).min().unwrap_or(5000);
            if cost>1400 {continue;}
            options.push((cost+distance_squared(t,v.hold(t))/4,t));
        }
        options.sort_unstable();
        let mut best=None;
        for (cost,at) in options.into_iter().take(4) {
            let Some(p)=v.w.find_build_site(B::Mill,at,4,0,&[]) else {continue;};
            if !self.available_plot(v,B::Mill,p) || self.abroad(p,8) {continue;}
            let slots=self.terraces(v,p,B::Mill,false).len() as i64;
            if slots<3 {continue;}
            let bid=(slots*92-cost,p);
            if best.is_none_or(|x|bid>x) {best=Some(bid);}
        }
        if let Some((_,at))=best && self.break_ground(v,o,B::Mill,at,1) {
            self.orchard.mill=v.now+if v.count>=280 {12} else {22};
        }
    }

    pub fn orchards(&mut self,v:&View<'_>,o:&mut Out<'_>,mut flow:Flow) {
        let farms=v.total(B::Farm);
        flow.logs=o.bank.wood;
        let cost=v.building_cost(B::Farm);
        let count=flow.rows(cost.wood,farms,farms-v.done(B::Farm));
        if count==0 || v.done(B::Mill)==0 || !v.can(B::Farm) || o.sent>42
            || self.banned(KIND,B::Farm as u64)
            || !self.due("terrace",v.now,if v.count>=230 {4} else {7}) {return;}
        // Don't interrupt an existing grower or a full cart. Prefer
        // cutters already on the move when the timber pile is large.
        let spare=flow.logs>460 || self.work.census[1]>self.work.target[1]+3;
        let mut hands=Vec::new();
        for u in &v.v {
            if o.busy.contains(&u.id()) || matches!(u.state.task,UnitTask::Building|UnitTask::Seeding|UnitTask::Farming)
                || u.state.hunt_target.is_some() || u.state.gathering==Some(R::Food) {continue;}
            let extra=if u.idle() {0} else if u.state.gathering==Some(R::Wood) && spare {40}
                else if u.state.gathering.is_some() {165} else {continue};
            hands.push((u.tile(),extra));
        }
        if hands.is_empty() || farms>self.work.census[0]+v.count/7 && flow.idle<6 {return;}
        let hubs:Vec<_>=v.b.iter().filter(|b|b.complete() &&
            matches!(b.kind(),B::Mill|B::TownCenter)).collect();
        if hubs.is_empty() {return;}
        let mut candidates=Vec::new();
        let start=self.orchard.last%hubs.len();
        if self.orchard.hubs.len()>2*hubs.len()+8 {
            self.orchard.hubs.retain(|_,t|*t>v.now);
        }
        self.orchard.last+=7;
        for b in hubs.iter().cycle().skip(start).take(hubs.len().min(14)) {
            let at=b.center();
            if self.orchard.hubs.get(&b.id()).is_some_and(|&t|t>v.now)
                || self.keep.posts.contains(&b.id()) || self.covered(at,15)
                || v.foes.iter().take(80).any(|e|self.armed(v,e)&&near(at,e.tile(),13)) {continue;}
            let cost=hands.iter().map(|(p,extra)|distance_squared(*p,at)+extra).min().unwrap_or(5000);
            if cost<900 {candidates.push((cost,b.id(),*b));}
        }
        candidates.sort_unstable_by_key(|x|(x.0,x.1));
        let mut placed=0;
        for (_,id,b) in candidates.into_iter().take(3) {
            let mut sites=self.terraces(v,b.footprint().min,b.kind(),v.count>=145);
            if sites.is_empty() {
                self.orchard.hubs.insert(id,v.now+160);
                continue;
            }
            sites.sort_by_cached_key(|t| {
                let c=shift(*t,1,1);
                distance_squared(c,b.center())*5+hands.iter().map(|(p,w)|distance_squared(c,*p)+w).min().unwrap_or(999)
            });
            for at in sites {
                if placed>=count || !o.has(cost) {return;}
                if self.break_ground(v,o,B::Farm,at,1) {placed+=1;} else {break;}
            }
        }
        if placed<count && flow.logs>=235 {self.next_mill(v,o,&hands);}
    }
}
