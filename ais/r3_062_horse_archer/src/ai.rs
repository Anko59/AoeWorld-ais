//! Arrow and Hoof: a wide town of many Town Centers pays for an army on horseback that decides
//! every fight for itself: it stays where it wins, rides out where it does not, shoots and rides
//! away from foot soldiers, and runs down bows and workers.
mod town;
mod war;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, TileCoord, TileRect, World,
    program::{Orders, Player},
};
use std::collections::BTreeMap;

/// What a sent order was about, to learn from its verdict.
#[derive(Clone, Copy)]
pub enum Ask {
    Site(TileCoord),
    Node(u64),
    Animal(EntityId),
    Farm(EntityId),
    Other(&'static str),
}

#[derive(Default)]
pub struct Ai {
    asked: BTreeMap<u64, Ask>,
    pub town: town::Town,
    pub war: war::War,
    pub home: Option<TileCoord>,
    pub now: u64,
    pub hz: u64,
    refusals: BTreeMap<(&'static str, String), u32>,
    next_report: u64,
}

pub fn new() -> impl Player {
    Ai::default()
}

pub fn around(tile: TileCoord, r: i32) -> TileRect {
    TileRect::new(
        TileCoord::new(tile.x - r, tile.y - r),
        TileCoord::new(tile.x + r + 1, tile.y + r + 1),
    )
}

pub fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    let (dx, dy) = (i64::from(a.x - b.x), i64::from(a.y - b.y));
    dx * dx + dy * dy <= i64::from(reach) * i64::from(reach)
}

pub fn gap(a: TileCoord, b: TileCoord) -> f64 {
    f64::from(a.x - b.x).hypot(f64::from(a.y - b.y))
}

/// `steps` tiles from `from` in the direction of `to`, not past it.
pub fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let d = gap(from, to);
    if d <= f64::from(steps) || d == 0.0 {
        return to;
    }
    let part = f64::from(steps) / d;
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}

impl Ai {
    pub fn send(&mut self, orders: &mut Orders, order: Order, ask: Ask) {
        let sequence = orders.send(order);
        self.asked.insert(sequence, ask);
    }

    /// The nearest tile one can walk on.
    pub fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        // Neither water, nor cliff, nor tree, nor anybody's walls.
        let free = |t: TileCoord| {
            world.passable(t) != Some(false)
                && !self.war.walls.iter().any(|x| x.contains(t))
                && world.resources_in(None, around(t, 0)).is_empty()
        };
        if free(tile) {
            return tile;
        }
        for r in 1..8 {
            for dy in -r..=r {
                for dx in -r..=r {
                    let t = TileCoord::new(tile.x + dx, tile.y + dy);
                    if free(t) {
                        return t;
                    }
                }
            }
        }
        tile
    }

    fn learn(&mut self, events: &[Event]) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    let Some(ask) = self.asked.remove(sequence) else { continue };
                    if *result == CommandResult::Accepted {
                        continue;
                    }
                    let name = match ask {
                        Ask::Site(at) => {
                            self.town.refused.push(at);
                            "build"
                        }
                        Ask::Node(node) => {
                            self.town.banned.insert(node, self.now + 45 * self.hz);
                            "gather"
                        }
                        Ask::Animal(id) => {
                            self.town.spurned.insert(id, self.now + 60 * self.hz);
                            "hunt"
                        }
                        Ask::Farm(id) => {
                            self.town.spurned.insert(id, self.now + 30 * self.hz);
                            "farm"
                        }
                        Ask::Other(name) => name,
                    };
                    *self.refusals.entry((name, format!("{result:?}"))).or_insert(0) += 1;
                }
                Event::UnitDied { id, mine, .. } => {
                    self.war.dead(*id, *mine);
                }
                _ => {}
            }
        }
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.now = world.tick();
        self.hz = u64::from(world.tick_hz().max(1));
        self.learn(events);
        if world.economy().is_none() {
            return;
        }
        let towns = world.my_buildings(Some(BuildingKind::TownCenter));
        let lost = self.home.is_none_or(|h| !towns.iter().any(|t| near(t.center(), h, 4)));
        if lost {
            if let Some(t) = towns.first() {
                self.home = Some(t.center());
            } else if self.home.is_none() {
                self.home = world.my_units(None).first().map(aoe_sdk::Unit::tile);
            }
        }
        let Some(home) = self.home else { return };
        self.war.watch(world, self.now, self.hz);
        self.run_town(world, orders, home);
        self.run_war(world, orders, home);
        if self.now >= self.next_report {
            self.next_report = self.now + 600 * self.hz;
            eprintln!(
                "{}s {} | {} | refusals {:?}",
                world.seconds(),
                self.town.describe(),
                self.war.describe(),
                self.refusals
            );
        }
    }
}
