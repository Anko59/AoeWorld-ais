use super::*;
use aoe_map::{
    CompactChunk, LandscapeResource, MapChunkGenerator, ObjectKind, ResourceKind, ResourceNode,
    ResourceVisualFamily, SurfaceKind, WaterKind,
};

/// Two flat, explored chunks side by side (tiles 64-127 by 64-95), with one
/// tree at `tree` and nothing else.
fn flat_with_tree(tree: TileCoord) -> World {
    flat_with_trees(&[(7, tree)])
}

/// The same chunks with a tree of id `id` at each tile.
fn flat_with_trees(trees: &[(u64, TileCoord)]) -> World {
    let mut world = started();
    world.map_hash = Some([0; 32]);
    let generator = MapChunkGenerator::new([0; 32], 0, 200);
    for cx in [2, 3] {
        let mut chunk = generator
            .landscape_chunk_with_cancel(cx, 2, &|| false)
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
        for &(id, tree) in trees.iter().filter(|(_, t)| t.x.div_euclid(32) == cx) {
            chunk.resources.push(LandscapeResource {
                node: ResourceNode {
                    id,
                    tile: tree,
                    kind: ResourceKind::Wood,
                    object: ObjectKind::Tree,
                    initial_amount: 100,
                    visual_variant: 0,
                },
                visual_family: ResourceVisualFamily::Broadleaf,
            });
        }
        world
            .insert_land_chunk(&CompactChunk::encode(&chunk).unwrap())
            .unwrap();
    }
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(64, 64, 64, 32),
        disabled: false,
        tiles: vec![2; 64 * 32],
        overview: Vec::new(),
    }));
    world
}

#[test]
fn explored_resources_match_the_fog_tile_by_tile() {
    // Map ids run row by row, as `aoe_map` makes them.
    let trees: Vec<_> = (64..96)
        .step_by(3)
        .flat_map(|y| (64..128).step_by(5).map(move |x| TileCoord::new(x, y)))
        .map(|t| (((t.y as u64) << 19) | ((t.x as u64) << 1), t))
        .collect();
    let mut world = flat_with_trees(&trees);
    // A later live window across the chunk edge that has not seen half of it.
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(2),
        region: TileRect::from_xywh(90, 70, 12, 12),
        disabled: false,
        tiles: (0..144).map(|i| if i % 12 < 6 { 0 } else { 2 }).collect(),
        overview: Vec::new(),
    }));
    let expected: Vec<u64> = trees
        .iter()
        .filter(|(_, t)| world.visibility(*t) != Visibility::Unexplored)
        .map(|(id, _)| *id)
        .collect();
    let found: Vec<u64> = world.resources(None).iter().map(|n| n.id).collect();
    assert_eq!(found, expected);
    assert!(
        found.len() < trees.len(),
        "the live window hides some trees"
    );
}

/// A grove, a clearing with houses and one cut tree on the two flat chunks:
/// the world, and every rectangle that blocks a site in it.
fn town_in_a_grove() -> (World, Vec<TileRect>) {
    let id = |t: TileCoord| ((t.y as u64) << 19) | ((t.x as u64) << 1);
    let trees: Vec<_> = (64..96)
        .flat_map(|y| (64..128).map(move |x| TileCoord::new(x, y)))
        .filter(|t| (t.x * 7 + t.y * 13) % 11 == 0 && !(84..108).contains(&t.x))
        .map(|t| (id(t), t))
        .collect();
    let mut world = flat_with_trees(&trees);
    let cut = trees[trees.len() / 2];
    world.apply(M::ResourceState(aoe_protocol::ResourceState {
        subscription_revision: 1,
        from_revision: Some(0),
        revision: 1,
        changes: vec![aoe_protocol::ResourceAmount {
            id: cut.0,
            remaining: 0,
        }],
        snapshot_page: None,
    }));
    let mut blocked: Vec<TileRect> = trees
        .iter()
        .filter(|tree| **tree != cut)
        .map(|(_, t)| TileRect::from_xywh(t.x, t.y, 1, 1))
        .collect();
    // One footprint straddles the chunk edge, one leaves the explored chunks.
    for (id, (x, y, w, h)) in [
        (41, (86, 70, 3, 3)),
        (42, (94, 78, 4, 4)),
        (43, (124, 90, 6, 9)),
    ] {
        let mut b = building(id, ME, ConstructionState::Complete);
        b.footprint = TileRect::from_xywh(x, y, w, h);
        blocked.push(b.footprint);
        world.buildings.insert(EntityId(id), b);
    }
    (world, blocked)
}

