use super::*;

#[test]
fn blocked_origins_match_direct_footprint_overlap_across_word_and_map_edges() {
    let area = TileRect::from_xywh(11, 2, 191, 44);
    let obstacles = [
        TileRect::from_xywh(2, 1, 10, 4),
        TileRect::from_xywh(74, 11, 3, 5),
        TileRect::from_xywh(138, 19, 1, 4),
        TileRect::from_xywh(139, 23, 1, 4),
        TileRect::from_xywh(201, 34, 6, 14),
        TileRect::from_xywh(32, 30, 147, 2),
    ];
    for (width, height) in [(1, 1), (2, 3), (4, 4), (5, 2), (64, 4), (130, 3)] {
        for gap in [-1, 0, 1, 5] {
            let mut blocked = BlockedOrigins::new(area);
            for obstacle in obstacles {
                blocked.obstacle(obstacle, width, height, gap);
            }
            for x in area.min.x..area.max.x {
                for y in area.min.y..area.max.y {
                    let expected = obstacles.iter().any(|other| {
                        (x - gap).max(other.min.x) < (x + width + gap).min(other.max.x)
                            && (y - gap).max(other.min.y) < (y + height + gap).min(other.max.y)
                    });
                    assert_eq!(
                        blocked.contains(TileCoord::new(x, y)),
                        expected,
                        "origin ({x},{y}), {width} x {height}, gap {gap}"
                    );
                }
            }
        }
    }
}
