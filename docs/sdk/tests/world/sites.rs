//! A failed search is useful only while the same ground is still blocked.
use super::*;

use aoe_map::{CompactChunk, MapChunkGenerator, SurfaceKind, WaterKind};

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
