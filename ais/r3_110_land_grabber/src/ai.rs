//! Land Grabber. Every good wood, gold and stone site gets a Town Center with a Watch Tower, several
//! crews at once; every Town Center trains Villagers without end; cheap infantry from ever more
//! Barracks overruns the nearest realm, Town Centers first.
mod grab;
mod town;
mod war;
mod work;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, Stockpile, Tech, TileCoord, TileRect,
    UnitKind, World, distance_squared,
    program::{Orders, Player},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub enum Ask {
    Site(BuildingKind, TileCoord),
    Raze(EntityId),
    Foe(EntityId),
    Node(u64),
    Animal(EntityId),
    Study(Tech),
    Goal(TileCoord),
    Scout,
    Other,
}

#[derive(Clone, Copy)]
pub struct Known {
    pub owner: u64,
    pub kind: BuildingKind,
    pub area: TileRect,
}

impl Known {
    pub fn center(&self) -> TileCoord {
        TileCoord::new((self.area.min.x + self.area.max.x) / 2, (self.area.min.y + self.area.max.y) / 2)
    }
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    owners: Vec<aoe_sdk::PlayerId>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: BTreeMap<TileCoord, u64>,
    /// Kinds of building that found no place: until when.
    no_site: BTreeMap<BuildingKind, u64>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_goals: BTreeMap<TileCoord, u64>,
    bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    refusals: BTreeMap<&'static str, u32>,
    known: BTreeMap<EntityId, Known>,
    home_hit: u64,
    belled: BTreeSet<EntityId>,
    fallen: BTreeSet<EntityId>,
    land: grab::Land,
    war: war::War,
    work: work::Work,
}

pub fn new() -> impl Player {
    Ai::default()
}

/// One decision: the world, where orders go, and what is left to spend.
pub struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub research: Vec<Tech>,
    pub sent: usize,
    pub now: u64,
    pub hz: u64,
}

impl Turn<'_> {
    pub fn unit_cost(&self, kind: UnitKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::unit_cost(kind),
            |c| c.unit_cost(kind, &self.research),
        )
    }

    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::tech_cost(tech),
            |c| c.tech_cost(tech, &self.research),
        )
    }

    pub fn building_cost(&self, kind: BuildingKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::building_cost(kind),
            |c| c.building_cost(kind, &self.research),
        )
    }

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
            research: economy.researched().collect(),
            sent: 0,
            now: world.tick(),
            hz,
        };
        let towns = world.my_buildings(Some(BuildingKind::TownCenter));
        let held = self.home.is_some_and(|h| towns.iter().any(|b| near(b.center(), h, 3)));
        if !held {
            if let Some(town) = world.town_center() {
                self.home = Some(town.center());
            } else if self.home.is_none() {
                self.home = world.my_units(None).first().map(|u| u.tile());
            }
        }
        self.learn(&turn, events);
        self.remember(world);
        self.run_town(&mut turn, &economy);
        self.run_war(&mut turn);
        if self.due("report", turn.now, 300 * hz) {
            self.report(&turn, &economy);
        }
    }
}

impl Ai {
    fn report(&mut self, turn: &Turn<'_>, economy: &aoe_sdk::Economy) {
        let world = turn.world;
        let s = economy.stockpile();
        let count = |k| world.my_buildings(Some(k)).len();
        eprintln!(
            "{}m {:?} v{} f{} w{} g{} s{} tc{} tower{} barracks{} farms{} income {:?} known {} {} refused {:?}",
            world.seconds() / 60,
            economy.age(),
            world.my_units(Some(UnitKind::Villager)).len(),
            s.food,
            s.wood,
            s.gold,
            s.stone,
            count(BuildingKind::TownCenter),
            count(BuildingKind::WatchTower),
            count(BuildingKind::Barracks),
            count(BuildingKind::Farm),
            economy.state.recent_deliveries,
            self.known.len(),
            self.war.describe(),
            self.refusals
        );
        self.refusals.clear();
    }

