//! Evaluate an expansion by the new short round trips it would open.
//! Keep the first four yards within a single defending army's reach.
use super::{Ai, GOAL, NONE, SITE, NODE, Out, View, around, fort, gap, key, near, toward};
use aoe_sdk::{Age, Building, BuildingKind as B, CommandResult, EntityId, ResourceKind as R,
    Tech, TileCoord, UnitTask, Visibility, distance_squared};
use std::collections::BTreeMap;

const TC:B=B::TownCenter;

#[derive(Default)]
pub struct Grab {
    pub want:usize,
    pub short_stone:bool,
    failed:u64,
    pub waiting:bool,
    // Includes allies, whose buildings do not appear in the enemy list.
    pub foreign:BTreeMap<EntityId,TileCoord>,
    page:u64,
    last:u64,
}

fn sub(t:TileCoord,x:i32,y:i32)->TileCoord {
    TileCoord::new(t.x-x,t.y-y)
}

#[derive(Default)]
struct Cell {
    value:i32,
    best:Option<(i32,TileCoord)>,
}

struct Source {
    at:TileCoord,
    good:usize,
    stock:i32,
    // Existing distance to a usable drop.
    trip:i32,
}

// Distance in tiles outside a footprint, including a tile for the worker.
fn walk(p:TileCoord,b:TileCoord,w:i32)->i32 {
    let x=(p.x-b.x).abs().saturating_sub(w).max(0);
    let y=(p.y-b.y).abs().saturating_sub(w).max(0);
    x.max(y)+x.min(y)/2
}

impl Ai {
    fn register(&mut self,v:&View<'_>) {
        let g=&mut self.grab;
        let me=v.w.me();
        if v.w.diplomacy().is_none_or(|d| d.seats.iter().all(|s|
            Some(s.player)==me || s.stance==aoe_sdk::DiplomaticStance::Enemy)) {
            g.foreign.clear();
            return;
        }
        let last=v.b.iter().map(|b|b.id().0).chain(v.v.iter().map(|u|u.id().0)).max().unwrap_or(0);
        g.last=g.last.max(u64::from(last));
        for i in g.page..(g.page+350).min(g.last+1) {
            let id=EntityId(i as _);
            if let Some(b)=v.w.building(id).filter(|b|Some(b.owner())!=me) {
                g.foreign.insert(id,b.center());
            } else {g.foreign.remove(&id);}
        }
        g.page=if g.page+350>g.last {0} else {g.page+350};
    }

    pub fn abroad(&self,at:TileCoord,reach:i32)->bool {
        self.grab.foreign.values().filter(|t|near(**t,at,reach)).take(2).count()>=2
    }

