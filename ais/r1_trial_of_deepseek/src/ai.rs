//! A steady economy with farms and camps, an early Feudal age, Man-at-Arms,
//! and a rolling attack that keeps reinforcing and then searches the map.
use aoe_sdk::{
    Age, BuildingKind, EntityId, Event, Formation, Order, ResourceKind, ResourceNode, Tech,
    TileCoord, TileRect, UnitKind, UnitTask, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

const TARGET_VILLAGERS: usize = 26;
const ATTACK_ARMY: usize = 8;

#[derive(Default)]
pub struct Ai {
    refused_sites: Vec<TileCoord>,
    sites_asked: BTreeMap<u64, TileCoord>,
    site_builder: Option<EntityId>,
    next_construct_tick: u64,
    attack_target: Option<EntityId>,
    attacking: bool,
    next_attack_tick: u64,
    next_explore_tick: u64,
    last_target_tile: Option<TileCoord>,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.learn(events);
        let (Some(economy), Some(town)) = (world.economy(), world.town_center()) else {
            return;
        };
        let home = town.center();
        let hz = u64::from(world.tick_hz().max(1));
        let tick = world.tick();

        // Keep the scout moving; the army will also explore if no target is known.
        for scout in world.idle_units(Some(UnitKind::Scout)) {
            orders.send(Order::AutoScout {
                unit: scout.id(),
                enabled: true,
            });
        }

        let villagers = world.my_units(Some(UnitKind::Villager));
        let villager_count = villagers.len();
        let stock = economy.stockpile();
        let age = economy.age();
        let mill_done = !world.my_complete_buildings(Some(BuildingKind::Mill)).is_empty();
        let barracks_done = !world
            .my_complete_buildings(Some(BuildingKind::Barracks))
            .is_empty();
        let feudal_busy = economy.has_researched(Tech::FeudalAge)
            || tech_in_progress(world, Tech::FeudalAge);
        let saving_feudal =
            age == Age::Dark && mill_done && barracks_done && !feudal_busy && villager_count >= 8;
        if age == Age::Dark
            && mill_done
            && barracks_done
            && villager_count >= 8
            && stock.food >= 500
            && economy.can_afford(rules::tech_cost(Tech::FeudalAge))
            && !feudal_busy
            && let Some(tc) = world
                .my_complete_buildings(Some(BuildingKind::TownCenter))
                .first()
        {
            orders.send(Order::Research {
                building: tc.id(),
                tech: Tech::FeudalAge,
            });
        }

        // Villagers: continuous until eight, then pause briefly to save for Feudal.
        if villager_count < TARGET_VILLAGERS && !saving_feudal {
            for tc in world.my_complete_buildings(Some(BuildingKind::TownCenter)) {
                if tc.idle() && economy.can_afford(rules::unit_cost(UnitKind::Villager)) {
                    orders.send(Order::Train {
                        building: tc.id(),
                        kind: UnitKind::Villager,
                    });
                }
            }
        }

        // If the builder of our one foundation died, send someone to finish it.
        if let Some(foundation) = world.unfinished_buildings().first()
            && tick >= self.next_construct_tick
        {
            let builder_alive = self
                .site_builder
                .and_then(|id| world.unit(id))
                .is_some_and(|u| u.alive() && u.kind() == UnitKind::Villager);
            if !builder_alive {
                self.next_construct_tick = tick + 4 * hz;
                if let Some(builder) = villagers.iter().min_by_key(|u| {
                    (
                        builder_priority(u),
                        distance_squared(u.tile(), foundation.center()),
                    )
                }) {
                    orders.send(Order::Construct {
                        builders: vec![builder.id()],
                        building: foundation.id(),
                    });
                    self.site_builder = Some(builder.id());
                }
            }
        }

        // Choose at most one new foundation per decision.
        let mut reserved_builder = None;
        if world.unfinished_buildings().is_empty()
            && let Some((kind, near, gap, radius)) =
                self.choose_building(world, &economy, villager_count, home)
        {
            reserved_builder = self.place_building(world, orders, kind, near, gap, radius);
        }

        // Put every other idle villager to work, balancing food / wood / gold.
        let idle = world.idle_units(Some(UnitKind::Villager));
        if !idle.is_empty() {
            let mut busy_ids = BTreeSet::new();
            if let Some(id) = reserved_builder {
                busy_ids.insert(id);
            }
            self.assign_workers(world, orders, &villagers, &idle, home, &busy_ids);
        }

        // Military research: Man-at-Arms right after Feudal, once affordable.
        let maa_done = economy.has_researched(Tech::ManAtArms);
        let maa_busy = tech_in_progress(world, Tech::ManAtArms);
        let saving_maa = age != Age::Dark && !maa_done && !maa_busy;
        if saving_maa
            && economy.can_afford(rules::tech_cost(Tech::ManAtArms))
            && let Some(barracks) = world
                .my_complete_buildings(Some(BuildingKind::Barracks))
                .first()
        {
            orders.send(Order::Research {
                building: barracks.id(),
                tech: Tech::ManAtArms,
            });
        }

        let army: Vec<_> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.alive() && u.is_military())
            .collect();
        let army_ids: Vec<_> = army.iter().map(|u| u.id()).collect();

        // Train at every barracks when it is idle and affordable.
        // While saving for Feudal or Man-at-Arms, only keep a tiny home guard.
        let train_military = if saving_feudal || saving_maa {
            army.len() < 5
        } else {
            true
        };
        if train_military {
            let unit = if maa_done {
                UnitKind::ManAtArms
            } else {
                UnitKind::Militia
            };
            let cost = rules::unit_cost(unit);
            for barracks in world.my_complete_buildings(Some(BuildingKind::Barracks)) {
                if barracks.idle() && economy.can_afford(cost) {
                    orders.send(Order::Train {
                        building: barracks.id(),
                        kind: unit,
                    });
                }
            }
        }

        // Army: defend the town if raided, otherwise clear enemy buildings in order.
        let threatened = world
            .visible_enemies()
            .into_iter()
            .filter(|u| u.kind() != UnitKind::Scout)
            .filter(|u| distance_squared(u.tile(), home) <= 18 * 18)
            .filter(|u| world.land_reachable(home, u.tile()))
            .min_by_key(|u| distance_squared(u.tile(), home));
        if let Some(enemy) = threatened
            && army.len() >= 4
        {
            let to = enemy.tile();
            if tick >= self.next_attack_tick {
                self.next_attack_tick = tick + 3 * hz;
                orders.send(Order::FormationMove {
                    units: army_ids.clone(),
                    formation: Formation::Line,
                    to,
                    queued: false,
                    attack_move: true,
                });
            }
            return;
        }

        // Forget a remembered building we reached and cannot see: it is gone.
        if let Some(id) = self.attack_target
            && let Some(b) = world.building(id)
            && !b.visible
            && army
                .iter()
                .any(|u| distance_squared(u.tile(), b.center()) <= 6 * 6)
        {
            self.attack_target = None;
        }

        let from = army
            .iter()
            .min_by_key(|u| distance_squared(u.tile(), home))
            .map(|u| u.tile())
            .unwrap_or(home);
        let mut enemies = world.known_enemy_buildings();
        if let Some(id) = self.attack_target {
            enemies.retain(|b| b.id() != id);
        }
        let next_target = enemies
            .into_iter()
            .filter(|b| world.land_reachable(from, b.center()))
            .min_by_key(|b| (distance_squared(b.center(), home), b.id()))
            .map(|b| (b.id(), b.center()));
        let current = if let Some(id) = self.attack_target {
            world
                .building(id)
                .filter(|b| world.land_reachable(from, b.center()))
                .map(|b| (id, b.center()))
        } else {
            None
        };
        if current.is_none() {
            self.attack_target = None;
        }
        let target = current.or(next_target);

        if let Some((id, to)) = target {
            if army.len() >= ATTACK_ARMY {
                self.attacking = true;
            }
            if self.attacking && army.len() < 3 {
                self.attacking = false;
                self.attack_target = None;
                return;
            }
            if self.attacking {
                let changed = self.attack_target != Some(id);
                self.attack_target = Some(id);
                if changed || tick >= self.next_attack_tick {
                    let units: Vec<_> = if changed {
                        army_ids.clone()
                    } else {
                        army.iter()
                            .filter(|u| {
                                u.idle()
                                    || self
                                        .last_target_tile
                                        .is_some_and(|t| distance_squared(u.tile(), t) > 14 * 14)
                            })
                            .map(|u| u.id())
                            .collect()
                    };
                    if !units.is_empty() {
                        self.next_attack_tick = tick + 5 * hz;
                        self.last_target_tile = Some(to);
                        orders.send(Order::FormationMove {
                            units,
                            formation: Formation::Line,
                            to,
                            queued: false,
                            attack_move: true,
                        });
                    }
                }
            }
        } else {
            // No known enemy building: sweep the map corners to reveal the last one.
            if army.len() >= 4 {
                self.attack_target = None;
                self.attacking = true;
                if tick >= self.next_explore_tick {
                    self.next_explore_tick = tick + 8 * hz;
                    let (w, h) = world.map_size();
                    let corners = [
                        TileCoord::new(w / 2, 4),
                        TileCoord::new(w - 5, h / 2),
                        TileCoord::new(w / 2, h - 5),
                        TileCoord::new(4, h / 2),
                    ];
                    let corner = corners[((tick / (35 * hz)) % 4) as usize];
                    let from = army.first().map(|u| u.tile()).unwrap_or(home);
                    let to = world.land_frontier(from, corner).unwrap_or(corner);
                    orders.send(Order::FormationMove {
                        units: army_ids,
                        formation: Formation::Line,
                        to,
                        queued: false,
                        attack_move: true,
                    });
                }
            }
        }
    }
}

