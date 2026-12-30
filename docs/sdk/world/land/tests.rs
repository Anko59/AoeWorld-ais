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
