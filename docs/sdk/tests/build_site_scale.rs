use super::*;
use aoe_map::{CompactChunk, MapChunkGenerator, SurfaceKind, WaterKind};
use std::sync::Arc;

const CHUNKS: i32 = 6;
const SIDE: i32 = CHUNKS * 32;

/// A `SIDE` x `SIDE` map: `ground(x, y)` says (passable, water) and
/// `explored(x, y)` whether the fog knows the tile.
pub(super) fn map(
    ground: impl Fn(i32, i32) -> (bool, bool),
    explored: impl Fn(i32, i32) -> bool,
) -> World {
    let mut world = started();
    world.map_hash = Some([0; 32]);
    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    for cy in 0..CHUNKS {
        for cx in 0..CHUNKS {
            let mut chunk = generator
                .landscape_chunk_with_cancel(cx, cy, &|| false)
                .unwrap();
            chunk.resources.clear();
            chunk.decorations.clear();
            for sample in &mut chunk.tiles {
                let (passable, water) = ground(sample.tile.x, sample.tile.y);
                sample.terrain.passable = passable;
                sample.terrain.game_height_level = 0;
                sample.terrain.surface.corner_game_height_levels = [0; 4];
                sample.terrain.surface.kind = SurfaceKind::Plateau;
                sample.terrain.water = if water {
                    WaterKind::Lake
                } else {
                    WaterKind::None
                };
            }
            Arc::make_mut(&mut world.catalog)
                .insert(&CompactChunk::encode(&chunk).unwrap())
                .unwrap();
        }
    }
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(0, 0, SIDE, SIDE),
        disabled: false,
        tiles: (0..SIDE * SIDE)
            .map(|i| u8::from(explored(i % SIDE, i / SIDE)) * 2)
            .collect(),
        overview: Vec::new(),
    }));
    world
}

fn overlaps(a: TileRect, b: TileRect) -> bool {
    a.min.x < b.max.x && a.max.x > b.min.x && a.min.y < b.max.y && a.max.y > b.min.y
}

/// The search as it was: every tile of every candidate asked of the maps.
fn tile_by_tile(
    world: &World,
    kind: BuildingKind,
    near: TileCoord,
    radius: i32,
    gap: i32,
    avoid: &[TileCoord],
) -> Option<TileCoord> {
    let (side, depth) = (kind.side(), kind.depth());
    for r in 0..=radius {
        for dy in -r..=r {
            for dx in -r..=r {
                let origin = TileCoord::new(near.x + dx, near.y + dy);
                if dx.abs().max(dy.abs()) != r || avoid.contains(&origin) {
                    continue;
                }
                let rect = TileRect::from_xywh(origin.x, origin.y, side, depth);
                if rect.min.x < 2
                    || rect.min.y < 2
                    || rect.max.x > world.width - 2
                    || rect.max.y > world.height - 2
                {
                    continue;
                }
                let (mut dry, mut wet, mut ok) = (false, false, true);
                for y in rect.min.y..rect.max.y {
                    for x in rect.min.x..rect.max.x {
                        let tile = TileCoord::new(x, y);
                        if !world.fog.explored_exactly(tile) {
                            ok = false;
                        } else if kind == BuildingKind::Dock {
                            match world.catalog.dock_terrain(tile) {
                                Some((land, water)) if land || water => {
                                    dry |= land;
                                    wet |= water;
                                }
                                _ => ok = false,
                            }
                        } else if world.catalog.passable(tile) != Some(true) {
                            ok = false;
                        }
                    }
                }
                // A dock may touch a house; other buildings leave a street.
                let gap = gap.max(i32::from(kind != BuildingKind::Dock));
                let grown = TileRect::new(
                    TileCoord::new(rect.min.x - gap, rect.min.y - gap),
                    TileCoord::new(rect.max.x + gap, rect.max.y + gap),
                );
                if ok
                    && (kind != BuildingKind::Dock || (dry && wet))
                    && !world
                        .buildings
                        .values()
                        .any(|b| overlaps(b.footprint, grown))
                {
                    return Some(origin);
                }
            }
        }
    }
    None
}

