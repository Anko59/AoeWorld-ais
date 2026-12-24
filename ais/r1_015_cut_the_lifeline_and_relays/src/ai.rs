mod economy;
mod war;

use aoe_sdk::{
    Age, Building, BuildingKind as B, CommandResult, Economy, EntityId, Event, Order, Stockpile,
    Tech, TileCoord, TileRect, Unit, UnitKind as U, World, distance_squared,
    program::{Orders, Player},
    rules::{self, UnitProfile},
};
use std::collections::BTreeMap;

pub fn new() -> impl Player {
    Ai::default()
}

#[derive(Default)]
struct Ai {
    home: Option<TileCoord>,
    economy: economy::Town,
    war: war::Campaign,
    next_economy: u64,
    next_war: u64,
    next_report: u64,
    profiles: BTreeMap<U, UnitProfile>,
}

struct Turn<'a> {
    world: &'a World,
    orders: &'a mut Orders,
    eco: Economy,
    bank: Stockpile,
    techs: Vec<Tech>,
    buildings: Vec<Building>,
    units: Vec<Unit>,
    enemies: Vec<Unit>,
    home: TileCoord,
    now: u64,
    population: u32,
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let now = world.seconds();
        self.economy.learn(now, events);
        self.war.learn(now, events);
        let eco_due = now >= self.next_economy;
        let war_due = now >= self.next_war;
        if !eco_due && !war_due {
            return;
        }
        let Some(eco) = world.economy() else { return };
        let units = world.my_units(None);
        let buildings = world.my_buildings(None);
        let town = buildings.iter().find(|b| b.kind() == B::TownCenter && b.complete());
        if let Some(town) = town {
            self.home = Some(town.center());
        }
        let Some(home) = self.home.or_else(|| units.first().map(Unit::tile)) else { return };
        let mut turn = Turn {
            world, orders, home, now,
            bank: eco.stockpile(),
            population: eco.free_population(),
            techs: eco.researched().collect(),
            buildings, units,
            enemies: world.visible_enemies(),
            eco,
        };
        if eco_due {
            self.next_economy = now + 2;
            self.economy.run(&mut turn, &mut self.profiles);
        }
        if war_due {
            self.next_war = now + 3;
            self.war.run(&mut turn, &mut self.profiles);
        }
        if now >= self.next_report {
            self.next_report = now + 180;
            let s = turn.eco.stockpile();
            eprintln!(
                "{}m {:?}: {} villagers, {} farms, {} stables, bank {:?}, income {:?}, {}",
                now / 60, turn.eco.age(), turn.count_units(U::Villager),
                turn.count(B::Farm), turn.count(B::Stable), [s.food, s.wood, s.gold, s.stone],
                turn.eco.state.recent_deliveries, self.war.summary()
            );
            self.economy.report();
        }
    }
}

impl Turn<'_> {
    fn count(&self, kind: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind).count()
    }

    fn count_units(&self, kind: U) -> usize {
        self.eco.state.unit_counts.get(kind as usize).copied().unwrap_or(0) as usize
    }

    fn building_cost(&self, kind: B) -> Stockpile {
        self.world.civilisation().map_or_else(
            || rules::building_cost(kind), |c| c.building_cost(kind, &self.techs),
        )
    }

    fn unit_cost(&self, kind: U) -> Stockpile {
        self.world.civilisation().map_or_else(
            || rules::unit_cost(kind), |c| c.unit_cost(kind, &self.techs),
        )
    }

    fn tech_cost(&self, tech: Tech) -> Stockpile {
        let mut cost = self.world.civilisation().map_or_else(
            || rules::tech_cost(tech), |c| c.tech_cost(tech, &self.techs),
        );
        if let Some(discount) = self.eco.state.research_discounts.iter().find(|d| d.tech == tech) {
            let percent = 100 - u32::from(discount.percent.min(100));
            for amount in [&mut cost.food, &mut cost.wood, &mut cost.gold, &mut cost.stone] {
                *amount = (*amount * percent).div_ceil(100);
            }
        }
        cost
    }

    fn pay(&mut self, cost: Stockpile) -> bool {
        if self.bank.food < cost.food || self.bank.wood < cost.wood
            || self.bank.gold < cost.gold || self.bank.stone < cost.stone
        {
            return false;
        }
        self.bank.food -= cost.food;
        self.bank.wood -= cost.wood;
        self.bank.gold -= cost.gold;
        self.bank.stone -= cost.stone;
        true
    }

    fn options(&self, building: B, age: Age) -> Vec<U> {
        self.world.civilisation().map_or_else(
            || rules::training_options(building, age, &self.techs),
            |c| c.training_options(building, age, &self.techs),
        )
    }
}

fn profile(cache: &mut BTreeMap<U, UnitProfile>, world: &World, kind: U) -> UnitProfile {
    *cache.entry(kind).or_insert_with(|| {
        world.civilisation().and_then(|c| c.unit_profile(kind))
            .unwrap_or_else(|| rules::unit_profile(kind))
    })
}

fn near(a: TileCoord, b: TileCoord, radius: i32) -> bool {
    distance_squared(a, b) <= i64::from(radius).pow(2)
}

fn around(at: TileCoord, radius: i32) -> TileRect {
    TileRect::new(
        TileCoord::new(at.x - radius, at.y - radius),
        TileCoord::new(at.x + radius + 1, at.y + radius + 1),
    )
}

fn offset(from: TileCoord, toward: TileCoord, distance: f64) -> TileCoord {
    let length = (distance_squared(from, toward) as f64).sqrt().max(1.0);
    TileCoord::new(
        from.x + (f64::from(toward.x - from.x) * distance / length).round() as i32,
        from.y + (f64::from(toward.y - from.y) * distance / length).round() as i32,
    )
}
