//! Static rules for the seated player's own civilisation. No world state is
//! needed to project the roster, and no other seat's rules are consulted.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use aoe_simulation::{
    self as sim,
    civilisation::{CivilisationRules, PriceTarget, unit_production_price},
};

use super::{
    Technology, UnitProfile, native_age, native_building, native_tech, native_unit, public_age,
    public_unit, stock, tech_cost, unit_cost,
};
use crate::{Age, BuildingKind, Stockpile, Tech, UnitKind};

pub use sim::civilisation::GatherSource;

/// The immutable public rules of a seat, built once when the seat joins.
#[derive(Clone, Debug)]
pub struct Civilisation {
    rules: CivilisationRules,
    training: BTreeMap<BuildingKind, Vec<sim::UnitKind>>,
    technologies: Vec<Technology>,
    units: BTreeMap<UnitKind, (UnitProfile, [f64; 4])>,
    castle_units: BTreeSet<UnitKind>,
}

impl Civilisation {
    pub fn from_rules(rules: CivilisationRules) -> Self {
        let castle_families = rules.castle_unit_families();
        let units = unit_profiles(&rules, &castle_families);
        let castle_units = castle_families.into_keys().map(public_unit).collect();
        let mut training = BTreeMap::new();
        for building in BuildingKind::ALL.into_iter().chain(
            rules
                .imported_buildings()
                .filter_map(|(kind, _)| BuildingKind::from_code(kind as u8)),
        ) {
            if !rules.building_available(native_building(building)) {
                continue;
            }
            let kinds: Vec<_> = sim::trainable_units(native_building(building))
                .iter()
                .copied()
                .chain(rules.imported_units().filter_map(|row| {
                    row.training_sites
                        .iter()
                        .any(|site| site.building == native_building(building))
                        .then_some(row.combat.kind)
                }))
                .collect();
            if !kinds.is_empty() {
                training.insert(building, kinds);
            }
        }
        let mut technologies = planning_technologies();
        technologies.retain(|row| rules.tech_available(native_tech(row.tech)));
        technologies.extend(rules.imported_technologies().filter_map(|(tech, row)| {
            let tech = Tech::from_code(tech as u8)?;
            let building = BuildingKind::from_code(row.site as u8)?;
            let upgrades = row
                .upgrades
                .iter()
                .map(|upgrade| {
                    let unit = public_unit(upgrade.from);
                    units.get(&unit).map_or(unit, |(profile, _)| profile.line)
                })
                .collect();
            let unlocks = rules
                .imported_units()
                .filter(|unit| {
                    unit.required == Some(native_tech(tech))
                        || unit
                            .training_sites
                            .iter()
                            .any(|site| site.required == Some(native_tech(tech)))
                })
                .map(|unit| public_unit(unit.combat.kind))
                .collect();
            let mut improves: Vec<_> = rules
                .imported_units()
                .filter(|unit| {
                    unit.stat_effects
                        .iter()
                        .any(|e| e.tech == native_tech(tech))
                })
                .map(|unit| public_unit(unit.combat.kind))
                .chain(
                    rules
                        .stock_blast_targets(native_tech(tech))
                        .map(public_unit),
                )
                .collect();
            let mut economic = false;
            for target in rules.prices().targets_for(native_tech(tech)) {
                match target {
                    PriceTarget::Unit(kind) if !improves.contains(&public_unit(kind)) => {
                        improves.push(public_unit(kind));
                    }
                    PriceTarget::Building(_) => economic = true,
                    _ => {}
                }
            }
            Some(Technology {
                tech,
                building,
                age: public_age(row.age),
                prerequisite: None,
                building_count: 0,
                building_kinds: Vec::new(),
                upgrades,
                unlocks,
                improves,
                economic,
            })
        }));
        Self {
            rules,
            training,
            technologies,
            units,
            castle_units,
        }
    }

    pub fn id(&self) -> u16 {
        self.rules.id()
    }

    pub fn starting_scout(&self) -> UnitKind {
        public_unit(self.rules.starting_scout())
    }

    /// A native Castle unit, including its upgrades and alternate-site copies.
    pub fn is_castle_unit(&self, kind: UnitKind) -> bool {
        self.castle_units.contains(&kind)
    }

    pub fn gather_multiplier(&self, source: GatherSource) -> u32 {
        self.rules.own_gather_multiplier(source)
    }

    pub fn building_available(&self, kind: BuildingKind) -> bool {
        self.rules.building_available(native_building(kind))
    }

