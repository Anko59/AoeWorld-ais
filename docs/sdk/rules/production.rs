//! Public planning views of the simulation's production and combat tables.
use super::{native_age, native_building, native_tech, native_unit, public_age, public_unit};
use crate::{Age, BuildingKind, Tech, UnitKind};
use aoe_simulation as sim;

pub(super) fn line(kind: sim::UnitKind) -> UnitKind {
    public_unit(kind.production_line())
}

/// Trainable identities after resolving upgrades, age and tech requirements.
/// The caller supplies public rules inputs from its own economy view.
pub fn training_options(building: BuildingKind, age: Age, researched: &[Tech]) -> Vec<UnitKind> {
    let age = native_age(age);
    let researched = researched
        .iter()
        .fold(0, |mask, &tech| mask | native_tech(tech).bit());
    let site = native_building(building);
    sim::civilisation::Catalogue(None)
        .queue(site)
        .filter(|row| {
            row.kind.upgraded(researched) == row.kind
                && row.age <= age
                && row
                    .site(site)
                    .is_some_and(|location| row.unlocked(location, researched))
        })
        .map(|row| public_unit(row.kind))
        .collect()
}

/// Stable line identity and base traits of a unit in the public combat table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitProfile {
    pub line: UnitKind,
    pub class: aoe_core::UnitClass,
    pub age: Age,
    /// Strength of a full-health unit in the Captain's force comparison.
    pub strength: u64,
    pub armed: bool,
    /// Base attack range in whole tiles, before research.
    pub range: u8,
    pub min_range: u8,
    pub naval: bool,
    pub siege: bool,
}

impl UnitProfile {
    pub(super) fn from_combat(
        line: UnitKind,
        class: aoe_core::UnitClass,
        age: Age,
        stats: &sim::UnitCombat,
    ) -> Self {
        Self {
            line,
            class,
            age,
            strength: stats.strength_at(stats.hp),
            armed: stats.attack > 0,
            range: stats.range,
            min_range: stats.min_range,
            naval: stats.kind.is_naval(),
            siege: class == aoe_core::UnitClass::Siege,
        }
    }
}

pub fn unit_profile(kind: UnitKind) -> UnitProfile {
    let kind = native_unit(kind);
    UnitProfile::from_combat(
        line(kind),
        kind.class(kind.default_class()),
        public_age(kind.required_age()),
        sim::unit_combat(kind),
    )
}

/// Base class bonus against a unit. Does not read either player's research.
/// Knows no civilisation-specific unit: ask
/// [`Civilisation::unit_counter_bonus`](super::Civilisation::unit_counter_bonus).
pub fn unit_counter_bonus(attacker: UnitKind, target: UnitKind) -> u16 {
    sim::class_bonus(native_unit(attacker), native_unit(target))
}

/// Base class bonus against a building before its owner's Masonry.
pub fn unit_building_bonus(attacker: UnitKind, target: BuildingKind) -> u16 {
    sim::unit_building_bonus(native_unit(attacker), native_building(target))
}

pub(super) fn technology_units(
    row: &sim::TechRules,
) -> (Vec<UnitKind>, Vec<UnitKind>, Vec<UnitKind>) {
    let tech = row.tech;
    let target = match row.effect {
        sim::TechEffect::UnitSpeed { target, .. } | sim::TechEffect::UnitHp { target, .. } => {
            Some(target)
        }
        _ => None,
    };
    let mut upgrades = Vec::new();
    let mut unlocks = Vec::new();
    let mut improves = Vec::new();
    for kind in sim::UnitKind::ALL {
        if kind.upgraded(tech.bit()) != kind {
            let family = line(kind);
            if !upgrades.contains(&family) {
                upgrades.push(family);
            }
        }
        if kind.required_tech() == Some(tech) {
            unlocks.push(public_unit(kind));
        }
        if target.is_some_and(|target| target.includes(kind)) {
            improves.push(public_unit(kind));
        }
    }
    (upgrades, unlocks, improves)
}
