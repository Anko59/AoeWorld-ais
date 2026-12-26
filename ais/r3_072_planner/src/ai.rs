//! Deadline Commander: one dated agenda pays for the town and its campaigns.
mod economy;
mod plan;
mod war;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, PlayerId, Stockpile, Tech, TileCoord,
    UnitKind, World,
    program::{Orders, Player},
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Pending {
    Site(BuildingKind, TileCoord),
    Study(Tech),
    Other,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Known {
    pub owner: PlayerId,
    pub kind: BuildingKind,
    pub at: TileCoord,
}

#[derive(Default)]
pub struct Ai {
    pub(crate) home: Option<TileCoord>,
    pub(crate) pending: BTreeMap<u64, Pending>,
    pub(crate) refused_sites: Vec<(TileCoord, u64)>,
    pub(crate) bad_nodes: BTreeMap<u64, u64>,
    pub(crate) worker_next: BTreeMap<EntityId, u64>,
    pub(crate) timers: BTreeMap<&'static str, u64>,
    pub(crate) known: BTreeMap<EntityId, Known>,
    pub(crate) plan: plan::Plan,
    pub(crate) war: war::War,
    pub(crate) weights: [u8; 4],
    pub(crate) last_report: u64,
}

pub fn new() -> impl Player {
    Ai::default()
}

pub(crate) struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub researched: Vec<Tech>,
    pub now: u64,
    pub hz: u64,
    pub sent: usize,
}

impl Turn<'_> {
    pub fn unit_cost(&self, kind: UnitKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::unit_cost(kind),
            |c| c.unit_cost(kind, &self.researched),
        )
    }
    pub fn building_cost(&self, kind: BuildingKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::building_cost(kind),
            |c| c.building_cost(kind, &self.researched),
        )
    }
    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::tech_cost(tech),
            |c| c.tech_cost(tech, &self.researched),
        )
    }
    pub fn has(&self, cost: Stockpile) -> bool {
        self.bank.food >= cost.food
            && self.bank.wood >= cost.wood
            && self.bank.gold >= cost.gold
            && self.bank.stone >= cost.stone
    }
    pub fn pay(&mut self, cost: Stockpile) -> bool {
        if !self.has(cost) {
            return false;
        }
        self.save(cost);
        true
    }
    pub fn save(&mut self, cost: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(cost.food);
        self.bank.wood = self.bank.wood.saturating_sub(cost.wood);
        self.bank.gold = self.bank.gold.saturating_sub(cost.gold);
        self.bank.stone = self.bank.stone.saturating_sub(cost.stone);
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let hz = u64::from(world.tick_hz().max(1));
        let mut turn = Turn {
            world,
            orders,
            bank: eco.stockpile(),
            researched: eco.researched().collect(),
            now: world.tick(),
            hz,
            sent: 0,
        };
        self.learn(&turn, events);
        self.remember(world);
        if let Some(town) = world.town_center() {
            self.home = Some(town.center());
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(|u| u.tile());
        }
        self.run_economy(&mut turn, &eco);
        self.run_war(&mut turn);
        if self.due("report", turn.now, 180 * hz) {
            let s = eco.stockpile();
            eprintln!(
                "{}m {:?} v{} s{} f{} w{} g{} st{} tc{} | {} | {}",
                world.seconds() / 60,
                eco.age(),
                world.my_units(Some(UnitKind::Villager)).len(),
                world.my_units(None).iter().filter(|u| u.is_military()).count(),
                s.food, s.wood, s.gold, s.stone,
                world.my_buildings(Some(BuildingKind::TownCenter)).len(),
                self.plan.describe(), self.war.describe()
            );
        }
    }
}

impl Ai {
    pub(crate) fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    pub(crate) fn send(&mut self, turn: &mut Turn<'_>, order: Order, pending: Pending) {
        if turn.sent >= 46 {
            return;
        }
        turn.sent += 1;
        let sequence = turn.orders.send(order);
        self.pending.insert(sequence, pending);
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    let Some(what) = self.pending.remove(sequence) else { continue };
                    if *result == CommandResult::Accepted {
                        continue;
                    }
                    match what {
                        Pending::Site(_, site) => {
                            if *result != CommandResult::RejectedInsufficientResources {
                                self.refused_sites.push((site, turn.now + 90 * turn.hz));
                            }
                        }
                        Pending::Study(_) | Pending::Other => {}
                    }
                }
                Event::BuildingDestroyed { id, mine, .. } => {
                    self.known.remove(id);
                    if self.war.target == Some(*id) {
                        self.war.target = None;
                        self.war.next_order = 0;
                    }
                    if !mine {
                        self.plan.kills += 1;
                    }
                }
                Event::UnitDied { mine, kind, .. } => {
                    if *mine && *kind != UnitKind::Villager {
                        self.plan.losses += 1;
                    }
                }
                Event::UnderAttack { tile, .. } => {
                    if self.home.is_some_and(|h| near(h, *tile, 35)) {
                        self.plan.alarm = turn.now;
                    }
                }
                _ => {}
            }
        }
        self.refused_sites.retain(|(_, until)| *until > turn.now);
        self.bad_nodes.retain(|_, until| *until > turn.now);
    }

    fn remember(&mut self, world: &World) {
        for b in world.known_enemy_buildings() {
            self.known.insert(b.id(), Known { owner: b.owner(), kind: b.kind(), at: b.center() });
        }
        self.known.retain(|id, k| {
            world.building(*id).is_some() || world.visibility(k.at) != aoe_sdk::Visibility::Visible
        });
    }
}

pub(crate) fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    aoe_sdk::distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}

pub(crate) fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let d = (aoe_sdk::distance_squared(from, to) as f64).sqrt().max(1.0);
    let p = f64::from(steps) / d;
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * p).round() as i32,
        from.y + (f64::from(to.y - from.y) * p).round() as i32,
    )
}

pub(crate) fn mean(units: &[aoe_sdk::Unit]) -> TileCoord {
    if units.is_empty() {
        return TileCoord::new(0, 0);
    }
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    let n = units.len() as i64;
    TileCoord::new((x / n) as i32, (y / n) as i32)
}
