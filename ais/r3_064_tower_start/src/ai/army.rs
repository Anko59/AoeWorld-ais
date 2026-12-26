//! Soldiers: training at the Barracks and the Archery Range, and the march on the enemy.
use super::Ai;
use aoe_sdk::{
    Building, BuildingKind, Economy, EntityId, Formation, Order, Tech, TileCoord, UnitKind, World,
    distance_squared, program::Orders, rules,
};

/// Soldiers that must be ready before the army marches on a known building.
const ATTACK_AT: usize = 14;
/// Villagers that must be working before soldiers are trained.
const ECONOMY_FIRST: usize = 16;

impl Ai {
    pub(super) fn military_step(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        home: TileCoord,
    ) {
        self.train_soldiers(world, orders, eco);
        self.march(world, orders, home);
    }

    fn train_soldiers(&mut self, world: &World, orders: &mut Orders, eco: &Economy) {
        if world.my_units(Some(UnitKind::Villager)).len() < ECONOMY_FIRST {
            return;
        }
        let researched: Vec<Tech> = eco.researched().collect();
        let stock = eco.stockpile();
        for building in world.my_complete_buildings(None) {
            let preferred: &[UnitKind] = match building.kind() {
                BuildingKind::Barracks => &[UnitKind::Spearman, UnitKind::Militia],
                BuildingKind::ArcheryRange => &[UnitKind::Archer, UnitKind::Skirmisher],
                _ => continue,
            };
            if building.state.production_queue.len() >= 2 {
                continue;
            }
            let options = rules::training_options(building.kind(), eco.age(), &researched);
            let Some(kind) = preferred.iter().copied().find(|kind| {
                let cost = rules::unit_cost(*kind);
                options.contains(kind)
                    && eco.can_afford(cost)
                    // Food stays for the Villagers.
                    && stock.food >= cost.food + 100
            }) else {
                continue;
            };
            orders.send(Order::Train {
                building: building.id(),
                kind,
            });
        }
    }

    fn march(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        let tick = world.tick();
        let hz = u64::from(world.tick_hz());
        if tick < self.attack_at {
            return;
        }
        let soldiers = world
            .my_units(None)
            .iter()
            .filter(|unit| unit.alive() && unit.is_military())
            .count();
        // The army meets at the newest completed tower, or at home.
        let anchor = world
            .my_complete_buildings(Some(BuildingKind::WatchTower))
            .last()
            .map(|tower| tower.center())
            .unwrap_or(home);
        let target = world
            .known_enemy_buildings()
            .into_iter()
            .min_by_key(|building| distance_squared(building.center(), anchor));
        match target {
            Some(building) if soldiers >= ATTACK_AT => {
                let idle = self.idle_soldiers(world);
                if !idle.is_empty() {
                    let to = approach(world, &building);
                    orders.send(Order::FormationMove {
                        units: idle,
                        formation: Formation::Line,
                        to,
                        queued: false,
                        attack_move: true,
                    });
                }
                self.attack_at = tick + 5 * hz;
            }
            None if soldiers >= 4 => {
                // No enemy building known: the idle soldiers search the map.
                let idle = self.idle_soldiers(world);
                if !idle.is_empty() {
                    let (w, h) = world.map_size();
                    let points = [
                        TileCoord::new(w / 4, h / 4),
                        TileCoord::new(3 * w / 4, h / 4),
                        TileCoord::new(3 * w / 4, 3 * h / 4),
                        TileCoord::new(w / 4, 3 * h / 4),
                        TileCoord::new(w / 2, h / 2),
                    ];
                    let to = points[self.seek_point % points.len()];
                    self.seek_point += 1;
                    orders.send(Order::FormationMove {
                        units: idle,
                        formation: Formation::Line,
                        to,
                        queued: false,
                        attack_move: true,
                    });
                }
                self.attack_at = tick + 30 * hz;
            }
            _ => {}
        }
    }

    /// Soldiers standing still, not yet given a march.
    fn idle_soldiers(&self, world: &World) -> Vec<EntityId> {
        world
            .idle_units(None)
            .into_iter()
            .filter(|unit| unit.alive() && unit.is_military())
            .map(|unit| unit.id())
            .collect()
    }
}

/// A free tile beside a building, to march to: the building's own tile may be refused.
fn approach(world: &World, building: &Building) -> TileCoord {
    let f = building.footprint();
    for y in (f.min.y - 1)..=(f.max.y + 1) {
        for x in (f.min.x - 1)..=(f.max.x + 1) {
            let inside = x >= f.min.x && x <= f.max.x && y >= f.min.y && y <= f.max.y;
            if inside {
                continue;
            }
            let tile = TileCoord::new(x, y);
            if world.passable(tile) == Some(true) {
                return tile;
            }
        }
    }
    building.center()
}
