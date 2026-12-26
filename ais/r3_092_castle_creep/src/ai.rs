//! Castle Creep: a Steward-backed economy pays for a road of Towers and Castles.
//! The foremost fort is the army's rally, refuge and training anchor.
mod economy;
mod creep;
mod war;

use aoe_sdk::{
    Age, Building, BuildingKind as B, CommandResult, EntityId, Event, Order, PlayerId,
    ResourceKind as R, Stockpile, Tech, TileCoord, TileRect, Unit, UnitKind as U, World,
    distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub(crate) enum Ask { Site(B, TileCoord), Goal(TileCoord), Farm(EntityId), Other }

#[derive(Clone, Copy)]
pub(crate) struct Known {
    pub owner: PlayerId,
    pub kind: B,
    pub at: TileCoord,
    pub area: TileRect,
}

#[derive(Default)]
pub struct Ai {
    pub(crate) home: Option<TileCoord>,
    pub(crate) asked: BTreeMap<u64, Ask>,
    pub(crate) timers: BTreeMap<&'static str, u64>,
    pub(crate) bad_sites: Vec<(TileCoord, u64)>,
    pub(crate) no_site: BTreeMap<B, u64>,
    pub(crate) bad_goals: BTreeMap<TileCoord, u64>,
    pub(crate) known: BTreeMap<EntityId, Known>,
    pub(crate) fallen: Vec<(TileCoord, u64)>,
    pub(crate) crew: BTreeSet<EntityId>,
    pub(crate) route: Vec<TileCoord>,
    pub(crate) route_to: Option<TileCoord>,
    pub(crate) front: Option<EntityId>,
    pub(crate) rallies: BTreeMap<EntityId, TileCoord>,
    pub(crate) host: BTreeSet<EntityId>,
    pub(crate) victim: Option<PlayerId>,
    pub(crate) search: usize,
    pub(crate) home_hit: u64,
    pub(crate) progress: BTreeMap<EntityId, u16>,
    pub(crate) farm_wait: BTreeMap<EntityId, u64>,
    pub(crate) steward_off: bool,
    pub(crate) hunt_wait: BTreeMap<EntityId, u64>,
}

pub fn new() -> impl Player { Ai::default() }

pub(crate) struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub research: Vec<Tech>,
    pub now: u64,
    pub hz: u64,
    pub sent: usize,
}

impl Turn<'_> {
    pub fn unit_cost(&self, kind: U) -> Stockpile {
        self.world.civilisation().map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &self.research))
    }
    pub fn building_cost(&self, kind: B) -> Stockpile {
        self.world.civilisation().map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, &self.research))
    }
    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world.civilisation().map_or_else(|| rules::tech_cost(tech), |c| c.tech_cost(tech, &self.research))
    }
    pub fn has(&self, c: Stockpile) -> bool {
        let b = self.bank;
        b.food >= c.food && b.wood >= c.wood && b.gold >= c.gold && b.stone >= c.stone
    }
    pub fn pay(&mut self, c: Stockpile) -> bool {
        if !self.has(c) { return false; }
        self.save(c); true
    }
    pub fn save(&mut self, c: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(c.food);
        self.bank.wood = self.bank.wood.saturating_sub(c.wood);
        self.bank.gold = self.bank.gold.saturating_sub(c.gold);
        self.bank.stone = self.bank.stone.saturating_sub(c.stone);
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let mut turn = Turn {
            world, orders, bank: eco.stockpile(), research: eco.researched().collect(),
            now: world.tick(), hz: u64::from(world.tick_hz().max(1)), sent: 0,
        };
        if let Some(town) = world.town_center() {
            if self.home.is_none() { self.home = Some(town.center()); }
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(Unit::tile);
        }
        self.learn(&turn, events);
        self.remember(world);
        // Fortifications have first claim on the stock; fields and optional schools
        // must not spend the next link's price before the creep sees it.
        creep::run(self, &mut turn);
        economy::run(self, &mut turn, &eco);
        war::run(self, &mut turn);
        if self.due("report", turn.now, 120 * turn.hz) {
            let s = eco.stockpile();
            eprintln!("{}m {:?} v{} f{} w{} g{} s{} tc{} towers{} castles{} crew{} host{} known{} front{:?}",
                world.seconds()/60, eco.age(), world.my_units(Some(U::Villager)).len(),
                s.food,s.wood,s.gold,s.stone,world.my_buildings(Some(B::TownCenter)).len(),
                world.my_buildings(None).iter().filter(|b|b.kind().is_tower()).count(),
                world.my_buildings(Some(B::Castle)).len(),self.crew.len(),self.host.len(),self.known.len(),self.front);
        }
    }
}