fn lookups(run: impl FnOnce()) -> usize {
    let before = crate::catalog::CHUNK_LOOKUPS.with(std::cell::Cell::get);
    run();
    crate::catalog::CHUNK_LOOKUPS.with(std::cell::Cell::get) - before
}

#[test]
fn distant_searches_only_visit_the_explored_island_in_ring_order() {
    let island = TileRect::from_xywh(67, 69, 14, 11);
    let explored = |x, y| island.contains(TileCoord::new(x, y)) && (x != 73 || y < 72);
    let world = map(|x, _| (x < 78, x >= 78), explored);
    let skip = [TileCoord::new(67, 69), TileCoord::new(67, 70)];
    for (x, y) in [(42, 75), (94, 72), (72, 90), (79, 55), (71, 71), (92, 56)] {
        let center = TileCoord::new(x, y);
        for kind in [
            BuildingKind::House,
            BuildingKind::TownCenter,
            BuildingKind::Dock,
        ] {
            let expected = tile_by_tile(&world, kind, center, 32, 0, &skip);
            let n = lookups(|| {
                assert_eq!(
                    world.find_build_site(kind, center, 32, 0, &skip),
                    expected,
                    "{kind:?} from {center:?}"
                );
            });
            assert!(
                n <= 2,
                "{n} fog and ground reads for a single explored chunk"
            );
        }
    }
    assert_eq!(
        lookups(|| assert!(
            world
                .find_build_site(BuildingKind::House, TileCoord::new(9, 9), 40, 0, &[])
                .is_none()
        )),
        0
    );
}

#[test]
fn the_chunk_resolved_search_picks_the_site_the_tile_by_tile_search_picked() {
    // A lake, a rocky strip, a fogged band, and a few buildings across chunk edges.
    let ground = |x: i32, y: i32| {
        let lake = (x - 60).pow(2) + (y - 90).pow(2) < 14 * 14;
        let rock = (x / 3 + y / 5) % 7 == 0 && x > 100;
        (!lake && !rock, lake)
    };
    let explored = |x: i32, y: i32| !((70..77).contains(&x) || ((120..131).contains(&y) && x < 90));
    let mut world = map(ground, explored);
    for (id, (x, y, w)) in [(31, (62, 70, 4)), (32, (96, 100, 3)), (33, (64, 31, 3))] {
        let mut b = building(id, ME, ConstructionState::Complete);
        b.footprint = TileRect::from_xywh(x, y, w, w);
        world.buildings.insert(EntityId(id), b);
    }
    let mut found = 0;
    for kind in [
        BuildingKind::House,
        BuildingKind::Barracks,
        BuildingKind::TownCenter,
        BuildingKind::Dock,
    ] {
        for near in [(66, 80), (96, 96), (34, 34), (126, 126), (3, 3), (190, 190)] {
            for (radius, gap) in [(0, 0), (6, 1), (30, 2)] {
                let near = TileCoord::new(near.0, near.1);
                let refused = [near, TileCoord::new(near.x + 1, near.y)];
                for avoid in [&refused[..0], &refused[..]] {
                    let expected = tile_by_tile(&world, kind, near, radius, gap, avoid);
                    let site = world.find_build_site(kind, near, radius, gap, avoid);
                    assert_eq!(site, expected, "{kind:?} near {near:?} r{radius} gap{gap}");
                    found += usize::from(site.is_some());
                }
            }
        }
    }
    assert!(found > 20, "the layouts must exercise both outcomes");
}

#[test]
fn a_search_resolves_each_chunk_once_not_each_tile() {
    // A dock on all-dry land fails at every candidate after reading its whole
    // footprint: the worst search over a fully explored map.
    let world = map(|_, _| (true, false), |_, _| true);
    let near = TileCoord::new(SIDE / 2, SIDE / 2);
    let mut site = Some(near);
    let n = lookups(|| site = world.find_build_site(BuildingKind::Dock, near, 80, 1, &[]));
    assert_eq!(site, None);
    eprintln!("chunk lookups for one search: {n}");
    // Each of the CHUNKS x CHUNKS chunks is read once for ground and once for fog.
    assert!(n <= (2 * CHUNKS * CHUNKS) as usize, "{n} lookups");
}
