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

#[test]
fn discovery_rebuilds_only_chunks_whose_ground_reads_the_new_tiles() {
    use aoe_core::{EntityId, Tick};
    use aoe_protocol::{FogState, GameplayServerMessage as M, ResumeToken};
    let mut world = World::from_welcome(&M::Welcome {
        version: 3,
        world_id: 7,
        map_content_hash: Some([1; 32]),
        map_metadata: None,
        width_tiles: 96,
        height_tiles: 96,
        coordinate_precision: 1024,
        tick_hz: 10,
        primary_unit_id: EntityId(1),
        resume_token: ResumeToken([1; 24]),
    })
    .unwrap();
    world.subscription = 1;
    let mut fog = FogState {
        revision: 1,
        tick: Tick(1),
        disabled: false,
        region: TileRect::from_xywh(29, 31, 40, 36),
        tiles: vec![0; 40 * 36],
        overview: vec![],
    };
    let edits = |world: &World| world.with_land(|land| land.regions.stats().edited_chunks);
    let mut count = edits(&world);
    for (x, y, extra) in [
        (52, 43, 1),
        (32, 47, 2),
        (63, 57, 2),
        (46, 32, 2),
        (48, 63, 2),
        (63, 63, 4),
        (32, 32, 4),
        (32, 32, 0),
    ] {
        let cell = ((y - 31) * 40 + x - 29) as usize;
        fog.tiles[cell] = if fog.tiles[cell] == 0 { 2 } else { 1 };
        world.apply(M::FogState(fog.clone()));
        count += extra;
        assert_eq!(edits(&world), count, "({x},{y})");
    }
}
