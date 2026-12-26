//! One Deadly Ball: a resilient town behind one sticky, strength-gated host.
mod economy;
mod war;

use aoe_sdk::{
    BuildingKind as B, CommandResult, EntityId, Event, Order, PlayerId, Stockpile, Tech,
    TileCoord, TileRect, UnitKind as U, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Ask {
    Site(B, TileCoord),
    Target(EntityId),
    Goal(TileCoord),
    Scout,
    Other,
}

#[derive(Clone, Copy)]
pub(crate) struct Known {
    pub owner: PlayerId,
    pub kind: B,
    pub at: TileCoord,
    pub area: TileRect,
}

#[derive(Clone, Copy)]
pub(crate) struct Seen {
    pub owner: PlayerId,
    pub kind: U,
    pub at: TileCoord,
    pub tick: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Profile {
    pub line: U,
    pub siege: bool,
    pub naval: bool,
    pub ranged: bool,
    pub rider: bool,
}

#[derive(Default)]
pub struct Ai {
    pub(crate) home: Option<TileCoord>,
    pub(crate) asked: BTreeMap<u64, Ask>,
    pub(crate) timers: BTreeMap<&'static str, u64>,
    pub(crate) bad_sites: Vec<(TileCoord, u64)>,
    pub(crate) no_site: BTreeMap<B, u64>,
    pub(crate) bad_targets: BTreeMap<EntityId, u64>,
    pub(crate) bad_goals: BTreeMap<TileCoord, u64>,
    pub(crate) known: BTreeMap<EntityId, Known>,
    pub(crate) seen: BTreeMap<EntityId, Seen>,
    pub(crate) profiles: BTreeMap<u16, Profile>,
    pub(crate) progress: BTreeMap<EntityId, u16>,
    pub(crate) idle_since: BTreeMap<EntityId, u64>,
    pub(crate) animal_sent: BTreeMap<EntityId, (TileCoord, u64)>,
    pub(crate) fallen_towns: Vec<(TileCoord, u64)>,
    pub(crate) front: BTreeSet<EntityId>,
    pub(crate) march_sent: BTreeMap<EntityId, (TileCoord, u64)>,
    pub(crate) victim: Option<PlayerId>,
    pub(crate) target: Option<EntityId>,
    pub(crate) search: usize,
    pub(crate) search_goal: Option<(TileCoord, u64)>,
    pub(crate) scout_goal: Option<(TileCoord, u64)>,
    pub(crate) home_hit: u64,
    pub(crate) quiet_since: u64,
    pub(crate) belled: bool,
    pub(crate) scout_manual: bool,
    pub(crate) launches: u32,
    pub(crate) retreat_until: u64,
    pub(crate) manual_opening: bool,
    /// Remember a dangerous meeting so the next muster is genuinely larger.
    pub(crate) feared: BTreeMap<PlayerId, (f64, u64)>,
    /// Last time the host was ordered, used to avoid command churn.
    pub(crate) last_launch: u64,
}

pub fn new() -> impl Player {
    Ai::default()
}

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
        self.world.civilisation().map_or_else(
            || rules::unit_cost(kind),
            |c| c.unit_cost(kind, &self.research),
        )
    }
    pub fn building_cost(&self, kind: B) -> Stockpile {
        self.world.civilisation().map_or_else(
            || rules::building_cost(kind),
            |c| c.building_cost(kind, &self.research),
        )
    }
    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world.civilisation().map_or_else(
            || rules::tech_cost(tech),
            |c| c.tech_cost(tech, &self.research),
        )
    }
    pub fn has(&self, c: Stockpile) -> bool {
        let b = self.bank;
        b.food >= c.food && b.wood >= c.wood && b.gold >= c.gold && b.stone >= c.stone
    }
    pub fn pay(&mut self, c: Stockpile) -> bool {
        if !self.has(c) { return false; }
        self.save(c);
        true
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
            world,
            orders,
            bank: eco.stockpile(),
            research: eco.researched().collect(),
            now: world.tick(),
            hz: u64::from(world.tick_hz().max(1)),
            sent: 0,
        };
        if let Some(town) = world.town_center() {
            let held = self.home.is_some_and(|h| {
                world.my_buildings(Some(B::TownCenter)).iter().any(|b| near(b.center(), h, 4))
            });
            if !held { self.home = Some(town.center()); }
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(aoe_sdk::Unit::tile);
        }
        self.learn(&turn, events);
        self.remember(world);
        for e in world.visible_enemies().iter().filter(|e| e.is_military()) {
            self.seen.insert(e.id(), Seen {
                owner: e.owner(), kind: e.kind(), at: e.tile(), tick: turn.now,
            });
        }
        self.seen.retain(|_, s| turn.now < s.tick + 180 * turn.hz);
        self.feared.retain(|_, (_, until)| *until > turn.now);
        economy::run(self, &mut turn, &eco);
        war::run(self, &mut turn);
        if self.due("report", turn.now, 120 * turn.hz) {
            let s = eco.stockpile();
            let (riders, bows, blades) = self.foe_mix(turn.now, turn.hz);
            eprintln!(
                "{}m {:?} v{} pop{}/{} f{} w{} g{} s{} tc{} farm{} army{} front{} known{} victim{:?} foes{}/{}/{}",
                world.seconds()/60, eco.age(), world.my_units(Some(U::Villager)).len(),
                eco.population(), eco.population_cap(), s.food, s.wood, s.gold, s.stone,
                world.my_buildings(Some(B::TownCenter)).len(), world.my_buildings(Some(B::Farm)).len(),
                world.my_units(None).iter().filter(|u| u.is_military()).count(), self.front.len(),
                self.known.len(), self.victim, riders, bows, blades
            );
        }
    }
}

