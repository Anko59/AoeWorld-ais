use super::*;
use aoe_map::{CompactChunk, GroundMaterial, MapChunkGenerator, SurfaceKind, WaterKind};
use std::sync::Arc;

fn shoreline(water: WaterKind, ford: bool, explored: bool) -> World {
    let mut world = started();
    world.map_hash = Some([0; 32]);
    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    let mut chunk = generator
        .landscape_chunk_with_cancel(0, 0, &|| false)
        .unwrap();
    chunk.resources.clear();
    chunk.decorations.clear();
    for sample in &mut chunk.tiles {
        let wet = sample.tile.x >= 16;
        sample.terrain.passable = !wet || ford;
        sample.terrain.game_height_level = 0;
        sample.terrain.surface.corner_game_height_levels = [0; 4];
        sample.terrain.surface.kind = SurfaceKind::Plateau;
        sample.terrain.water = if wet { water } else { WaterKind::None };
        sample.terrain.material = if wet && ford {
            GroundMaterial::Ford
        } else {
            GroundMaterial::TemperateGrass
        };
    }
    Arc::make_mut(&mut world.catalog)
        .insert(&CompactChunk::encode(&chunk).unwrap())
        .unwrap();
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(0, 0, 32, 32),
        disabled: false,
        tiles: (0..1024)
            .map(|i| u8::from(explored || i % 32 < 16) * 2)
            .collect(),
        overview: vec![(0, 2)],
    }));
    world
}

#[test]
fn known_water_distinguishes_fords_from_dry_ground_without_reading_through_fog() {
    let river = TileCoord::new(16, 10);
    let hidden = shoreline(WaterKind::River, false, false);
    assert!(!hidden.known_water(river));
    for ford in [false, true] {
        let world = shoreline(WaterKind::River, ford, true);
        assert!(world.known_water(river));
        assert!(!world.known_water(TileCoord::new(15, 10)));
    }
}

#[test]
fn unfinished_docks_already_reserve_water() {
    let mut world = shoreline(WaterKind::River, false, true);
    let mut dock = building(10, ME, ConstructionState::UnderConstruction);
    dock.kind = BuildingKind::Dock;
    dock.footprint = TileRect::from_xywh(14, 8, 3, 3);
    let reserved = dock.footprint;
    world.buildings.insert(dock.id, dock);
    assert_eq!(world.water_obstacles().collect::<Vec<_>>(), [reserved]);
}

#[test]
fn dock_build_sites_accept_explored_river_lake_and_ocean_banks() {
    let bank = TileCoord::new(14, 10);
    for water in [
        WaterKind::River,
        WaterKind::Lake,
        WaterKind::Ocean,
        WaterKind::Shallow,
    ] {
        let world = shoreline(water, false, true);
        assert_eq!(
            world.find_build_site(BuildingKind::Dock, bank, 0, 1, &[]),
            Some(bank),
            "{water:?}"
        );
        assert!(
            world
                .find_build_site(BuildingKind::Barracks, bank, 0, 0, &[])
                .is_none()
        );
    }
}

#[test]
fn dock_build_sites_reject_footprints_entirely_on_land_or_water() {
    let world = shoreline(WaterKind::River, false, true);
    for origin in [TileCoord::new(8, 10), TileCoord::new(20, 10)] {
        assert!(
            world
                .find_build_site(BuildingKind::Dock, origin, 0, 0, &[])
                .is_none()
        );
    }
}

#[test]
fn dock_build_sites_reject_loaded_but_unexplored_banks() {
    let bank = TileCoord::new(14, 10);
    for (ford, explored) in [(false, false), (true, false)] {
        let world = shoreline(WaterKind::River, ford, explored);
        assert!(
            world
                .find_build_site(BuildingKind::Dock, bank, 0, 0, &[])
                .is_none()
        );
    }
}

#[test]
fn dock_build_sites_accept_explored_wadeable_marsh_banks() {
    let bank = TileCoord::new(14, 10);
    let world = shoreline(WaterKind::River, true, true);
    assert_eq!(
        world.find_build_site(BuildingKind::Dock, bank, 0, 0, &[]),
        Some(bank)
    );
}

#[test]
fn a_build_site_in_the_avoid_list_is_skipped_for_the_next_nearest() {
    let bank = TileCoord::new(14, 10);
    let world = shoreline(WaterKind::River, false, true);
    assert_eq!(
        world.find_build_site(BuildingKind::Dock, bank, 3, 0, &[]),
        Some(bank)
    );
    let next = world
        .find_build_site(BuildingKind::Dock, bank, 3, 0, &[bank])
        .expect("another bank tile within three tiles");
    assert_ne!(next, bank);
    assert!(next.x.abs_diff(bank.x) <= 3 && next.y.abs_diff(bank.y) <= 3);
    assert!(
        world
            .find_build_site(BuildingKind::Dock, bank, 0, 0, &[bank])
            .is_none(),
        "a radius-0 search has nothing else to offer"
    );
}

#[test]
fn diagonal_bridge_reserves_only_the_deck() {
    let mut world = shoreline(WaterKind::River, false, true);
    let span = aoe_core::BridgeSpan::new(TileCoord::new(10, 10), TileCoord::new(30, 30)).unwrap();
    let mut bridge = building(10, ME, ConstructionState::Complete);
    bridge.kind = BuildingKind::Bridge;
    bridge.bridge_span = Some(span);
    bridge.footprint = span.footprint();
    world.buildings.insert(bridge.id, bridge);
    assert!(
        world
            .water_obstacles()
            .any(|r| r.contains(TileCoord::new(20, 20)))
    );
    for y in 26..=36 {
        assert!(
            !world
                .water_obstacles()
                .any(|r| r.contains(TileCoord::new(14, y)))
        );
    }
}

#[test]
fn walls_reserve_ford_tiles() {
    let mut world = shoreline(WaterKind::River, true, true);
    for x in 16..32 {
        let mut wall = building(x as u32, ME, ConstructionState::Complete);
        wall.kind = BuildingKind::PalisadeWall;
        wall.footprint = TileRect::from_xywh(x, 10, 1, 1);
        world.buildings.insert(wall.id, wall);
    }
    for x in 16..32 {
        let tile = TileCoord::new(x, 10);
        assert!(world.known_water(tile));
        assert!(world.water_obstacles().any(|r| r.contains(tile)));
    }
}
