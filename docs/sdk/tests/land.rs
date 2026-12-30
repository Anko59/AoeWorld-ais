use super::*;
use aoe_map::{CompactChunk, MapChunkGenerator, SurfaceKind, WaterKind};

#[test]
fn bridge_observations_connect_known_land_and_removal_disconnects_it() {
    let mut world = river_world(false, true);
    let channel = TileCoord::new(16, 8);
    assert!(world.known_water(channel));
    let (from, to) = (TileCoord::new(8, 8), TileCoord::new(24, 8));
    assert!(!world.land_reachable(from, to));
    assert!(world.land_route(from, to).is_none());
    let mut bridge = building(10, ME, ConstructionState::Complete);
    bridge.kind = BuildingKind::Bridge;
    bridge.footprint = TileRect::from_xywh(15, 8, 3, 1);
    bridge.bridge_span = aoe_core::BridgeSpan::new(TileCoord::new(15, 8), TileCoord::new(17, 8));
    world.apply(M::Tick {
        revision: 1,
        tick: Tick(2),
        changed_units: vec![],
        removals: vec![],
        changed_players: vec![],
        changed_buildings: vec![bridge],
        building_removals: vec![],
    });
    assert_eq!(world.passable(TileCoord::new(16, 8)), Some(true));
    assert!(!world.known_water(channel));
    assert!(world.land_reachable(from, to));
    assert_eq!(world.land_frontier(from, to), Some(to));
    let route = world.land_route(from, to).unwrap();
    assert!(route.contains(&TileCoord::new(16, 8)));
    for edge in route.windows(2) {
        if edge.contains(&TileCoord::new(16, 8)) {
            assert_eq!(edge[0].y, edge[1].y, "no lateral entry on the deck");
        }
    }
    world.apply(M::Tick {
        revision: 1,
        tick: Tick(3),
        changed_units: vec![],
        removals: vec![],
        changed_players: vec![],
        changed_buildings: vec![],
        building_removals: vec![EntityId(10)],
    });
    assert!(world.known_water(channel));
    assert!(!world.land_reachable(from, to));
    assert!(world.land_route(from, to).is_none());
    assert_eq!(world.land_frontier(from, to), Some(TileCoord::new(15, 8)));
}

fn river_world(gap: bool, explored: bool) -> World {
    river_kind_world(gap, explored, WaterKind::River)
}

fn river_kind_world(gap: bool, explored: bool, water: WaterKind) -> World {
    let mut world = started();
    world.map_hash = Some([0; 32]);
    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    let mut chunk = generator
        .landscape_chunk_with_cancel(0, 0, &|| false)
        .unwrap();
    chunk.resources.clear();
    chunk.decorations.clear();
    for sample in &mut chunk.tiles {
        let river = sample.tile.x == 16 && !(gap && sample.tile.y == 27);
        sample.terrain.passable = !river;
        sample.terrain.game_height_level = 0;
        sample.terrain.surface.corner_game_height_levels = [0; 4];
        sample.terrain.surface.kind = SurfaceKind::Plateau;
        sample.terrain.water = if river { water } else { WaterKind::None };
    }
    world
        .insert_land_chunk(&CompactChunk::encode(&chunk).unwrap())
        .unwrap();
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(0, 0, 32, 32),
        disabled: false,
        tiles: (0..1024)
            .map(|index| u8::from(explored || index % 32 < 16) * 2)
            .collect(),
        overview: Vec::new(),
    }));
    world
}

#[test]
fn loaded_but_unexplored_ground_does_not_prove_connectivity() {
    let world = river_world(true, false);
    assert!(
        world
            .land_route(TileCoord::new(8, 8), TileCoord::new(24, 8))
            .is_none()
    );
    let next = world
        .land_frontier(TileCoord::new(8, 8), TileCoord::new(24, 8))
        .unwrap();
    assert!(next.x < 16, "stay on the explored bank: {next:?}");
}

#[test]
fn newly_explored_ford_updates_routes_and_frontiers_without_changing_old_snapshots() {
    let mut world = river_world(true, false);
    let from = TileCoord::new(8, 8);
    let to = TileCoord::new(24, 8);
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(2),
        region: TileRect::from_xywh(17, 0, 15, 32),
        disabled: false,
        tiles: vec![1; 15 * 32],
        overview: vec![],
    }));
    assert!(world.land_known(to), "both banks are known");
    assert!(!world.land_reachable(from, to));
    let bank = world.land_frontier(from, to).unwrap();
    assert_eq!(bank, TileCoord::new(15, 8));
    let old = world.clone();

    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(3),
        region: TileRect::from_xywh(16, 27, 1, 1),
        disabled: false,
        tiles: vec![1],
        // The exact tiles changed even though their overview was unchanged.
        overview: vec![],
    }));

    assert!(world.land_reachable(from, to));
    assert_eq!(world.land_frontier(from, to), Some(to));
    let route = world.land_route(from, to).unwrap();
    assert!(route.contains(&TileCoord::new(16, 27)));
    assert!(!old.land_reachable(from, to));
    assert_eq!(old.land_frontier(from, to), Some(bank));

    let revision = world.land_revision();
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(4),
        region: TileRect::from_xywh(16, 27, 1, 1),
        disabled: false,
        tiles: vec![2],
        overview: vec![],
    }));
    assert_eq!(world.land_revision(), revision);
    assert!(world.land_reachable(from, to));
}

