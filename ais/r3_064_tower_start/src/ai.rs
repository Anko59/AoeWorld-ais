//! Tower start. The economy is run from here (the seated Steward is switched off). Once the
//! Feudal Age is reached a forward group of Villagers walks to the enemy building nearest home,
//! then to the wood and gold beside it, and raises Watch Towers there. Soldiers from the
//! Barracks and the Archery Range hold that ground and attack-move on the enemy's buildings.
mod army;
mod econ;
mod forward;

use aoe_sdk::{
    Age, Building, BuildingKind, CommandResult, EntityId, Event, Order, ResourceKind, Tech,
    TileCoord, UnitKind, World,
    program::{Orders, Player},
};
use std::collections::BTreeMap;

pub fn new() -> impl Player {
    Ai::default()
}

/// What an order was sent for, until its verdict arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pending {
    Build(BuildingKind, TileCoord),
    Research(Tech),
    Other,
}

/// What a Villager does with its time, as far as this AI sent it there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Job {
    Gather(ResourceKind),
    Farm(EntityId),
}

/// The Feudal Age ranks above the Dark Age, the Castle Age above that.
pub(crate) fn age_rank(age: Age) -> u8 {
    match age {
        Age::Dark => 0,
        Age::Feudal => 1,
        Age::Castle => 2,
        _ => 3,
    }
}

#[derive(Default)]
pub struct Ai {
    /// Building sites the server refused, never asked for again.
    pub(crate) refused_sites: Vec<TileCoord>,
    /// Orders waiting for a verdict, by sequence number.
    pub(crate) pending: BTreeMap<u64, Pending>,
    /// What each Villager of ours was last sent to do.
    pub(crate) jobs: BTreeMap<EntityId, Job>,
    /// Units given an order in the current decision: no second order for them now.
    pub(crate) claimed: Vec<EntityId>,
    /// The forward group of Villagers.
    pub(crate) forward: Vec<EntityId>,
    pub(crate) steward_done: bool,
    /// No new Feudal Age click before this tick (after a refusal).
    pub(crate) research_retry: u64,
    /// No new army march before this tick.
    pub(crate) attack_at: u64,
    pub(crate) seek_point: usize,
    /// No new AutoScout order for idle scouts before this tick.
    pub(crate) scout_at: u64,
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.learn(world, events);
        self.claimed.clear();
        let (Some(economy), Some(town)) = (world.economy(), world.town_center()) else {
            return;
        };
        self.forget_gone(world);
        if !self.steward_done {
            self.settle_steward(world, &town, orders);
        }
        let home = town.center();
        let researching = self.feudal_step(world, orders, &economy, &town);
        if !researching {
            self.train_villagers(world, orders, &economy, &town);
        }
        self.forward_step(world, orders, &economy, home);
        self.build_wishes(world, orders, &economy, home);
        self.assign_idle(world, orders, &economy, home);
        self.military_step(world, orders, &economy, home);
        self.scouts(world, orders);
    }
}

impl Ai {
    /// Every order gets a verdict. Remember refused sites, or the same one is asked for forever.
    fn learn(&mut self, world: &World, events: &[Event]) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event {
                let Some(what) = self.pending.remove(sequence) else {
                    continue;
                };
                if *result == CommandResult::Accepted {
                    continue;
                }
                match what {
                    Pending::Build(_, site) => self.refused_sites.push(site),
                    Pending::Research(_) => {
                        self.research_retry = world.tick() + 10 * u64::from(world.tick_hz());
                    }
                    Pending::Other => {}
                }
            }
        }
    }

    /// Drop the jobs and group members of Villagers that died.
    fn forget_gone(&mut self, world: &World) {
        let alive: Vec<EntityId> = world
            .my_units(Some(UnitKind::Villager))
            .iter()
            .filter(|unit| unit.alive())
            .map(|unit| unit.id())
            .collect();
        self.jobs.retain(|id, _| alive.contains(id));
        self.forward.retain(|id| alive.contains(id));
    }

    /// The Steward assigns Villagers by himself; this AI does that, so he is set to do nothing.
    fn settle_steward(&mut self, world: &World, town: &Building, orders: &mut Orders) {
        let steward = town
            .garrison()
            .iter()
            .find(|unit| unit.kind == UnitKind::Steward)
            .map(|unit| unit.id)
            .or_else(|| {
                world
                    .my_units(Some(UnitKind::Steward))
                    .first()
                    .map(|unit| unit.id())
            });
        if let Some(unit) = steward {
            orders.send(Order::StewardSettings {
                unit,
                weights: [25, 25, 25, 25],
                cap: 0,
                training: false,
            });
            self.steward_done = true;
        }
    }

    /// Foundations of `kind` that have a Build order waiting for its verdict.
    pub(crate) fn pending_builds(&self, kind: BuildingKind) -> usize {
        self.pending
            .values()
            .filter(|what| matches!(what, Pending::Build(k, _) if *k == kind))
            .count()
    }

    pub(crate) fn claim(&mut self, id: EntityId) {
        self.claimed.push(id);
    }

    /// Idle scouts explore on their own. Asked again at most every 20 seconds, not every decision.
    fn scouts(&mut self, world: &World, orders: &mut Orders) {
        let tick = world.tick();
        if tick < self.scout_at {
            return;
        }
        self.scout_at = tick + 20 * u64::from(world.tick_hz());
        for scout in world.idle_units(Some(UnitKind::Scout)) {
            orders.send(Order::AutoScout {
                unit: scout.id(),
                enabled: true,
            });
        }
    }
}
