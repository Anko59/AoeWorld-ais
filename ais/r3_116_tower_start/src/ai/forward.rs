//! The forward group: Villagers that walk to the wood and gold nearest the enemy and raise Watch
//! Towers beside it in the Feudal Age. Once a tower stands, the group gathers under it and raises
//! a camp beside it, and the next tower when the stone is there.
use super::{Ai, reachable_site, soldiers};
use aoe_sdk::{
    Age, BuildingKind, Economy, EntityId, Order, ResourceKind, TileCoord, UnitKind, World,
    distance_squared, program::Orders, rules,
};

/// Villagers in the forward group.
const GROUP_SIZE: usize = 8;
/// Watch Towers the group raises.
const TOWERS_MAX: usize = 4;
/// Soldiers at home before the group walks out.
const ESCORT: usize = 6;
/// What the group's idle Villagers gather, turn by turn.
const KINDS: [ResourceKind; 3] = [ResourceKind::Wood, ResourceKind::Gold, ResourceKind::Stone];

impl Ai {
    pub(super) fn forward_step(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        home: TileCoord,
    ) {
        if eco.age() == Age::Dark {
            return;
        }
        let towers = world.my_buildings(Some(BuildingKind::WatchTower));
        let tower_cost = rules::building_cost(BuildingKind::WatchTower);
        if self.group.is_empty() {
            let unfinished = towers.iter().any(|tower| !tower.complete());
            let ready = towers.len() < TOWERS_MAX
                && eco.can_afford(tower_cost)
                && soldiers(world).len() >= ESCORT;
            if (unfinished || ready) && world.tick() >= self.group_tick {
                self.group = self.form_group(world, home);
                self.group_tick = world.tick() + 30 * u64::from(world.tick_hz());
            }
            return;
        }
        let anchor = self.anchor(world, home);
        if let Some(foundation) = towers.iter().find(|tower| !tower.complete()) {
            let idle = self
                .group
                .iter()
                .any(|id| world.unit(*id).is_some_and(|unit| unit.idle()));
            if idle {
                orders.send(Order::Construct {
                    builders: self.group.clone(),
                    building: foundation.id(),
                });
            }
            return;
        }
        let spots: Vec<TileCoord> = towers.iter().map(|tower| tower.center()).collect();
        match towers.iter().rev().find(|tower| tower.complete()) {
            Some(tower) => {
                let at = tower.center();
                self.camp_near(world, orders, eco, at);
                self.gather_near(world, orders, at);
                if towers.len() < TOWERS_MAX && eco.can_afford(tower_cost) {
                    if let Some(site) = self.tower_site(world, anchor, &spots) {
                        self.raise(orders, BuildingKind::WatchTower, site, self.group.clone());
                    }
                }
            }
            None => {
                if eco.can_afford(tower_cost) {
                    if let Some(site) = self.tower_site(world, anchor, &spots) {
                        self.raise(orders, BuildingKind::WatchTower, site, self.group.clone());
                        return;
                    }
                }
                self.explore(world, orders, anchor);
            }
        }
    }

    /// Where the forward group goes: the enemy building nearest home, else the middle of the map.
    pub(super) fn anchor(&self, world: &World, home: TileCoord) -> TileCoord {
        world
            .known_enemy_buildings()
            .iter()
            .min_by_key(|building| distance_squared(building.center(), home))
            .map(|building| building.center())
            .unwrap_or_else(|| {
                let (width, height) = world.map_size();
                TileCoord::new(width / 2, height / 2)
            })
    }

