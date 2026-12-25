//! Barracks Rush. Two Barracks from the first minute, Militia at the enemy's workers while he has
//! no army, reinforcements without a pause; then the full economy AI takes the realm over.
mod raid;
mod town;

use aoe_ai::{Brain, Config, program::BrainPlayer};
use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, TileCoord, World, distance_squared,
    program::{Orders, Player},
};
use std::collections::BTreeMap;

/// What an order asked for, so that a refusal teaches something.
#[derive(Clone, Copy, Debug)]
pub enum Ask {
    Site(TileCoord),
    Node(u64),
    Animal(EntityId),
    Target(EntityId),
    Other(&'static str),
}

#[derive(Default)]
pub struct Rush {
    pub home: Option<TileCoord>,
    pub asked: BTreeMap<u64, Ask>,
    pub bad_sites: Vec<TileCoord>,
    pub bad_nodes: BTreeMap<u64, u64>,
    pub bad_targets: BTreeMap<EntityId, u64>,
    pub timers: BTreeMap<&'static str, u64>,
    pub refusals: BTreeMap<String, u32>,
    pub town: town::Town,
    pub raid: raid::Raid,
    pub over: bool,
}

struct Ai {
    rush: Rush,
    brain: BrainPlayer,
}

pub fn new() -> impl Player {
    Ai {
        rush: Rush::default(),
        brain: BrainPlayer(Brain::new(Config::default())),
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        if !self.rush.over {
            self.rush.decide(world, events, orders);
            return;
        }
        self.brain.decide(world, events, orders);
    }
}

impl Rush {
    pub fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    pub fn send(&mut self, orders: &mut Orders, order: aoe_sdk::Order, ask: Ask) {
        let sequence = orders.send(order);
        self.asked.insert(sequence, ask);
    }

    fn learn(&mut self, world: &World, events: &[Event]) {
        let (now, hz) = (world.tick(), u64::from(world.tick_hz().max(1)));
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    let Some(ask) = self.asked.remove(sequence) else { continue };
                    if *result == CommandResult::Accepted {
                        continue;
                    }
                    let name = match ask {
                        Ask::Site(tile) => {
                            if *result != CommandResult::RejectedInsufficientResources {
                                self.bad_sites.push(tile);
                            }
                            "site"
                        }
                        Ask::Node(node) => {
                            self.bad_nodes.insert(node, now + 60 * hz);
                            "gather"
                        }
                        Ask::Animal(id) => {
                            self.bad_targets.insert(id, now + 90 * hz);
                            "hunt"
                        }
                        Ask::Target(id) => {
                            self.bad_targets.insert(id, now + 30 * hz);
                            "attack"
                        }
                        Ask::Other(what) => what,
                    };
                    *self.refusals.entry(format!("{name} {result:?}")).or_insert(0) += 1;
                }
                Event::UnitDied { id, mine, kind, .. } => {
                    self.raid.died(*id, *mine, *kind);
                }
                Event::BuildingDestroyed { id, mine: false, .. } => {
                    self.raid.known.remove(id);
                    self.raid.razed += 1;
                }
                _ => {}
            }
        }
        self.bad_nodes.retain(|_, until| *until > now);
        self.bad_targets.retain(|_, until| *until > now);
    }

    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.learn(world, events);
        let Some(economy) = world.economy() else { return };
        match world.town_center() {
            Some(town) => self.home = Some(town.center()),
            None => {
                // Without a Town Center there is no rush to run.
                if world.seconds() > 10 {
                    self.over = true;
                }
                return;
            }
        }
        let Some(home) = self.home else { return };
        self.run_town(world, &economy, orders, home);
        self.run_raid(world, orders, home);
        let clock = world.seconds();
        if clock % 120 == 0 && self.due("report", world.tick(), 2 * u64::from(world.tick_hz())) {
            let s = economy.stockpile();
            eprintln!(
                "{clock}s pop {}/{} f{} w{} g{} barracks {} | {} | refused {:?}",
                economy.population(),
                economy.population_cap(),
                s.food,
                s.wood,
                s.gold,
                world.my_buildings(Some(BuildingKind::Barracks)).len(),
                self.raid.describe(),
                self.refusals
            );
        }
        if let Some(why) = self.finished(world, home) {
            eprintln!("{clock}s rush over: {why}. {}", self.raid.describe());
            self.over = true;
        }
    }

    /// The rush ends when it has nothing left to win.
    fn finished(&self, world: &World, home: TileCoord) -> Option<&'static str> {
        let clock = world.seconds();
        if clock >= 960 {
            return Some("time");
        }
        let raiders = world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military() && distance_squared(e.tile(), home) < 900)
            .count();
        if raiders >= 6 && raiders > self.raid.soldiers {
            return Some("a larger army at home");
        }
        if clock >= 480 && !self.raid.launched && !self.raid.in_reach {
            return Some("no neighbour in reach");
        }
        if self.raid.launched && self.raid.lost >= 16 && self.raid.lost > 2 * self.raid.killed {
            return Some("the raid costs more than it kills");
        }
        None
    }
}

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

pub fn around(tile: TileCoord, radius: i32) -> aoe_sdk::TileRect {
    aoe_sdk::TileRect::new(
        TileCoord::new(tile.x - radius, tile.y - radius),
        TileCoord::new(tile.x + radius + 1, tile.y + radius + 1),
    )
}