#[test]
fn the_site_search_blocks_the_sites_a_scan_of_every_obstacle_blocked() {
    let (world, blocked) = town_in_a_grove();
    let overlaps = |a: TileRect, b: TileRect| {
        a.min.x < b.max.x && a.max.x > b.min.x && a.min.y < b.max.y && a.max.y > b.min.y
    };
    // The search as it was: each candidate compared with every obstacle.
    let scan = |kind: BuildingKind, near: TileCoord, radius: i32, gap: i32| {
        for r in 0..=radius {
            for dy in -r..=r {
                for dx in -r..=r {
                    let rect =
                        TileRect::from_xywh(near.x + dx, near.y + dy, kind.side(), kind.depth());
                    // Trees are one tile; a street stays free beside a house.
                    let grown = |other: &TileRect| {
                        let gap = gap.max(i32::from(other.width() > 1));
                        TileRect::new(
                            TileCoord::new(rect.min.x - gap, rect.min.y - gap),
                            TileCoord::new(rect.max.x + gap, rect.max.y + gap),
                        )
                    };
                    // The two chunks are flat and explored; nothing else is known.
                    let known = rect.min.x >= 64 && rect.min.y >= 64 && rect.max.x <= 128;
                    if dx.abs().max(dy.abs()) == r
                        && known
                        && rect.max.y <= 96
                        && !blocked.iter().any(|other| overlaps(*other, grown(other)))
                    {
                        return Some(rect.min);
                    }
                }
            }
        }
        None
    };
    let (mut found, mut refused) = (0, 0);
    for kind in [
        BuildingKind::House,
        BuildingKind::Barracks,
        BuildingKind::TownCenter,
    ] {
        for near in [(70, 70), (88, 72), (96, 80), (126, 92), (64, 64), (110, 95)] {
            for (radius, gap) in [(0, 0), (1, 2), (5, 0), (9, 1), (40, 2), (40, 5)] {
                let near = TileCoord::new(near.0, near.1);
                let site = world.find_build_site(kind, near, radius, gap, &[]);
                assert_eq!(
                    site,
                    scan(kind, near, radius, gap),
                    "{kind:?} near {near:?} r{radius} gap{gap}"
                );
                found += usize::from(site.is_some());
                refused += usize::from(site.is_none());
            }
        }
    }
    assert!(
        found > 20 && refused > 20,
        "{found} found, {refused} refused"
    );
}

#[test]
fn shared_nodes_keep_each_seats_fog_and_depletion_and_return_in_id_order() {
    use std::sync::Arc;
    let mut east = started();
    let mut west = started();
    let area = TileRect::from_xywh(64, 64, 64, 1);
    for cx in [3, 2] {
        let resources = [(98, 1), (64, 3), (96, 2), (65, 4)]
            .into_iter()
            .filter(|(x, _)| x / 32 == cx)
            .map(|(x, id)| LandscapeResource {
                node: ResourceNode {
                    id,
                    tile: TileCoord::new(x, 64),
                    kind: ResourceKind::Food,
                    object: ObjectKind::ShoreFish,
                    initial_amount: 100,
                    visual_variant: 0,
                },
                visual_family: ResourceVisualFamily::Generic,
            })
            .collect();
        let observation = Arc::new(crate::TerrainObservation::from_landscape(
            &aoe_map::LandscapeChunk {
                x: cx,
                y: 2,
                tiles: Vec::new(),
                resources,
                decorations: Vec::new(),
            },
        ));
        east.insert_terrain_observation(observation.clone());
        west.insert_terrain_observation(observation.clone());
        // Loading the same map chunk twice must not duplicate its resources.
        west.insert_terrain_observation(observation);
    }
    for (world, width) in [(&mut east, 64), (&mut west, 32)] {
        world.apply(M::FogState(FogState {
            revision: 1,
            tick: Tick(1),
            region: area,
            disabled: false,
            tiles: (0..64).map(|x| if x < width { 2 } else { 0 }).collect(),
            overview: Vec::new(),
        }));
    }
    east.apply(M::ResourceState(aoe_protocol::ResourceState {
        subscription_revision: 1,
        from_revision: Some(0),
        revision: 1,
        changes: vec![aoe_protocol::ResourceAmount {
            id: 3,
            remaining: 0,
        }],
        snapshot_page: None,
    }));
    for (world, ids) in [(east, vec![1, 2, 4]), (west, vec![3, 4])] {
        let food = world.resources_in(Some(crate::ResourceKind::Food), area);
        assert_eq!(food, world.resources(None));
        assert_eq!(food.iter().map(|n| n.id).collect::<Vec<_>>(), ids);
    }
}

