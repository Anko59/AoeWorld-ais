//! The economy: the Feudal click, Villagers, houses, fields and camps, and where idle Villagers go.
use super::{Ai, Job, Pending, age_rank};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, Unit, UnitKind, World, distance_squared, program::Orders, rules,
};
use std::cmp::Ordering;

/// Villagers the Town Center keeps training, at most.
pub(super) const VILLAGERS_MAX: usize = 80;
/// Villagers at which the Feudal Age is clicked.
const FEUDAL_AT: usize = 18;

/// What happened when a building was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Placed {
    Yes,
    /// Affordable later: the caller saves for it and asks for nothing cheaper.
    Unaffordable,
    /// Not now: not available, already on its way, or no site or builder.
    Nowhere,
}

impl Ai {
    /// Clicks the Feudal Age when the Town Center's queue is empty and the price is paid.
    /// True when it has just sent the click.
    pub(super) fn feudal_step(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        town: &Building,
    ) -> bool {
        if eco.age() != Age::Dark || !town.state.production_queue.is_empty() {
            return false;
        }
        let researching = self
            .pending
            .values()
            .any(|what| matches!(what, Pending::Research(_)));
        if researching || world.tick() < self.research_retry {
            return false;
        }
        if world.my_units(Some(UnitKind::Villager)).len() < FEUDAL_AT {
            return false;
        }
        if !eco.can_afford(rules::tech_cost(Tech::FeudalAge)) {
            return false;
        }
        let sequence = orders.send(Order::Research {
            building: town.id(),
            tech: Tech::FeudalAge,
        });
        self.pending
            .insert(sequence, Pending::Research(Tech::FeudalAge));
        true
    }

    /// Keeps the Town Center busy with Villagers up to the cap.
    pub(super) fn train_villagers(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        town: &Building,
    ) {
        let villagers = world.my_units(Some(UnitKind::Villager)).len();
        let queued = town.state.production_queue.len();
        if queued >= 2 || villagers + queued >= VILLAGERS_MAX {
            return;
        }
        // At the Feudal threshold the food is saved and no queue may keep the Town Center from researching.
        if eco.age() == Age::Dark && villagers >= FEUDAL_AT {
            return;
        }
        if eco.can_afford(rules::unit_cost(UnitKind::Villager)) {
            orders.send(Order::Train {
                building: town.id(),
                kind: UnitKind::Villager,
            });
        }
    }

    /// The building wants in priority order; one is placed per decision at most.
    pub(super) fn build_wishes(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        home: TileCoord,
    ) {
        let (food, wood, gold, stone) = self.worker_counts();
        let count = |kind: BuildingKind| world.my_buildings(Some(kind)).len();
        let unfinished = |kind: BuildingKind| {
            world
                .my_buildings(Some(kind))
                .iter()
                .filter(|b| !b.complete())
                .count()
        };
        let food_near_home = world
            .resources(Some(ResourceKind::Food))
            .iter()
            .any(|node| distance_squared(node.tile, home) <= 15 * 15);
        let farms_wanted = if food_near_home { 2 } else { food / 4 + 1 };
        let villagers = world.my_units(Some(UnitKind::Villager)).len();

        // Houses before the population cap stops the Town Center.
        if eco.free_population() < 6 && unfinished(BuildingKind::House) < 2 {
            let placed = self.place(world, orders, BuildingKind::House, home, 12);
            if placed != Placed::Nowhere {
                return;
            }
        }
        // Lumber camps where the nearest wood is far from home.
        if wood >= 3 && count(BuildingKind::LumberCamp) < 1 + wood / 8 {
            let camps: Vec<TileCoord> = world
                .my_buildings(Some(BuildingKind::LumberCamp))
                .iter()
                .map(|b| b.center())
                .collect();
            if let Some(spot) = camp_spot(world, ResourceKind::Wood, home, &camps) {
                let placed = self.place(world, orders, BuildingKind::LumberCamp, spot, 5);
                if placed != Placed::Nowhere {
                    return;
                }
            }
        }
        // Fields when the berries near home are gone.
        if count(BuildingKind::Farm) < farms_wanted {
            let placed = self.place(world, orders, BuildingKind::Farm, home, 10);
            if placed != Placed::Nowhere {
                return;
            }
        }
        // A Barracks early; a second one once the Feudal Age is reached.
        let barracks_wanted = if eco.age() == Age::Dark {
            usize::from(villagers >= 10)
        } else {
            2
        };
        if count(BuildingKind::Barracks) < barracks_wanted {
            let placed = self.place(world, orders, BuildingKind::Barracks, home, 12);
            if placed != Placed::Nowhere {
                return;
            }
        }
        if food >= 8 && count(BuildingKind::Mill) < 1 {
            let placed = self.place(world, orders, BuildingKind::Mill, home, 10);
            if placed != Placed::Nowhere {
                return;
            }
        }
        // Mining camps beside gold or stone that is far from home.
        if gold + stone >= 4 && count(BuildingKind::MiningCamp) < 1 + (gold + stone) / 10 {
            let kind = if gold >= stone {
                ResourceKind::Gold
            } else {
                ResourceKind::Stone
            };
            let camps: Vec<TileCoord> = world
                .my_buildings(Some(BuildingKind::MiningCamp))
                .iter()
                .map(|b| b.center())
                .collect();
            if let Some(spot) = camp_spot(world, kind, home, &camps) {
                let placed = self.place(world, orders, BuildingKind::MiningCamp, spot, 5);
                if placed != Placed::Nowhere {
                    return;
                }
            }
        }
        if eco.age() != Age::Dark && count(BuildingKind::ArcheryRange) < 2 {
            let placed = self.place(world, orders, BuildingKind::ArcheryRange, home, 12);
            if placed != Placed::Nowhere {
                return;
            }
        }
    }

