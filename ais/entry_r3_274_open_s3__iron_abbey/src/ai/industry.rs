//! Choose between actual buildable sites on the edge of a deposit.
//! A rich cell that has no open ground can have very little value.
//! The return on construction comes from shortening many round trips.
use super::{Ai, View, Out, near, around, key, gap, NODE, SITE, KIND, GOAL, plan};
use aoe_sdk::{TileCoord,BuildingKind as B, ResourceKind as R, distance_squared, Visibility};

fn walk(a:TileCoord, b:TileCoord, side:i32)->i32 {
    let x=((a.x-b.x).abs()-side/2).max(0);
    let y=((a.y-b.y).abs()-side/2).max(0);
    x.max(y)+x.min(y)/2
}

impl Ai {
    /// Evaluate a few different edges. Keep one clear side of a mine
    /// free for workers and favour sites close to the homeward edge.
    pub(super) fn depot(&mut self,v:&View<'_>,o:&mut Out<'_>,r:R,at:TileCoord,hands:usize,first:bool)->bool {
        let kind=match r {R::Wood=>B::LumberCamp,R::Food=>B::Mill,_=>B::MiningCamp};
        if self.banned(KIND,kind as u64) || !v.can(kind) || !o.has(v.building_cost(kind)) {return false;}
        let drops:Vec<_>=v.b.iter().filter(|b|matches!(b.kind(),B::TownCenter) || b.kind()==kind)
            .filter(|b|near(b.center(),at,28)).map(|b|(b.center(),b.kind().side())).collect();
        let mut nodes=v.w.resources_in(Some(r),around(at,9));
        if !first && !nodes.iter().any(|p|near(p.tile,at,5) && !self.banned(NODE,p.id)) {
            self.land.no_site=true;
            return false;
        }
        nodes.retain(|p|!self.banned(NODE,p.id) && p.remaining>=5 && !v.w.known_water(p.tile));
        nodes.sort_unstable_by_key(|p|(distance_squared(p.tile,at),p.id));
        nodes.truncate(42);
        let faces:Vec<_>=nodes.iter().map(|p|{
            let previous=drops.iter().map(|&(d,side)|walk(d,p.tile,side)).min().unwrap_or(24);
            let stock=if v.w.visibility(p.tile)==Visibility::Visible || r==R::Gold {p.remaining}
                else {p.remaining-p.remaining/3};
            (p.tile,previous,stock)
        }).collect();
        let mut avoid=Vec::new();
        let mut sites=Vec::new();
        let base=v.hold(at);
        let mut seeds=vec![at];
        for &(t,_,_) in &faces {
            if seeds.len()==4 {break;}
            if !seeds.iter().any(|p|near(*p,t,3)) {seeds.push(t);}
        }
        for &seed in &seeds {
            let origin=TileCoord::new(seed.x-kind.side()/2,seed.y-kind.depth()/2);
            for _ in 0..if seed==at {4} else {1} {
                let Some(site)=v.w.find_build_site(kind,origin,if first {8} else {6},0,&avoid) else {break;};
                avoid.push(site);
                let centre=TileCoord::new(site.x+kind.side()/2,site.y+kind.depth()/2);
                if self.banned(SITE,key(site)) || self.detour(centre)>10
                    || self.land.pending.iter().any(|(b,p)|site.x<p.x+b.side() && p.x<site.x+kind.side()
                        && site.y<p.y+b.depth() && p.y<site.y+kind.depth())
                    || !first && drops.iter().any(|(p,_)|near(*p,centre,if r==R::Wood {6} else {4}))
                    || self.covered(centre,13) {continue;}
                let mut gains=Vec::new();
                for &(tile,before,stock) in &faces {
                    let after=walk(centre,tile,kind.side());
                    if after>8 {continue;}
                    // Diminishing returns past the first few jobs. A camp
                    // in the forest shouldn't beat a site right on its edge.
                    let gain=plan::trip_gain(before,after,stock,r==R::Gold);
                    gains.push(gain+if first {(7-after).max(0)*14} else {0});
                }
                gains.sort_unstable_by(|a,b|b.cmp(a));
                let gross:i32=gains.iter().take(12).sum();
                let entry=gap(base,centre) as i32;
                let score=gross-6*entry-25*self.detour(centre)-11*walk(centre,at,kind.side());
                if !first && gross<if r==R::Wood {120} else {74} {continue;}
                sites.push((-score,site));
            }
        }
        sites.sort_unstable();
        self.land.no_site=false;
        for (_,site) in sites.into_iter().take(3) {
            if self.break_ground(v,o,kind,site,hands) {return true;}
        }
        if first {return self.build(v,o,kind,at,8,hands);}
        self.land.no_site=true;
        false
    }

    /// Take advantage of a working mine or forest edge found by a
    /// villager who was sent on ahead when the home district ran dry.
    /// No need to risk a large construction party at an untested site.
    pub fn outpost(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if !v.castle() || v.count<27 || o.sent>=42 ||
            !self.due("field search",v.now,if self.work.rush {10} else {24}) {return;}
        let r=v.eco.state.recent_deliveries;
        let s=v.eco.stockpile();
        let n=v.count as u64;
        let timber=s.wood<360 && (r[1]<4*n || self.work.rush);
        let metal=s.gold<410 && r[2]<4*n || self.work.rush && s.gold<870 || r[1]<n && s.wood<175;
        if !timber && !metal {return;}
        let mut choices=Vec::new();
        let mut drops=Vec::new();
        for b in &v.b {
            if matches!(b.kind(),B::TownCenter|B::LumberCamp|B::MiningCamp) {
                drops.push((b.kind(),b.center()));
            }
        }
        for u in &v.v {
            let kind=match u.state.gathering {
                Some(R::Gold) if metal => B::MiningCamp,
                Some(R::Wood) if timber => B::LumberCamp,
                _=>continue
            };
            if !matches!(u.state.task,aoe_sdk::UnitTask::Gathering) || v.total(kind)>v.done(kind) {continue;}
            let at=u.tile();
            if self.banned(GOAL,key(at)) || self.cursed(at,9) {continue;}
            let nearest=drops.iter().filter(|(k,_)|*k==kind || *k==B::TownCenter)
                .map(|&(_,p)|distance_squared(at,p)).min().unwrap_or(5000);
            if nearest<if kind==B::LumberCamp {110} else {68} {continue;}
            choices.push((std::cmp::Reverse(nearest),kind,at));
        }
        choices.sort_unstable();
        for (_,kind,at) in choices.into_iter().take(5) {
            if self.covered(at,20) || self.losses.iter().any(|(_,p)|near(*p,at,16))
                || v.foes.iter().any(|e|self.armed(v,e) && near(e.tile(),at,17)) {continue;}
            let mineral=kind==B::MiningCamp;
            let good=if mineral {R::Gold} else {R::Wood};
            let patch=v.w.resources_in(Some(good),around(at,6));
            let amount:u32=patch.iter().filter(|p|!self.banned(NODE,p.id))
                .map(|p|u32::from(p.remaining)).sum();
            if amount<if mineral {50} else if self.work.rush {195} else {420} {continue;}
            if !o.has(v.building_cost(kind)) {
                if self.work.rush && v.eco.free_population()>3 {o.save(v.building_cost(kind));}
                return;
            }
            if self.depot(v,o,good,at,2,false) {
                self.put_off("field search",v.now+50);
                if !mineral {self.put_off("more timber",v.now+62);}
            } else {self.ban(GOAL,key(at),v.now+115);}
            return;
        }
    }
}