#[test]
fn explored_chunks_join_when_terrain_arrives_and_keep_exact_fog_at_the_seam() {
    let mut world = river_world(true, true);
    let from = TileCoord::new(30, 8);
    let to = TileCoord::new(33, 8);
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(2),
        region: TileRect::from_xywh(32, 0, 32, 32),
        disabled: false,
        tiles: (0..1024).map(|i| u8::from(i / 32 == 8)).collect(),
        overview: vec![],
    }));
    assert!(!world.land_reachable(from, to));
    assert_eq!(world.land_frontier(from, to), Some(TileCoord::new(31, 8)));

    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    let mut chunk = generator
        .landscape_chunk_with_cancel(1, 0, &|| false)
        .unwrap();
    for sample in &mut chunk.tiles {
        sample.terrain.passable = true;
        sample.terrain.game_height_level = 0;
        sample.terrain.surface.corner_game_height_levels = [0; 4];
        sample.terrain.surface.kind = SurfaceKind::Plateau;
        sample.terrain.water = WaterKind::None;
    }
    world
        .insert_land_chunk(&CompactChunk::encode(&chunk).unwrap())
        .unwrap();
    assert!(world.land_reachable(from, to));
    assert_eq!(world.land_frontier(from, to), Some(to));
    assert!(!world.land_reachable(from, TileCoord::new(33, 9)));
}

#[test]
fn diagonal_steps_do_not_cut_a_river_corner() {
    let world = river_world(false, true);
    assert!(
        world
            .land_route(TileCoord::new(15, 8), TileCoord::new(17, 9))
            .is_none()
    );
}

fn remembered_flat_land() -> World {
    let mut world = started();
    world.width = 16_000;
    world.height = 16_000;
    world.map_hash = Some([0; 32]);
    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    let mut chunk = generator
        .landscape_chunk_with_cancel(0, 0, &|| false)
        .unwrap();
    chunk.resources.clear();
    chunk.decorations.clear();
    for sample in &mut chunk.tiles {
        sample.terrain.passable = true;
        sample.terrain.game_height_level = 0;
        sample.terrain.surface.corner_game_height_levels = [0; 4];
        sample.terrain.surface.kind = SurfaceKind::Plateau;
        sample.terrain.water = WaterKind::None;
    }
    world
        .insert_land_chunk(&CompactChunk::encode(&chunk).unwrap())
        .unwrap();
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(0, 0, 32, 32),
        disabled: false,
        tiles: (0..1024)
            .map(|index| {
                u8::from((8..=12).contains(&(index % 32)) && (8..=12).contains(&(index / 32))) * 2
            })
            .collect(),
        // At this map size, both (10, 10) and the unseen (31, 10) share pixel 0.
        overview: vec![(0, 2)],
    }));
    world.subscription = 2;
    world.apply(M::FogState(FogState {
        revision: 2,
        tick: Tick(2),
        region: TileRect::from_xywh(100, 100, 1, 1),
        disabled: false,
        tiles: vec![0],
        overview: Vec::new(),
    }));
    world
}

#[test]
fn remembered_overview_pixels_do_not_prove_a_land_route() {
    let world = remembered_flat_land();
    let unseen = TileCoord::new(31, 10);
    assert_eq!(world.visibility(unseen), Visibility::Explored);
    assert!(!world.fog().explored_exactly(unseen));
    assert!(!world.land_known(unseen));
    assert!(world.land_route(TileCoord::new(10, 10), unseen).is_none());
}

#[test]
fn build_sites_require_exact_exploration_and_remember_it_after_the_window_moves() {
    let mut world = started();
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(100, 100, 2, 2),
        disabled: false,
        tiles: vec![0, 2, 0, 1],
        overview: vec![(128 * 256 + 128, 1)],
    }));
    assert!(world.fog().explored_exactly(TileCoord::new(101, 100)));
    assert!(!world.fog().explored_exactly(TileCoord::new(100, 100)));
    assert!(!world.fog().explored_exactly(TileCoord::new(100, 101)));
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(2),
        region: TileRect::from_xywh(0, 0, 2, 2),
        disabled: false,
        tiles: vec![0; 4],
        overview: vec![],
    }));
    assert_eq!(
        world.visibility(TileCoord::new(100, 100)),
        Visibility::Explored
    );
    assert!(!world.fog().explored_exactly(TileCoord::new(100, 100)));
    assert!(world.fog().explored_exactly(TileCoord::new(101, 100)));
    assert!(!world.fog().explored_exactly(TileCoord::new(100, 101)));
}