    /// Places one building near `near` with up to two Villagers as builders.
    pub(super) fn place(
        &mut self,
        world: &World,
        orders: &mut Orders,
        kind: BuildingKind,
        near: TileCoord,
        radius: i32,
    ) -> Placed {
        if !self.available(world, kind) || self.pending_builds(kind) > 0 {
            return Placed::Nowhere;
        }
        let Some(eco) = world.economy() else {
            return Placed::Nowhere;
        };
        if !eco.can_afford(rules::building_cost(kind)) {
            return Placed::Unaffordable;
        }
        // Start close; the ground near home fills up with farms, houses and trees.
        let Some(site) = [radius, radius + 10, radius + 20].into_iter().find_map(|reach| {
            world.find_build_site(kind, near, reach, 1, &self.refused_sites)
        }) else {
            return Placed::Nowhere;
        };
        let builders = self.pick_builders(world, site, 2);
        if builders.is_empty() {
            return Placed::Nowhere;
        }
        for builder in &builders {
            self.jobs.remove(builder);
            self.claim(*builder);
        }
        let sequence = orders.send(Order::Build {
            builders,
            kind,
            origin: site,
        });
        self.pending.insert(sequence, Pending::Build(kind, site));
        Placed::Yes
    }

    /// Whether the age and the building it needs allow `kind` now.
    fn available(&self, world: &World, kind: BuildingKind) -> bool {
        let Some(eco) = world.economy() else {
            return false;
        };
        if age_rank(rules::building_required_age(kind)) > age_rank(eco.age()) {
            return false;
        }
        match rules::building_requires(kind) {
            Some(required) => !world.my_complete_buildings(Some(required)).is_empty(),
            None => true,
        }
    }