impl Ai {
    pub(crate) fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next { return false; }
        *next = now + wait; true
    }
    pub(crate) fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        if turn.sent >= 40 { return; }
        turn.sent += 1;
        let seq = turn.orders.send(order);
        self.asked.insert(seq, ask);
    }
    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(ask) = self.asked.remove(sequence) && *result != CommandResult::Accepted {
                        match ask {
                            Ask::Site(kind, at) => {
                                if *result != CommandResult::RejectedInsufficientResources {
                                    self.bad_sites.push((at, turn.now + 120 * turn.hz));
                                    self.no_site.insert(kind, turn.now + 3 * turn.hz);
                                }
                            }
                            Ask::Goal(at) => { self.bad_goals.insert(at, turn.now + 25 * turn.hz); }
                            Ask::Farm(id) => { self.farm_wait.insert(id,turn.now+120*turn.hz); }
                            Ask::Other => {}
                        }
                    }
                }
                Event::BuildingDestroyed { id, mine, .. } => {
                    if let Some(k) = self.known.remove(id) && k.kind == B::TownCenter {
                        self.fallen.push((k.at, turn.now));
                    }
                    if *mine {
                        self.crew.retain(|v| turn.world.unit(*v).is_some());
                        if self.front == Some(*id) { self.front = None; }
                    }
                    if self.victim.is_some_and(|v| !self.known.values().any(|k| k.owner == v && trains(k.kind))) {
                        self.victim = None;
                    }
                }
                Event::UnderAttack { tile, .. } => {
                    if self.home.is_some_and(|h| near(h,*tile,35)) { self.home_hit = turn.now; }
                }
                _ => {}
            }
        }
        self.bad_sites.retain(|(_,t)| *t > turn.now);
        self.bad_goals.retain(|_,t| *t > turn.now);
        self.fallen.retain(|(_,t)| turn.now < *t + 600 * turn.hz);
    }
    fn remember(&mut self, world: &World) {
        for b in world.known_enemy_buildings() {
            if b.kind() == B::Road { continue; }
            let area = b.footprint();
            self.known.insert(b.id(), Known { owner:b.owner(),kind:b.kind(),
                at:TileCoord::new((area.min.x+area.max.x)/2,(area.min.y+area.max.y)/2),area });
        }
    }

    /// One essential foundation at a time; unaffordable wishes reserve their price.
    pub(crate) fn build(&mut self, turn: &mut Turn<'_>, kind: B, at: TileCoord, radius: i32,
        hands: usize, villagers: &[Unit], busy: &mut BTreeSet<EntityId>) -> bool {
        if self.no_site.get(&kind).is_some_and(|t| *t > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
            || rules::building_required_age(kind) > turn.world.economy().map(|e|e.age()).unwrap_or(Age::Dark)
        { return false; }
        let cost = turn.building_cost(kind);
        if !turn.has(cost) { turn.save(cost); return false; }
        let avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(at,_)|*at).collect();
        let origin = turn.world.find_build_site(kind,at,radius,1,&avoid)
            .or_else(||turn.world.find_build_site(kind,at,radius.max(40),0,&avoid));
        let Some(origin) = origin else { self.no_site.insert(kind,turn.now+5*turn.hz); return false; };
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(turn.world,villagers,origin,busy,&self.crew) {
                busy.insert(v.id()); builders.push(v.id());
            }
        }
        if builders.is_empty() || !turn.pay(cost) { return false; }
        self.no_site.insert(kind,turn.now+2*turn.hz);
        self.send(turn,Order::Build{builders,kind,origin},Ask::Site(kind,origin));
        true
    }

    pub(crate) fn update_route(&mut self, world: &World, home: TileCoord) {
        let (w,h)=world.map_size();
        if self.victim.is_some_and(|v|!self.known.values().any(|k|k.owner==v&&!harmless(k.kind))){self.victim=None;}
        if self.victim.is_none(){
            self.victim=self.known.values().filter(|k|!harmless(k.kind)).min_by_key(|k|(if trains(k.kind){0}else{1},distance_squared(k.at,home))).map(|k|k.owner);
        }
        let target=self.known.values().filter(|k|Some(k.owner)==self.victim&&!harmless(k.kind))
            .min_by_key(|k|(if trains(k.kind){0}else{1},distance_squared(k.at,home)))
            .map(|k|k.at).unwrap_or(TileCoord::new(w-1-home.x,h-1-home.y));
        if self.route_to==Some(target) && !self.route.is_empty() { return; }
        self.route_to=Some(target);
        let start=self.standable(world,home);
        let end=self.standable(world,target);
        let points=world.land_route(start,end).unwrap_or_else(|| {
            if let Some(edge)=world.land_frontier(start,target) {
                let mut p=world.land_route(start,edge).unwrap_or_else(||vec![start,edge]); p.push(target); p
            } else { vec![start,target] }
        });
        let mut route=vec![start];
        for p in points {
            let from=*route.last().unwrap();
            let d=dist(from,p).max(1);
            for s in 1..=d { route.push(along(from,p,s)); }
        }
        self.route=route;
    }
    pub(crate) fn progress(&self, at: TileCoord) -> usize {
        (0..self.route.len()).min_by_key(|i|distance_squared(self.route[*i],at)).unwrap_or(0)
    }
    pub(crate) fn front(&mut self, world: &World) -> Option<Building> {
        let home=self.home?;
        let best=world.my_complete_buildings(None).into_iter()
            .filter(|b|b.kind()==B::Castle||b.kind().is_tower())
            .max_by_key(|b|(self.progress(b.center()),b.kind()==B::Castle,b.id()));
        self.front=best.as_ref().map(Building::id);
        let _=home;
        best
    }
    pub(crate) fn front_tile(&mut self, world: &World) -> TileCoord {
        self.front(world).map(|b|b.center()).or(self.home).unwrap_or(TileCoord::new(0,0))
    }
    pub(crate) fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w,h)=world.map_size();
        let tile=TileCoord::new(tile.x.clamp(2,w-3),tile.y.clamp(2,h-3));
        for ring in 0..10_i32 {
            for dy in -ring..=ring { for dx in -ring..=ring {
                if dx.abs().max(dy.abs())!=ring {continue;}
                let at=TileCoord::new(tile.x+dx,tile.y+dy);
                if world.passable(at)==Some(true) && !self.bad_goals.keys().any(|b|near(*b,at,1))
                    && world.resources_in(None,around(at,0)).is_empty()
                    && !world.my_buildings(None).iter().any(|b|b.footprint().contains(at))
                    && !self.known.values().any(|b|b.area.contains(at)) {return at;}
            }}
        }
        tile
    }
}