    /// True once per `wait` ticks for each name.
    pub fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    pub fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        if turn.sent >= 48 {
            return;
        }
        turn.sent += 1;
        let sequence = turn.orders.send(order);
        self.asked.insert(sequence, ask);
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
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
                Event::UnitDied { id, .. } => {
                    self.fallen.insert(*id);
                }
                Event::UnderAttack { tile, attacker, .. } => {
                    let animal = attacker
                        .is_some_and(|id| turn.world.animals().iter().any(|a| a.id == id));
                    if !animal && self.home.is_some_and(|h| near(h, *tile, 30)) {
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
        self.bad_sites.retain(|_, until| *until > now);
    }

    fn refused(&mut self, ask: Ask, result: CommandResult, now: u64, hz: u64) {
        let name = match ask {
            Ask::Site(..) => "site",
            Ask::Raze(_) => "raze",
            Ask::Foe(_) => "attack",
            Ask::Node(_) => "gather",
            Ask::Animal(_) => "hunt",
            Ask::Study(_) => "study",
            Ask::Goal(_) => "march",
            Ask::Scout | Ask::Other => "other",
        };
        *self.refusals.entry(name).or_insert(0) += 1;
        match ask {
            Ask::Site(_, tile) => {
                if result != CommandResult::RejectedInsufficientResources {
                    self.bad_sites.insert(tile, now + 240 * hz);
                }
            }
            Ask::Foe(id) => {
                let far = result == CommandResult::RejectedUnreachable;
                self.bad_targets.insert(id, now + if far { 60 } else { 10 } * hz);
            }
            Ask::Raze(id) => {
                let gone = matches!(
                    result,
                    CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity
                );
                self.bad_targets.insert(id, now + if gone { 900 } else { 20 } * hz);
                if gone {
                    self.known.remove(&id);
                }
            }
            Ask::Animal(id) => {
                self.bad_targets.insert(id, now + 90 * hz);
            }
            Ask::Node(node) => {
                // A felled tree is remembered out of sight: strike it for long.
                let wait = if result == CommandResult::RejectedInvalidResource { 400 } else { 90 };
                self.bad_nodes.insert(node, now + wait * hz);
            }
            Ask::Study(tech) => {
                self.bad_techs.insert(tech as u8, now + 40 * hz);
            }
            Ask::Goal(tile) => {
                self.bad_goals.insert(tile, now + 60 * hz);
            }
            Ask::Scout => {
                if result == CommandResult::RejectedWrongUnitKind {
                    self.war.no_auto = true;
                }
            }
            Ask::Other => {}
        }
    }

    pub fn owner_index(&mut self, player: aoe_sdk::PlayerId) -> u64 {
        if let Some(at) = self.owners.iter().position(|p| *p == player) {
            return at as u64;
        }
        self.owners.push(player);
        self.owners.len() as u64 - 1
    }

    fn remember(&mut self, world: &World) {
        let mut seen = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            seen.insert(b.id());
            let known = Known { owner: self.owner_index(b.owner()), kind: b.kind(), area: b.footprint() };
            self.known.insert(b.id(), known);
        }
        if !self.due("forget", world.tick(), 3 * u64::from(world.tick_hz())) {
            return;
        }
        // Standing beside a remembered building that is not there: it is gone.
        let mine = world.my_units(None);
        self.known.retain(|id, k| {
            seen.contains(id)
                || (world.building(*id).is_none()
                    && !mine.iter().any(|u| near(u.tile(), k.center(), 5)))
        });
    }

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
                r.min.x < area.max.x && r.max.x > area.min.x && r.min.y < area.max.y && r.max.y > area.min.y
            })
            .collect();
        taken.extend(world.resources_in(None, area).iter().map(|n| around(n.tile, 0)));
        for ring in 0..9_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if dx.abs().max(dy.abs()) == ring
                        && world.passable(at) == Some(true)
                        && !taken.iter().any(|r| r.contains(at))
                        && !self.bad_goals.contains_key(&at)
                    {
                        return at;
                    }
                }
            }
        }
        tile
    }
}

/// An enemy to reckon with: a lone early scout is none.
pub fn dangerous(world: &World, e: &aoe_sdk::Unit) -> bool {
    e.is_military() && !(e.state.can_auto_scout && world.seconds() < 900)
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
