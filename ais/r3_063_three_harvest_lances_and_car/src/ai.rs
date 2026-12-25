//! Protected settlements feed a home reserve and up to three independent campaigns.
mod colony;
mod realm;
mod war;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, Stockpile, Tech, TileCoord, TileRect,
    UnitKind, World, distance_squared,
    program::{Orders, Player},
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// What an order was about, so that a refusal teaches something.
#[derive(Clone, Debug)]
pub enum Ask {
    Site(BuildingKind, TileCoord),
    Foe(EntityId),
    Raze(EntityId),
    Node(u64),
    Animal(EntityId),
    Study(Tech),
    Goal(TileCoord),
    Other(&'static str),
}

/// An enemy building seen once; it stays known after the view window moves on.
#[derive(Clone, Copy, Debug)]
pub struct Known {
    pub owner: u64,
    pub kind: BuildingKind,
    pub area: TileRect,
}

impl Known {
    pub fn center(&self) -> TileCoord {
        TileCoord::new(
            (self.area.min.x + self.area.max.x) / 2,
            (self.area.min.y + self.area.max.y) / 2,
        )
    }
}

struct HuntParty {
    animal: EntityId,
    workers: Vec<EntityId>,
    expires: u64,
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    owners: Vec<aoe_sdk::PlayerId>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<(TileCoord, u64)>,
    no_site: BTreeMap<BuildingKind, u64>,
    outpost: Option<TileCoord>,
    town_plot: Option<TileCoord>,
    farm_watch: BTreeMap<EntityId, (u32,u64)>,
    camp_plan: Option<(BuildingKind, TileCoord)>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_goals: BTreeMap<TileCoord, u64>,
    bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    refusals: BTreeMap<String, u32>,
    progress: BTreeMap<EntityId, (u16, u64)>,
    known: BTreeMap<EntityId, Known>,
    /// Whether this civilisation has Knights.
    riders: Option<bool>,
    table: Option<Vec<aoe_sdk::rules::Technology>>,
    home_hit: u64,
    hit_tile: Option<TileCoord>,
    worker_losses: VecDeque<(u64, TileCoord)>,
    scout_id: Option<EntityId>,
    fallen: BTreeSet<EntityId>,
    hunt_party: Option<HuntParty>,
    belled: bool,
    bell_at: u64,
    moving_to_shelter: BTreeMap<EntityId, u64>,
    lost: [u32; 2],
    killed: [u32; 2],
    trek: Option<colony::Trek>,
    taken_towns: Vec<(TileCoord,u64)>,
    barren: Vec<(TileCoord,u64)>,
    walks: BTreeMap<EntityId,u64>,
    war: war::War,
}

pub fn new() -> impl Player {
    Ai::default()
}

/// One decision: the world, where orders go, and what is left to spend.
pub struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub now: u64,
    pub hz: u64,
    researched: Vec<Tech>,
    refunded: bool,
    sent: usize,
    planned_sites: Vec<TileRect>,
    workers_ordered: BTreeSet<EntityId>,
}

