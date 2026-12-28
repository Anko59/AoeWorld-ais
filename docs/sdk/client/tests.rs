use super::*;
use aoe_core::{EntityId, PlayerId, Tick};
use aoe_protocol::{GameplayServerMessage, GameplayUnitState, UnitTask};

fn unit(id: u32, kind: UnitKind, tile: TileCoord) -> GameplayUnitState {
    GameplayUnitState {
        id: EntityId(id),
        player: PlayerId(0),
        position: aoe_core::WorldPosition::from_tile_center(tile).unwrap(),
        moving: false,
        planning: false,
        facing: 0,
        kind,
        task: UnitTask::Idle,
        carried: None,
        gathering: None,
        hp: 30,
        max_hp: 30,
        attack_target: None,
        last_hit: None,
        death_tick: None,
        hunt_target: None,
        death_hunt: None,
        auto_scout: false,
        can_auto_scout: false,
        sergeant: false,
        cargo: 0,
        native_action: None,
        home_castle: None,
        managed_by: None,
        commanded_by: None,
        general: None,
        stance: Default::default(),
    }
}

fn welcome() -> GameplayServerMessage {
    GameplayServerMessage::Welcome {
        version: aoe_protocol::GAMEPLAY_VERSION,
        world_id: 1,
        map_content_hash: None,
        map_metadata: None,
        width_tiles: 900,
        height_tiles: 900,
        coordinate_precision: 1024,
        tick_hz: 20,
        primary_unit_id: EntityId(1),
        resume_token: aoe_protocol::ResumeToken([1; 24]),
    }
}

fn world() -> World {
    let mut world = World::from_welcome(&welcome()).unwrap();
    world.me = Some(PlayerId(0));
    world.units.insert(
        EntityId(1),
        unit(1, UnitKind::Villager, TileCoord::new(100, 100)),
    );
    world
}

#[test]
fn a_capped_follow_window_keeps_the_army_in_sight_instead_of_empty_ground() {
    let mut world = world();
    let front = TileCoord::new(500, 500);
    for id in 2..14 {
        world
            .units
            .insert(EntityId(id), unit(id, UnitKind::Spearman, front));
    }
    // Reinforcements at home do not pull the view halfway back across the map.
    world.units.insert(
        EntityId(14),
        unit(14, UnitKind::Archer, TileCoord::new(100, 100)),
    );
    let region = desired_region(&world, ViewPolicy::default()).unwrap();
    assert!(region.contains(front), "army is outside {region:?}");
    assert!(region.width() <= 128 && region.height() <= 128);
}

#[test]
fn a_remote_scout_or_dead_soldier_does_not_drag_the_economy_view_away() {
    let mut world = world();
    world.units.insert(
        EntityId(2),
        unit(2, UnitKind::Scout, TileCoord::new(500, 500)),
    );
    let mut dead = unit(3, UnitKind::Spearman, TileCoord::new(500, 500));
    dead.hp = 0;
    dead.death_tick = Some(Tick(1));
    world.units.insert(dead.id, dead);
    let region = desired_region(&world, ViewPolicy::default()).unwrap();
    assert!(
        region.contains(TileCoord::new(100, 100)),
        "home is outside {region:?}"
    );
}

/// The window as it was read before: one walk of the units for the box around
/// them, and a second one for the middle of the living army.
fn window_by_two_walks(world: &World, padding: i32, side: i32) -> Option<TileRect> {
    let covered: Vec<TileCoord> = world
        .units
        .values()
        .filter(|u| Some(u.player) == world.me && u.hp > 0 && u.kind != UnitKind::Scout)
        .map(|u| u.position.tile_floor())
        .collect();
    let left = covered.iter().map(|t| t.x).min()?;
    let right = covered.iter().map(|t| t.x).max()?;
    let top = covered.iter().map(|t| t.y).min()?;
    let bottom = covered.iter().map(|t| t.y).max()?;
    let wide = right - left + 1 + 2 * padding;
    let high = bottom - top + 1 + 2 * padding;
    let mut center = ((left + right) / 2, (top + bottom) / 2);
    let army: Vec<TileCoord> = world
        .my_units(None)
        .iter()
        .filter(|u| u.is_military())
        .map(|u| u.tile())
        .collect();
    if (wide > side || high > side) && !army.is_empty() {
        let count = army.len() as i32;
        center = (
            army.iter().map(|t| t.x).sum::<i32>() / count,
            army.iter().map(|t| t.y).sum::<i32>() / count,
        );
    }
    let (width, height) = (wide.min(side), high.min(side));
    let (x, y) = (center.0 - width / 2, center.1 - height / 2);
    let window = TileRect::from_xywh(x, y, width, height);
    Some(window.clamp(world.width, world.height))
}

