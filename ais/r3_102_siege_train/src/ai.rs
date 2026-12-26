//! Siege train, castle first. A steady town reaches the Castle Age early; then a train of
//! Battering Rams with a spear escort goes out and takes enemy buildings one at a time, nearest
//! first. Forts are broken from outside their arrows, every other building is razed close up,
//! and the train turns back when the field is lost rather than walking home through it.
mod army;
mod econ;

use aoe_sdk::{
    Age, Building, CommandResult, EntityId, Event, Order, Stockpile, TileCoord, TileRect,
    UnitKind as U, World, distance_squared,
    program::{Orders, Player},
};
use std::collections::BTreeMap;

/// What an order was about, so that a refusal teaches something.
#[derive(Clone, Copy, Debug)]
pub enum Ask {
    Site(TileCoord),
    Node(u64),
    Target(EntityId),
    Other,
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    asked: BTreeMap<u64, Ask>,
    /// Building sites the server refused, with the tick they may be tried again.
    bad_sites: Vec<(TileCoord, u64)>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    /// Villagers given to a build or repair until this tick, so that chores do not cancel them.
    busy: BTreeMap<EntityId, u64>,
    idle_since: BTreeMap<EntityId, u64>,
    farmed: BTreeMap<EntityId, u64>,
    helped: BTreeMap<EntityId, u64>,
    timers: BTreeMap<&'static str, u64>,
    refusals: BTreeMap<String, u32>,
    army: army::Army,
}

pub fn new() -> impl Player {
    Ai::default()
}

/// One decision: the world, where orders go, and what is left to spend after reservations.
pub struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub now: u64,
    pub hz: u64,
}

impl Turn<'_> {
    pub fn has(&self, cost: Stockpile) -> bool {
        let b = self.bank;
        b.food >= cost.food && b.wood >= cost.wood && b.gold >= cost.gold && b.stone >= cost.stone
    }

    /// Spends `cost` from the bank when it can be paid.
    pub fn pay(&mut self, cost: Stockpile) -> bool {
        let ok = self.has(cost);
        if ok {
            self.save(cost);
        }
        ok
    }

    /// Sets `cost` aside so that later orders in this decision cannot spend it.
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
        let now = world.tick();
        self.learn(events, now, hz);
        if let Some(town) = world.town_center() {
            self.home = Some(town.center());
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(|u| u.tile());
        }
        let Some(home) = self.home else {
            return;
        };
        let castle = matches!(economy.age(), Age::Castle | Age::Imperial);
        let mut turn = Turn {
            world,
            orders,
            bank: economy.stockpile(),
            now,
            hz,
        };
        self.run_town(&mut turn, &economy, home);
        self.run_army(&mut turn, home, castle);
        if self.due("report", now, 300 * hz) {
            let soldiers = world.my_units(None).iter().filter(|u| u.is_military()).count();
            eprintln!(
                "{}m {:?} pop {}/{} villagers {} soldiers {} rams {} food {} wood {} gold {} stone {} \
                 buildings {} front {} launches {} razed {} mood {} | refused {:?}",
                world.seconds() / 60,
                economy.age(),
                economy.population(),
                economy.population_cap(),
                world.my_units(Some(U::Villager)).len(),
                soldiers,
                self.army.rams(world),
                economy.stockpile().food,
                economy.stockpile().wood,
                economy.stockpile().gold,
                economy.stockpile().stone,
                world.my_buildings(None).len(),
                self.army.front.len(),
                self.army.launches,
                self.army.razed,
                self.army.mood,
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

    /// Not given to a build or repair just now.
    fn free(&self, id: EntityId, now: u64) -> bool {
        self.busy.get(&id).is_none_or(|until| *until <= now)
    }

    fn bad_target(&self, id: EntityId, now: u64) -> bool {
        self.bad_targets.get(&id).is_some_and(|until| *until > now)
    }

    /// Every order gets a verdict. Remember what was refused, or the same thing is asked forever.
    fn learn(&mut self, events: &[Event], now: u64, hz: u64) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(ask) = self.asked.remove(sequence)
                && *result != CommandResult::Accepted
            {
                *self.refusals.entry(format!("{ask:?} {result:?}")).or_insert(0) += 1;
                match ask {
                    Ask::Site(tile) => {
                        if *result != CommandResult::RejectedInsufficientResources {
                            self.bad_sites.push((tile, now + 180 * hz));
                        }
                    }
                    Ask::Node(id) => {
                        self.bad_nodes.insert(id, now + 120 * hz);
                    }
                    Ask::Target(id) => {
                        self.bad_targets.insert(id, now + 20 * hz);
                    }
                    Ask::Other => {}
                }
            }
            if let Event::BuildingDestroyed { mine, .. } = event
                && !*mine
            {
                self.army.razed += 1;
            }
        }
        self.bad_sites.retain(|(_, until)| *until > now);
        self.bad_nodes.retain(|_, until| *until > now);
        self.bad_targets.retain(|_, until| *until > now);
        self.busy.retain(|_, until| *until > now);
    }

    /// The nearest tile to `tile` that a unit can stand on, away from buildings.
    pub fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        let area = around(tile, 10);
        let mut taken: Vec<TileRect> = world.my_buildings(None).iter().map(Building::footprint).collect();
        taken.extend(world.known_enemy_buildings().iter().map(Building::footprint));
        taken.retain(|r| {
            r.min.x < area.max.x && r.max.x > area.min.x && r.min.y < area.max.y && r.max.y > area.min.y
        });
        for ring in 0..10_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs().max(dy.abs()) != ring {
                        continue;
                    }
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if world.passable(at) == Some(true) && !taken.iter().any(|r| r.contains(at)) {
                        return at;
                    }
                }
            }
        }
        tile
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