impl Turn<'_> {
    fn unit_cost(&self, kind: UnitKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::unit_cost(kind),
            |c| c.unit_cost(kind, &self.researched),
        )
    }

    fn building_cost(&self, kind: BuildingKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::building_cost(kind),
            |c| c.building_cost(kind, &self.researched),
        )
    }

    fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::tech_cost(tech),
            |c| c.tech_cost(tech, &self.researched),
        )
    }

    /// What costs none of a resource does not mind that it is short.
    pub fn has(&self, cost: Stockpile) -> bool {
        let b = self.bank;
        b.food >= cost.food && b.wood >= cost.wood && b.gold >= cost.gold && b.stone >= cost.stone
    }

    pub fn pay(&mut self, cost: Stockpile) -> bool {
        let ok = self.has(cost);
        if ok {
            self.save(cost);
        }
        ok
    }

    /// Put resources aside for something that matters more than what follows.
    pub fn save(&mut self, cost: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(cost.food);
        self.bank.wood = self.bank.wood.saturating_sub(cost.wood);
        self.bank.gold = self.bank.gold.saturating_sub(cost.gold);
        self.bank.stone = self.bank.stone.saturating_sub(cost.stone);
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(economy) = world.economy() else {
            return;
        };
        let hz = u64::from(world.tick_hz().max(1));
        let mut turn = Turn {
            world,
            orders,
            bank: economy.stockpile(),
            now: world.tick(),
            hz,
            researched: economy.researched().collect(),
            refunded: false,
            sent: 0,
            planned_sites: Vec::new(),
            workers_ordered: BTreeSet::new(),
        };
        if let Some(town) = world.town_center() {
            self.home = Some(town.center());
        } else if self.due("find survivors", turn.now, 8 * hz) {
            let workers = world.my_units(Some(UnitKind::Villager));
            if let Some(first) = workers.first() {
                let mut patches = BTreeMap::<(i32, i32), usize>::new();
                for worker in &workers {
                    let tile = worker.tile();
                    *patches.entry((tile.x.div_euclid(12), tile.y.div_euclid(12))).or_default() += 1;
                }
                let refuge = workers.iter().max_by_key(|u| {
                    let t = u.tile();
                    patches.get(&(t.x.div_euclid(12), t.y.div_euclid(12))).copied().unwrap_or(0)
                }).unwrap_or(first);
                self.home = Some(refuge.tile());
            } else if self.home.is_none() {
                self.home = world.my_units(None).first().map(|u| u.tile());
            }
        }
        if self.scout_id.is_none() && world.seconds() < 150 {
            let kind = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
            self.scout_id = world.my_units(Some(kind)).first().map(|u| u.id());
        }
        self.observe_battle(&turn, events);
        self.learn(&turn, events);
        self.remember(world);
        if self.due("realm", turn.now, hz) {
            self.run_realm(&mut turn, &economy);
        }
        self.run_war(&mut turn);
        if self.due("report", turn.now, 180 * hz) {
            let s = economy.stockpile();
            let kinds: Vec<String> = [
                BuildingKind::TownCenter,
                BuildingKind::House,
                BuildingKind::Farm,
                BuildingKind::LumberCamp,
                BuildingKind::MiningCamp,
                BuildingKind::Stable,
                BuildingKind::ArcheryRange,
                BuildingKind::Market,
            ]
            .iter()
            .map(|k| format!("{}", world.my_buildings(Some(*k)).len()))
            .collect();
            eprintln!(
                "{}m {:?} pop {}/{} v{} f{} w{} g{} s{} tc/house/farm/lumber/mine/stable/range/market {} income {:?} known {} lost v{} s{} killed v{} s{} {} refused {:?}",
                world.seconds() / 60,
                economy.age(),
                economy.population(),
                economy.population_cap(),
                world.my_units(Some(UnitKind::Villager)).len(),
                s.food,
                s.wood,
                s.gold,
                s.stone,
                kinds.join("/"),
                economy.state.recent_deliveries,
                self.known.len(),
                self.lost[0],
                self.lost[1],
                self.killed[0],
                self.killed[1],
                self.war.describe(),
                self.refusals
            );
            self.refusals.clear();
        }
    }
}

