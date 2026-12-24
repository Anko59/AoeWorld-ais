//! Feudal archers: a short Dark Age, two to six Archery Ranges, and one army that never goes home
//! for long. It picks off Villagers and soldiers outside the reach of the enemy Town Center until
//! it is large enough to take the Town Center itself, then sweeps the map.
mod army;
mod town;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, Stockpile, Tech, TileCoord, TileRect,
    World, distance_squared,
    program::{Orders, Player},
};
use std::collections::{BTreeMap, BTreeSet};

/// What an order was about, so that a refusal teaches something.
#[derive(Clone, Debug)]
pub enum Ask {
    Site(BuildingKind, TileCoord),
    Attack(EntityId),
    /// An attack on a building, which a refusal strikes from memory.
    Raze(EntityId),
    Node(EntityId, u64),
    Animal(EntityId),
    Research(Tech),
    Goal(TileCoord),
    Other(&'static str),
}

/// An enemy building seen once. The world forgets what leaves the view window; this does not.
#[derive(Clone, Copy, Debug)]
pub struct Known {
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

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    asked: BTreeMap<u64, Ask>,
    /// Sites that were refused or out of reach, each until a tick: animals and units move on.
    bad_sites: Vec<(TileCoord, u64)>,
    /// Kinds without any site, not searched for again before a tick.
    no_site: BTreeMap<BuildingKind, u64>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_goals: BTreeMap<TileCoord, u64>,
    bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    refusals: BTreeMap<String, u32>,
    /// Villager to the node, animal or farm it was sent to, and when.
    claims: BTreeMap<EntityId, (u64, u64)>,
    progress: BTreeMap<EntityId, u16>,
    known: BTreeMap<EntityId, Known>,
    /// Last hit on something of ours near home.
    home_hit: u64,
    /// Where one of ours fell far from home while no enemy building was known.
    suspect: Option<TileCoord>,
    fallen: u32,
    /// Villagers sit in the Town Center because of a raid.
    sheltering: bool,
    /// A poor start: little wood or gold near, steep or closed ground, or a close neighbour.
    bad_start: bool,
    start_seen: bool,
    /// Almost no food comes in and the larder is empty.
    starving: bool,
    farm_goal: usize,
    army: army::Army,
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
}

impl Turn<'_> {
    pub fn pay(&mut self, cost: Stockpile) -> bool {
        let b = self.bank;
        let ok = b.food >= cost.food
            && b.wood >= cost.wood
            && b.gold >= cost.gold
            && b.stone >= cost.stone;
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
        };
        if let Some(town) = world.town_center() {
            self.home = Some(town.center());
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(|u| u.tile());
        }
        self.learn(&turn, events);
        self.remember(world);
        self.run_town(&mut turn, &economy);
        self.run_army(&mut turn);
        if self.due("report", turn.now, 120 * hz) {
            let s = economy.stockpile();
            eprintln!(
                "{:>3}m {:?} pop {}/{} villagers {} f{} w{} g{} known {} {} bad {} starve {} farmgoal {} refused {:?}",
                world.seconds() / 60,
                economy.age(),
                economy.population(),
                economy.population_cap(),
                world.my_units(Some(aoe_sdk::UnitKind::Villager)).len(),
                s.food,
                s.wood,
                s.gold,
                self.known.len(),
                self.army.describe(),
                self.bad_start,
                self.starving,
                self.farm_goal,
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

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        let sequence = turn.orders.send(order);
        self.asked.insert(sequence, ask);
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
        for event in events {
            if let Event::UnitDied {
                mine: true,
                kind: aoe_sdk::UnitKind::Villager,
                tile,
                ..
            } = event
            {
                self.fallen += 1;
                if self.fallen <= 25 {
                    let world = turn.world;
                    let foes: Vec<_> = world
                        .visible_enemies()
                        .iter()
                        .filter(|e| near(e.tile(), *tile, 8))
                        .map(|e| e.kind())
                        .collect();
                    let beasts: Vec<_> = world
                        .animals()
                        .iter()
                        .filter(|a| a.target.is_some())
                        .map(|a| a.kind)
                        .collect();
                    let away = self.home.map_or(0, |h| distance_squared(h, *tile));
                    eprintln!(
                        "{}s villager died {:.0} tiles from home, foes {foes:?} beasts {beasts:?}",
                        world.seconds(),
                        (away as f64).sqrt()
                    );
                }
            }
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
                Event::UnitDied {
                    mine: true, tile, ..
                } if self.known.is_empty() && self.home.is_some_and(|h| !near(h, *tile, 45)) => {
                    self.suspect = Some(*tile);
                }
                Event::UnderAttack { tile, .. } => {
                    if self.home.is_some_and(|h| near(h, *tile, 32)) {
                        self.home_hit = now;
                    }
                }
                _ => {}
            }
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
            Ask::Research(tech) => format!("{tech:?} {result:?}"),
            Ask::Other(what) => format!("{what} {result:?}"),
            Ask::Attack(_) => format!("attack {result:?}"),
            Ask::Raze(_) => format!("raze {result:?}"),
            Ask::Node(..) => format!("gather {result:?}"),
            Ask::Animal(_) => format!("hunt {result:?}"),
            Ask::Goal(_) => format!("march {result:?}"),
        };
        *self.refusals.entry(name).or_insert(0) += 1;
        match ask {
            Ask::Site(kind, tile) => {
                if result == CommandResult::RejectedNotBuildable {
                    self.no_site.insert(kind, u64::MAX);
                } else if result != CommandResult::RejectedInsufficientResources {
                    self.bad_sites.push((tile, now + 120 * hz));
                    self.no_site.insert(kind, now + 4 * hz);
                }
            }
            Ask::Attack(id) | Ask::Animal(id) => {
                self.bad_targets.insert(id, now + 20 * hz);
            }
            Ask::Raze(id) => {
                // A fallen realm leaves ruins that can be seen and not attacked.
                let gone = result == CommandResult::RejectedInvalidTarget;
                self.bad_targets
                    .insert(id, now + if gone { 900 } else { 20 } * hz);
                if gone {
                    self.known.remove(&id);
                }
            }
            Ask::Node(unit, node) => {
                self.claims.remove(&unit);
                self.bad_nodes.insert(node, now + 60 * hz);
            }
            Ask::Research(tech) => {
                self.bad_techs.insert(tech as u8, now + 20 * hz);
            }
            Ask::Goal(tile) => {
                self.bad_goals.insert(tile, now + 60 * hz);
            }
            Ask::Other(_) => {}
        }
    }