    /// The Villagers nearest `site` that are free for building, idle ones first.
    fn pick_builders(&self, world: &World, site: TileCoord, n: usize) -> Vec<EntityId> {
        let mut pool: Vec<Unit> = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|unit| {
                unit.alive() && !self.claimed.contains(&unit.id()) && !self.forward.contains(&unit.id())
            })
            .collect();
        pool.sort_by_key(|unit| (!unit.idle(), distance_squared(unit.tile(), site)));
        pool.iter().take(n).map(|unit| unit.id()).collect()
    }

    /// Villagers by job: food (berries, sheep, fields), wood, gold, stone.
    pub(super) fn worker_counts(&self) -> (usize, usize, usize, usize) {
        let (mut food, mut wood, mut gold, mut stone) = (0, 0, 0, 0);
        for job in self.jobs.values() {
            match job {
                Job::Farm(_) | Job::Gather(ResourceKind::Food) => food += 1,
                Job::Gather(ResourceKind::Wood) => wood += 1,
                Job::Gather(ResourceKind::Gold) => gold += 1,
                Job::Gather(ResourceKind::Stone) => stone += 1,
                _ => {}
            }
        }
        (food, wood, gold, stone)
    }

    /// Idle Villagers go where the resource is furthest below its share of the work.
    pub(super) fn assign_idle(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        home: TileCoord,
    ) {
        // Shares of food, wood, gold and stone. Food first: the Town Center eats 50 per Villager.
        let shares: [f32; 4] = if eco.age() == Age::Dark {
            [0.70, 0.30, 0.0, 0.0]
        } else {
            [0.42, 0.30, 0.14, 0.14]
        };
        // Idle Villagers, and Villagers the Steward still holds that have no job from this AI.
        let free: Vec<Unit> = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|unit| {
                unit.alive()
                    && (unit.idle() || (unit.managed_by().is_some() && !self.jobs.contains_key(&unit.id())))
            })
            .collect();
        for villager in free {
            let id = villager.id();
            if self.claimed.contains(&id) || self.forward.contains(&id) {
                continue;
            }
            let (food, wood, gold, stone) = self.worker_counts();
            let counts = [food, wood, gold, stone];
            let total = (food + wood + gold + stone + 1) as f32;
            let mut order: Vec<(f32, usize)> = (0..4)
                .filter(|k| shares[*k] > 0.0)
                .map(|k| (shares[k] * total - counts[k] as f32, k))
                .collect();
            order.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
            for (_, k) in order {
                if let Some(job) = self.try_job(world, orders, &villager, k, home) {
                    self.jobs.insert(id, job);
                    self.claim(id);
                    break;
                }
            }
        }
    }

    /// Sends one Villager to resource `k` (0 food, 1 wood, 2 gold, 3 stone) if there is work there.
    fn try_job(
        &self,
        world: &World,
        orders: &mut Orders,
        villager: &Unit,
        k: usize,
        home: TileCoord,
    ) -> Option<Job> {
        let tile = villager.tile();
        if k == 0 {
            // Sheep and deer near home first: 100 and 140 food each, one order.
            let prey = world
                .animals()
                .into_iter()
                .filter(|animal| {
                    matches!(animal.kind, AnimalKind::Sheep | AnimalKind::Deer)
                        && animal.hp > 0
                        && animal.death_tick.is_none()
                        && distance_squared(animal.position.tile_floor(), home) <= 20 * 20
                })
                .min_by_key(|animal| distance_squared(animal.position.tile_floor(), tile));
            if let Some(animal) = prey {
                orders.send(Order::Hunt {
                    units: vec![villager.id()],
                    animal: animal.id,
                });
                return Some(Job::Gather(ResourceKind::Food));
            }
            if let Some(node) = world.nearest_resource(ResourceKind::Food, tile) {
                orders.send(Order::Gather {
                    unit: villager.id(),
                    resource: node.id,
                });
                return Some(Job::Gather(ResourceKind::Food));
            }
            let farm = world
                .my_complete_buildings(Some(BuildingKind::Farm))
                .into_iter()
                .filter(|farm| !self.jobs.values().any(|job| *job == Job::Farm(farm.id())))
                .min_by_key(|farm| distance_squared(farm.center(), tile))?;
            orders.send(Order::Farm {
                unit: villager.id(),
                farm: farm.id(),
            });
            return Some(Job::Farm(farm.id()));
        }
        let kind = match k {
            1 => ResourceKind::Wood,
            2 => ResourceKind::Gold,
            _ => ResourceKind::Stone,
        };
        let node = world.nearest_resource(kind, tile)?;
        orders.send(Order::Gather {
            unit: villager.id(),
            resource: node.id,
        });
        Some(Job::Gather(kind))
    }
}

/// A free spot for a camp: the nearest resource of `kind` that is far from home and from other camps.
pub(super) fn camp_spot(
    world: &World,
    kind: ResourceKind,
    home: TileCoord,
    camps: &[TileCoord],
) -> Option<TileCoord> {
    let mut nodes = world.resources(Some(kind));
    nodes.sort_by_key(|node| distance_squared(node.tile, home));
    nodes
        .iter()
        .find(|node| {
            distance_squared(node.tile, home) > 100
                && camps
                    .iter()
                    .all(|camp| distance_squared(*camp, node.tile) > 64)
        })
        .map(|node| node.tile)
}
