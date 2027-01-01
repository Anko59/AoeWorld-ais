//! Secure the first additional training queues. On close starts there
//! may not be a single resource patch far enough from every enemy.
//! Price actual footprints near home before sending a travelling crew.
use super::{Ai,View,Out,GOAL,SITE,NODE,near,gap,around,key,fort};
use aoe_sdk::{BuildingKind as B,TileCoord,ResourceKind as R,Tech,UnitTask,Order};

#[derive(Default)]
pub struct Suburbs {
    pub reserve:u32,
    pub next:u64,
    pub start:u64,
    pub rests:u64,
    plot:Option<(TileCoord,u64)>,
}

impl Ai {
    /// Reserve a triad of towns before founding distant provinces,
    /// looking for protected land with direct access to materials.
    fn local_ground(&self,v:&View<'_>,tight:bool)->Option<TileCoord>{
        let kind=B::TownCenter;
        let mut sites=Vec::new();
        let mut avoid=Vec::new();
        let (width,height)=v.w.map_size();
        let mut aims=Vec::new();
        for r in [16.,27.] {
            for i in 0..12 {
                let a=std::f64::consts::TAU*(i as f64)/12.;
                aims.push(TileCoord::new(v.home.x+(r*a.cos()) as i32,v.home.y+(r*a.sin()) as i32));
            }
        }
        let forest=self.timber.stock<420 && v.eco.state.recent_deliveries[1]<100;
        let outlet=forest && v.towns.len()>=2;
        let mut candidates:Vec<_>=self.grab.chart.values().filter(|(_,p)|near(v.home,*p,
            if outlet {78} else {45})).collect();
        candidates.sort_unstable_by_key(|(stock,at)| {
            let worth=stock[0].min(2400)/if forest {14} else {30}+stock[2].min(1600)/35;
            (gap(v.home,*at) as i32-worth as i32,*at)
        });
        aims.extend(candidates.into_iter().take(7).map(|p|p.1));
        for aim in aims {
            if aim.x<1 || aim.y<1 || aim.x>=width-1 || aim.y>=height-1 {continue;}
            let origin=TileCoord::new(aim.x-2,aim.y-2);
            let Some(site)=v.w.find_build_site(kind,origin,8,0,&avoid) else {continue};
            avoid.push(site);
            if self.banned(SITE,key(site)){continue;}
            let p=TileCoord::new(site.x+2,site.y+2);
            if v.towns.iter().any(|t|near(*t,p,if tight {8}else{12})) ||
                self.banned(GOAL,key(p)) || self.cursed(p,5) ||
                self.covered(p,if tight {14}else{19}) || self.abroad(p,12) ||
                v.foes.iter().any(|e|self.armed(v,e) && near(e.tile(),p,12)) ||
                self.losses.iter().any(|(_,t)|near(*t,p,9)) {continue;}
            let travel=gap(v.home,p) as i32;
            let nearest=self.known.values().map(|k|gap(k.at(),p) as i32-
                if fort(k.kind){9}else{0}).min().unwrap_or(65);
            let mut value=0;
            let mut trees=0;
            for (resource,limit) in [(R::Wood,if forest {98} else {64}),(R::Gold,45),(R::Stone,16),(R::Food,18)] {
                let mut points=0;
                for node in v.w.resources_in(Some(resource),around(p,10)) {
                    if self.banned(NODE,node.id) || v.w.known_water(node.tile) {continue;}
                    let d=gap(node.tile,p) as i32;
                    if resource==R::Wood {trees+=i32::from(node.remaining);}
                    let units=if resource==R::Wood {24} else {85};
                    points+=(node.remaining as i32/units).min(12)*(13-d).max(0)/4;
                }
                value+=points.min(limit);
            }
            let local=v.v.iter().filter(|u|near(u.tile(),p,12)).take(5).count() as i32;
            let colonize=outlet && trees>1300 && nearest>=23;
            let score=travel*2+(travel-24).max(0)*if colonize {0} else {2} + 6*self.detour(p)
                +(24-nearest).max(0)*4 - value - local*2 - nearest.min(48)/3
                - if colonize {65} else {0};
            sites.push((score,site));
        }
        sites.sort_unstable();
        sites.into_iter().take(14).map(|(_,p)|p).find(|p| {
            let at=TileCoord::new(p.x+2,p.y+2);
            if !v.v.iter().any(|u|v.reach(u.tile(),at)){return false;}
            let length=v.w.land_route(v.home,at).map_or(0,|p|p.len());
            length==0 || length<=gap(v.home,at) as usize+if tight{29}else{14}
        })
    }

