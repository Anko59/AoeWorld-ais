//! A failed search is useful only while the same ground is still blocked.
use super::*;
use crate::{Mirror, Observation, ResourceObservation};
use aoe_map::{CompactChunk, MapChunkGenerator, SurfaceKind, WaterKind};
use aoe_protocol::{GroundRelic, RelicView};

const AT: TileCoord = TileCoord::new(12, 12);
const HOUSE: BuildingKind = BuildingKind::House;

fn flat() -> CompactChunk {
    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    let mut chunk = generator
        .landscape_chunk_with_cancel(0, 0, &|| false)
        .unwrap();
    chunk.resources.clear();
    chunk.decorations.clear();
    for cell in &mut chunk.tiles {
        cell.terrain.passable = true;
        cell.terrain.game_height_level = 0;
        cell.terrain.surface.corner_game_height_levels = [0; 4];
        cell.terrain.surface.kind = SurfaceKind::Plateau;
        cell.terrain.water = WaterKind::None;
    }
    CompactChunk::encode(&chunk).unwrap()
}

fn window() -> FogState {
    FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(0, 0, 32, 32),
        disabled: false,
        tiles: vec![2; 1024],
        overview: vec![],
    }
}

fn blocked(world: &World) -> bool {
    world.find_build_site(HOUSE, AT, 0, 0, &[]).is_none()
}

#[test]
fn a_failed_wide_search_answers_smaller_ones_with_at_least_the_same_gap() {
    let mut world = started();
    world.insert_land_chunk(&flat()).unwrap();
    world.apply(M::FogState(window()));
    let dock = BuildingKind::Dock;
    let reads = || crate::catalog::CHUNK_LOOKUPS.with(std::cell::Cell::get);
    let before = reads();
    assert_eq!(world.find_build_site(dock, AT, 8, 1, &[]), None);
    let searched = reads();
    assert!(searched > before);
    tick(&mut world, 5, |d| {
        d.units.push(unit(4, ME, UnitKind::Scout))
    });
    let inside = TileCoord::new(14, 14);
    assert_eq!(world.find_build_site(dock, inside, 6, 2, &[AT]), None);
    assert_eq!(reads(), searched);
    assert_eq!(world.find_build_site(dock, AT, 8, 0, &[]), None);
    assert!(reads() > searched);
    assert!(!blocked(&world));
    assert_eq!(world.find_build_site(HOUSE, AT, 0, 0, &[AT]), None);
    assert!(!blocked(&world), "the caller lifted its own exclusion");
}

#[test]
fn a_download_a_discovery_or_disabling_fog_can_supply_the_missing_tile() {
    let mut world = started();
    let mut view = window();
    view.tiles[12 * 32 + 12] = 0;
    world.apply(M::FogState(view.clone()));
    assert!(blocked(&world));
    world.insert_land_chunk(&flat()).unwrap();
    assert!(blocked(&world));
    let mut known = world.clone();
    let mut clear = world.clone();
    assert!(blocked(&known));
    assert!(blocked(&clear));
    known.apply(M::FogState(window()));
    assert!(!blocked(&known));
    clear.apply(M::FogState(FogState {
        disabled: true,
        tiles: vec![],
        ..window()
    }));
    assert!(!blocked(&clear));
    world.apply(M::FogDelta(view.delta_to(&window()).unwrap()));
    assert!(!blocked(&world));
    let mut missing = started();
    missing.apply(M::FogState(window()));
    assert!(blocked(&missing));
    missing.insert_land_chunk(&flat()).unwrap();
    assert!(!blocked(&missing));
}

#[test]
fn moving_or_losing_an_obstacle_can_release_a_site_in_a_held_view() {
    let mut world = started();
    world.insert_land_chunk(&flat()).unwrap();
    world.apply(M::FogState(window()));
    let mut house = building(44, FOE, ConstructionState::Complete);
    house.footprint = TileRect::from_xywh(12, 12, 2, 2);
    tick(&mut world, 2, |d| d.buildings.push(house.clone()));
    assert!(blocked(&world));
    let snapshot = world.clone();
    assert!(blocked(&snapshot));
    assert!(world.find_build_site(HOUSE, AT, 5, 0, &[]).is_some());
    tick(&mut world, 3, |d| d.building_removals.push(house.id));
    assert!(!blocked(&world));
    assert!(blocked(&snapshot));
    let relic = RelicView {
        revision: 1,
        ground: vec![GroundRelic {
            id: EntityId(133),
            position: WorldPosition::from_tile_center(AT).unwrap(),
        }],
        ..Default::default()
    };
    world.apply(M::Relics(relic.clone()));
    assert!(blocked(&world));
    world.apply(M::Relics(RelicView {
        revision: 1,
        ..Default::default()
    }));
    assert!(!blocked(&world));
    world.apply(M::Relics(relic));
    assert!(blocked(&world));
    world.asked = 2;
    world.apply(M::ViewMoved {
        revision: 2,
        tick: Tick(4),
        entered: vec![],
        left: vec![],
    });
    assert!(
        !blocked(&world),
        "the old subscription's relic no longer applies"
    );
}

#[test]
fn a_new_building_list_can_release_ground_without_a_fog_change() {
    let mut world = started();
    world.insert_land_chunk(&flat()).unwrap();
    world.apply(M::FogState(window()));
    let mut wall = building(44, FOE, ConstructionState::Complete);
    wall.footprint = TileRect::from_xywh(12, 12, 2, 2);
    tick(&mut world, 2, |d| d.buildings.push(wall));
    assert!(blocked(&world));
    world.apply(M::Snapshot {
        revision: 1,
        tick: Tick(3),
        units: vec![],
        players: vec![player(0, Age::Dark)],
        buildings: vec![],
    });
    assert!(!blocked(&world));
}

#[test]
fn a_new_resource_snapshot_can_free_a_site_without_changing_the_ground() {
    let mut mirror = Mirror::new(&welcome()).unwrap();
    let id = aoe_map::ResourceNode::starting(AT, aoe_map::ResourceKind::Food)
        .unwrap()
        .id;
    mirror.insert_chunk((0, 0), Ok(flat()));
    for n in 1..=2 {
        mirror.observe(Observation {
            tick: Tick(n),
            fog: (n == 1).then(window),
            resources: Some(ResourceObservation::snapshot((n == 1).then_some((id, 100)))),
            ..Default::default()
        });
        assert_eq!(blocked(mirror.world()), n == 1);
    }
}
