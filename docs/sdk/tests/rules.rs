use crate::{Age, BuildingKind, rules};

#[test]
fn a_missing_upgrade_does_not_remove_the_trainable_base_unit() {
    use crate::{Tech, UnitKind};
    use aoe_simulation::civilisation::CivilisationRules;

    let mut native = CivilisationRules::new(1);
    native.set_unit_available(aoe_simulation::UnitKind::Crossbowman, false);
    native.set_tech_available(aoe_simulation::Tech::Crossbowman, false);
    let civ = rules::Civilisation::from_rules(native);
    let options = civ.training_options(
        BuildingKind::ArcheryRange,
        Age::Castle,
        &[Tech::Crossbowman],
    );
    assert!(options.contains(&UnitKind::Archer));
    assert!(!options.contains(&UnitKind::Crossbowman));
    assert!(
        !civ.technologies()
            .iter()
            .any(|row| row.tech == Tech::Crossbowman)
    );
}

#[test]
fn seated_prices_follow_researched_native_recipes() {
    use crate::{Tech, UnitKind};
    use aoe_core::ResourceKind;
    use aoe_simulation::{
        self as sim,
        civilisation::{CivilisationRules, NativePriceEffect, NativeStatChange, PriceTarget},
    };

    let mut native = CivilisationRules::new(1);
    let price = |resource, change| {
        vec![NativePriceEffect {
            tech: sim::Tech::CastleAge,
            resource,
            change,
        }]
    };
    native.set_price_effects(
        PriceTarget::Unit(sim::UnitKind::Archer),
        price(Some(ResourceKind::Gold), NativeStatChange::Set(2_000)),
    );
    native.set_price_effects(
        PriceTarget::Building(sim::BuildingKind::House),
        price(None, NativeStatChange::Multiply(5_000)),
    );
    let civ = rules::Civilisation::from_rules(native);
    assert_eq!(
        civ.unit_cost(UnitKind::Archer, &[]),
        rules::unit_cost(UnitKind::Archer)
    );
    assert_eq!(civ.unit_cost(UnitKind::Archer, &[Tech::CastleAge]).gold, 20);
    assert_eq!(
        civ.building_cost(BuildingKind::House, &[Tech::CastleAge])
            .wood,
        13
    );
}

#[test]
fn seated_research_prices_use_completed_ages() {
    use crate::Tech;
    use aoe_simulation::civilisation::CivilisationRules;

    let mut native = CivilisationRules::new(1);
    native.set_research_cost_factors([10_000, 9_500, 9_000, 8_500]);
    let civ = rules::Civilisation::from_rules(native);
    assert_eq!(civ.tech_cost(Tech::Loom, &[]), rules::tech_cost(Tech::Loom));
    let researched = [Tech::FeudalAge, Tech::CastleAge];
    assert_eq!(civ.tech_cost(Tech::Loom, &researched).gold, 45);
    assert_eq!(
        civ.tech_cost(Tech::ImperialAge, &researched),
        rules::tech_cost(Tech::ImperialAge)
    );
}

#[test]
fn tournament_imported_class_bonus_matches_native_damage() {
    use aoe_simulation::civilisation::{CivilisationRules, NativeDamage};
    let mut rules = CivilisationRules::new(1);
    let kind = aoe_simulation::UnitKind::from_imported_land(0).unwrap();
    let attack = NativeDamage {
        attacks: vec![(8, 11)],
        ..Default::default()
    };
    let armour = NativeDamage {
        armours: vec![(8, 6)],
        ..Default::default()
    };
    let expected = attack.damage_against(&armour);
    rules.set_unit_damage(kind, attack);
    rules.set_unit_damage(aoe_simulation::UnitKind::Knight, armour);
    let civ = rules::Civilisation::from_rules(rules);
    let imported = crate::UnitKind::CODES[kind as usize];
    assert_eq!(
        civ.unit_counter_bonus(imported, crate::UnitKind::Knight),
        expected
    );
}