    /// The market should keep buying towards a proven site, even when
    /// the first small wood purchase ends the low-stock alarm.
    pub fn suburbs(&mut self,v:&View<'_>,o:&mut Out<'_>,pressed:bool)->bool {
        let n=v.count;
        let b=B::TownCenter;
        let towns=v.total(b);
        let price=v.building_cost(b);
        self.suburbs.reserve=0;
        if !(v.castle() || v.studying(Tech::CastleAge)) || towns>=3 || towns==0 ||
            !self.grab.treks.is_empty() || n>68 {return false;}
        if self.suburbs.start==0 {self.suburbs.start=v.now;}
        self.grab.want=3;
        let second=towns==1;
        if !second && (n<29 || pressed || self.treeless(v) && (n<36 || v.eco.state.recent_deliveries[2]<205)) {
            return true;
        }
        if v.towns.len()<towns {return true;}
        if v.now<self.suburbs.rests {return false;}
        if o.bank.stone<price.stone {
            self.grab.short_stone=true;
            return false;
        }
        let elapsed=v.now-self.suburbs.start;
        if pressed && (v.total(B::Barracks)==0 || self.war.danger()>7.) {return false;}
        if self.suburbs.plot.is_none_or(|(_,t)|t<=v.now) {
            if v.now<self.suburbs.next {return false;}
            self.suburbs.next=v.now+22;
            let tight=elapsed>90 || !second;
            let Some(site)=self.local_ground(v,tight) else{return false;};
            self.suburbs.plot=Some((site,v.now+84));
        }
        let Some((origin,_))=self.suburbs.plot else{return false;};
        let center=TileCoord::new(origin.x+2,origin.y+2);
        let dry=self.lumber_short(v);
        let s=v.eco.stockpile();
        let r=v.eco.state.recent_deliveries;
        if v.castle() && o.has(price) && o.sent<72 {
            let mut builders:Vec<_>=v.v.iter().filter(|u|!o.busy.contains(&u.id()) &&
                !matches!(u.state.task,UnitTask::Building | UnitTask::Seeding) && v.reach(u.tile(),center))
                .map(|u| {
                    let cost=gap(u.tile(),center) as i32 + if u.idle(){0}
                        else if u.state.task==UnitTask::Farming || u.state.hunt_target.is_some(){22}
                        else if u.state.carried.is_some(){9} else {4};
                    (cost,u.id())
                }).collect();
            builders.sort_unstable();
            let builders:Vec<_>=builders.into_iter().take(if second{7}else{6}).map(|p|p.1).collect();
            if builders.len()>=3 && !self.banned(SITE,key(origin)) {
                o.busy.extend(builders.iter().copied());
                self.land.pending.push((b,origin));
                self.send(o,Order::Build{builders,kind:b,origin},"suburb",SITE,key(origin));
                eprintln!("{}s town {} on {:?}, stock {:?}",v.now,towns+1,center,s);
                o.save(price);
                self.suburbs.plot=None;
                self.suburbs.next=v.now+4;
                self.grab.short_stone=false;
                return true;
            }
            self.suburbs.plot=None;
            return false;
        }
        let enough_food=s.food>160 || r[0]>180 || v.total(B::Farm)>=8;
        if dry && r[1]<40 && r[2]<35 && s.gold<60 && elapsed>100 {
            // No prospect of financing a new town. Allow the camp
            // search to borrow the treasury before the next attempt.
            self.suburbs.rests=v.now+48;
            return false;
        }
        if enough_food || second && !v.castle() {
            self.grab.short_stone=false;
            self.suburbs.reserve=price.wood;
            let mut reserve=price;
            if v.eco.free_population()<=1 && v.total(B::House)==v.done(B::House) && v.castle() {
                reserve.wood=o.bank.wood.saturating_sub(v.building_cost(B::House).wood);
            }
            o.save(reserve);
            if dry && v.done(B::Market)>0 && s.wood<price.wood && (r[2]>85 || s.food>=450) {
                let lot=(v.eco.market_prices().wood as u32*130).div_ceil(100);
                o.bank.gold=o.bank.gold.saturating_sub(lot);
            }
        }
        true
    }
}