    /// Takes the eight Villagers nearest home out of the economy into the group, idle ones first.
    fn form_group(&mut self, world: &World, home: TileCoord) -> Vec<EntityId> {
        let mut pool: Vec<_> = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|unit| unit.alive())
            .collect();
        pool.sort_by_key(|unit| (!unit.idle(), distance_squared(unit.tile(), home)));
        let members: Vec<EntityId> = pool.iter().take(GROUP_SIZE).map(|unit| unit.id()).collect();
        for id in &members {
            self.jobs.remove(id);
            self.farmers.remove(id);
        }
        members
    }

    /// A free tile beside wood or gold within 30 tiles of `anchor`, away from the other towers and
    /// from enemy buildings (their Town Center and Castle would shoot the tower's crew).
    fn tower_site(&self, world: &World, anchor: TileCoord, towers: &[TileCoord]) -> Option<TileCoord> {
        let foes: Vec<TileCoord> = world
            .known_enemy_buildings()
            .iter()
            .map(|building| building.center())
            .collect();
        let mut nodes = world.resources(Some(ResourceKind::Wood));
        nodes.extend(world.resources(Some(ResourceKind::Gold)));
        nodes.retain(|node| {
            distance_squared(node.tile, anchor) <= 30 * 30
                && towers
                    .iter()
                    .all(|tower| distance_squared(*tower, node.tile) > 64)
                && foes
                    .iter()
                    .all(|foe| distance_squared(*foe, node.tile) > 144)
        });
        nodes.sort_by_key(|node| distance_squared(node.tile, anchor));
        let from = self.lead_tile(world).unwrap_or(anchor);
        nodes.iter().take(16).find_map(|node| {
            reachable_site(
                world,
                BuildingKind::WatchTower,
                node.tile,
                3,
                0,
                &self.refused,
                from,
            )
        })
    }

    /// The tile of the first living member of the group: where its walk starts.
    fn lead_tile(&self, world: &World) -> Option<TileCoord> {
        self.group
            .iter()
            .find_map(|id| world.unit(*id))
            .map(|unit| unit.tile())
    }

    /// A camp beside the wood or gold around a finished tower, when no camp of that kind is near.
    fn camp_near(&mut self, world: &World, orders: &mut Orders, eco: &Economy, at: TileCoord) {
        let options = [
            (ResourceKind::Wood, BuildingKind::LumberCamp),
            (ResourceKind::Gold, BuildingKind::MiningCamp),
        ];
        for (resource, kind) in options {
            let has_nodes = world
                .resources(Some(resource))
                .iter()
                .any(|node| distance_squared(node.tile, at) <= 100);
            if !has_nodes || self.pending(world, kind) > 0 {
                continue;
            }
            let covered = world
                .my_buildings(Some(kind))
                .iter()
                .any(|camp| distance_squared(camp.center(), at) <= 100);
            if covered || !eco.can_afford(rules::building_cost(kind)) {
                continue;
            }
            let from = self.lead_tile(world).unwrap_or(at);
            if let Some(site) = reachable_site(world, kind, at, 5, 1, &self.refused, from) {
                self.raise(orders, kind, site, self.group.clone());
                return;
            }
        }
    }

    /// Idle group members gather the nearest wood, gold or stone within 14 tiles of the tower.
    fn gather_near(&mut self, world: &World, orders: &mut Orders, at: TileCoord) {
        for id in self.group.clone() {
            let Some(unit) = world.unit(id) else {
                continue;
            };
            if !unit.idle() {
                continue;
            }
            self.rotation = self.rotation.wrapping_add(1);
            for step in 0..KINDS.len() {
                let kind = KINDS[(self.rotation + step) % KINDS.len()];
                let node = world
                    .nearest_resource(kind, at)
                    .filter(|node| distance_squared(node.tile, at) <= 14 * 14);
                if let Some(node) = node {
                    orders.send(Order::Gather {
                        unit: id,
                        resource: node.id,
                    });
                    break;
                }
            }
        }
    }

    /// With no site to raise, the idle group walks toward the unexplored middle of the map, one
    /// reachable frontier tile at a time, until the resources come into sight.
    fn explore(&self, world: &World, orders: &mut Orders, anchor: TileCoord) {
        let idle: Vec<EntityId> = self
            .group
            .iter()
            .copied()
            .filter(|id| world.unit(*id).is_some_and(|unit| unit.idle()))
            .collect();
        if idle.is_empty() {
            return;
        }
        let Some(lead) = self.group.iter().find_map(|id| world.unit(*id)) else {
            return;
        };
        let Some(frontier) = world.land_frontier(lead.tile(), anchor) else {
            return;
        };
        for id in idle {
            orders.send(Order::Move {
                unit: id,
                to: frontier,
            });
        }
    }
}