impl Ai {
    pub(crate) fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next { return false; }
        *next = now + wait;
        true
    }

    pub(crate) fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        if turn.sent >= 44 { return; }
        turn.sent += 1;
        let seq = turn.orders.send(order);
        self.asked.insert(seq, ask);
    }

    pub(crate) fn profile(&mut self, kind: U) -> Profile {
        *self.profiles.entry(kind as u16).or_insert_with(|| {
            let p = rules::unit_profile(kind);
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
                ranged: p.range >= 3,
                rider: rules::unit_counter_bonus(U::Spearman, kind) > 5,
            }
        })
    }

    pub(crate) fn foe_mix(&mut self, now: u64, hz: u64) -> (usize, usize, usize) {
        let kinds: Vec<U> = self.seen.values()
            .filter(|s| now < s.tick + 150 * hz)
            .map(|s| s.kind).collect();
        let mut mix = (0, 0, 0);
        for kind in kinds {
            let p = self.profile(kind);
            if p.siege { continue; }
            if p.rider { mix.0 += 1; }
            else if p.ranged { mix.1 += 1; }
            else { mix.2 += 1; }
        }
        mix
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(ask) = self.asked.remove(sequence)
                        && *result != CommandResult::Accepted
                    {
                        match ask {
                            Ask::Site(kind, at) => {
                                if *result != CommandResult::RejectedInsufficientResources {
                                    self.bad_sites.push((at, turn.now + 90 * turn.hz));
                                    self.no_site.insert(kind, turn.now + 4 * turn.hz);
                                }
                            }
                            Ask::Target(id) => {
                                let gone = matches!(result,
                                    CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity);
                                self.bad_targets.insert(id, turn.now + if gone { 300 } else { 12 } * turn.hz);
                                if gone {
                                    self.known.remove(&id);
                                    if self.target == Some(id) { self.target = None; }
                                }
                            }
                            Ask::Goal(at) => { self.bad_goals.insert(at, turn.now + 35 * turn.hz); }
                            Ask::Scout => { self.scout_manual = true; }
                            Ask::Other => {}
                        }
                    }
                }
                Event::BuildingDestroyed { id, .. } => {
                    if let Some(k) = self.known.remove(id) {
                        if k.kind == B::TownCenter {
                            self.fallen_towns.push((k.at, turn.now));
                        }
                    }
                    if self.target == Some(*id) { self.target = None; }
                }
                Event::UnitDied { id, .. } => { self.seen.remove(id); }
                Event::UnderAttack { tile, .. } => {
                    if self.home.is_some_and(|h| near(h, *tile, 38)) {
                        self.home_hit = turn.now;
                        self.quiet_since = 0;
                    }
                }
                _ => {}
            }
        }
        self.bad_sites.retain(|(_, until)| *until > turn.now);
        self.bad_targets.retain(|_, until| *until > turn.now);
        self.bad_goals.retain(|_, until| *until > turn.now);
        self.fallen_towns.retain(|(_, at)| turn.now < *at + 600 * turn.hz);
    }

    fn remember(&mut self, world: &World) {
        let mut visible = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            visible.insert(b.id());
            let f = b.footprint();
            self.known.insert(b.id(), Known {
                owner: b.owner(), kind: b.kind(),
                at: TileCoord::new((f.min.x + f.max.x)/2, (f.min.y + f.max.y)/2), area: f,
            });
        }
        let mine = world.my_units(None);
        self.known.retain(|id, k| visible.contains(id) || !mine.iter().any(|u| near(u.tile(), k.at, 5)));
    }

    pub(crate) fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w-3), tile.y.clamp(2, h-3));
        for ring in 0..10_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs().max(dy.abs()) != ring { continue; }
                    let at = TileCoord::new(tile.x+dx, tile.y+dy);
                    if world.passable(at) == Some(true)
                        && !self.bad_goals.keys().any(|b| near(*b, at, 1))
                        && world.resources_in(None, around(at, 0)).is_empty()
                        && !world.my_buildings(None).iter().any(|b| b.footprint().contains(at))
                        && !self.known.values().any(|b| b.area.contains(at))
                    { return at; }
                }
            }
        }
        tile
    }
}

