//! The economy: Villagers, houses, the Mill and farms, camps beside far resources, the age clicks
//! and the economy techs, and the choice of what each idle Villager gathers.
use super::Ai;
use aoe_sdk::{
    Age, Building, BuildingKind, Economy, EntityId, Order, ResourceKind, Tech, TileCoord, Unit,
    UnitKind, World, distance_squared, program::Orders, rules,
};

/// The Town Center trains Villagers up to this many.
const VILLAGER_CAP: usize = 120;
/// The Feudal Age is wanted with this many Villagers, or at this game second.
const FEUDAL_VILLAGERS: usize = 18;
const FEUDAL_SECONDS: u64 = 420;
/// Share of the economy per resource: food, wood, gold, stone (stone only from the Feudal Age).
const SHARE: [u32; 4] = [50, 30, 12, 8];
const KINDS: [ResourceKind; 4] = [
    ResourceKind::Food,
    ResourceKind::Wood,
    ResourceKind::Gold,
    ResourceKind::Stone,
];
/// Techs in order; each is researched when it is wanted, paid and its building stands idle.
const TECHS: [Tech; 13] = [
    Tech::FeudalAge,
    Tech::DoubleBitAxe,
    Tech::GoldMining,
    Tech::StoneMining,
    Tech::HorseCollar,
    Tech::CastleAge,
    Tech::Wheelbarrow,
    Tech::Forging,
    Tech::Fletching,
    Tech::ScaleMailArmor,
    Tech::ImperialAge,
    Tech::IronCasting,
    Tech::ChainMailArmor,
];

fn slot(kind: ResourceKind) -> usize {
    match kind {
        ResourceKind::Food => 0,
        ResourceKind::Wood => 1,
        ResourceKind::Gold => 2,
        _ => 3,
    }
}

/// Farms wanted for this many Villagers. A farm takes one farmer, so two Villagers in five farm.
pub(super) fn farm_target(villagers: usize) -> usize {
    (villagers * 2 / 5).clamp(6, 40)
}

/// Barracks wanted for this many Villagers in this age. The army was the bottleneck in the last
/// game: one Barracks all game left the town open to raids from minute 25.
fn barracks_target(villagers: usize, age: Age) -> usize {
    match age {
        Age::Dark => 1,
        Age::Feudal => (2 + villagers / 30).min(4),
        _ => (3 + villagers / 20).min(8),
    }
}

/// Whether a tech is wanted now, given the Villagers, the game second and the soldiers.
fn wanted(tech: Tech, villagers: usize, seconds: u64, soldiers: usize) -> bool {
    match tech {
        Tech::FeudalAge => villagers >= FEUDAL_VILLAGERS || seconds >= FEUDAL_SECONDS,
        Tech::CastleAge => villagers >= 45 && seconds >= 600,
        Tech::ImperialAge => villagers >= 75,
        Tech::Forging | Tech::Fletching | Tech::ScaleMailArmor | Tech::IronCasting | Tech::ChainMailArmor => {
            soldiers >= 15
        }
        _ => true,
    }
}

impl Ai {
    /// The Town Center trains Villagers two at a time, and stops when the Feudal Age is wanted
    /// but not yet paid, so that the age click can happen.
    pub(super) fn train_villagers(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        town: &Building,
    ) {
        let villagers = world.my_units(Some(UnitKind::Villager)).len();
        self.saving = eco.age() == Age::Dark
            && !eco.has_researched(Tech::FeudalAge)
            && villagers >= FEUDAL_VILLAGERS;
        if self.saving || villagers >= VILLAGER_CAP || town.state.production_queue.len() >= 2 {
            return;
        }
        if eco.free_population() == 0 || !eco.can_afford(rules::unit_cost(UnitKind::Villager)) {
            return;
        }
        orders.send(Order::Train {
            building: town.id(),
            kind: UnitKind::Villager,
        });
    }