#[test]
fn starting_nodes_follow_snapshot_pages_regrowth_and_each_seats_updates() {
    use aoe_protocol::{ResourceAmount, ResourceState};
    let mut world = flat_with_tree(TileCoord::new(73, 65));
    let berry = |x| {
        ResourceNode::starting(TileCoord::new(x, 65), ResourceKind::Food)
            .unwrap()
            .id
    };
    let left = berry(95);
    let right = berry(97);
    let area = TileRect::from_xywh(64, 64, 32, 32);
    let kind = crate::ResourceKind::Food;
    let food = Some(kind);
    let update = |from_revision, snapshot_page, id, remaining| {
        M::ResourceState(ResourceState {
            subscription_revision: 1,
            from_revision,
            revision: from_revision.unwrap_or(0) + 1,
            changes: vec![ResourceAmount { id, remaining }],
            snapshot_page,
        })
    };
    world.apply(update(None, Some((0, 2)), left, 125));
    world.apply(update(None, Some((1, 2)), right, 100));
    let before = world.clone();
    let center = TileCoord::new(96, 65);
    assert_eq!(world.nearest_resource(kind, center).unwrap().id, left);
    assert_eq!(world.resources_in(food, area).len(), 1);
    world.apply(update(Some(1), None, left, 0));
    assert!(world.resources_in(food, area).is_empty());
    assert_eq!(world.nearest_resource(kind, center).unwrap().id, right);
    world.apply(update(Some(2), None, left, 42));
    let nearby = world.resources_in(food, area);
    assert_eq!(nearby.len(), 1);
    assert_eq!((nearby[0].id, nearby[0].remaining), (left, 42));
    assert_eq!(before.resources_in(food, area)[0].remaining, 125);
    let huge = TileRect::new(
        TileCoord::new(i32::MIN, i32::MIN),
        TileCoord::new(i32::MAX, i32::MAX),
    );
    let all = world.resources_in(None, huge);
    assert_eq!(all, world.resources(None));
    assert_eq!(
        all.iter().map(|n| n.id).collect::<Vec<_>>(),
        [7, left, right]
    );
    world.apply(update(None, None, right, 99));
    assert!(world.resources_in(food, area).is_empty());
    assert_eq!(world.resources(food).len(), 1);
    assert_eq!(before.resources(food).len(), 2);
}

#[test]
fn tournament_walled_in_worker_cannot_reach_a_site() {
    let mut world = flat_with_trees(&[]);
    let from = TileCoord::new(80, 80);
    let to = TileCoord::new(90, 80);
    let mut worker = unit(2, ME, UnitKind::Villager);
    worker.position = WorldPosition::from_tile_center(from).unwrap();
    tick(&mut world, 1, |d| d.units.push(worker));
    assert!(world.land_reachable(from, to));
    assert_eq!(
        world.find_build_site(BuildingKind::House, to, 0, 0, &[]),
        Some(to)
    );
    for (id, (x, y)) in [(79, 80), (81, 80), (80, 79), (80, 81)]
        .into_iter()
        .enumerate()
    {
        let mut wall = building(100 + id as u32, ME, ConstructionState::Complete);
        wall.kind = BuildingKind::PalisadeWall;
        wall.footprint = TileRect::from_xywh(x, y, 1, 1);
        tick(&mut world, 2 + id as u64, |d| d.buildings.push(wall));
    }
    // Army terrain ignores temporary obstacles. The worker's yard is closed.
    assert!(world.land_reachable(from, to));
    assert_eq!(world.closed_grounds(&[from]), vec![vec![from]]);
    assert_eq!(
        world.find_build_site(BuildingKind::House, to, 0, 0, &[]),
        None
    );
}

#[test]
fn a_miss_for_want_of_a_villager_is_retried_once_one_stands_outside() {
    let mut world = flat_with_trees(&[]);
    let (yard, to) = (TileCoord::new(80, 80), TileCoord::new(90, 80));
    let mut worker = unit(2, ME, UnitKind::Villager);
    worker.position = WorldPosition::from_tile_center(yard).unwrap();
    tick(&mut world, 1, |d| d.units.push(worker));
    for (id, (x, y)) in [(79, 80), (81, 80), (80, 79), (80, 81)]
        .into_iter()
        .enumerate()
    {
        let mut wall = building(100 + id as u32, ME, ConstructionState::Complete);
        wall.kind = BuildingKind::PalisadeWall;
        wall.footprint = TileRect::from_xywh(x, y, 1, 1);
        tick(&mut world, 2 + id as u64, |d| d.buildings.push(wall));
    }
    let site = |world: &crate::World| world.find_build_site(BuildingKind::House, to, 0, 0, &[]);
    assert_eq!(site(&world), None);
    let mut outside = unit(3, ME, UnitKind::Villager);
    outside.position = WorldPosition::from_tile_center(TileCoord::new(70, 80)).unwrap();
    tick(&mut world, 6, |d| d.units.push(outside));
    assert_eq!(site(&world), Some(to));
}

/// Whether a House is offered inside a ring round it, away from the village's
/// villager, the ring being water or merely unexplored. A ring, because a band
/// across the explored land would be passed beside it, where nothing is known.
fn offered_inside_a_ring(water: bool) -> bool {
    let beyond = TileCoord::new(96, 96);
    let ring =
        move |x: i32, y: i32| (10..14).contains(&(x - beyond.x).abs().max((y - beyond.y).abs()));
    let world = super::build_site_scale::map(
        |x, y| (!(water && ring(x, y)), water && ring(x, y)),
        |x, y| water || !ring(x, y),
    );
    let near = TileCoord::new(40, 40);
    assert_eq!(
        world.find_build_site(BuildingKind::House, near, 0, 0, &[]),
        Some(near)
    );
    world.find_build_site(BuildingKind::House, beyond, 0, 0, &[]) == Some(beyond)
}

#[test]
fn a_site_cut_off_by_known_water_is_refused() {
    assert!(!offered_inside_a_ring(true));
}

#[test]
fn a_site_cut_off_only_by_unexplored_land_is_offered() {
    assert!(offered_inside_a_ring(false));
}
