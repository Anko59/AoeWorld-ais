use super::*;

#[test]
fn finished_terrain_requests_leave_no_request_history() {
    let mut catalog = ResourceCatalog::default();
    for x in 0..256 {
        let wanted = [(x, 0)];
        assert_eq!(catalog.take_wanted(wanted, 1), wanted);
        let chunk = CompactChunk::encode(&LandscapeChunk {
            x,
            y: 0,
            tiles: Vec::new(),
            resources: Vec::new(),
            decorations: Vec::new(),
        })
        .unwrap();
        catalog.insert(&chunk).unwrap();
        assert!(catalog.take_wanted(wanted, 1).is_empty());
    }
    assert_eq!(catalog.loaded_chunks(), 256);
    assert!(catalog.requested.is_empty());
}

#[test]
fn reading_the_same_observation_shares_immutable_ground() {
    let chunk = LandscapeChunk {
        x: 2,
        y: 3,
        tiles: Vec::new(),
        resources: Vec::new(),
        decorations: Vec::new(),
    };
    let observation = Arc::new(TerrainObservation::from_landscape(&chunk));
    let mut first = ResourceCatalog::default();
    let mut second = ResourceCatalog::default();
    first.insert_observation(observation.clone());
    second.insert_observation(observation);
    assert!(Arc::ptr_eq(&first.chunks[&(2, 3)], &second.chunks[&(2, 3)]));
    assert!(std::ptr::eq(
        first.ground_chunk((2, 3)).unwrap(),
        second.ground_chunk((2, 3)).unwrap()
    ));
}

#[test]
fn chunk_ranges_skip_unrelated_columns_and_rows_on_sparse_maps() {
    let chunks = [(0, 0), (1, 0), (1, 1), (1, 6), (2, 1), (3, 0), (100, 2)]
        .into_iter()
        .map(|key| (key, key))
        .collect();
    let inside = |area| chunks_in(&chunks, Some(area)).copied().collect::<Vec<_>>();
    assert_eq!(
        inside(TileRect::from_xywh(32, 32, 33, 32)),
        [(1, 1), (2, 1)]
    );
    assert_eq!(
        inside(TileRect::from_xywh(-32, 0, 8192, 32)),
        [(0, 0), (1, 0), (3, 0)]
    );
    assert!(inside(TileRect::from_xywh(32, 64, 32, -40)).is_empty());
}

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

#[test]
fn probe_terrain_roundtrip() {
    let terrain = TerrainObservation::from_landscape(&LandscapeChunk {
        x: 2,
        y: 1,
        tiles: vec![],
        resources: vec![],
        decorations: vec![],
    });
    let bytes = serde_json::to_vec(&terrain).unwrap();
    assert_eq!(
        serde_json::from_slice::<TerrainObservation>(&bytes).unwrap(),
        terrain
    );
}

#[test]
fn shared_terrain_keeps_every_height_and_flag_and_serializes_in_row_order() {
    fn check(cells: [Ground; 1024]) -> usize {
        let packed = GroundChunk::pack(cells);
        assert!(cells.iter().enumerate().all(|(i, v)| *v == packed[i]));
        let wire = postcard::to_allocvec(&packed).unwrap();
        assert_eq!(wire, postcard::to_allocvec(&cells.as_slice()).unwrap());
        assert_eq!(postcard::from_bytes::<GroundChunk>(&wire).unwrap(), packed);
        packed.storage_bytes()
    }

    assert_eq!(check([Ground::default(); 1024]), 0);
    let mut cells = std::array::from_fn(|i| Ground {
        height: ((i % 7) as i16 - 4).to_le_bytes(),
        flags: (i % 8) as u8,
    });
    assert!(check(cells) < 1280);
    // Two heights with the same low bits must not alias.
    cells[0] = Ground {
        height: i16::MIN.to_le_bytes(),
        flags: 1,
    };
    cells[1] = Ground {
        height: 0i16.to_le_bytes(),
        flags: 1,
    };
    cells[2] = Ground {
        height: i16::MAX.to_le_bytes(),
        flags: 7,
    };
    assert_eq!(check(cells), 3072);
}

#[test]
fn public_resources_share_the_tile_in_the_id_and_serialize_like_their_nodes() {
    fn check(nodes: Vec<Node>) -> usize {
        let bytes = postcard::to_allocvec(&nodes).unwrap();
        let held = nodes::Group::pack(nodes.clone());
        assert!(held.iter().eq(nodes));
        assert_eq!(postcard::to_allocvec(&held).unwrap(), bytes);
        assert_eq!(postcard::from_bytes::<nodes::Group>(&bytes).unwrap(), held);
        held.storage_bytes()
    }

    let mut group = Vec::new();
    for (x, y) in [(0, 0), (1, 1 << 13), (0x3_ffff, 0x3_ffff)] {
        for slot in 0..=1 {
            group.push(Node {
                id: ((y as u64) << 19) | ((x as u64) << 1) | slot,
                tile: TileCoord::new(x, y),
                kind: ResourceKind::Wood,
                initial: u16::MAX,
                blocks_walk: slot != 0,
            });
        }
    }
    assert_eq!(check(group.clone()), group.len() * 8);
    group[0].tile = TileCoord::new(-1, 0);
    assert_eq!(check(group.clone()), group.len() * size_of::<Node>());
    group[0].tile = TileCoord::new(0, 0);
    group[0].id = STARTING_ID_BASE;
    assert_eq!(check(group.clone()), group.len() * size_of::<Node>());
}
