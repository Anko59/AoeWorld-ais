use crate::{Age, BuildingKind, rules};

#[test]
fn ship_profiles_report_base_weapon_ranges() {
    let galley = rules::unit_profile(crate::UnitKind::Galley);
    let cannon = rules::unit_profile(crate::UnitKind::CannonGalleon);
    assert_eq!((galley.min_range, galley.range), (0, 5));
    assert_eq!((cannon.min_range, cannon.range), (3, 13));
}

#[test]
fn town_center_construction_rules_are_exposed_to_bots() {
    assert!(rules::building_buildable(BuildingKind::TownCenter));
    assert_eq!(
        rules::building_required_age(BuildingKind::TownCenter),
        Age::Castle
    );
    let cost = rules::building_cost(BuildingKind::TownCenter);
    assert_eq!(
        (cost.food, cost.wood, cost.gold, cost.stone),
        (0, 275, 0, 100)
    );
    assert_eq!(rules::building_build_seconds(BuildingKind::TownCenter), 150);
    assert_eq!(rules::building_requires(BuildingKind::TownCenter), None);
}

#[test]
fn road_rules_expose_the_dark_age_route_improvement() {
    use crate::{Age, BuildingKind};
    assert!(crate::rules::building_buildable(BuildingKind::Road));
    assert_eq!(crate::rules::building_cost(BuildingKind::Road).wood, 1);
    assert_eq!(crate::rules::building_build_seconds(BuildingKind::Road), 2);
    assert_eq!(
        crate::rules::building_required_age(BuildingKind::Road),
        Age::Dark
    );
}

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
fn castle_blast_research_names_the_stock_unit_that_benefits() {
    use crate::{Tech, UnitKind};
    use aoe_simulation::{
        self as sim,
        civilisation::{
            CivilisationRules, ImportedResearch, NativeStatChange, NativeUnitEffect,
            NativeUnitStat, ResearchBaseline,
        },
    };

    let mut native = CivilisationRules::new(1);
    let tech = sim::Tech::from_imported_slot(0).unwrap();
    native.add_imported_research(
        tech,
        ImportedResearch {
            native_id: 461,
            name: "Warwolf".into(),
            site: sim::BuildingKind::Castle,
            age: sim::Age::Imperial,
            baseline: ResearchBaseline {
                cost: Default::default(),
                seconds: 40,
                requirement: None,
            },
            upgrades: Vec::new(),
        },
    );
    native.set_stock_unit_effects(
        sim::UnitKind::TrebuchetUnpacked,
        vec![NativeUnitEffect {
            tech,
            stat: NativeUnitStat::BlastRadius,
            change: NativeStatChange::Add(50),
        }],
    );
    let civ = rules::Civilisation::from_rules(native);
    let row = civ
        .technologies()
        .iter()
        .find(|row| row.tech == Tech::from_code(tech as u8).unwrap())
        .unwrap();
    assert_eq!(row.improves, [UnitKind::TrebuchetUnpacked]);
}

#[test]
fn the_remote_catalogue_and_the_default_sdk_share_one_roster() {
    let seat = rules::Catalogue::decode(&[], &[]).unwrap();
    for site in BuildingKind::ALL {
        let training = seat.trainable(site);
        assert_eq!(training, rules::trainable(site));
        for kind in training {
            let (name, _, row) = seat.unit(kind).unwrap();
            assert!(!name.is_empty());
            assert_eq!(row.class, rules::unit_profile(kind).class);
            assert_eq!(seat.unit_cost(kind, &[]), Some(rules::unit_cost(kind)));
        }
        for age in [Age::Dark, Age::Feudal, Age::Castle, Age::Imperial] {
            assert_eq!(
                seat.training_options(site, age, &[]),
                rules::training_options(site, age, &[])
            );
        }
    }
    assert!(rules::Catalogue::decode(&[0; 3], &[]).is_err());
}

/// One row and the whole table say the same about every technology.
#[test]
fn a_single_technology_is_its_row_of_the_table() {
    let table = rules::technologies();
    assert!(!table.is_empty());
    for tech in crate::Tech::ALL {
        let row = table.iter().find(|row| row.tech == tech);
        assert_eq!(rules::technology(tech), row);
    }
    assert_eq!(rules::technologies(), table);
}