    /// One research order per decision, the first wanted tech that can be paid. An age click
    /// that cannot be paid yet holds back the techs after it.
    pub(super) fn research(&mut self, world: &World, orders: &mut Orders, eco: &Economy) {
        if world.tick() < self.research_tick {
            return;
        }
        self.research_tick = world.tick() + u64::from(world.tick_hz());
        let villagers = world.my_units(Some(UnitKind::Villager)).len();
        let soldiers = super::soldiers(world).len();
        let seconds = world.seconds();
        for tech in TECHS {
            if eco.has_researched(tech) {
                continue;
            }
            let Some(row) = rules::technology(tech) else {
                continue;
            };
            // An age click is named by the age it leads to; other techs need the Feudal Age.
            let age_ok = match tech {
                Tech::FeudalAge => eco.age() == Age::Dark,
                Tech::CastleAge => eco.age() == Age::Feudal,
                Tech::ImperialAge => eco.age() == Age::Castle,
                _ => eco.age() != Age::Dark,
            };
            if !age_ok
                || row.prerequisite.is_some_and(|pre| !eco.has_researched(pre))
                || !wanted(tech, villagers, seconds, soldiers)
            {
                continue;
            }
            if !eco.can_afford(rules::tech_cost(tech)) {
                if matches!(tech, Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge) {
                    return;
                }
                continue;
            }
            let idle = world
                .my_complete_buildings(Some(row.building))
                .into_iter()
                .find(|building| building.idle());
            if let Some(building) = idle {
                orders.send(Order::Research {
                    building: building.id(),
                    tech,
                });
                return;
            }
        }
    }

    /// Houses, the first Barracks, the Mill, farms, camps beside far resources, and in the Feudal
    /// Age the Archery Range, more Barracks and a Blacksmith. One foundation per decision.
    pub(super) fn build_economy(
        &mut self,
        world: &World,
        orders: &mut Orders,
        eco: &Economy,
        home: TileCoord,
    ) {
        if world.tick() < self.build_tick {
            return;
        }
        self.build_tick = world.tick() + u64::from(world.tick_hz()) / 2;
        let villagers = world.my_units(Some(UnitKind::Villager)).len();
        let barracks = world.my_buildings(Some(BuildingKind::Barracks)).len();
        let feudal = eco.age() != Age::Dark;
        if eco.free_population() < 6
            && self.pending(world, BuildingKind::House) < 2
            && self.place(world, orders, BuildingKind::House, home, 10, 2)
        {
            return;
        }
        if barracks == 0
            && villagers >= 5
            && self.place(world, orders, BuildingKind::Barracks, home, 8, 3)
        {
            return;
        }
        if villagers >= 10
            && world.my_buildings(Some(BuildingKind::Mill)).is_empty()
            && self.place(world, orders, BuildingKind::Mill, home, 8, 2)
        {
            return;
        }
        if let Some(mill) = world.my_complete_buildings(Some(BuildingKind::Mill)).first() {
            let at = mill.center();
            if world.my_buildings(Some(BuildingKind::Farm)).len() < farm_target(villagers)
                && self.pending(world, BuildingKind::Farm) < 3
                && self.place(world, orders, BuildingKind::Farm, at, 8, 2)
            {
                return;
            }
        }
        if self.far_camp(world, orders, home, feudal) {
            return;
        }
        if feudal {
            if barracks >= 1
                && villagers >= 20
                && world.my_buildings(Some(BuildingKind::ArcheryRange)).is_empty()
                && self.place(world, orders, BuildingKind::ArcheryRange, home, 10, 3)
            {
                return;
            }
            if barracks < barracks_target(villagers, eco.age())
                && self.pending(world, BuildingKind::Barracks) == 0
                && self.place(world, orders, BuildingKind::Barracks, home, 10, 3)
            {
                return;
            }
            if villagers >= 25
                && world.my_buildings(Some(BuildingKind::Blacksmith)).is_empty()
                && self.place(world, orders, BuildingKind::Blacksmith, home, 10, 2)
            {
                return;
            }
        }
    }