    /// Sites next to a deposit already served by a camp add little.
    /// The second pass computes the marginal benefit at the real footprint.
    fn new_yard(&self,v:&View<'_>,anchor:TileCoord,tight:bool)->Option<TileCoord>{
        let small=v.towns.len()<4;
        let town:Vec<_>=v.b.iter().filter(|b|b.kind()==TC).map(Building::center).collect();
        let reach=if small {38} else {48};
        let mut drops:[Vec<_>;4]=std::array::from_fn(|_|vec![]);
        for b in v.b.iter().filter(|b|near(b.center(),anchor,reach+15)) {
            let k=match b.kind() {
                B::Mill=>0,B::LumberCamp=>1,B::MiningCamp=>2,TC=>4,_=>continue
            };
            for i in 0..4 {
                if k==4 || i==k || k==2 && i==3 {
                    drops[i].push((b.center(),b.kind().side()/2+1));
                }
            }
        }
        let low=self.land.wood<850 || self.work.barren;
        let gem=if self.land.gold_room<10+v.count/4 {77} else {42};
        let wt=[if small {25}else{7},if low {14}else{8},gem,if self.land.stone_room==0 && small {47}else{20}];
        let mut cells=BTreeMap::<(i32,i32),Cell>::new();
        let mut nodes=vec![];
        let mut deposits=v.w.resources_in(None,around(anchor,reach));
        if deposits.len()>1100 {
            deposits.select_nth_unstable_by_key(1099, |p|(p.kind==R::Wood,distance_squared(p.tile,anchor),p.id));
            deposits.truncate(1100);
        }
        for p in deposits {
            let a=p.tile;
            if p.remaining==0 || self.banned(NODE,p.id) || v.w.known_water(a) {continue;}
            let k=match p.kind {R::Wood=>1,R::Gold=>2,R::Stone=>3,R::Food=>0};
            let trip=drops[k].iter().map(|&(b,w)|walk(a,b,w)).min().unwrap_or(40).min(12);
            if trip<2 {continue;}
            let stale=k==1 && v.w.visibility(a)!=Visibility::Visible;
            let stock=wt[k]*(p.remaining as i32).min(85)/85 / if stale {2} else {1};
            let cell=cells.entry((a.x/7,a.y/7)).or_default();
            let priority=stock*trip/10;
            cell.value+=priority;
            if cell.best.is_none_or(|(q,_)|priority>q) {cell.best=Some((priority,a));}
            nodes.push(Source{at:a,good:k,stock,trip});
        }
        let mut shortlist=Vec::new();
        let (w,h)=v.w.map_size();
        let away=|p|town.iter().map(|&q|gap(p,q) as i32).min().unwrap_or(0);
        for c in cells.values() {
            if let Some((_,a))=c.best {
                let d=away(a);
                if d>=6 {shortlist.push((d*5+(d-19).max(0)*4-c.value.min(160),a));}
            }
        }
        shortlist.sort_unstable();
        shortlist.truncate(if small {14} else {10});
        let off=TC.side()/2;
        let mut origins=Vec::new();
        let mut seeds:Vec<_>=shortlist.into_iter().map(|(_,a)|a).collect();
        for (x,y) in [(12,0),(0,12),(-12,0),(0,-12),(9,9),(-9,9),(9,-9),(-9,-9)] {
            seeds.push(sub(anchor,x,y));
        }
        let min=if tight {6} else if small {9}else{12};
        for a in seeds {
            if a.x<2 || a.y<2 || a.x>=w || a.y>=h {continue;}
            let center=sub(a,off,off);
            let Some(site)=v.w.find_build_site(TC,center,if tight {13}else{7},0,&[]) else {continue;};
            let at=sub(site,-off,-off);
            let d=away(at);
            if d<min || self.banned(SITE,key(site)) || self.banned(GOAL,key(site)) ||
                self.cursed(at,6) || self.abroad(at,9) || !v.approach(at) ||
                self.known.values().any(|b|near(b.at(),at,if fort(b.kind){if tight {17}else{25}}else{10})) ||
                v.foes.iter().any(|u|near(u.tile(),at,17) && self.armed(v,u)) ||
                self.losses.iter().any(|(_,p)|near(*p,at,11)) {continue;}
            if self.land.pending.iter().any(|&(b,t)| site.x<t.x+b.side() && site.x+TC.side()>t.x &&
                site.y<t.y+b.depth() && site.y+TC.depth()>t.y) {continue;}
            let mut credits=[0;4];
            for node in &nodes {
                let run=walk(node.at,at,off+1);
                if run>8 || run>=node.trip {continue;}
                let saved=(node.trip-run).min(6);
                credits[node.good]+=node.stock*saved*(10-run)/60;
            }
            let income=credits[0].min(75)+credits[1].min(if low {160}else{103})+
                credits[2].min(175)+credits[3].min(77);
            let start=v.v.iter().filter(|u|!matches!(u.state.task,UnitTask::Building|UnitTask::Seeding))
                .min_by_key(|u|distance_squared(u.tile(),at)).map(|u|u.tile()).unwrap_or(anchor);
            let march=gap(start,at) as i32;
            let wire=if small {(gap(v.home,at) as i32-21).max(0)*6} else {0};
            let fresh=if d>=13 {0}else{(13-d)*6};
            let score=income-3*march-2*d-wire-fresh-(d-23).max(0)*6;
            origins.push((-score,site,start,at));
        }
        origins.sort_unstable();
        origins.dedup();
        let mut best=None;
        for (score,site,start,at) in origins.into_iter().take(5) {
            if best.is_some_and(|(val,_)|score>=val){break;}
            let direct=gap(start,at) as i32;
            let steps=v.w.land_route(start,at).map_or(direct+9,|p|p.len() as i32);
            if steps>direct*2+16 && !tight { continue; }
            let cost=score+8*(steps-direct).max(0);
            if best.is_none_or(|(s,_)|cost<s) {best=Some((cost,site));}
        }
        best.map(|p|p.1)
    }

