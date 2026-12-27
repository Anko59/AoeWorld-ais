//! Hundred Cuts: many small fast bands burn camps, mills, fields and Villagers in different places
//! and run from armies. The town is left to the Steward; a guard holds home; small ram columns
//! finish what the raids have starved.
mod raid;
mod town;

use aoe_sdk::{
    BuildingKind, CommandResult, Event, Order, Stockpile, Tech, TileCoord, UnitKind, World,
    distance_squared,
    program::{Orders, Player},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub enum Ask {
    Site(TileCoord),
    Study(Tech),
    Goal(TileCoord),
    Target(aoe_sdk::EntityId),
    Other,
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<TileCoord>,
    bad_goals: Vec<(TileCoord, u64)>,
    bad_targets: BTreeMap<aoe_sdk::EntityId, u64>,
    bad_techs: Vec<(Tech, u64)>,
    timers: BTreeMap<&'static str, u64>,
    sent_orders: usize,
    raid: raid::Raid,
    /// Enemy soldiers at our town, as the last look found them.
    pressed: u64,
    saving: bool,
    bank: Stockpile,
}

pub fn new() -> impl Player {
    Ai::default()
}

pub fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}

pub fn gap(a: TileCoord, b: TileCoord) -> f64 {
    (distance_squared(a, b) as f64).sqrt()
}

pub fn toward(from: TileCoord, to: TileCoord, steps: f64) -> TileCoord {
    let part = steps / gap(from, to).max(1.0);
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(economy) = world.economy() else {
            return;
        };
        if let Some(town) = world.town_center() {
            if self.home.is_none_or(|h| !near(h, town.center(), 40)) {
                self.home = Some(town.center());
            }
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(|u| u.tile());
        }
        let Some(home) = self.home else { return };
        self.sent_orders = 0;
        self.learn(world, events);
        self.bank = economy.stockpile();
        self.run_town(world, orders, &economy, home);
        self.run_raids(world, orders, home);
    }
}

impl Ai {
    pub fn send(&mut self, orders: &mut Orders, order: Order, ask: Ask) {
        if self.sent_orders >= 60 {
            return;
        }
        self.sent_orders += 1;
        let sequence = orders.send(order);
        self.asked.insert(sequence, ask);
    }

    /// True once per `seconds` for each name.
    pub fn due(&mut self, world: &World, name: &'static str, seconds: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if world.tick() < *next {
            return false;
        }
        *next = world.tick() + seconds * u64::from(world.tick_hz());
        true
    }

    fn learn(&mut self, world: &World, events: &[Event]) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    let Some(ask) = self.asked.remove(sequence) else { continue };
                    if *result == CommandResult::Accepted {
                        continue;
                    }
                    match ask {
                        Ask::Site(at) => {
                            if *result != CommandResult::RejectedInsufficientResources {
                                self.bad_sites.push(at);
                                if self.bad_sites.len() > 400 {
                                    self.bad_sites.drain(..100);
                                }
                            }
                        }
                        Ask::Study(tech) => self.bad_techs.push((tech, now + 60 * hz)),
                        Ask::Goal(at) => self.bad_goals.push((at, now + 90 * hz)),
                        Ask::Target(id) => {
                            self.bad_targets.insert(id, now + 60 * hz);
                        }
                        Ask::Other => {}
                    }
                }
                Event::UnderAttack { tile, .. } => {
                    self.raid.hurt = Some((*tile, now));
                }
                _ => {}
            }
        }
        self.bad_goals.retain(|g| g.1 > now);
        self.bad_targets.retain(|_, until| *until > now);
        self.bad_techs.retain(|g| g.1 > now);
    }
}

/// Unit kinds that ride: what a spear is made against.
pub fn rider(kind: UnitKind, cache: &mut BTreeMap<u16, bool>) -> bool {
    *cache.entry(kind as u16).or_insert_with(|| {
        kind == UnitKind::Scout
            || aoe_sdk::rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5
    })
}

pub fn harmless(kind: BuildingKind) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, BuildingKind::Road | BuildingKind::Bridge)
}

pub fn fort(kind: BuildingKind) -> bool {
    matches!(
        kind,
        BuildingKind::TownCenter
            | BuildingKind::Castle
            | BuildingKind::WatchTower
            | BuildingKind::GuardTower
            | BuildingKind::Keep
    )
}

pub type Set = BTreeSet<aoe_sdk::EntityId>;