pub(crate) fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Road | B::Bridge | B::FishTrap | B::Farm)
}

pub(crate) fn trains(kind: B) -> bool {
    !rules::trainable(kind).is_empty()
}

pub(crate) fn free_hand<'a>(world: &World, villagers: &'a [aoe_sdk::Unit], at: TileCoord, busy: &BTreeSet<EntityId>) -> Option<&'a aoe_sdk::Unit> {
    villagers.iter().filter(|v| {
        !busy.contains(&v.id()) && !matches!(v.state.task, aoe_sdk::UnitTask::Building | aoe_sdk::UnitTask::Seeding)
            && (!world.land_known(v.tile()) || !world.land_known(at) || world.land_reachable(v.tile(), at))
    }).min_by_key(|v| {
        let extra = if v.idle() { 0 } else if v.state.task == aoe_sdk::UnitTask::Farming { 600 }
            else if v.state.gathering == Some(aoe_sdk::ResourceKind::Wood) { 80 } else { 160 };
        (distance_squared(v.tile(), at) + extra, v.id())
    })
}

pub(crate) fn mean(units: &[aoe_sdk::Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x+i64::from(u.tile().x), y+i64::from(u.tile().y))
    });
    TileCoord::new((x/n) as i32, (y/n) as i32)
}

pub(crate) fn around(at: TileCoord, radius: i32) -> TileRect {
    TileRect::new(TileCoord::new(at.x-radius, at.y-radius), TileCoord::new(at.x+radius+1, at.y+radius+1))
}
pub(crate) fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}
pub(crate) fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let d = (distance_squared(from, to) as f64).sqrt().max(1.0);
    let p = f64::from(steps)/d;
    TileCoord::new(from.x+(f64::from(to.x-from.x)*p).round() as i32,
        from.y+(f64::from(to.y-from.y)*p).round() as i32)
}
