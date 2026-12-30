use super::*;

#[test]
fn prepared_ground_and_nodes_equal_the_public_wire_including_partial_edges() {
    let terrain = aoe_map::MapChunkGenerator::new([7; 32], 11, 77);
    let side = 3;
    let mut bytes = Vec::new();
    let mut records = Vec::new();
    for y in 0..side {
        for x in 0..side {
            let chunk = terrain
                .prepare_static_navigation_chunk(x, y, &|| false)
                .unwrap();
            let start = bytes.len();
            bytes.extend(chunk.encode().unwrap());
            records.push(start..bytes.len());
        }
    }
    let snapshot =
        aoe_map::NavigationSnapshot::from_storage(side, Arc::new(bytes), records, &|| false)
            .unwrap();
    let mut resources = 0;
    for y in 0..side {
        for x in 0..side {
            let scene = terrain
                .landscape_chunk_with_cancel(x, y, &|| false)
                .unwrap();
            resources += scene.resources.len();
            let wire = CompactChunk::encode(&scene).unwrap();
            let expected = TerrainObservation::from_landscape(&wire.decode().unwrap());
            let actual = TerrainObservation::from_snapshot(&snapshot, (x, y)).unwrap();
            assert_eq!(actual, expected, "chunk ({x}, {y})");
        }
    }
    assert!(resources > 0);
    assert!(TerrainObservation::from_snapshot(&snapshot, (side, 0)).is_none());
}