#[test]
fn one_walk_finds_the_window_with_dying_and_foreign_soldiers_about() {
    // A fixed sequence: the cases must not change between runs.
    let mut state = 5_u64;
    let mut roll = |sides: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % sides
    };
    let kinds = [
        UnitKind::Villager,
        UnitKind::Scout,
        UnitKind::Spearman,
        UnitKind::Steward,
    ];
    let (mut full, mut empty) = (0, 0);
    for case in 0..400 {
        let mut world = world();
        world.units.clear();
        let spread = [20, 90, 800][roll(3) as usize];
        for id in 0..roll(10) as u32 {
            let tile = TileCoord::new(50 + roll(spread) as i32, 50 + roll(spread) as i32);
            let mut man = unit(id, kinds[roll(4) as usize], tile);
            match roll(6) {
                0 => man.player = PlayerId(1),
                1 => man.task = UnitTask::Dying,
                2 => man.death_tick = Some(Tick(1)),
                3 => man.hp = 0,
                _ => {}
            }
            world.units.insert(man.id, man);
        }
        let expected = window_by_two_walks(&world, 28, 128);
        let window = desired_region(&world, ViewPolicy::default());
        assert_eq!(window, expected, "case {case}: {:?}", world.units);
        full += usize::from(window.is_some_and(|w| w.width() == 128));
        empty += usize::from(window.is_none());
    }
    assert!(full > 40 && empty > 10, "{full} full, {empty} empty");
}

fn amounts(list: &[(u64, u16)]) -> Option<crate::ResourceObservation> {
    Some(crate::ResourceObservation::Changes(
        list.iter()
            .map(|&(id, remaining)| aoe_protocol::ResourceAmount { id, remaining })
            .collect(),
    ))
}

#[test]
fn absorbing_an_older_delta_into_a_newer_one_keeps_the_amounts_partial() {
    use crate::mirror::Observation;
    let mut newer = Observation {
        resources: amounts(&[(2, 5)]),
        ..Default::default()
    };
    let older = Observation {
        resources: amounts(&[(1, 9), (2, 8)]),
        ..Default::default()
    };
    newer.absorb(older);
    assert!(matches!(
        newer.resources,
        Some(crate::ResourceObservation::Changes(_))
    ));
    assert_eq!(newer.resources, amounts(&[(1, 9), (2, 5)]));

    // An older full list still makes the merge a full one.
    let mut newer = Observation {
        resources: amounts(&[(2, 5)]),
        ..Default::default()
    };
    let older = Observation {
        resources: Some(crate::ResourceObservation::snapshot([(1, 9), (2, 8)])),
        ..Default::default()
    };
    newer.absorb(older);
    assert_eq!(
        newer.resources,
        Some(crate::ResourceObservation::snapshot([(1, 9), (2, 5)]))
    );
}

#[test]
fn shared_resource_snapshots_detach_on_private_changes_and_replace_on_fog_return() {
    use crate::{Mirror, Observation, ResourceObservation};
    use std::sync::Arc;
    let shared = Observation {
        resources: Some(ResourceObservation::snapshot([(1, 9), (2, 8)])),
        ..Default::default()
    };
    let mut first = Mirror::new(&welcome()).unwrap();
    let mut other = Mirror::new(&welcome()).unwrap();
    first.observe(shared.clone());
    other.observe(shared.clone());
    assert!(Arc::ptr_eq(&first.world().amounts, &other.world().amounts));
    assert!(Arc::ptr_eq(
        &first.world().starting,
        &other.world().starting
    ));
    first.observe(Observation {
        resources: amounts(&[(2, 0)]),
        ..Default::default()
    });
    assert_eq!(first.world().amounts[&2], 0);
    assert_eq!(other.world().amounts[&2], 8);
    let mut private = Observation {
        resources: Some(ResourceObservation::snapshot([(1, 7)])),
        ..Default::default()
    };
    private.absorb(shared);
    first.observe(private);
    assert_eq!(first.world().amounts.len(), 1);
    assert_eq!(first.world().amounts[&1], 7);
}

#[test]
fn the_direct_crown_view_follows_the_servers_subscription() {
    use crate::{CrownState, DiplomacyView, Mirror, Observation};
    let mut mirror = Mirror::new(&welcome()).unwrap();
    let crown = CrownState::Seated {
        king: EntityId(11),
        capital: EntityId(4),
    };
    mirror.observe(Observation {
        revision: 3,
        diplomacy: Some(DiplomacyView {
            revision: 3,
            crown: Some(crown),
            ..Default::default()
        }),
        ..Default::default()
    });
    let world = mirror.world();
    assert_eq!(world.diplomacy().unwrap().revision, 3);
    assert_eq!(world.king(), Some(crown));
}
