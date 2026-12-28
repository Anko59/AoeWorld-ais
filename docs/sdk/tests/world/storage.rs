use super::*;

#[test]
fn unaligned_partial_rows_report_only_chunks_with_new_bits() {
    let mut fog = crate::fog::FogMemory::default();
    let mut seen = std::collections::BTreeSet::new();
    for (tick, (left, top)) in [(31, 31), (31, 31), (7, 18), (32, 63), (0, 0)]
        .into_iter()
        .enumerate()
    {
        let region = TileRect::from_xywh(left, top, 67, 45);
        let mut tiles = Vec::new();
        let mut expected = std::collections::BTreeMap::new();
        for y in top..top + 45 {
            for x in left..left + 67 {
                let state = ((x * 7 + y * 31) % 5).min(2) as u8;
                tiles.push(state);
                if state != 0 && seen.insert((x, y)) {
                    let area = expected
                        .entry((x / 32, y / 32))
                        .or_insert(TileRect::from_xywh(x, y, 1, 1));
                    area.min.x = area.min.x.min(x);
                    area.min.y = area.min.y.min(y);
                    area.max.x = area.max.x.max(x + 1);
                    area.max.y = area.max.y.max(y + 1);
                }
            }
        }
        let view = FogState {
            revision: 1,
            tick: Tick(tick as u64),
            region,
            disabled: false,
            tiles,
            overview: vec![],
        };
        assert_eq!(fog.apply(view, (128, 128)), expected);
        for y in 0..128 {
            for x in 0..128 {
                assert_eq!(
                    fog.explored_exactly(TileCoord::new(x, y)),
                    seen.contains(&(x, y))
                );
            }
        }
    }
}

#[test]
fn the_mirror_counts_private_entries_and_remembers_exact_bits_after_the_window_moves() {
    let mut world = World::from_welcome(&welcome()).unwrap();
    let empty = world.mirror_storage_bytes();
    let added = unit(3, ME, UnitKind::Villager);
    world.units.insert(added.id, added);
    assert_eq!(
        world.mirror_storage_bytes() - empty,
        size_of::<EntityId>() + size_of::<GameplayUnitState>()
    );
    assert_eq!(size_of::<crate::fog::Explored>(), 128);
    let fog = std::sync::Arc::make_mut(&mut world.fog);
    let mut view = FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(0, 0, 64, 32),
        disabled: false,
        tiles: vec![0; 2048],
        overview: vec![],
    };
    let lit = [(0, 0), (31, 1), (0, 2), (31, 31), (32, 31), (63, 31)];
    for (x, y) in lit {
        view.tiles[(y * 64 + x) as usize] = 2;
    }
    assert_eq!(fog.apply(view.clone(), (200, 200)).len(), 2);
    assert!(fog.apply(view.clone(), (200, 200)).is_empty());
    view.region = TileRect::from_xywh(0, 32, 64, 32);
    view.tiles.fill(0);
    assert!(fog.apply(view, (200, 200)).is_empty());
    for y in 0..32 {
        for x in 0..64 {
            let at = TileCoord::new(x, y);
            let seen = lit.contains(&(x, y));
            assert_eq!(fog.explored_exactly(at), seen);
            assert_eq!(fog.visibility(at) == Visibility::Explored, seen);
        }
    }
}

#[test]
fn the_plain_building_list_is_compact_and_the_optional_parts_survive_observations() {
    use crate::{Mirror, Observation};
    use aoe_protocol::{
        BuildingUpkeep, GarrisonUnitState, ProductionKind, ProductionState, RallyPoint, RallyTarget,
    };
    let mut mirror = Mirror::new(&welcome()).unwrap();
    let mut farm = building(66, ME, ConstructionState::Complete);
    farm.kind = BuildingKind::Farm;
    farm.flags = 3u8.try_into().unwrap();
    farm.food_remaining = Some(0);
    farm.farm_reseeds = 3;
    farm.upkeep = Some(BuildingUpkeep {
        from: Tick(123),
        price: 37,
    });
    let base = mirror.world().mirror_storage_bytes();
    let observe = |mirror: &mut Mirror, b: GameplayBuildingState, full: bool| {
        mirror.observe(Observation {
            tick: Tick(mirror.world().tick() + 1),
            players: vec![player(0, Age::Dark)],
            buildings: vec![b.clone()],
            buildings_full: full,
            ..Default::default()
        });
        let world = mirror.world();
        assert_eq!(world.building(b.id).unwrap().state, b);
        assert!(world.buildings.get(&b.id).unwrap() == &b);
        assert_eq!(world.my_buildings(None).len(), usize::from(b.player == ME));
        world.mirror_storage_bytes()
    };
    let plain = observe(&mut mirror, farm.clone(), true);
    assert!((plain - base) * 2 < size_of::<GameplayBuildingState>() + size_of::<EntityId>());
    let mut detailed = [(); 5].map(|_| farm.clone());
    detailed[0].garrison.push(GarrisonUnitState {
        id: EntityId(21),
        kind: UnitKind::Villager,
        hp: 12,
        max_hp: 25,
        steward: None,
        vassal: None,
        governor: None,
    });
    detailed[1].production_queue.push(ProductionState {
        id: 11,
        kind: ProductionKind::Unit(UnitKind::Scout),
        progress_ticks: 7,
        total_ticks: 15,
    });
    detailed[2].rally_point = Some(RallyPoint {
        position: WorldPosition::new(2048, 1024),
        target: RallyTarget::Building(EntityId(101)),
    });
    detailed[3].last_hit = Some(HitState {
        tick: Tick(3),
        attacker: EntityId(17),
    });
    detailed[4].bridge_span =
        aoe_core::BridgeSpan::new(TileCoord::new(10, 10), TileCoord::new(30, 30));
    for (i, b) in detailed.into_iter().enumerate() {
        let bytes = observe(&mut mirror, b.clone(), i % 2 == 0);
        assert!(bytes > plain);
        assert_eq!(observe(&mut mirror, b.clone(), i % 2 != 0), bytes);
        let held = mirror.world().clone();
        assert_eq!(observe(&mut mirror, farm.clone(), false), plain);
        assert_eq!(held.building(b.id).unwrap().state, b);
    }
    let mut captured = farm.clone();
    captured.player = FOE;
    observe(&mut mirror, captured, false);
    assert_eq!(mirror.world().buildings.own(), 0);
    observe(&mut mirror, farm.clone(), true);
    assert_eq!(mirror.world().buildings.own(), 1);
    mirror.observe(Observation {
        building_removals: vec![farm.id],
        ..Default::default()
    });
    assert_eq!(mirror.world().mirror_storage_bytes(), base);
    assert_eq!(mirror.world().buildings.own(), 0);
}
