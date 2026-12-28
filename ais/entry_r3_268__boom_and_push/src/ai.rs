//! Boom, then push. The Town Center keeps Villagers coming while houses and farms keep
//! ahead of the population; wood and some gold are gathered beside the town. Once the town
//! has enough Villagers a Barracks trains spearmen and militia. Soldiers answer raids near
//! home and, when an army has formed, march on the nearest enemy building they can see.
use aoe_sdk::{
    Building, BuildingKind, Event, Order, ResourceKind, ResourceNode, Stockpile, TileCoord,
    Unit, UnitKind, UnitTask, World,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Villagers the town keeps training before its Town Center stops.
const VILLAGER_GOAL: usize = 60;
/// Villagers needed before the first Barracks is worth its wood.
const BARRACKS_AT: usize = 18;
/// Soldiers that make the army march out.
const MARCH_AT: usize = 25;
/// The army turns home when it falls below this many soldiers.
const RETREAT_AT: usize = 8;
/// Enemy units this close to the town count as a raid.
const RAID_RADIUS: i64 = 14;
/// Seconds between two builds, so the stockpile reading can settle.
const BUILD_GAP_SECONDS: u64 = 4;
/// Population room below which another House is started.
const HOUSE_ROOM: u32 = 8;

#[derive(Default)]
struct Strategy {
    /// Villager id to the farm it was sent to.
    farm_of: BTreeMap<u32, u32>,
    marching: bool,
    next_build_tick: u64,
}

pub fn new() -> impl Player {
    Strategy::default()
}

fn d2(a: TileCoord, b: TileCoord) -> i64 {
    let dx = i64::from(a.x - b.x);
    let dy = i64::from(a.y - b.y);
    dx * dx + dy * dy
}

fn affordable(bank: &Stockpile, cost: Stockpile) -> bool {
    bank.food >= cost.food && bank.wood >= cost.wood && bank.gold >= cost.gold && bank.stone >= cost.stone
}

fn spend(bank: &mut Stockpile, cost: Stockpile) {
    bank.food = bank.food.saturating_sub(cost.food);
    bank.wood = bank.wood.saturating_sub(cost.wood);
    bank.gold = bank.gold.saturating_sub(cost.gold);
    bank.stone = bank.stone.saturating_sub(cost.stone);
}

/// The nearest idle Villager that is not already building or farming, else the nearest
/// Villager of any task that is not farming.
fn pick_builder(villagers: &[Unit], busy: &BTreeSet<u32>, near: TileCoord) -> Option<Unit> {
    villagers
        .iter()
        .copied()
        .filter(|v| !busy.contains(&v.id().0) && v.state.task != UnitTask::Farming)
        .min_by_key(|v| (!v.idle(), d2(v.tile(), near)))
}

fn nearest_node(nodes: &[ResourceNode], to: TileCoord) -> Option<ResourceNode> {
    nodes.iter().copied().min_by_key(|n| d2(n.tile, to))
}

impl Player for Strategy {
    fn decide(&mut self, world: &World, _events: &[Event], orders: &mut Orders) {
        let Some(economy) = world.economy() else {
            return;
        };
        let tick = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        let mut bank = economy.stockpile();

        let buildings: Vec<Building> = world.own_buildings(None).collect();
        let mine: Vec<Unit> = world.own_units(None).collect();
        let villagers: Vec<Unit> = mine
            .iter()
            .copied()
            .filter(|u| u.kind() == UnitKind::Villager)
            .collect();
        let soldiers: Vec<Unit> = mine.iter().copied().filter(|u| u.is_military()).collect();

        // The home is a finished Town Center, or any building left standing.
        let centres: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
            .collect();
        let Some(home) = centres
            .first()
            .map(|c| c.center())
            .or_else(|| buildings.first().map(|b| b.center()))
        else {
            return;
        };

        let count = |kind: BuildingKind| buildings.iter().filter(|b| b.kind() == kind).count();
        let pending = |kind: BuildingKind| {
            buildings
                .iter()
                .filter(|b| b.kind() == kind && !b.complete())
                .count()
        };

        // Villagers from the Town Centers, two queued at most per building.
        let villager_cost = rules::unit_cost(UnitKind::Villager);
        let mut free = economy.free_population();
        if villagers.len() < VILLAGER_GOAL {
            for centre in &centres {
                if centre.state.production_queue.len() >= 3 || free == 0 {
                    continue;
                }
                if !affordable(&bank, villager_cost) {
                    break;
                }
                spend(&mut bank, villager_cost);
                free = free.saturating_sub(1);
                orders.send(Order::Train {
                    building: centre.id(),
                    kind: UnitKind::Villager,
                });
            }
        }

        // Soldiers from the first Barracks once the town has grown.
        if villagers.len() >= BARRACKS_AT {
            let spearman = rules::unit_cost(UnitKind::Spearman);
            let militia = rules::unit_cost(UnitKind::Militia);
            for barracks in buildings
                .iter()
                .filter(|b| b.kind() == BuildingKind::Barracks && b.complete())
            {
                if barracks.state.production_queue.len() >= 2 {
                    continue;
                }
                let choice = if affordable(&bank, spearman) {
                    spend(&mut bank, spearman);
                    Some(UnitKind::Spearman)
                } else if affordable(&bank, militia) {
                    spend(&mut bank, militia);
                    Some(UnitKind::Militia)
                } else {
                    None
                };
                if let Some(kind) = choice {
                    orders.send(Order::Train {
                        building: barracks.id(),
                        kind,
                    });
                }
            }
        }

        // Resource lists, read once per decision.
        let wood_nodes = world.resources(Some(ResourceKind::Wood));
        let gold_nodes = world.resources(Some(ResourceKind::Gold));

        // One construction per decision, in priority order.
        let mut busy: BTreeSet<u32> = BTreeSet::new();
        let farmers_wanted = villagers.len() / 2 + 2;
        let farm_target = ((farmers_wanted + 4) / 5).min(14);
        let mut plan: Vec<(BuildingKind, TileCoord, i32)> = Vec::new();
        if free < HOUSE_ROOM && pending(BuildingKind::House) < 2 {
            plan.push((BuildingKind::House, home, 12));
        }
        if count(BuildingKind::Farm) < farm_target {
            plan.push((BuildingKind::Farm, home, 14));
        }
        if villagers.len() >= BARRACKS_AT
            && count(BuildingKind::Barracks) == 0
            && pending(BuildingKind::Barracks) == 0
        {
            plan.push((BuildingKind::Barracks, home, 14));
        }
        if let Some(node) = nearest_node(&wood_nodes, home)
            && d2(node.tile, home) > 100
            && count(BuildingKind::LumberCamp) == 0
        {
            plan.push((BuildingKind::LumberCamp, node.tile, 5));
        }

        let mut built = false;
        if tick >= self.next_build_tick {
            for (kind, anchor, radius) in plan {
                if built {
                    break;
                }
                let cost = rules::building_cost(kind);
                if !affordable(&bank, cost) {
                    continue;
                }
                let site = world
                    .find_build_site(kind, anchor, radius, 1, &[])
                    .or_else(|| world.find_build_site(kind, anchor, radius * 2, 0, &[]));
                let Some(site) = site else {
                    continue;
                };
                let Some(builder) = pick_builder(&villagers, &busy, site) else {
                    break;
                };
                spend(&mut bank, cost);
                busy.insert(builder.id().0);
                orders.send(Order::Build {
                    builders: vec![builder.id()],
                    kind,
                    origin: site,
                });
                built = true;
                self.next_build_tick = tick + BUILD_GAP_SECONDS * hz;
            }
        }

        // Farms and gathering for idle Villagers that are not building.
        let farms: Vec<Building> = buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::Farm && b.complete())
            .cloned()
            .collect();
        let live: BTreeSet<u32> = villagers.iter().map(|v| v.id().0).collect();
        let farm_ids: BTreeSet<u32> = farms.iter().map(|f| f.id().0).collect();
        self.farm_of
            .retain(|v, f| live.contains(v) && farm_ids.contains(f));
        let mut load: BTreeMap<u32, usize> = BTreeMap::new();
        for farm in self.farm_of.values() {
            *load.entry(*farm).or_insert(0) += 1;
        }

        let mut idle: Vec<Unit> = villagers
            .iter()
            .copied()
            .filter(|v| v.idle() && !busy.contains(&v.id().0))
            .collect();
        idle.sort_by_key(|v| v.id().0);
        for villager in idle {
            let farm_room = self.farm_of.len() < farmers_wanted;
            let slot = if farm_room {
                farms
                    .iter()
                    .filter(|f| load.get(&f.id().0).copied().unwrap_or(0) < 5)
                    .min_by_key(|f| d2(f.center(), villager.tile()))
            } else {
                None
            };
            if let Some(farm) = slot {
                *load.entry(farm.id().0).or_insert(0) += 1;
                self.farm_of.insert(villager.id().0, farm.id().0);
                orders.send(Order::Farm {
                    unit: villager.id(),
                    farm: farm.id(),
                });
                continue;
            }
            let want_gold = bank.gold < 200 && villager.id().0 % 3 == 0;
            let node = if want_gold {
                nearest_node(&gold_nodes, villager.tile())
            } else {
                None
            }
            .or_else(|| nearest_node(&wood_nodes, villager.tile()));
            if let Some(node) = node {
                orders.send(Order::Gather {
                    unit: villager.id(),
                    resource: node.id,
                });
            }
        }

        // Soldiers: train already handled above. Answer raids, then march or rally.
        let radius2 = RAID_RADIUS * RAID_RADIUS;
        let raider = world
            .enemy_units()
            .filter(|e| e.alive() && d2(e.tile(), home) <= radius2)
            .min_by_key(|e| d2(e.tile(), home));

        if self.marching {
            if soldiers.len() < RETREAT_AT {
                self.marching = false;
            }
        } else if soldiers.len() >= MARCH_AT {
            self.marching = true;
        }

        let (width, height) = world.map_size();
        let scout_to = TileCoord::new(width / 2, height / 2);
        let rally = TileCoord::new(home.x + 2, home.y + 2);
        let target_building = world
            .enemy_buildings()
            .filter(|b| b.visible)
            .min_by_key(|b| d2(b.center(), home));
        let fogged_building = world
            .enemy_buildings()
            .filter(|b| !b.visible)
            .min_by_key(|b| d2(b.center(), home));

        for soldier in soldiers.iter().copied().filter(|s| s.idle()) {
            if let Some(enemy) = raider {
                orders.send(Order::Attack {
                    unit: soldier.id(),
                    target: enemy.id(),
                });
                continue;
            }
            if !self.marching {
                if d2(soldier.tile(), home) > 36 {
                    orders.send(Order::Move {
                        unit: soldier.id(),
                        to: rally,
                    });
                }
                continue;
            }
            // Marching: fight whatever enemy stands close, else take a building,
            // else scout the middle of the map.
            let close = world
                .enemy_units()
                .filter(|e| e.alive() && d2(e.tile(), soldier.tile()) <= 100)
                .min_by_key(|e| d2(e.tile(), soldier.tile()));
            if let Some(enemy) = close {
                orders.send(Order::Attack {
                    unit: soldier.id(),
                    target: enemy.id(),
                });
            } else if let Some(building) = &target_building {
                orders.send(Order::Attack {
                    unit: soldier.id(),
                    target: building.id(),
                });
            } else if let Some(building) = &fogged_building {
                orders.send(Order::Move {
                    unit: soldier.id(),
                    to: building.center(),
                });
            } else {
                orders.send(Order::Move {
                    unit: soldier.id(),
                    to: scout_to,
                });
            }
        }
    }
}
