//! Static rules for the seated player's own civilisation. No world state is
//! needed to project the roster, and no other seat's rules are consulted.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use aoe_simulation::{
    self as sim,
    civilisation::{Catalogue, CivilisationRules, PriceTarget, unit_production_price},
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
        let units = unit_profiles(&rules);
        let castle_units = castle_families.into_keys().map(public_unit).collect();
        let mut training = BTreeMap::new();
        let catalogue = Catalogue(Some(&rules));
        for site in catalogue
            .buildings()
            .filter(|row| rules.building_available(row.kind))
        {
            let kinds: Vec<_> = catalogue.queue(site.kind).map(|row| row.kind).collect();
            if !kinds.is_empty() {
                training.insert(BuildingKind::CODES[site.kind as usize], kinds);
            }
        }
        let shared = planning_technologies();
        let mut technologies: Vec<_> = catalogue
            .technologies()
            .filter(|row| rules.tech_available(row.tech))
            .filter_map(|row| {
                let mut card = shared
                    .get(row.tech as usize)
                    .cloned()
                    .or_else(|| super::technology_card(row))?;
                card.seconds = row.seconds;
                Some(card)
            })
            .collect();
        bind_technology_units(&rules, &units, &mut technologies);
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

    /// Base class bonus of one unit against another by this civilisation's
    /// own combat profiles, which know its special units. Another
    /// civilisation's special unit is not among them and gives 0.
    pub fn unit_counter_bonus(&self, attacker: UnitKind, target: UnitKind) -> u16 {
        self.rules
            .counter_bonus(native_unit(attacker), native_unit(target))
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
        let base = Catalogue(Some(&self.rules))
            .technology(native)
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

    /// The public row, including its name, portrait, producers and card buttons.
    pub fn unit(&self, kind: UnitKind) -> Option<sim::civilisation::UnitEntry<'_>> {
        Catalogue(Some(&self.rules)).unit(native_unit(kind))
    }

    pub fn building(&self, kind: BuildingKind) -> Option<sim::civilisation::BuildingEntry<'_>> {
        Catalogue(Some(&self.rules)).building(native_building(kind))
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
        Catalogue(Some(&self.rules)).unit(kind).is_some_and(|row| {
            row.age <= age
                && row
                    .site(building)
                    .is_some_and(|site| row.unlocked(site, researched))
        })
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

/// Fill all research cards from the playable roster. A card shared by
/// several civilisations need not unlock the same ranks in each of them.
fn bind_technology_units(
    rules: &CivilisationRules,
    units: &BTreeMap<UnitKind, (UnitProfile, [f64; 4])>,
    cards: &mut [Technology],
) {
    let roster: Vec<_> = Catalogue(Some(rules)).units().collect();
    let triggers = rules
        .replacements()
        .fold(0, |mask, step| mask | step.requirement.technologies);
    for card in cards {
        let tech = native_tech(card.tech);
        let upgrades = !card.upgrades.is_empty() || triggers & tech.bit() != 0;
        card.upgrades.clear();
        card.unlocks.clear();
        card.improves.retain(|kind| units.contains_key(kind));
        for row in &roster {
            let kind = public_unit(row.kind);
            if upgrades && rules.upgrade_unit(row.kind, tech.bit()) != row.kind {
                let line = units[&kind].0.line;
                if !card.upgrades.contains(&line) {
                    card.upgrades.push(line);
                }
            }
            if row.required == Some(tech)
                || row.sites.iter().any(|site| site.required == Some(tech))
            {
                card.unlocks.push(kind);
            }
            if row.effects.iter().any(|e| e.tech == tech) && !card.improves.contains(&kind) {
                card.improves.push(kind);
            }
        }
        for target in rules.prices().targets_for(tech) {
            match target {
                PriceTarget::Unit(kind) => {
                    let unit = public_unit(kind);
                    if units.contains_key(&unit) && !card.improves.contains(&unit) {
                        card.improves.push(unit);
                    }
                }
                PriceTarget::Building(_) => card.economic = true,
            }
        }
    }
}

/// Project the standard Blacksmith and other shared combat effects once for
/// native planners that rank research by the kinds it benefits.
fn planning_technologies() -> &'static [Technology] {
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
}

fn unit_profiles(rules: &CivilisationRules) -> BTreeMap<UnitKind, (UnitProfile, [f64; 4])> {
    let catalogue = Catalogue(Some(rules));
    let lines = rules.production_lines();
    catalogue
        .units()
        .map(|row| {
            let kind = row.kind;
            let unit = public_unit(kind);
            let line = public_unit(lines[kind as usize]);
            let stats = row.combat;
            let profile = UnitProfile::from_combat(line, row.class, public_age(row.age), stats);
            let mut mask = 0;
            let advantage = [
                None,
                Some(sim::Tech::FeudalAge),
                Some(sim::Tech::CastleAge),
                Some(sim::Tech::ImperialAge),
            ]
            .map(|age| {
                mask |= age.map_or(0, sim::Tech::bit);
                if profile.armed {
                    let baseline = sim::UNIT_COMBAT.get(kind as usize).unwrap_or(stats);
                    advantage(rules.passive_combat(kind, mask), *baseline)
                } else {
                    0.0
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