    fn remember(&mut self, world: &World) {
        let mut seen = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            seen.insert(b.id());
            if self
                .bad_targets
                .get(&b.id())
                .is_some_and(|until| *until > world.tick() + 100 * u64::from(world.tick_hz()))
            {
                continue;
            }
            let known = Known {
                kind: b.kind(),
                area: b.footprint(),
            };
            self.known.insert(b.id(), known);
        }
        // Standing beside a remembered building that is not there: it is gone.
        let mine = world.my_units(None);
        self.known.retain(|id, k| {
            seen.contains(id) || !mine.iter().any(|u| near(u.tile(), k.center(), 4))
        });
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

/// The tile `steps` tiles from `from` on the way to `to`.
pub fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let d = (distance_squared(from, to) as f64).sqrt().max(1.0);
    let part = f64::from(steps) / d;
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}

impl Ai {
    /// The nearest tile to `tile` that a unit can stand on and the server did not refuse.
    pub fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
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
        for ring in 0..9_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if dx.abs().max(dy.abs()) == ring
                        && world.passable(at) == Some(true)
                        && !taken.iter().any(|r| r.contains(at))
                        && !self.bad_goals.keys().any(|b| near(*b, at, 1))
                    {
                        return at;
                    }
                }
            }
        }
        tile
    }
}