    /// A camp beside the nearest wood, gold or stone that no drop-off covers. A Villager walking
    /// 60 tiles to drop wood is the one thing this avoids.
    fn far_camp(&mut self, world: &World, orders: &mut Orders, home: TileCoord, feudal: bool) -> bool {
        let mut drops = vec![home];
        for kind in [BuildingKind::LumberCamp, BuildingKind::MiningCamp] {
            drops.extend(world.my_buildings(Some(kind)).iter().map(|camp| camp.center()));
        }
        let mut wanted = vec![
            (ResourceKind::Wood, BuildingKind::LumberCamp),
            (ResourceKind::Gold, BuildingKind::MiningCamp),
        ];
        if feudal {
            wanted.push((ResourceKind::Stone, BuildingKind::MiningCamp));
        }
        for (resource, kind) in wanted {
            if self.pending(world, kind) > 0 {
                continue;
            }
            let node = world
                .resources(Some(resource))
                .into_iter()
                .filter(|node| distance_squared(node.tile, home) <= 60 * 60)
                .filter(|node| drops.iter().all(|drop| distance_squared(*drop, node.tile) > 100))
                .min_by_key(|node| distance_squared(node.tile, home));
            if let Some(node) = node
                && self.place(world, orders, kind, node.tile, 4, 3)
            {
                return true;
            }
        }
        false
    }

    /// Every idle Villager outside the group gathers what is most behind its share, or takes a
    /// free farm when no berries are near. Up to twelve a decision.
    pub(super) fn assign_economy(&mut self, world: &World, orders: &mut Orders, eco: &Economy) {
        let idle: Vec<Unit> = world
            .idle_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|unit| !self.group.contains(&unit.id()))
            .collect();
        if idle.is_empty() {
            return;
        }
        let mut counts = [0u32; 4];
        for (id, kind) in &self.jobs {
            if world.unit(*id).is_some_and(|unit| !unit.idle()) {
                counts[slot(*kind)] += 1;
            }
        }
        let feudal = eco.age() != Age::Dark;
        let stock = eco.stockpile();
        let bank = [stock.food, stock.wood, stock.gold, stock.stone];
        for unit in idle.iter().take(12) {
            // A resource with a full bank goes last: nothing spends it, so more Villagers on it are waste.
            let mut order: Vec<(u32, usize)> = (0..4)
                .filter(|&s| SHARE[s] > 0 && (feudal || s != 3))
                .map(|s| {
                    let glut = if bank[s] >= 400 { 1_000_000 } else { 0 };
                    (glut + counts[s] * 100 / SHARE[s], s)
                })
                .collect();
            order.sort();
            for (_, s) in order {
                if self.send_to(world, orders, unit, KINDS[s]) {
                    counts[s] += 1;
                    break;
                }
            }
        }
    }

    /// Sends one idle Villager to gather `kind`, or to a farm for food. Returns whether it went.
    fn send_to(&mut self, world: &World, orders: &mut Orders, unit: &Unit, kind: ResourceKind) -> bool {
        let tile = unit.tile();
        let near = super::nearest_reachable(world, kind, tile);
        if kind == ResourceKind::Food && near.is_none_or(|node| distance_squared(node.tile, tile) > 144) {
            let taken: Vec<EntityId> = self.farmers.values().copied().collect();
            let farm = world
                .my_complete_buildings(Some(BuildingKind::Farm))
                .into_iter()
                .filter(|farm| !taken.contains(&farm.id()))
                .min_by_key(|farm| distance_squared(farm.center(), tile));
            if let Some(farm) = farm {
                orders.send(Order::Farm {
                    unit: unit.id(),
                    farm: farm.id(),
                });
                self.farmers.insert(unit.id(), farm.id());
                self.jobs.insert(unit.id(), kind);
                return true;
            }
        }
        let Some(node) = near else {
            return false;
        };
        orders.send(Order::Gather {
            unit: unit.id(),
            resource: node.id,
        });
        self.farmers.remove(&unit.id());
        self.jobs.insert(unit.id(), kind);
        true
    }
}
