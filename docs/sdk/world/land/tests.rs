use super::*;
use std::collections::BTreeSet;

#[test]
fn a_blind_alley_cannot_reopen_tiles_on_the_way_around_a_cliff() {
    // The top two horizontal passages form a loop. The weighted search
    // rushes east around it before it finds the short way south. Only
    // the outer path round the bottom ever reaches the goal.
    let open = |x, y| {
        matches!(
            (x, y),
            (2 | 20, 8..=20) | (2..=20, 20) | (2..=17, 8 | 10) | (17, 9)
        )
    };
    let from = TileCoord::new(2, 8);
    let goal = TileCoord::new(20, 8);
    let mut expanded = BTreeSet::new();
    let path = search_land(from, goal, |at| {
        assert!(expanded.insert((at.x, at.y)), "expanded twice at {at:?}");
        let mut mask = 0;
        for (i, (dx, dy)) in RegionChunk::STEP_OFFSETS.into_iter().enumerate() {
            if (dx == 0 || dy == 0) && open(at.x + dx, at.y + dy) {
                mask |= 1 << i;
            }
        }
        mask
    })
    .unwrap();
    assert_eq!((path.first(), path.last()), (Some(&from), Some(&goal)));
    assert_eq!(path.len(), 43);
    assert!(path.iter().all(|t| open(t.x, t.y)));
    assert!(path.windows(2).all(|pair| distance(pair[0], pair[1]) == 10));
}

/// Check every directed step against the original per-tile queries, including
/// the halo where neighbours are in another chunk or outside the map.
fn compare_steps(world: &World, ground: &dyn aoe_map::RegionGround) {
    use aoe_map::RegionTile::Blocked;
    let mut regions = Regions::new(world.width, world.height, LandBucket::Large);
    for y in 0..world.height {
        for x in 0..world.width {
            let from = TileCoord::new(x, y);
            let mut expected = 0;
            if ground.tile(from) != Blocked {
                for (i, (dx, dy)) in RegionChunk::STEP_OFFSETS.into_iter().enumerate() {
                    let to = TileCoord::new(x + dx, y + dy);
                    if ground.tile(to) != Blocked
                        && ground.edge_clear(from, to)
                        && (dx == 0 || dy == 0 || ground.diagonal_override(from, to) == Some(true))
                    {
                        expected |= 1 << i;
                    }
                }
            }
            assert_eq!(regions.sparse_steps(ground, from), expected, "{from:?}");
        }
    }
}

fn compare_walk(world: &World) {
    use crate::catalog::CHUNK_LOOKUPS;
    use aoe_map::RegionGround;
    let mut walk = ground::WalkGround::default();
    CHUNK_LOOKUPS.with(|n| n.set(0));
    for y in [27, 34, 27, 34] {
        for x in 30..34 {
            // Away from the decks, the four chunks need just eight reads.
            let _ = walk.step(world, TileCoord::new(x, y), TileCoord::new(x + 1, y));
        }
    }
    let reads = CHUNK_LOOKUPS.with(|n| n.get());
    assert!(reads <= 8, "{reads} reads across a corner");
    for y in 0..world.height {
        for x in 0..world.width {
            let from = TileCoord::new(x, y);
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let to = TileCoord::new(x + dx, y + dy);
                let expected = if !world.in_bounds(to) || world.known_blocked(to) {
                    Some(false)
                } else if world.land_known(to) {
                    Some(KnownLand(world).edge_clear(from, to))
                } else {
                    None
                };
                assert_eq!(walk.step(world, from, to), expected, "{from:?} → {to:?}");
            }
        }
    }
}

#[test]
fn build_site_ground_reads_each_chunk_once_and_preserves_partial_knowledge() {
    use crate::catalog::CHUNK_LOOKUPS;
    use aoe_core::{BridgeSpan, EntityId, Tick};
    use aoe_map::{CompactChunk, MapChunkGenerator};
    use aoe_protocol::{FogState, GameplayServerMessage as Message, ResumeToken};
    let mut world = World::from_welcome(&Message::Welcome {
        version: 3,
        world_id: 1,
        map_content_hash: Some([7; 32]),
        map_metadata: None,
        width_tiles: 45,
        height_tiles: 35,
        coordinate_precision: 1024,
        tick_hz: 10,
        primary_unit_id: EntityId(1),
        resume_token: ResumeToken([1; 24]),
    })
    .unwrap();
    let generator = MapChunkGenerator::new([7; 32], 0, 128);
    // Leave the bottom chunks unloaded, even where the fog says explored.
    for x in 0..2 {
        let chunk = generator
            .landscape_chunk_with_cancel(x, 0, &|| false)
            .unwrap();
        world
            .insert_land_chunk(&CompactChunk::encode(&chunk).unwrap())
            .unwrap();
    }
    for (from, to) in [((29, 8), (34, 8)), ((28, 27), (34, 33))] {
        let span = BridgeSpan::new(TileCoord::new(from.0, from.1), TileCoord::new(to.0, to.1));
        world.bridges.add_bridge(span.unwrap()).unwrap();
    }
    for disabled in [false, true] {
        world.apply(Message::FogState(FogState {
            revision: 1,
            tick: Tick(1),
            region: TileRect::from_xywh(0, 0, 45, 35),
            disabled,
            tiles: (0..45 * 35).map(|i| u8::from(i % 7 != 0)).collect(),
            overview: Vec::new(),
        }));
        let mut regions = Regions::new(world.width, world.height, LandBucket::Large);
        CHUNK_LOOKUPS.with(|n| n.set(0));
        regions.sparse_steps(&MaybeLand(&world), TileCoord::new(31, 31));
        let reads = CHUNK_LOOKUPS.with(|n| n.get());
        assert!(reads <= 18, "{reads} reads for one chunk and its halo");
        compare_steps(&world, &MaybeLand(&world));
        compare_steps(&world, &KnownLand(&world));
        compare_walk(&world);
    }
}
