//! Siege Train: the seated Steward runs the fields, this code builds the schools and the siege
//! works, and a train of rams under an infantry escort takes enemy bases apart, nearest first.
use aoe_sdk::{
    Age, BuildingKind, CommandResult, EntityId, Event, Stockpile, TileCoord, UnitKind, World,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

mod town;
mod war;

/// What may still be spent in this decision.
#[derive(Clone, Copy, Default)]
pub struct Purse {
    pub food: u32,
    pub wood: u32,
    pub gold: u32,
    pub stone: u32,
}

impl Purse {
    pub fn covers(&self, c: Stockpile) -> bool {
        self.food >= c.food && self.wood >= c.wood && self.gold >= c.gold && self.stone >= c.stone
    }
    /// Pay now, or else keep what there is of the price from later spenders.
    pub fn take(&mut self, c: Stockpile) -> bool {
        let ok = self.covers(c);
        self.hold(c);
        ok
    }
    pub fn pay(&mut self, c: Stockpile) -> bool {
        let ok = self.covers(c);
        if ok {
            self.hold(c);
        }
        ok
    }
    pub fn hold(&mut self, c: Stockpile) {
        self.food = self.food.saturating_sub(c.food);
        self.wood = self.wood.saturating_sub(c.wood);
        self.gold = self.gold.saturating_sub(c.gold);
        self.stone = self.stone.saturating_sub(c.stone);
    }
}

#[derive(Default)]
pub struct Ai {
    pub town: town::Town,
    pub war: war::War,
    sites_asked: BTreeMap<u64, TileCoord>,
    /// Site orders and foundations refused.
    pub refused_sites: Vec<TileCoord>,
    built_for: BTreeMap<u64, EntityId>,
    pub hopeless: BTreeMap<EntityId, u32>,
    pub home: Option<TileCoord>,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.learn(events);
        let Some(economy) = world.economy() else {
            return;
        };
        let towns = world.my_complete_buildings(Some(BuildingKind::TownCenter));
        if let Some(tc) = towns.first() {
            if self.home.is_none() {
                self.home = Some(tc.center());
            }
        }
        let home = self.home.or_else(|| world.my_units(None).first().map(|u| u.tile()));
        let Some(home) = home else {
            return;
        };
        let s = economy.stockpile();
        let mut purse = Purse { food: s.food, wood: s.wood, gold: s.gold, stone: s.stone };
        self.war.watch(world, home);
        self.run_town(world, orders, &mut purse, home);
        self.run_war(world, orders, home);
    }
}

impl Ai {
    fn learn(&mut self, events: &[Event]) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event {
                if let Some(site) = self.sites_asked.remove(sequence)
                    && *result != CommandResult::Accepted
                {
                    self.refused_sites.push(site);
                    if self.refused_sites.len() > 400 {
                        self.refused_sites.drain(..100);
                    }
                }
                if let Some(building) = self.built_for.remove(sequence)
                    && *result == CommandResult::RejectedUnreachable
                {
                    *self.hopeless.entry(building).or_default() += 1;
                }
            }
        }
    }

    pub fn ask_site(&mut self, sequence: u64, site: TileCoord) {
        self.sites_asked.insert(sequence, site);
    }
    pub fn ask_construct(&mut self, sequence: u64, building: EntityId) {
        self.built_for.insert(sequence, building);
    }
}

pub fn cost(world: &World, kind: UnitKind) -> Stockpile {
    let researched: Vec<_> = world.economy().map(|e| e.researched().collect()).unwrap_or_default();
    world
        .civilisation()
        .map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &researched))
}

pub fn building_price(world: &World, kind: BuildingKind) -> Stockpile {
    world
        .civilisation()
        .map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, &[]))
}

pub fn age_index(age: Age) -> usize {
    match age {
        Age::Dark => 0,
        Age::Feudal => 1,
        Age::Castle => 2,
        Age::Imperial => 3,
    }
}

pub type Ids = BTreeSet<EntityId>;