pub(crate) fn free_hand<'a>(world:&World,villagers:&'a[Unit],at:TileCoord,busy:&BTreeSet<EntityId>,crew:&BTreeSet<EntityId>)->Option<&'a Unit>{
    villagers.iter().filter(|v|!busy.contains(&v.id())&&!crew.contains(&v.id())
        &&!matches!(v.state.task,aoe_sdk::UnitTask::Building|aoe_sdk::UnitTask::Seeding)
        &&(!world.land_known(v.tile())||!world.land_known(at)||world.land_reachable(v.tile(),at)))
        .min_by_key(|v|((if v.idle(){0}else if v.state.gathering==Some(R::Wood){80}else{160})+distance_squared(v.tile(),at),v.id()))
}
pub(crate) fn harmless(kind:B)->bool{kind.is_wall()||kind.is_gate()||matches!(kind,B::Road|B::Bridge|B::FishTrap|B::Farm)}
pub(crate) fn trains(kind:B)->bool{!rules::trainable(kind).is_empty()}
pub(crate) fn around(at:TileCoord,r:i32)->TileRect{TileRect::new(TileCoord::new(at.x-r,at.y-r),TileCoord::new(at.x+r+1,at.y+r+1))}
pub(crate) fn near(a:TileCoord,b:TileCoord,r:i32)->bool{distance_squared(a,b)<=i64::from(r)*i64::from(r)}
pub(crate) fn dist(a:TileCoord,b:TileCoord)->i32{(distance_squared(a,b)as f64).sqrt()as i32}
pub(crate) fn along(from:TileCoord,to:TileCoord,steps:i32)->TileCoord{
    let d=(distance_squared(from,to)as f64).sqrt().max(1.0);let p=f64::from(steps.min(d as i32))/d;
    TileCoord::new(from.x+(f64::from(to.x-from.x)*p).round()as i32,from.y+(f64::from(to.y-from.y)*p).round()as i32)
}
pub(crate) fn toward(from:TileCoord,to:TileCoord,steps:i32)->TileCoord{along(from,to,steps)}
pub(crate) fn mean(units:&[Unit])->TileCoord{
    let n=units.len().max(1)as i64;let(x,y)=units.iter().fold((0_i64,0_i64),|(x,y),u|(x+i64::from(u.tile().x),y+i64::from(u.tile().y)));
    TileCoord::new((x/n)as i32,(y/n)as i32)
}
