use super::*;
use aoe_map::{CompactChunk, MapChunkGenerator, SurfaceKind, WaterKind};

#[test]
fn downloaded_ground_cells_use_three_bytes() {
    assert_eq!(size_of::<crate::catalog::Ground>(), 3);
}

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

#[test]
fn bridge_site_heuristic_uses_only_explored_water_and_land_banks() {
    let from = TileCoord::new(15, 8);
    let to = TileCoord::new(24, 8);
    let world = river_world(false, true);
    assert_eq!(
        world.find_bridge_site(from, to),
        Some((from, TileCoord::new(17, 8)))
    );
    assert_eq!(
        river_kind_world(false, true, WaterKind::Shallow).find_bridge_site(from, to),
        Some((from, TileCoord::new(17, 8)))
    );
    assert_eq!(river_world(false, false).find_bridge_site(from, to), None);
    assert_eq!(
        world.find_bridge_site(TileCoord::new(i32::MAX, 0), to),
        None
    );
    assert_eq!(
        world.find_bridge_site(from, TileCoord::new(i32::MIN, 0)),
        None
    );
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
fn a_one_tile_river_separates_known_land_components() {
    let world = river_world(false, true);
    assert!(
        world
            .land_route(TileCoord::new(8, 8), TileCoord::new(24, 8))
            .is_none()
    );
    assert!(
        world
            .land_route(TileCoord::new(8, 8), TileCoord::new(8, 24))
            .is_some()
    );
}

#[test]
fn a_known_ford_connects_the_banks_by_a_real_detour() {
    let world = river_world(true, true);
    let route = world
        .land_route(TileCoord::new(8, 8), TileCoord::new(24, 8))
        .unwrap();
    assert!(route.contains(&TileCoord::new(16, 27)));
    assert_eq!(route.first(), Some(&TileCoord::new(8, 8)));
    assert_eq!(route.last(), Some(&TileCoord::new(24, 8)));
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

#[test]
fn a_diagonal_between_height_levels_can_prove_only_one_direction() {
    let mut world = started();
    world.map_hash = Some([0; 32]);
    let from = TileCoord::new(8, 8);
    let to = TileCoord::new(9, 9);
    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    let mut chunk = generator
        .landscape_chunk_with_cancel(0, 0, &|| false)
        .unwrap();
    for sample in &mut chunk.tiles {
        sample.terrain.passable = true;
        sample.terrain.surface.kind = SurfaceKind::Plateau;
        sample.terrain.surface.corner_game_height_levels = [0; 4];
        sample.terrain.game_height_level = if sample.tile == from {
            1
        } else if sample.tile == to {
            2
        } else {
            0
        };
    }
    world
        .insert_land_chunk(&CompactChunk::encode(&chunk).unwrap())
        .unwrap();
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(8, 8, 2, 2),
        disabled: false,
        tiles: vec![2; 4],
        overview: vec![],
    }));
    assert_eq!(world.land_route(from, to), Some(vec![from, to]));
    assert!(!world.land_reachable(to, from));
    assert_eq!(world.land_frontier(to, from), None);
}

#[test]
fn a_cliff_edge_between_open_tiles_is_not_a_land_connection() {
    let mut world = river_world(true, true);
    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    let mut chunk = generator
        .landscape_chunk_with_cancel(0, 0, &|| false)
        .unwrap();
    for sample in &mut chunk.tiles {
        sample.terrain.passable = true;
        sample.terrain.surface.kind = SurfaceKind::Plateau;
        sample.terrain.game_height_level = if sample.tile.x < 16 { 0 } else { 3 };
    }
    world
        .insert_land_chunk(&CompactChunk::encode(&chunk).unwrap())
        .unwrap();
    assert!(
        world
            .land_route(TileCoord::new(8, 8), TileCoord::new(24, 8))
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
fn remembered_land_frontier_stops_at_exact_exploration() {
    let world = remembered_flat_land();
    let frontier = world
        .land_frontier(TileCoord::new(10, 10), TileCoord::new(31, 10))
        .unwrap();
    assert_eq!(frontier, TileCoord::new(12, 10));
    assert!(world.fog().explored_exactly(frontier));
}

#[test]
fn remembered_exact_exploration_still_proves_a_land_route() {
    let world = remembered_flat_land();
    let from = TileCoord::new(10, 10);
    let to = TileCoord::new(12, 10);
    assert!(world.land_known(from));
    let route = world.land_route(from, to).unwrap();
    assert_eq!(route.first(), Some(&from));
    assert_eq!(route.last(), Some(&to));
    assert!(route.iter().all(|tile| world.fog().explored_exactly(*tile)));
}

#[test]
fn known_ground_relics_are_not_build_sites() {
    let mut world = river_world(false, true);
    let origin = TileCoord::new(7, 7);
    let kind = BuildingKind::Monastery;
    assert_eq!(world.find_build_site(kind, origin, 0, 0, &[]), Some(origin));
    world.apply(M::Relics(crate::RelicView {
        revision: 1,
        ground: vec![crate::GroundRelic {
            id: EntityId(50),
            position: WorldPosition::from_tile_center(TileCoord::new(8, 8)).unwrap(),
        }],
        ..crate::RelicView::default()
    }));
    assert_eq!(world.find_build_site(kind, origin, 0, 0, &[]), None);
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

#[test]
fn a_bridge_avoids_a_starting_tree_until_it_is_cut() {
    let mut world = river_world(false, true);
    let from = TileCoord::new(15, 8);
    let to = TileCoord::new(24, 8);
    let bank = TileCoord::new(17, 8);
    let tree = aoe_map::ResourceNode::starting(bank, aoe_map::ResourceKind::Wood).unwrap();
    for (revision, remaining) in [(1, 100), (2, 0)] {
        world.apply(M::ResourceState(aoe_protocol::ResourceState {
            subscription_revision: 1,
            from_revision: Some(revision - 1),
            revision,
            changes: vec![aoe_protocol::ResourceAmount {
                id: tree.id,
                remaining,
            }],
            snapshot_page: None,
        }));
        let site = world.find_bridge_site(from, to).unwrap();
        assert_eq!(site == (from, bank), remaining == 0);
    }
}

#[test]
fn a_warm_route_follows_each_discovery_through_both_edges_of_a_chunk() {
    // All the ground is downloaded. The only known path crosses two
    // seams and a blind spot inside the middle chunk.
    let gaps = [63, 64, 77, 95, 96];
    let mut world = super::build_site_scale::map(
        |_, _| (true, false),
        |x, y| y == 70 && (60..=100).contains(&x) && !gaps.contains(&x),
    );
    let at = |x| TileCoord::new(x, 70);
    let path: Vec<_> = (60..=100).map(at).collect();
    for x in gaps {
        assert!(!world.land_reachable(at(60), at(100)));
        assert_eq!(world.land_frontier(at(60), at(100)), Some(at(x - 1)));
        assert_eq!(
            world.land_route(at(60), at(x - 1)).unwrap(),
            path[..(x - 60) as usize]
        );
        world.apply(M::FogState(FogState {
            revision: 1,
            tick: Tick(x as u64),
            region: TileRect::from_xywh(x, 70, 1, 1),
            disabled: false,
            tiles: vec![2],
            overview: Vec::new(),
        }));
    }
    assert!(world.land_reachable(at(60), at(100)));
    assert_eq!(world.land_route(at(60), at(100)).unwrap(), path);
}