    pub fn building_cost(&self, kind: BuildingKind, researched: &[Tech]) -> Stockpile {
        let cost = self
            .rules
            .building(native_building(kind))
            .map_or_else(|| native_stock(super::building_cost(kind)), |row| row.cost);
        stock(self.rules.prices().price(
            PriceTarget::Building(native_building(kind)),
            research_mask(researched),
            cost,
        ))
    }

    pub fn unit_cost(&self, kind: UnitKind, researched: &[Tech]) -> Stockpile {
        let native = native_unit(kind);
        let cost = self
            .rules
            .unit(native)
            .and_then(|row| row.training)
            .map_or_else(|| native_stock(unit_cost(kind)), |row| row.cost.into());
        stock(unit_production_price(
            Some(self.rules.prices()),
            native,
            research_mask(researched),
            cost,
        ))
    }

    pub fn tech_cost(&self, tech: Tech, researched: &[Tech]) -> Stockpile {
        let native = native_tech(tech);
        let base = self
            .rules
            .tech(native)
            .map_or_else(|| native_stock(tech_cost(tech)), |row| row.cost);
        stock(
            self.rules
                .prices()
                .research_price(native, research_mask(researched), base),
        )
    }

    pub fn technologies(&self) -> &[Technology] {
        &self.technologies
    }

    /// Check the native counted prerequisites, or the ordinary single
    /// prerequisite when the native row supplies no replacement.
    pub fn meets_technology_prerequisite(&self, row: &Technology, researched: &[Tech]) -> bool {
        self.rules
            .tech(native_tech(row.tech))
            .and_then(|baseline| baseline.requirement)
            .map_or_else(
                || {
                    row.prerequisite
                        .is_none_or(|tech| researched.contains(&tech))
                },
                |requirement| requirement.met(research_mask(researched)),
            )
    }

    pub fn unit_profile(&self, kind: UnitKind) -> Option<UnitProfile> {
        self.units.get(&kind).map(|(profile, _)| *profile)
    }

    /// Largest proportional advantage among this line's combat and price
    /// attributes relative to the ordinary unit of this kind.
    pub fn unit_advantage(&self, kind: UnitKind, age: Age) -> f64 {
        self.units
            .get(&kind)
            .map_or(0.0, |(_, advantage)| advantage[native_age(age) as usize])
    }

    pub fn has_training(
        &self,
        building: BuildingKind,
        is_wanted: impl Fn(UnitKind) -> bool,
    ) -> bool {
        self.training.get(&building).is_some_and(|kinds| {
            kinds
                .iter()
                .any(|&kind| self.rules.unit_available(kind) && is_wanted(public_unit(kind)))
        })
    }

    pub fn training_options(
        &self,
        building: BuildingKind,
        age: Age,
        researched: &[Tech],
    ) -> Vec<UnitKind> {
        let Some(kinds) = self.training.get(&building) else {
            return Vec::new();
        };
        let building = native_building(building);
        let age = native_age(age);
        let researched = research_mask(researched);
        let mut result = Vec::new();
        for &kind in kinds {
            let kind = self.rules.upgrade_unit(kind, researched);
            if self.rules.unit_available(kind)
                && self.can_queue(kind, building, age, researched)
                && !result.contains(&public_unit(kind))
            {
                result.push(public_unit(kind));
            }
        }
        result
    }

    fn can_queue(
        &self,
        kind: sim::UnitKind,
        building: sim::BuildingKind,
        age: sim::Age,
        researched: u128,
    ) -> bool {
        let has = |tech: sim::Tech| researched & tech.bit() != 0;
        if let Some(unit) = self.rules.imported_unit(kind) {
            return unit.age <= age
                && unit.combat.training.is_some()
                && unit.required.is_none_or(has)
                && unit
                    .counted_prerequisites
                    .is_none_or(|req| req.met(researched))
                && unit
                    .training_sites
                    .iter()
                    .find(|site| site.building == building)
                    .is_some_and(|site| site.required.is_none_or(has));
        }
        sim::trainable_units(building).contains(&kind)
            && kind.required_age() <= age
            && kind.required_tech().is_none_or(has)
            && (kind != sim::UnitKind::WarGalley || has(sim::Tech::WarGalley))
    }
}

fn research_mask(researched: &[Tech]) -> u128 {
    researched
        .iter()
        .fold(0, |mask, &tech| mask | native_tech(tech).bit())
}

