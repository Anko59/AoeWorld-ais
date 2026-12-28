//! The game's public rules tables (costs and times), so an AI can plan without
//! trial and error. They are the same tables the server charges from.
use crate::model::{BuildingKind, Stockpile, Tech, UnitKind};
use aoe_simulation as sim;
use std::sync::OnceLock;

mod catalogue;
mod civilisation;
mod production;
pub use catalogue::Catalogue;
pub use civilisation::{Civilisation, GatherSource};
pub use production::{
    UnitProfile, training_options, unit_building_bonus, unit_counter_bonus, unit_profile,
};

fn stock(cost: sim::Stockpile) -> Stockpile {
    Stockpile {
        food: cost.food,
        wood: cost.wood,
        gold: cost.gold,
        stone: cost.stone,
    }
}

pub(crate) fn native_building(kind: BuildingKind) -> sim::BuildingKind {
    sim::BuildingKind::CODES[kind as usize]
}

fn native_unit(kind: UnitKind) -> sim::UnitKind {
    sim::UnitKind::CODES[kind as usize]
}

fn public_unit(kind: sim::UnitKind) -> UnitKind {
    UnitKind::CODES[kind as usize]
}

fn native_tech(tech: Tech) -> sim::Tech {
    sim::Tech::from_code(tech as u8).unwrap_or(sim::Tech::Loom)
}

fn native_age(age: crate::Age) -> sim::Age {
    match age {
        crate::Age::Dark => sim::Age::Dark,
        crate::Age::Feudal => sim::Age::Feudal,
        crate::Age::Castle => sim::Age::Castle,
        crate::Age::Imperial => sim::Age::Imperial,
    }
}

/// Placement cost: per segment for palisades, per water tile for bridges.
pub fn building_cost(kind: BuildingKind) -> Stockpile {
    sim::civilisation::Catalogue(None)
        .building(native_building(kind))
        .map_or_else(Stockpile::default, |rule| stock(rule.cost))
}

/// One-villager build seconds (per water tile for a bridge).
pub fn building_build_seconds(kind: BuildingKind) -> u32 {
    sim::BUILDING_RULES
        .get(kind as usize)
        .map_or(0, |rule| rule.build_seconds)
}

/// Population housed by a completed building of this kind.
pub fn building_population(kind: BuildingKind) -> u16 {
    sim::civilisation::Catalogue(None)
        .building(native_building(kind))
        .map_or(0, |rule| rule.population_support)
}

/// The building that must already stand for this kind to be buildable.
pub fn building_requires(kind: BuildingKind) -> Option<BuildingKind> {
    sim::civilisation::Catalogue(None)
        .building(native_building(kind))?
        .requires
        .and_then(|required| BuildingKind::from_code(required as u8))
}

/// Whether villagers can construct this building at all.
pub fn building_buildable(kind: BuildingKind) -> bool {
    sim::civilisation::Catalogue(None)
        .building(native_building(kind))
        .is_some_and(|rule| rule.buildable)
}

/// Earliest age in which villagers may construct this kind.
pub fn building_required_age(kind: BuildingKind) -> crate::Age {
    match sim::civilisation::Catalogue(None)
        .building(native_building(kind))
        .map_or(sim::Age::Dark, |rule| rule.age)
    {
        sim::Age::Dark => crate::Age::Dark,
        sim::Age::Feudal => crate::Age::Feudal,
        sim::Age::Castle => crate::Age::Castle,
        sim::Age::Imperial => crate::Age::Imperial,
    }
}

/// Units a completed building of this kind can train.
pub fn trainable(building: BuildingKind) -> Vec<UnitKind> {
    sim::trainable_units(native_building(building))
        .iter()
        .map(|&unit| public_unit(unit))
        .collect()
}

/// Whether a living unit contributes to its owner’s food upkeep.
pub fn unit_needs_food_upkeep(kind: UnitKind) -> bool {
    native_unit(kind).needs_food_upkeep()
}

/// What queueing a unit costs.
pub fn unit_cost(kind: UnitKind) -> Stockpile {
    sim::civilisation::Catalogue(None)
        .unit(native_unit(kind))
        .and_then(|row| row.combat.training)
        .map(|training| Stockpile {
            food: training.cost.food,
            wood: training.cost.wood,
            gold: training.cost.gold,
            stone: training.cost.stone,
        })
        .unwrap_or_default()
}

