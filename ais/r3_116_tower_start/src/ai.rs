//! The tower start. Villagers open on berries and wood and go to the Feudal Age. Then a forward
//! group of Villagers walks to the wood and gold nearest the enemy and raises Watch Towers beside
//! it. The infantry gathers under those towers, meets every raid there, and marches on the nearest
//! known enemy building once it is big enough. The Town Bell keeps the Villagers alive at home.
mod army;
mod econ;
mod forward;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, ResourceKind, ResourceNode, TileCoord,
    Unit, UnitKind, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;

/// What the AI remembers between decisions. The world itself is given anew each time.
#[derive(Default)]
pub struct Ai {
    /// Building sites the server refused: never asked for again.
    refused: Vec<TileCoord>,
    /// Build orders waiting for a verdict, by sequence number.
    asked: BTreeMap<u64, TileCoord>,
    /// Economy Villagers and the resource each was last sent to.
    jobs: BTreeMap<EntityId, ResourceKind>,
    /// Farmers and the farm each works.
    farmers: BTreeMap<EntityId, EntityId>,
    /// The forward group of Villagers.
    group: Vec<EntityId>,
    /// Next decision times, in ticks.
    build_tick: u64,
    research_tick: u64,
    army_tick: u64,
    group_tick: u64,
    threat_tick: u64,
    /// True while the Town Center saves for the Feudal Age: no Villager, no soldier.
    saving: bool,
    /// The Town Bell is rung.
    bell: bool,
    /// Turns the group's gatherers through wood, gold and stone.
    rotation: usize,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.learn(events);
        let (Some(eco), Some(town)) = (world.economy(), world.town_center()) else {
            return;
        };
        let home = town.center();
        self.forget_dead(world);
        // Scouts explore by themselves: a build site must be explored, and Villagers reveal little.
        for scout in world.idle_units(Some(UnitKind::Scout)) {
            orders.send(Order::AutoScout {
                unit: scout.id(),
                enabled: true,
            });
        }
        self.train_villagers(world, orders, &eco, &town);
        self.research(world, orders, &eco);
        self.build_economy(world, orders, &eco, home);
        self.assign_economy(world, orders, &eco);
        self.forward_step(world, orders, &eco, home);
        self.train_army(world, orders, &eco);
        self.bell_and_back(world, orders, &town, home);
        self.command_army(world, orders, &eco, home);
    }
}

impl Ai {
    /// Every order gets a verdict. A refused site is never asked for again.
    fn learn(&mut self, events: &[Event]) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(site) = self.asked.remove(sequence)
                && *result != CommandResult::Accepted
            {
                self.refused.push(site);
            }
        }
        if self.refused.len() > 400 {
            let extra = self.refused.len() - 200;
            self.refused.drain(..extra);
        }
    }

    /// Forget Villagers that died, so that their jobs are given to others.
    fn forget_dead(&mut self, world: &World) {
        let alive = |id: &EntityId| world.unit(*id).is_some_and(|unit| unit.alive());
        self.jobs.retain(|id, _| alive(id));
        self.farmers.retain(|id, _| alive(id));
        self.group.retain(|id| alive(id));
    }

    /// Foundations of `kind` that still stand unfinished.
    fn pending(&self, world: &World, kind: BuildingKind) -> usize {
        world
            .my_buildings(Some(kind))
            .iter()
            .filter(|building| !building.complete())
            .count()
    }

    /// The Villagers that raise a building at `site`: idle ones first, then the nearest.
    fn builders(&mut self, world: &World, site: TileCoord, count: usize) -> Vec<EntityId> {
        let mut pool: Vec<Unit> = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|unit| unit.alive() && !self.group.contains(&unit.id()))
            .collect();
        pool.sort_by_key(|unit| (!unit.idle(), distance_squared(unit.tile(), site)));
        let chosen: Vec<EntityId> = pool.iter().take(count).map(|unit| unit.id()).collect();
        for id in &chosen {
            self.jobs.remove(id);
            self.farmers.remove(id);
        }
        chosen
    }

    /// Places a foundation near `near` with the nearest Villagers, widening the search when the
    /// first spots are taken. Returns whether an order went out.
    fn place(
        &mut self,
        world: &World,
        orders: &mut Orders,
        kind: BuildingKind,
        near: TileCoord,
        radius: i32,
        builders: usize,
    ) -> bool {
        let Some(economy) = world.economy() else {
            return false;
        };
        if !economy.can_afford(rules::building_cost(kind)) {
            return false;
        }
        // The walk starts where a Villager stands: the nearest one to the site.
        let Some(origin) = world
            .my_units(Some(UnitKind::Villager))
            .iter()
            .min_by_key(|unit| distance_squared(unit.tile(), near))
            .map(|unit| unit.tile())
        else {
            return false;
        };
        let Some(site) = [radius, radius + 12, radius + 24].into_iter().find_map(|r| {
            reachable_site(world, kind, near, r, 1, &self.refused, origin)
        }) else {
            return false;
        };
        let team = self.builders(world, site, builders);
        if team.is_empty() {
            return false;
        }
        self.raise(orders, kind, site, team);
        true
    }

    /// Sends a foundation order with the given builders and remembers its site for the verdict.
    fn raise(&mut self, orders: &mut Orders, kind: BuildingKind, site: TileCoord, team: Vec<EntityId>) {
        let sequence = orders.send(Order::Build {
            builders: team,
            kind,
            origin: site,
        });
        self.asked.insert(sequence, site);
    }
}

/// Whether a walker at `from` can reach `tile` or a tile beside it. A tree or a mine is not
/// walkable itself, but its neighbours are where the Villagers stand.
pub(super) fn reaches(world: &World, from: TileCoord, tile: TileCoord) -> bool {
    [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
        .into_iter()
        .any(|(dx, dy)| world.land_reachable(from, TileCoord::new(tile.x + dx, tile.y + dy)))
}

/// The nearest site for `kind` near `near` that a walker at `from` can reach. A site cut off by
/// water or by a wall is skipped for the next one, so that no builder walks to nowhere.
pub(super) fn reachable_site(
    world: &World,
    kind: BuildingKind,
    near: TileCoord,
    radius: i32,
    gap: i32,
    avoid: &[TileCoord],
    from: TileCoord,
) -> Option<TileCoord> {
    let mut avoid = avoid.to_vec();
    for _ in 0..6 {
        let site = world.find_build_site(kind, near, radius, gap, &avoid)?;
        if reaches(world, from, site) {
            return Some(site);
        }
        avoid.push(site);
    }
    None
}

/// The nearest node of `kind` to `from` that can be reached (checking the nearest few).
pub(super) fn nearest_reachable(
    world: &World,
    kind: ResourceKind,
    from: TileCoord,
) -> Option<ResourceNode> {
    let mut nodes = world.resources(Some(kind));
    nodes.sort_by_key(|node| distance_squared(node.tile, from));
    let proven = nodes
        .iter()
        .take(8)
        .find(|node| reaches(world, from, node.tile))
        .copied();
    // When no route can be proven from here, the plain nearest node is still better than idleness.
    proven.or_else(|| world.nearest_resource(kind, from))
}

/// The living soldiers of the realm.
fn soldiers(world: &World) -> Vec<Unit> {
    world
        .my_units(None)
        .into_iter()
        .filter(|unit| unit.alive() && unit.is_military())
        .collect()
}