impl Ai {
    /// True once per `wait` ticks for each name.
    fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    fn due_unit(&mut self, id: EntityId, now: u64, wait: u64) -> bool {
        self.walks.retain(|_, next| *next > now);
        if self.walks.contains_key(&id) {
            return false;
        }
        self.walks.insert(id, now + wait);
        true
    }

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        if turn.sent < 46 {
            turn.sent += 1;
            let sequence = turn.orders.send(order);
            self.asked.insert(sequence, ask);
        }
    }

    fn bad_target(&self, id: EntityId) -> bool {
        self.bad_targets.contains_key(&id)
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
        let mut animals = None;
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(ask) = self.asked.remove(sequence)
                        && *result != CommandResult::Accepted
                    {
                        self.refused(ask, *result, now, hz);
                    }
                }
                Event::BuildingDestroyed { id, .. } => {
                    self.known.remove(id);
                }
                Event::UnitDied { id, mine, kind, tile, .. } => {
                    self.fallen.insert(*id);
                    let side = usize::from(*kind != UnitKind::Villager);
                    if *mine {
                        self.lost[side] += 1;
                        if side == 0 {
                            self.worker_losses.push_back((now, *tile));
                        }
                    } else {
                        self.killed[side] += 1;
                    }
                }
                Event::UnderAttack { target, attacker, building, tile } => {
                    if (self.home.is_some_and(|h| near(h, *tile, 35))
                        || *building || turn.world.unit(*target).is_some_and(|u| u.kind() == UnitKind::Villager))
                        && attacker.is_none_or(|id| !animals.get_or_insert_with(|| turn.world.animals())
                            .iter().any(|a| a.id == id))
                    {
                        self.home_hit = now;
                        self.hit_tile = Some(*tile);
                    }
                }
                _ => {}
            }
        }
        while self.worker_losses.front().is_some_and(|(tick, _)| now - tick > 42 * hz) {
            self.worker_losses.pop_front();
        }
        self.bad_nodes.retain(|_, until| *until > now);
        self.bad_targets.retain(|_, until| *until > now);
        self.bad_goals.retain(|_, until| *until > now);
        self.bad_techs.retain(|_, until| *until > now);
        self.bad_sites.retain(|(_, until)| *until > now);
    }

    fn refused(&mut self, ask: Ask, result: CommandResult, now: u64, hz: u64) {
        let name = match &ask {
            Ask::Site(kind, _) => format!("{kind:?} {result:?}"),
            Ask::Study(tech) => format!("{tech:?} {result:?}"),
            Ask::Other(what) => format!("{what} {result:?}"),
            Ask::Foe(_) => format!("attack {result:?}"),
            Ask::Raze(_) => format!("raze {result:?}"),
            Ask::Node(_) => format!("gather {result:?}"),
            Ask::Animal(_) => format!("hunt {result:?}"),
            Ask::Goal(_) => format!("march {result:?}"),
        };
        *self.refusals.entry(name).or_insert(0) += 1;
        match ask {
            Ask::Site(_, tile) => {
                if result != CommandResult::RejectedInsufficientResources {
                    self.bad_sites.push((tile, now + 120 * hz));
                }
            }
            Ask::Foe(id) => {
                self.bad_targets.insert(id, now + 10 * hz);
            }
            Ask::Animal(id) => {
                self.bad_targets.insert(id, now + 120 * hz);
            }
            Ask::Raze(id) => {
                // A fallen realm leaves ruins that can be seen and not attacked.
                let gone = matches!(
                    result,
                    CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity
                );
                self.bad_targets
                    .insert(id, now + if gone { 600 } else { 20 } * hz);
                if gone {
                    self.known.remove(&id);
                }
            }
            Ask::Node(node) => {
                self.bad_nodes.insert(node, now + 40 * hz);
            }
            Ask::Study(tech) => {
                self.bad_techs.insert(tech as u8, now + 20 * hz);
            }
            Ask::Goal(tile) => {
                self.bad_goals.insert(tile, now + 60 * hz);
            }
            Ask::Other(_) => {}
        }
    }

    fn owner_index(&mut self, player: aoe_sdk::PlayerId) -> u64 {
        if let Some(at) = self.owners.iter().position(|p| *p == player) {
            return at as u64;
        }
        self.owners.push(player);
        self.owners.len() as u64 - 1
    }

    fn remember(&mut self, world: &World) {
        let long = world.tick() + 100 * u64::from(world.tick_hz());
        let mut seen = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            seen.insert(b.id());
            if self.bad_targets.get(&b.id()).is_some_and(|t| *t > long) {
                continue;
            }
            let known = Known {
                owner: self.owner_index(b.owner()),
                kind: b.kind(),
                area: b.footprint(),
            };
            self.known.insert(b.id(), known);
        }
        // Standing beside a remembered building that is not there: it is gone.
        self.known.retain(|id, k| {
            let keep = seen.contains(id) || world.visibility(k.center()) != aoe_sdk::Visibility::Visible;
            if !keep && k.kind == BuildingKind::TownCenter {
                self.taken_towns.push((k.center(), world.tick()));
            }
            keep
        });
    }

    /// The nearest tile to `tile` that a unit can stand on and the server did not refuse.
    pub fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        self.standable_from(world, tile, None).unwrap_or(tile)
    }

    fn standable_from(&self, world: &World, tile: TileCoord, origin: Option<TileCoord>) -> Option<TileCoord> {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        let area = around(tile, 9);
        let mut taken: Vec<TileRect> = world
            .my_buildings(None)
            .iter()
            .map(|b| b.footprint())
            .chain(self.known.values().map(|k| k.area))
            .filter(|r| {
                r.min.x < area.max.x
                    && r.max.x > area.min.x
                    && r.min.y < area.max.y
                    && r.max.y > area.min.y
            })
            .collect();
        let nodes = world.resources_in(None, area);
        taken.extend(nodes.iter().map(|n| around(n.tile, 0)));
        let mut routes = 0;
        for ring in 0..9_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if dx.abs().max(dy.abs()) != ring
                        || world.passable(at) != Some(true)
                        || taken.iter().any(|r| r.contains(at))
                        || self.bad_goals.keys().any(|b| near(*b, at, 1))
                    {
                        continue;
                    }
                    if let Some(from) = origin {
                        if routes >= 18 {
                            return None;
                        }
                        routes += 1;
                        if !world.land_reachable(from, at) {
                            continue;
                        }
                    }
                    return Some(at);
                }
            }
        }
        None
    }
}

pub fn around(tile: TileCoord, radius: i32) -> TileRect {
    TileRect::new(
        TileCoord::new(tile.x - radius, tile.y - radius),
        TileCoord::new(tile.x + radius + 1, tile.y + radius + 1),
    )
}

/// Whether two tiles are at most `reach` tiles apart.
pub fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}

pub fn gap(a: TileCoord, b: TileCoord) -> f64 {
    (distance_squared(a, b) as f64).sqrt()
}

/// The tile `steps` tiles from `from` on the way to `to`.
pub fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let part = f64::from(steps) / gap(from, to).max(1.0);
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}