    pub fn settle(&mut self,v:&View<'_>,o:&mut Out<'_>,pressed:bool) {
        self.grab.short_stone=false;
        self.grab.waiting=false;
        if !v.castle() && !v.studying(Tech::CastleAge) || v.towns.is_empty() || !v.can(TC) {return;}
        if self.due("register",v.now,8) { self.register(v); }
        let founded=v.total(TC);
        let n=v.count;
        let men=v.men.len();
        let s=v.eco.stockpile();
        let [food,wood,gold,_]=v.eco.state.recent_deliveries;
        let room=if n<26 {2} else if n<44 {3} else if n<71 {4}
            else if n<92 {5} else {(6+(n-92)/30).min(34)};
        self.grab.want=room;
        let poor=self.work.barren && s.wood<440;
        let delayed=self.grab.failed>0 && v.now<self.grab.failed+20;
        if founded>=room || delayed || founded>v.towns.len()+n/120 ||
            founded>=2 && (pressed || poor && (founded>=3 || gold<110) ||
            n<50 && food<145 && s.food<145 || (s.food<120 && food<110*founded as u64 && v.done(B::Farm)<6*founded)) ||
            founded>=3 && (men<[0,0,0,4,12,22][founded.min(5)]+6*founded.saturating_sub(5)
                || founded>=4 && v.age==Age::Castle && !v.studying(Tech::ImperialAge) && s.wood<575
                || s.wood<330 && wood<170) {return;}
        let cost=v.building_cost(TC);
        self.grab.short_stone=s.stone<cost.stone;
        if self.grab.short_stone {
            if v.eco.state.recent_deliveries[3]>=40 && s.stone+55>=cost.stone {o.bank.wood=o.bank.wood.saturating_sub(cost.wood/2);}
            return;
        }
        // While ageing we can still build a field from the forecast surplus.
        let seconds=if v.castle() {0} else {
            v.b.iter().filter(|b|b.kind()==TC).flat_map(|b|&b.state.production_queue)
                .map(|q|q.total_ticks.saturating_sub(q.progress_ticks)/10).max().unwrap_or(0)
        };
        let mut bill=cost;
        bill.wood=cost.wood.saturating_sub((wood*seconds.saturating_sub(12)/90).min(300) as u32);
        if !v.castle() || !o.has(cost) || !self.due("new yard",v.now,6) {
            self.grab.waiting=true;
            o.save(bill);
            return;
        }
        let anchor=if founded<4 {v.home} else {
            v.towns[((v.now/6) as usize)%v.towns.len()]
        };
        let tight=self.grab.failed>0 && v.now<self.grab.failed+120;
        let Some(site)=self.new_yard(v,anchor,tight) else {
            self.grab.failed=v.now;
            return;
        };
        let hands=if n<=25 {6} else if n<=40 {7} else {9};
        if self.break_ground(v,o,TC,site,hands) {
            self.grab.failed=0;
            self.ban(GOAL,key(site),v.now+120);
            eprintln!("{}s charter {} at {},{} with {} workers",v.now,founded+1,site.x,site.y,n);
        } else {
            self.ban(GOAL,key(site),v.now+75);
        }
    }

    /// A foundation that cannot be worked on counts as hopeless much sooner.
    pub fn hopeless(&mut self, building: u64, r: CommandResult) {
        if matches!(
            r,
            CommandResult::RejectedInvalidPlacement | CommandResult::RejectedUnreachable
        ) {
            *self.strikes.entry((NONE, building)).or_insert(0) += 3;
        }
    }

    /// The kit of each town: a Tower on the enemy's side, and a Barracks of its own.
    pub fn kit(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !v.castle() || v.towns.len() < 2 || !self.due("kit", v.now, 4) {
            return;
        }
        let near_by = |kind: B, at: TileCoord, reach: i32| {
            v.b.iter().any(|b| b.kind() == kind && near(b.center(), at, reach))
        };
        let open = |kind: B| v.total(kind) - v.done(kind);
        let foe = |at: TileCoord| {
            self.known
                .values()
                .map(super::Known::at)
                .min_by_key(|k| (distance_squared(*k, at), *k))
        };
        let schools = v.total(B::Barracks)<v.count/17+1;
        if !schools && (o.bank.stone < 100 || o.bank.wood < 40) { return; }
        // The town nearest to an enemy first.
        let mut towns = v.towns.clone();
        towns.sort_by_cached_key(|t| (foe(*t).map_or(i64::MAX, |f| distance_squared(f, *t)), *t));
        let bare = towns.iter().copied().find(|t| {
            ![B::WatchTower, B::GuardTower, B::Keep, B::Castle].iter().any(|k| near_by(*k, *t, 14))
        });
        let school = towns.iter().copied().find(|t| !near_by(B::Barracks, *t, 20));
        let tower_spot = bare.map(|t| foe(t).map_or(t, |f| toward(t, f, 7)));
        if let Some(at) = school
            && schools
            && open(B::Barracks) < 2 + v.count / 80
        {
            self.build(v, o, B::Barracks, at, 14, 3);
        }
        // A town comes before a Tower, unless stone for both is there.
        let price = v.building_cost(B::WatchTower);
        let kept = if self.grab.want > v.total(B::TownCenter) {
            v.building_cost(B::TownCenter).stone
        } else {
            0
        };
        if let Some(at) = tower_spot
            && open(B::WatchTower) < 2 && (v.count>=100 || v.eco.stockpile().wood>310)
            && v.eco.stockpile().stone >= price.stone + kept + if v.total(B::Castle)<1+v.count/130 {590}else{0}
            && o.has(price)
        {
            self.build(v, o, B::WatchTower, at, 7, 3);
        }
    }
}
