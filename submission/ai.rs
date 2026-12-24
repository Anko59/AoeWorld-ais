//! The example: how to read the world and give orders, not how to win. It gathers, builds houses
//! and a Barracks, trains Militia and sends them at the first enemy building it knows.
use aoe_sdk::{
    BuildingKind, Event, Formation, Order, ResourceKind, TileCoord, UnitKind, World,
    distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;

/// What the AI remembers between decisions. The world itself is given anew each time.
#[derive(Default)]
pub struct Ai {
    /// Building sites the server refused, never asked for again.
    refused_sites: Vec<TileCoord>,
    /// Orders waiting for a verdict that name a building site.
    sites_asked: BTreeMap<u64, TileCoord>,
    next_house_tick: u64,
    next_attack_tick: u64,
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

        // One Villager at a time from the Town Center.
        if town.idle() && economy.can_afford(rules::unit_cost(UnitKind::Villager)) {
            orders.send(Order::Train {
                building: town.id(),
                kind: UnitKind::Villager,
            });
        }

        // Idle Villagers gather, two on food for each one on wood.
        let idle = world.idle_units(Some(UnitKind::Villager));
        for (index, villager) in idle.iter().enumerate() {
            let kind = match index % 3 {
                2 => ResourceKind::Wood,
                _ => ResourceKind::Food,
            };
            if let Some(node) = world.nearest_resource(kind, villager.tile()) {
                orders.send(Order::Gather {
                    unit: villager.id(),
                    resource: node.id,
                });
            }
        }

        // A house before the population limit is reached, then a Barracks.
        if economy.free_population() < 3 && world.tick() >= self.next_house_tick {
            self.next_house_tick = world.tick() + 20 * u64::from(world.tick_hz());
            self.build(world, orders, BuildingKind::House, home);
        } else if world.my_buildings(Some(BuildingKind::Barracks)).is_empty() {
            self.build(world, orders, BuildingKind::Barracks, home);
        }
        for barracks in world.my_complete_buildings(Some(BuildingKind::Barracks)) {
            if barracks.idle() && economy.can_afford(rules::unit_cost(UnitKind::Militia)) {
                orders.send(Order::Train {
                    building: barracks.id(),
                    kind: UnitKind::Militia,
                });
            }
        }

        // The Scout finds the enemy by itself; ten soldiers march on what it found.
        for scout in world.idle_units(Some(UnitKind::Scout)) {
            orders.send(Order::AutoScout {
                unit: scout.id(),
                enabled: true,
            });
        }
        let army: Vec<_> = world
            .my_units(None)
            .into_iter()
            .filter(|unit| unit.alive() && unit.is_military())
            .map(|unit| unit.id())
            .collect();
        let target = world
            .known_enemy_buildings()
            .into_iter()
            .min_by_key(|building| distance_squared(building.center(), home));
        if let Some(target) = target
            && army.len() >= 10
            && world.tick() >= self.next_attack_tick
        {
            self.next_attack_tick = world.tick() + 60 * u64::from(world.tick_hz());
            orders.send(Order::FormationMove {
                units: army,
                formation: Formation::Line,
                to: target.center(),
                queued: false,
                attack_move: true,
            });
        }
    }
}

impl Ai {
    /// Every order gets a verdict. Remember refused sites, or the same one is asked for forever.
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

    fn build(&mut self, world: &World, orders: &mut Orders, kind: BuildingKind, near: TileCoord) {
        let affordable = world
            .economy()
            .is_some_and(|economy| economy.can_afford(rules::building_cost(kind)));
        if !affordable || !world.unfinished_buildings().is_empty() {
            return;
        }
        let builder = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .min_by_key(|unit| distance_squared(unit.tile(), near));
        let site = world.find_build_site(kind, near, 20, 1, &self.refused_sites);
        if let (Some(builder), Some(site)) = (builder, site) {
            let sequence = orders.send(Order::Build {
                builders: vec![builder.id()],
                kind,
                origin: site,
            });
            self.sites_asked.insert(sequence, site);
        }
    }
}
