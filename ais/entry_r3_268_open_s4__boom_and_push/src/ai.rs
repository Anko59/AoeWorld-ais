//! Boom, then push. The Town Center keeps Villagers coming while houses and farms keep
//! ahead of the population; wood and some gold are gathered beside the town. Once the town
//! has enough Villagers a Barracks trains spearmen and militia. Soldiers answer raids near
//! home and, when an army has formed, march on the nearest enemy building they can see.
use aoe_sdk::{
    Age, Building, BuildingKind, Event, Order, ResourceKind, ResourceNode, Stockpile, Tech,
    TileCoord, Unit, UnitKind, UnitTask, World,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Villagers the town keeps training before its Town Center stops.
const VILLAGER_GOAL: usize = 70;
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
    /// Villagers sent to a farm last decision; still idle now means the farm refused them.
    sent_farm: BTreeSet<u32>,
    /// Villagers that a farm refused; they gather wood until `farm_retry_tick`.
    farm_refused: BTreeSet<u32>,
    farm_retry_tick: u64,
    /// Villager id to the resource node it was sent to last decision.
    gather_sent: BTreeMap<u32, u64>,
    /// Resource node id to the tick until which no Villager is sent there: a node whose
    /// Gather order left the Villager idle is unreachable (across water, or from a far side).
    bad_nodes: BTreeMap<u64, u64>,
    marching: bool,
    next_build_tick: u64,
    next_research_tick: u64,
    next_balance_tick: u64,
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

fn nearest_node(
    nodes: &[ResourceNode],
    to: TileCoord,
    bad: &BTreeMap<u64, u64>,
    tick: u64,
) -> Option<ResourceNode> {
    nodes
        .iter()
        .copied()
        .filter(|n| bad.get(&n.id).is_none_or(|until| *until <= tick))
        .min_by_key(|n| d2(n.tile, to))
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

        // Feudal Age at a Town Center: the Barracks trains nothing before it. Needs two of the
        // Feudal buildings complete. Retried every ten seconds until the age changes.
        let feudal_kinds = [
            BuildingKind::Mill,
            BuildingKind::LumberCamp,
            BuildingKind::MiningCamp,
            BuildingKind::Barracks,
            BuildingKind::Dock,
        ];
        let feudal_ready = feudal_kinds
            .iter()
            .filter(|kind| buildings.iter().any(|b| b.kind() == **kind && b.complete()))
            .count()
            >= 2;
        // The research is taken when its food is in hand. Villagers do not wait for it: in the
        // last game holding 500 food stopped Villager training from minute 11 to 20.
        if economy.age() == Age::Dark
            && feudal_ready
            && villagers.len() >= 16
            && tick >= self.next_research_tick
            && let Some(centre) = centres.first()
        {
            let feudal = rules::tech_cost(Tech::FeudalAge);
            if affordable(&bank, feudal) {
                spend(&mut bank, feudal);
                orders.send(Order::Research {
                    building: centre.id(),
                    tech: Tech::FeudalAge,
                });
                self.next_research_tick = tick + 10 * hz;
            }
        }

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

        // Soldiers from the Barracks once the town has grown and the age allows them.
        if villagers.len() >= BARRACKS_AT && economy.age() != Age::Dark {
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
        let food_nodes = world.resources(Some(ResourceKind::Food));

        // One construction per decision, in priority order.
        let mut busy: BTreeSet<u32> = BTreeSet::new();
        let farmers_wanted = villagers.len() / 2 + 2;
        // Surplus wood buys more Farms: food was the limit in the last study, wood piled up.
        let wood_surplus = if bank.wood >= 300 { 3 } else { 0 };
        let farm_target = (((farmers_wanted + 4) / 5) + wood_surplus).min(14);
        let mut plan: Vec<(BuildingKind, TileCoord, i32)> = Vec::new();
        // A Farm needs a complete Mill: the Mill comes first, and Farms are placed beside it.
        let mill = buildings
            .iter()
            .find(|b| b.kind() == BuildingKind::Mill && b.complete())
            .map(|b| b.center());
        if free < HOUSE_ROOM && pending(BuildingKind::House) < 2 {
            plan.push((BuildingKind::House, home, 12));
        }
        if count(BuildingKind::Mill) == 0 && pending(BuildingKind::Mill) == 0 {
            plan.push((BuildingKind::Mill, home, 10));
        }
        if let Some(mill) = mill
            && count(BuildingKind::Farm) < farm_target
        {
            plan.push((BuildingKind::Farm, mill, 8));
        }
        // A second Barracks once food piles up, so the stockpile turns into soldiers.
        let barracks_wanted = if bank.food >= 800 && villagers.len() >= 30 { 2 } else { 1 };
        if villagers.len() >= BARRACKS_AT
            && count(BuildingKind::Barracks) < barracks_wanted
            && pending(BuildingKind::Barracks) == 0
        {
            plan.push((BuildingKind::Barracks, home, 14));
        }
        if let Some(node) = nearest_node(&wood_nodes, home, &self.bad_nodes, tick)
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
        // A farm order from last decision that left the Villager idle was refused: the farm is
        // full or unusable. Such a Villager gathers wood, and farms are retried after 30 seconds.
        if tick >= self.farm_retry_tick {
            self.farm_refused.clear();
            self.farm_retry_tick = tick + 30 * hz;
        }
        let refused_last = std::mem::take(&mut self.sent_farm);
        // A Gather order from last decision that left its Villager idle marks the node
        // unreachable for a minute.
        let idle_ids: BTreeSet<u32> = idle.iter().map(|v| v.id().0).collect();
        for (villager, node) in std::mem::take(&mut self.gather_sent) {
            if idle_ids.contains(&villager) {
                self.bad_nodes.insert(node, tick + 60 * hz);
            }
        }
        self.bad_nodes.retain(|_, until| *until > tick);
        for villager in idle {
            let id = villager.id().0;
            if refused_last.contains(&id) {
                self.farm_of.remove(&id);
                self.farm_refused.insert(id);
            }
            let farm_room = self.farm_of.len() < farmers_wanted;
            let slot = if farm_room && !self.farm_refused.contains(&id) {
                farms
                    .iter()
                    .filter(|f| load.get(&f.id().0).copied().unwrap_or(0) < 5)
                    .min_by_key(|f| d2(f.center(), villager.tile()))
            } else {
                None
            };
            if let Some(farm) = slot {
                *load.entry(farm.id().0).or_insert(0) += 1;
                self.farm_of.insert(id, farm.id().0);
                self.sent_farm.insert(id);
                orders.send(Order::Farm {
                    unit: villager.id(),
                    farm: farm.id(),
                });
                continue;
            }
            // Food from berries and game while the stockpile is low; farms come later.
            let want_gold = bank.gold < 200 && villager.id().0 % 3 == 0;
            let want_food = bank.food < 300 || (bank.food < 600 && villager.id().0 % 2 == 0);
            let node = if want_gold {
                nearest_node(&gold_nodes, villager.tile(), &self.bad_nodes, tick)
            } else if want_food {
                nearest_node(&food_nodes, villager.tile(), &self.bad_nodes, tick)
                    .filter(|n| d2(n.tile, home) <= 2500)
            } else {
                None
            }
            .or_else(|| nearest_node(&wood_nodes, villager.tile(), &self.bad_nodes, tick));
            if let Some(node) = node {
                self.gather_sent.insert(id, node.id);
                orders.send(Order::Gather {
                    unit: villager.id(),
                    resource: node.id,
                });
            }
        }

        // Resource balance: every ten seconds, up to four gatherers leave the resource in surplus
        // for the one that is short. Villagers keep their first task otherwise, so a shortage
        // (food early and mid-game, wood when the stockpile sits in food) never corrects itself.
        let shortage = if bank.food < 150 && bank.wood >= 100 {
            Some((ResourceKind::Wood, &food_nodes))
        } else if bank.wood < 100 && bank.food >= 300 {
            Some((ResourceKind::Food, &wood_nodes))
        } else {
            None
        };
        if let Some((surplus, nodes)) = shortage
            && tick >= self.next_balance_tick
        {
            self.next_balance_tick = tick + 10 * hz;
            let movers: Vec<Unit> = villagers
                .iter()
                .copied()
                .filter(|v| {
                    v.state.task == UnitTask::Gathering
                        && v.state.gathering == Some(surplus)
                        && !busy.contains(&v.id().0)
                        && !self.farm_of.contains_key(&v.id().0)
                })
                .take(4)
                .collect();
            for villager in movers {
                if let Some(node) = nearest_node(nodes, villager.tile(), &self.bad_nodes, tick) {
                    self.gather_sent.insert(villager.id().0, node.id);
                    orders.send(Order::Gather {
                        unit: villager.id(),
                        resource: node.id,
                    });
                }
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
                if tick % (10 * hz) == 0 {
                    orders.send(Order::Move {
                        unit: soldier.id(),
                        to: building.center(),
                    });
                }
            } else if tick % (10 * hz) == 0 {
                // The map centre is often water on coast maps; ask only every ten seconds.
                orders.send(Order::Move {
                    unit: soldier.id(),
                    to: scout_to,
                });
            }
        }
    }
}
