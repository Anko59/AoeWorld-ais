//! The army: infantry from the Barracks, archers from the Archery Range, the Town Bell, and the
//! march. Soldiers gather at the newest forward tower. Raids near home or near the tower are met
//! by all of them. When the army is big enough it marches on the nearest known enemy building,
//! and when none is known it explores the map.
use super::{Ai, soldiers};
use aoe_sdk::{
    Age, Building, BuildingKind, Economy, EntityId, Formation, Order, TileCoord, UnitKind,
    Visibility, World, distance_squared, program::Orders, rules,
};

/// Soldiers that march on the enemy, by age. None in the Dark Age: it holds.
fn attack_size(age: Age) -> usize {
    match age {
        Age::Dark => usize::MAX,
        Age::Feudal => 24,
        Age::Castle => 30,
        Age::Imperial => 40,
    }
}

/// The melee soldier of this age, for the Barracks.
fn infantry(age: Age, pick: usize) -> UnitKind {
    match age {
        Age::Dark => UnitKind::Militia,
        Age::Feudal => UnitKind::Spearman,
        _ => {
            if pick % 3 == 2 {
                UnitKind::Pikeman
            } else {
                UnitKind::LongSwordsman
            }
        }
    }
}

/// The ranged soldier of this age, for the Archery Range.
fn ranged(age: Age) -> Option<UnitKind> {
    match age {
        Age::Dark => None,
        Age::Feudal => Some(UnitKind::Archer),
        _ => Some(UnitKind::Crossbowman),
    }
}

fn is_ranged(kind: UnitKind) -> bool {
    matches!(kind, UnitKind::Archer | UnitKind::Crossbowman)
}

/// The nearest visible enemy soldier within `reach` tiles of `at`.
fn foe_near(world: &World, at: TileCoord, reach: i32) -> Option<TileCoord> {
    let limit = i64::from(reach) * i64::from(reach);
    world
        .visible_enemies()
        .iter()
        .filter(|unit| unit.is_military() && distance_squared(unit.tile(), at) <= limit)
        .min_by_key(|unit| distance_squared(unit.tile(), at))
        .map(|unit| unit.tile())
}

/// A frontier tile toward the nearest unexplored point of a coarse grid across the map.
fn explore(world: &World, from: TileCoord) -> Option<TileCoord> {
    let (width, height) = world.map_size();
    let mut best: Option<(i64, TileCoord)> = None;
    for gy in (12..height).step_by(24) {
        for gx in (12..width).step_by(24) {
            let goal = TileCoord::new(gx, gy);
            if world.visibility(goal) != Visibility::Unexplored {
                continue;
            }
            let d = distance_squared(goal, from);
            if best.is_none_or(|(known, _)| d < known) {
                best = Some((d, goal));
            }
        }
    }
    let (_, goal) = best?;
    world.land_frontier(from, goal)
}

/// Sends units in one formation, attacking whatever they meet on the way.
fn march(orders: &mut Orders, units: Vec<EntityId>, to: TileCoord) {
    orders.send(Order::FormationMove {
        units,
        formation: Formation::Line,
        to,
        queued: false,
        attack_move: true,
    });
}

impl Ai {
    /// One soldier order per decision: a Villager's worth of food, wood and gold at most.
    /// Archers follow the melee line, one for every two of it.
    pub(super) fn train_army(&mut self, world: &World, orders: &mut Orders, eco: &Economy) {
        if self.saving {
            return;
        }
        let age = eco.age();
        let army = soldiers(world);
        let archers = army.iter().filter(|unit| is_ranged(unit.kind())).count();
        let melee = army.len() - archers;
        if let Some(kind) = ranged(age)
            && archers * 2 < melee + 2
            && eco.can_afford(rules::unit_cost(kind))
            && let Some(range) = world
                .my_complete_buildings(Some(BuildingKind::ArcheryRange))
                .into_iter()
                .find(|building| building.state.production_queue.len() < 2)
        {
            orders.send(Order::Train {
                building: range.id(),
                kind,
            });
            return;
        }
        let kind = infantry(age, army.len());
        if !eco.can_afford(rules::unit_cost(kind)) {
            return;
        }
        if let Some(barracks) = world
            .my_complete_buildings(Some(BuildingKind::Barracks))
            .into_iter()
            .find(|building| building.state.production_queue.len() < 2)
        {
            orders.send(Order::Train {
                building: barracks.id(),
                kind,
            });
        }
    }

    /// The Town Bell when two soldiers of an enemy are near the Town Center; back to work after
    /// 25 quiet seconds.
    pub(super) fn bell_and_back(
        &mut self,
        world: &World,
        orders: &mut Orders,
        town: &Building,
        home: TileCoord,
    ) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        let raiders = world
            .visible_enemies()
            .iter()
            .filter(|unit| unit.is_military() && distance_squared(unit.tile(), home) <= 18 * 18)
            .count();
        if raiders >= 2 {
            self.threat_tick = now;
            if !self.bell {
                orders.send(Order::TownBell { building: town.id() });
                self.bell = true;
            }
        } else if self.bell && now >= self.threat_tick + 25 * hz {
            orders.send(Order::BackToWork { building: town.id() });
            self.bell = false;
        }
    }

    /// The army's rally: the newest finished tower, else the Town Center.
    fn rally(&self, world: &World, home: TileCoord) -> TileCoord {
        world
            .my_complete_buildings(Some(BuildingKind::WatchTower))
            .last()
            .map(|tower| tower.center())
            .unwrap_or(home)
    }

    /// Defend first; gather at the rally until the army is big enough; then attack the nearest
    /// known enemy building to the rally, or explore when none is known.
    pub(super) fn command_army(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        home: TileCoord,
    ) {
        let army: Vec<EntityId> = soldiers(world).iter().map(|unit| unit.id()).collect();
        if army.is_empty() {
            return;
        }
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        let rally = self.rally(world, home);
        let foe = foe_near(world, home, 18).or_else(|| foe_near(world, rally, 14));
        if let Some(foe) = foe {
            if now >= self.army_tick {
                march(orders, army, foe);
                self.army_tick = now + 3 * hz;
            }
            return;
        }
        if army.len() < attack_size(eco.age()) {
            if now >= self.army_tick {
                let stray: Vec<EntityId> = soldiers(world)
                    .iter()
                    .filter(|unit| unit.idle() && distance_squared(unit.tile(), rally) > 15 * 15)
                    .map(|unit| unit.id())
                    .collect();
                if !stray.is_empty() {
                    march(orders, stray, rally);
                }
                self.army_tick = now + 5 * hz;
            }
            return;
        }
        if now < self.army_tick {
            return;
        }
        self.army_tick = now + 20 * hz;
        let target = world
            .known_enemy_buildings()
            .iter()
            .min_by_key(|building| distance_squared(building.center(), rally))
            .map(|building| building.center());
        if let Some(to) = target.or_else(|| explore(world, rally)) {
            march(orders, army, to);
        }
    }
}