fn native_stock(pile: Stockpile) -> sim::Stockpile {
    sim::Stockpile {
        food: pile.food,
        wood: pile.wood,
        gold: pile.gold,
        stone: pile.stone,
    }
}

/// Project the standard Blacksmith and other shared combat effects once for
/// native planners that rank research by the kinds it benefits.
fn planning_technologies() -> Vec<Technology> {
    static ROWS: OnceLock<Vec<Technology>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let mut rows = super::technologies();
        for row in &mut rows {
            for kind in UnitKind::ALL {
                let base = *sim::unit_combat(native_unit(kind));
                if sim::apply_research_stats(base, true, native_tech(row.tech).bit())
                    != sim::apply_research_stats(base, true, 0)
                    && !row.improves.contains(&kind)
                {
                    row.improves.push(kind);
                }
            }
        }
        rows
    })
    .clone()
}

fn unit_profiles(
    rules: &CivilisationRules,
    castle_families: &BTreeMap<sim::UnitKind, sim::UnitKind>,
) -> BTreeMap<UnitKind, (UnitProfile, [f64; 4])> {
    let available = |kind: sim::UnitKind| rules.unit_available(kind);
    let mut families = BTreeMap::new();
    for kind in sim::UnitKind::ALL
        .into_iter()
        .filter(|&kind| available(kind))
    {
        let last = rules.upgrade_unit(kind, u128::MAX);
        families
            .entry(last)
            .or_insert_with(|| super::production::line(kind));
    }
    let kinds = sim::UnitKind::ALL
        .into_iter()
        .chain(rules.imported_units().map(|unit| unit.combat.kind))
        .filter(|&kind| available(kind));
    kinds
        .map(|kind| {
            let imported = rules.imported_unit(kind);
            let unit = public_unit(kind);
            let canonical = castle_families.get(&kind).copied().unwrap_or(kind);
            let last = rules.upgrade_unit(canonical, u128::MAX);
            let line = *families
                .entry(last)
                .or_insert_with(|| public_unit(canonical));
            let stats = rules.unit(kind).unwrap_or_else(|| sim::unit_combat(kind));
            let profile = UnitProfile {
                line,
                age: public_age(imported.map_or_else(|| kind.required_age(), |row| row.age)),
                armed: stats.attack > 0,
                range: stats.range,
                min_range: stats.min_range,
                naval: kind.is_naval(),
                siege: kind.is_siege(),
            };
            let mut mask = 0;
            let advantage = [
                None,
                Some(sim::Tech::FeudalAge),
                Some(sim::Tech::CastleAge),
                Some(sim::Tech::ImperialAge),
            ]
            .map(|age| {
                mask |= age.map_or(0, sim::Tech::bit);
                if kind.is_imported() || !profile.armed {
                    0.0
                } else {
                    advantage(rules.passive_combat(kind, mask), *sim::unit_combat(kind))
                }
            });
            (unit, (profile, advantage))
        })
        .collect()
}

fn advantage(native: sim::UnitCombat, base: sim::UnitCombat) -> f64 {
    let fraction = |value: u32, baseline: u32| f64::from(value) / f64::from(baseline.max(1)) - 1.0;
    let cost = |stats: sim::UnitCombat| {
        stats.training.map_or(0, |t| {
            let cost = t.cost;
            [cost.food, cost.wood, cost.gold, cost.stone]
                .into_iter()
                .fold(0_u32, u32::saturating_add)
        })
    };
    let armour_gain = |new: i32, old: i32| f64::from(new - old) / f64::from(base.attack.max(1));
    [
        0.0,
        fraction(native.hp.into(), base.hp.into()),
        fraction(native.attack.into(), base.attack.into()),
        fraction(native.range.into(), base.range.into()),
        fraction(
            base.attack_period_centiseconds,
            native.attack_period_centiseconds,
        ),
        armour_gain(native.melee_armour.into(), base.melee_armour.into()),
        armour_gain(native.pierce_armour.into(), base.pierce_armour.into()),
        fraction(
            base.speed_hundredths
                .zip(native.speed_hundredths)
                .map_or(1, |(_, value)| value),
            base.speed_hundredths.unwrap_or(1),
        ),
        base.training
            .zip(native.training)
            .map_or(0.0, |_| fraction(cost(base), cost(native))),
    ]
    .into_iter()
    .fold(0.0, f64::max)
    .min(1.0)
}
