//! The Timetable: a realm run by a plan with deadlines. `plan.rs` says what must stand by when,
//! scouting raises the army it asks for, every decision pays the plan's bill in order of urgency,
//! and the Villagers are divided by what the next two minutes of that bill cost.
mod plan;
mod town;
mod war;

use aoe_sdk::{
    Age, BuildingKind, CommandResult, EntityId, Event, Order, Stockpile, Tech, TileCoord, Unit,
    UnitKind, World, distance_squared,
    program::{Orders, Player},
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub enum Ask {
    Site(TileCoord),
    Node(u64),
    Animal(EntityId),
    Study(Tech),
    Foe(EntityId),
    Other,
}

#[derive(Default)]
pub struct Ai {
    pub home: Option<TileCoord>,
    asked: BTreeMap<u64, Ask>,
    /// Sites asked for or refused, and until when they are left alone.
    pub bad_sites: BTreeMap<TileCoord, u64>,
    pub bad_nodes: BTreeMap<u64, u64>,
    pub bad_foes: BTreeMap<EntityId, u64>,
    pub bad_techs: BTreeMap<u8, u64>,
    pub timers: BTreeMap<&'static str, u64>,
    pub town: town::Town,
    pub war: war::War,
}

pub fn new() -> impl Player {
    Ai::default()
}

/// One decision: what the realm has, what is left to spend and what it looks like.
pub struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub research: Vec<Tech>,
    pub age: Age,
    pub now: u64,
    pub second: u64,
    pub hz: u64,
    pub sent: usize,
    pub income: [u64; 4],
    pub units: Vec<Unit>,
    pub buildings: Vec<aoe_sdk::Building>,
    pub foes: Vec<Unit>,
    pub pop: u32,
    pub cap: u32,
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
    pub fn has(&self, c: Stockpile) -> bool {
        let b = self.bank;
        b.food >= c.food && b.wood >= c.wood && b.gold >= c.gold && b.stone >= c.stone
    }
    /// Take the price out of what later items may spend.
    pub fn save(&mut self, c: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(c.food);
        self.bank.wood = self.bank.wood.saturating_sub(c.wood);
        self.bank.gold = self.bank.gold.saturating_sub(c.gold);
        self.bank.stone = self.bank.stone.saturating_sub(c.stone);
    }
    pub fn pay(&mut self, c: Stockpile) -> bool {
        let ok = self.has(c);
        if ok {
            self.save(c);
        }
        ok
    }
    /// Whether what is missing of a price comes in within `seconds` at the present income.
    pub fn soon(&self, c: Stockpile, seconds: u64) -> bool {
        let b = self.bank;
        [(c.food, b.food, 0), (c.wood, b.wood, 1), (c.gold, b.gold, 2), (c.stone, b.stone, 3)]
            .iter()
            .all(|&(want, have, i)| {
                u64::from(want.saturating_sub(have)) <= self.income[i] * seconds / 60
            })
    }
    pub fn villagers(&self) -> impl Iterator<Item = &Unit> {
        self.units.iter().filter(|u| u.kind() == UnitKind::Villager)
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
            age: economy.age(),
            now: world.tick(),
            second: world.seconds(),
            hz,
            sent: 0,
            income: economy.state.recent_deliveries,
            units: world.my_units(None).into_iter().filter(Unit::alive).collect(),
            buildings: world.my_buildings(None),
            foes: world.visible_enemies().into_iter().filter(Unit::alive).collect(),
            pop: economy.population(),
            cap: economy.population_cap(),
        };
        let held = self.home.is_some_and(|h| {
            turn.buildings
                .iter()
                .any(|b| b.kind() == BuildingKind::TownCenter && near(b.center(), h, 3))
        });
        if !held {
            let town = turn.buildings.iter().find(|b| b.kind() == BuildingKind::TownCenter);
            if let Some(town) = town {
                self.home = Some(town.center());
            } else if self.home.is_none() {
                self.home = turn.units.first().map(|u| u.tile());
            }
        }
        self.learn(&turn, events);
        // War first: it is short and knows what scouting adds to the plan.
        if self.due("war", turn.now, hz) {
            self.run_war(&mut turn);
        }
        if self.due("town", turn.now, hz) {
            self.run_town(&mut turn);
        }
    }
}

impl Ai {
    /// True once per `wait` ticks for each name.
    pub fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    pub fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) -> bool {
        if turn.sent >= 90 {
            return false;
        }
        turn.sent += 1;
        let sequence = turn.orders.send(order);
        self.asked.insert(sequence, ask);
        true
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(ask) = self.asked.remove(sequence)
                && *result != CommandResult::Accepted
            {
                match ask {
                    Ask::Site(tile) => {
                        if *result != CommandResult::RejectedInsufficientResources {
                            self.bad_sites.insert(tile, now + 300 * hz);
                        }
                    }
                    Ask::Node(node) => {
                        let wait = if *result == CommandResult::RejectedUnreachable {
                            600
                        } else {
                            60
                        };
                        self.bad_nodes.insert(node, now + wait * hz);
                    }
                    Ask::Animal(id) | Ask::Foe(id) => {
                        self.bad_foes.insert(id, now + 45 * hz);
                    }
                    Ask::Study(tech) => {
                        self.bad_techs.insert(tech as u8, now + 60 * hz);
                    }
                    Ask::Other => {}
                }
            }
        }
        self.bad_sites.retain(|_, until| *until > now);
        self.bad_nodes.retain(|_, until| *until > now);
        self.bad_foes.retain(|_, until| *until > now);
        self.bad_techs.retain(|_, until| *until > now);
    }
}

pub fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}

/// The tile `steps` tiles from `from` on the way to `to`.
pub fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let gap = (distance_squared(from, to) as f64).sqrt().max(1.0);
    let part = f64::from(steps) / gap;
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}