/// Seconds a unit takes to train.
pub fn unit_train_seconds(kind: UnitKind) -> u32 {
    sim::civilisation::Catalogue(None)
        .unit(native_unit(kind))
        .and_then(|row| row.combat.training)
        .map(|training| training.seconds)
        .unwrap_or(0)
}

/// What researching a technology costs.
pub fn tech_cost(tech: Tech) -> Stockpile {
    let native = native_tech(tech);
    sim::TECH_RULES
        .iter()
        .find(|rules| rules.tech == native)
        .map(|rules| stock(rules.cost))
        .unwrap_or_default()
}

/// Villager carrying capacity before a trip to a drop-off.
pub fn villager_capacity() -> u16 {
    sim::VILLAGE_RULES.villager_capacity
}

/// One entry of the current public technology tree, including prerequisites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Technology {
    pub tech: Tech,
    pub building: BuildingKind,
    pub age: crate::Age,
    pub prerequisite: Option<Tech>,
    pub building_count: usize,
    pub building_kinds: Vec<BuildingKind>,
    /// Base line identities which this technology upgrades.
    pub upgrades: Vec<UnitKind>,
    /// Unit identities requiring this technology to train.
    pub unlocks: Vec<UnitKind>,
    /// Units with a stat or price change from this technology.
    pub improves: Vec<UnitKind>,
    /// Improves resource collection, farms or villager carrying capacity.
    pub economic: bool,
}

pub fn technologies() -> Vec<Technology> {
    technology_table().to_vec()
}

/// One row of [`technologies`], without a copy of the whole table.
pub fn technology(tech: Tech) -> Option<&'static Technology> {
    technology_table().iter().find(|row| row.tech == tech)
}

/// Built once: a planner asks for it in every decision, and each row looks at every unit.
fn technology_table() -> &'static [Technology] {
    static ROWS: OnceLock<Vec<Technology>> = OnceLock::new();
    ROWS.get_or_init(read_technologies)
}

fn read_technologies() -> Vec<Technology> {
    sim::TECH_RULES
        .iter()
        .filter_map(|row| {
            let tech = Tech::ALL
                .into_iter()
                .find(|t| native_tech(*t) == row.tech)?;
            let building = BuildingKind::ALL
                .into_iter()
                .find(|b| native_building(*b) == row.building)?;
            let (upgrades, unlocks, improves) = production::technology_units(row);
            let mut result = Technology {
                tech,
                building,
                age: public_age(row.age),
                prerequisite: None,
                building_count: 0,
                building_kinds: Vec::new(),
                upgrades,
                unlocks,
                improves,
                economic: matches!(
                    row.effect,
                    sim::TechEffect::GatherRate { .. }
                        | sim::TechEffect::FarmFood(_)
                        | sim::TechEffect::FarmFoodAndCarry { .. }
                        | sim::TechEffect::VillagerEconomy { .. }
                ),
            };
            match row.requires {
                sim::TechRequirement::Technology(required) => {
                    result.prerequisite =
                        Tech::ALL.into_iter().find(|t| native_tech(*t) == required);
                }
                sim::TechRequirement::BuildingKinds { count, kinds } => {
                    result.building_count = count;
                    result.building_kinds = BuildingKind::ALL
                        .into_iter()
                        .filter(|b| kinds.contains(&native_building(*b)))
                        .collect();
                }
                sim::TechRequirement::Age(age) => result.age = public_age(age),
                sim::TechRequirement::None => {}
            }
            Some(result)
        })
        .collect()
}

/// Gold the price moves per 100-unit trade, in each direction.
pub const MARKET_PRICE_STEP: u16 = sim::MARKET_RULES.price_step;

/// Gold charged or paid for one ordinary 100-unit market trade.
pub fn market_quote(price: u16, buy: bool) -> u32 {
    if buy {
        sim::MARKET_RULES.buy_cost(price)
    } else {
        sim::MARKET_RULES.sell_proceeds(price)
    }
}

fn public_age(age: sim::Age) -> crate::Age {
    match age {
        sim::Age::Dark => crate::Age::Dark,
        sim::Age::Feudal => crate::Age::Feudal,
        sim::Age::Castle => crate::Age::Castle,
        sim::Age::Imperial => crate::Age::Imperial,
    }
}