impl Ai {
    fn learn(&mut self, events: &[Event]) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(site) = self.sites_asked.remove(sequence)
                && *result != aoe_sdk::CommandResult::Accepted
            {
                self.refused_sites.push(site);
            }
        }
    }

    fn choose_building(
        &self,
        world: &World,
        economy: &aoe_sdk::Economy,
        villagers: usize,
        home: TileCoord,
    ) -> Option<(BuildingKind, TileCoord, i32, i32)> {
        let stock = economy.stockpile();
        let count = |kind| world.my_buildings(Some(kind)).len();
        let complete = |kind| world.my_complete_buildings(Some(kind)).len();

        // Housing with a small reserve before the cap blocks training.
        if economy.free_population() <= 3
            && stock.wood >= rules::building_cost(BuildingKind::House).wood
        {
            return Some((BuildingKind::House, home, 1, 14));
        }
        if count(BuildingKind::Mill) == 0 && stock.wood >= 100 {
            return Some((BuildingKind::Mill, home, 1, 12));
        }
        if count(BuildingKind::Barracks) == 0 && stock.wood >= 175 {
            return Some((BuildingKind::Barracks, home, 1, 15));
        }
        if count(BuildingKind::LumberCamp) == 0
            && stock.wood >= 100
            && let Some(wood) = world.nearest_resource(ResourceKind::Wood, home)
        {
            return Some((BuildingKind::LumberCamp, wood.tile, 1, 9));
        }
        if count(BuildingKind::MiningCamp) == 0
            && stock.wood >= 100
            && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
        {
            return Some((BuildingKind::MiningCamp, gold.tile, 1, 9));
        }

        // Extra barracks only with a clear wood surplus, so farms keep flowing.
        let wanted_barracks = 1 + usize::from(villagers >= 14) + usize::from(villagers >= 22);
        if count(BuildingKind::Barracks) < wanted_barracks && stock.wood >= 175 + 75 {
            return Some((BuildingKind::Barracks, home, 1, 16));
        }

        // Farms only after the essential buildings: wood must not be diverted early.
        let desired_food = ((villagers * 45) / 100).max(1);
        let farms = count(BuildingKind::Farm);
        if complete(BuildingKind::Mill) > 0
            && count(BuildingKind::Barracks) > 0
            && (count(BuildingKind::LumberCamp) > 0 || villagers >= 12)
            && (count(BuildingKind::MiningCamp) > 0
                || villagers >= 12
                || world.nearest_resource(ResourceKind::Gold, home).is_none())
            && farms < desired_food
            && stock.wood >= 60
        {
            return Some((BuildingKind::Farm, home, 0, 20));
        }
        None
    }

    fn place_building(
        &mut self,
        world: &World,
        orders: &mut Orders,
        kind: BuildingKind,
        near: TileCoord,
        gap: i32,
        radius: i32,
    ) -> Option<EntityId> {
        let economy = world.economy()?;
        if !economy.can_afford(rules::building_cost(kind)) {
            return None;
        }
        let site = world.find_build_site(kind, near, radius, gap, &self.refused_sites)?;
        let builder = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .min_by_key(|u| (builder_priority(u), distance_squared(u.tile(), site)))?;
        let sequence = orders.send(Order::Build {
            builders: vec![builder.id()],
            kind,
            origin: site,
        });
        self.sites_asked.insert(sequence, site);
        self.site_builder = Some(builder.id());
        Some(builder.id())
    }

    fn assign_workers(
        &mut self,
        world: &World,
        orders: &mut Orders,
        villagers: &[aoe_sdk::Unit],
        idle: &[aoe_sdk::Unit],
        home: TileCoord,
        busy_ids: &BTreeSet<EntityId>,
    ) {
        let mut counts = [0i32; 4];
        let mut occupied_farms: BTreeSet<EntityId> = BTreeSet::new();
        let farms = world.my_complete_buildings(Some(BuildingKind::Farm));
        for villager in villagers {
            match villager.state.task {
                UnitTask::Farming => {
                    counts[ResourceKind::Food as usize] += 1;
                    for farm in &farms {
                        if farm.footprint().contains(villager.tile()) {
                            occupied_farms.insert(farm.id());
                        }
                    }
                }
                UnitTask::Seeding | UnitTask::Hunting | UnitTask::Shepherding => {
                    counts[ResourceKind::Food as usize] += 1;
                }
                UnitTask::Gathering | UnitTask::Carrying | UnitTask::Returning => {
                    let kind = villager
                        .state
                        .gathering
                        .or_else(|| villager.state.carried.map(|c| c.kind));
                    if let Some(kind) = kind {
                        counts[kind as usize] += 1;
                    }
                }
                _ => {}
            }
        }

        let total = villagers.len().max(1);
        let (rf, rw, rg) = if total < 8 {
            (38, 45, 17)
        } else if world.economy().is_some_and(|e| e.stockpile().wood < 120) {
            (36, 44, 20)
        } else {
            (45, 33, 22)
        };
        let desired = [
            (ResourceKind::Food, (total * rf / 100).max(1) as i32),
            (ResourceKind::Wood, (total * rw / 100).max(1) as i32),
            (ResourceKind::Gold, (total * rg / 100) as i32),
        ];

        let radius = 48;
        let area = TileRect::new(
            TileCoord::new(home.x - radius, home.y - radius),
            TileCoord::new(home.x + radius + 1, home.y + radius + 1),
        );
        let mut cached: Vec<Option<Vec<ResourceNode>>> = vec![None, None, None, None];
        let mut used_nodes: BTreeMap<u64, u32> = BTreeMap::new();

        for villager in idle {
            if busy_ids.contains(&villager.id()) {
                continue;
            }
            let kind = desired
                .iter()
                .max_by_key(|(kind, want)| {
                    let have = counts[*kind as usize];
                    (*want - have, *kind == ResourceKind::Food)
                })
                .map(|(kind, _)| *kind)
                .unwrap_or(ResourceKind::Food);

            if kind == ResourceKind::Food {
                // Prefer a free farm once the Mill stands.
                let free_farm = farms
                    .iter()
                    .filter(|f| f.state.food_remaining.is_none_or(|food| food > 0))
                    .filter(|f| !occupied_farms.contains(&f.id()))
                    .min_by_key(|f| (distance_squared(f.center(), villager.tile()), f.id()));
                if let Some(farm) = free_farm {
                    occupied_farms.insert(farm.id());
                    orders.send(Order::Farm {
                        unit: villager.id(),
                        farm: farm.id(),
                    });
                    counts[ResourceKind::Food as usize] += 1;
                    continue;
                }
            }

            let node = {
                let slot = &mut cached[kind as usize];
                let list = slot.get_or_insert_with(|| world.resources_in(Some(kind), area));
                list.iter()
                    .filter(|n| used_nodes.get(&n.id).copied().unwrap_or(0) < node_slots(kind))
                    .min_by_key(|n| (distance_squared(n.tile, villager.tile()), n.id))
                    .copied()
            }
            .or_else(|| {
                world.nearest_resource(kind, villager.tile()).filter(|n| {
                    used_nodes.get(&n.id).copied().unwrap_or(0) < node_slots(kind)
                })
            });

            if let Some(node) = node {
                *used_nodes.entry(node.id).or_default() += 1;
                orders.send(Order::Gather {
                    unit: villager.id(),
                    resource: node.id,
                });
                counts[kind as usize] += 1;
            } else {
                // Fall back to any resource this villager can see near home.
                for fallback in [ResourceKind::Food, ResourceKind::Wood, ResourceKind::Gold] {
                    if let Some(node) = world.nearest_resource(fallback, villager.tile()) {
                        orders.send(Order::Gather {
                            unit: villager.id(),
                            resource: node.id,
                        });
                        counts[fallback as usize] += 1;
                        break;
                    }
                }
            }
        }
    }
}

fn builder_priority(unit: &aoe_sdk::Unit) -> u8 {
    if unit.idle() {
        0
    } else {
        match unit.state.task {
            UnitTask::Gathering | UnitTask::Carrying | UnitTask::Returning => 1,
            _ => 2,
        }
    }
}

fn node_slots(kind: ResourceKind) -> u32 {
    match kind {
        ResourceKind::Wood => 2,
        ResourceKind::Gold | ResourceKind::Stone => 5,
        ResourceKind::Food => 6,
    }
}

fn tech_in_progress(world: &World, tech: Tech) -> bool {
    world.my_buildings(None).iter().any(|b| {
        b.state
            .production_queue
            .iter()
            .any(|entry| entry.kind.technology() == Some(tech))
    })
}
