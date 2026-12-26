//! The forward group: Villagers that walk to the enemy's wood and gold and raise Watch Towers there.
use super::{Ai, Pending};
use aoe_sdk::{
    Age, Building, BuildingKind, Economy, EntityId, Order, ResourceKind, TileCoord, UnitKind,
    UnitTask, World, distance_squared, program::Orders, rules,
};

/// Villagers in the forward group.
const GROUP_SIZE: usize = 8;
/// Watch Towers held at the enemy's resources.
const TOWERS_MAX: usize = 3;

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
        let unfinished: Vec<&Building> = towers.iter().filter(|t| !t.complete()).collect();
        let done: Vec<&Building> = towers.iter().filter(|t| t.complete()).collect();

        // A tower foundation: the group builds it, all of it at once.
        if let Some(foundation) = unfinished.first() {
            let group = self.group_units(world);
            if group.iter().any(|id| {
                world
                    .unit(*id)
                    .is_some_and(|unit| unit.idle() || unit.state.task == UnitTask::Idle)
            }) {
                orders.send(Order::Construct {
                    builders: group,
                    building: foundation.id(),
                });
            }
            return;
        }

        // The group gathers wood and gold beside the towers it has finished.
        if let Some(tower) = done.last() {
            let anchor = tower.center();
            let group = self.group_units(world);
            for (i, id) in group.iter().enumerate() {
                let Some(unit) = world.unit(*id) else {
                    continue;
                };
                if !unit.idle() || self.claimed.contains(id) {
                    continue;
                }
                let first = if i % 2 == 0 {
                    ResourceKind::Wood
                } else {
                    ResourceKind::Gold
                };
                for kind in [first, other(first)] {
                    if let Some(node) = world.nearest_resource(kind, anchor) {
                        orders.send(Order::Gather {
                            unit: *id,
                            resource: node.id,
                        });
                        self.jobs.remove(id);
                        self.claim(*id);
                        break;
                    }
                }
            }
        }

        // Another tower, if the stone is there.
        let anchors: Vec<TileCoord> = done.iter().map(|t| t.center()).collect();
        if towers.len() < TOWERS_MAX
            && self.pending_builds(BuildingKind::WatchTower) == 0
            && eco.can_afford(rules::building_cost(BuildingKind::WatchTower))
        {
            let anchor = anchors.last().copied().unwrap_or(home);
            let Some(site) = self.tower_site(world, anchor, &anchors) else {
                return;
            };
            let mut group = self.group_units(world);
            if group.is_empty() {
                group = self.form_group(world, site);
            }
            if group.is_empty() {
                return;
            }
            let sequence = orders.send(Order::Build {
                builders: group,
                kind: BuildingKind::WatchTower,
                origin: site,
            });
            self.pending
                .insert(sequence, Pending::Build(BuildingKind::WatchTower, site));
        }
    }

    /// Members of the group still alive.
    fn group_units(&self, world: &World) -> Vec<EntityId> {
        self.forward
            .iter()
            .copied()
            .filter(|id| world.unit(*id).is_some_and(|unit| unit.alive()))
            .collect()
    }

    /// Takes the eight Villagers nearest `near` out of the economy into the group.
    fn form_group(&mut self, world: &World, near: TileCoord) -> Vec<EntityId> {
        let mut pool: Vec<_> = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|unit| unit.alive() && !self.claimed.contains(&unit.id()))
            .collect();
        pool.sort_by_key(|unit| distance_squared(unit.tile(), near));
        let members: Vec<EntityId> = pool.iter().take(GROUP_SIZE).map(|unit| unit.id()).collect();
        for id in &members {
            self.jobs.remove(id);
            self.claim(*id);
        }
        self.forward = members.clone();
        members
    }

    /// A free tile for a tower beside the wood or gold near the enemy building nearest `anchor`.
    fn tower_site(&self, world: &World, anchor: TileCoord, towers: &[TileCoord]) -> Option<TileCoord> {
        let target = world
            .known_enemy_buildings()
            .into_iter()
            .min_by_key(|building| distance_squared(building.center(), anchor))?
            .center();
        let mut nodes = world.resources(Some(ResourceKind::Wood));
        nodes.extend(world.resources(Some(ResourceKind::Gold)));
        nodes.sort_by_key(|node| distance_squared(node.tile, target));
        for reach in [18i64, 30] {
            let node = nodes.iter().find(|node| {
                distance_squared(node.tile, target) <= reach * reach
                    && towers
                        .iter()
                        .all(|tower| distance_squared(*tower, node.tile) > 100)
            });
            if let Some(node) = node {
                if let Some(site) = world.find_build_site(
                    BuildingKind::WatchTower,
                    node.tile,
                    4,
                    1,
                    &self.refused_sites,
                ) {
                    return Some(site);
                }
            }
        }
        None
    }
}

fn other(kind: ResourceKind) -> ResourceKind {
    match kind {
        ResourceKind::Wood => ResourceKind::Gold,
        _ => ResourceKind::Wood,
    }
}
