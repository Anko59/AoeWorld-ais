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
    wooded(ground, explored, &[])
}

/// The same map with a tree of id `id` at each tile of `trees`.
fn wooded(
    ground: impl Fn(i32, i32) -> (bool, bool),
    explored: impl Fn(i32, i32) -> bool,
    trees: &[(u64, TileCoord)],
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
            let here = |t: &TileCoord| (t.x.div_euclid(32), t.y.div_euclid(32)) == (cx, cy);
            for &(id, tile) in trees.iter().filter(|(_, t)| here(t)) {
                chunk.resources.push(aoe_map::LandscapeResource {
                    node: aoe_map::ResourceNode {
                        id,
                        tile,
                        kind: aoe_map::ResourceKind::Wood,
                        object: aoe_map::ObjectKind::Tree,
                        initial_amount: 100,
                        visual_variant: 0,
                    },
                    visual_family: aoe_map::ResourceVisualFamily::Broadleaf,
                });
            }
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
fn the_searches_of_one_turn_go_on_from_one_walk() {
    let mut world = map(|_, _| (true, false), |_, _| true);
    for id in 0..64 {
        let mut worker = unit(100 + id, ME, UnitKind::Villager);
        let tile = TileCoord::new(8 + 22 * (id as i32 % 8), 8 + 22 * (id as i32 / 8));
        worker.position = WorldPosition::from_tile_center(tile).unwrap();
        tick(&mut world, 1, |d| d.units.push(worker));
    }
    let search = |world: &World, x, y| {
        world.find_build_site(BuildingKind::House, TileCoord::new(x, y), 6, 1, &[])
    };
    assert!(search(&world, 40, 40).is_some());
    let (first, reuses) = world.walked();
    assert!(first > 0);
    assert_eq!(reuses, 0);
    for _ in 0..20 {
        assert!(search(&world, 40, 40).is_some());
    }
    assert_eq!(world.walked(), (first, 20), "no search started afresh");
    for x in (10..180).step_by(10) {
        assert!(search(&world, x, 180 - x).is_some());
    }
    let (walked, reuses) = world.walked();
    assert_eq!(reuses, 37);
    assert!(walked <= (SIDE * SIDE) as usize, "{walked} tiles walked");
}

/// Villagers move, a walled-off corner is explored bit by bit and houses rise
/// in it, over 200 decisions. One house rises beside a villager.
#[test]
fn a_live_game_walks_the_ground_again_only_when_walked_land_changes() {
    let wall = |x: i32, y: i32| {
        ((168..171).contains(&x) && y >= 168) || ((168..171).contains(&y) && x >= 168)
    };
    let corner = |x: i32, y: i32, shown: i32| x >= 176 + shown && y >= 176;
    let mut world = map(
        move |x, y| (!wall(x, y), wall(x, y)),
        move |x, y| !corner(x, y, 0),
    );
    let villager = |id: i32, step: i32| {
        let mut worker = unit(100 + id as u32, ME, UnitKind::Villager);
        let tile = TileCoord::new(8 + 10 * (id % 15) + step, 8 + 12 * (id / 15));
        worker.position = WorldPosition::from_tile_center(tile).unwrap();
        worker
    };
    let house = |id: u32, x: i32, y: i32| {
        let mut house = building(id, ME, ConstructionState::Complete);
        house.footprint = TileRect::from_xywh(x, y, 2, 2);
        house
    };
    let (mut rebuilds, mut most) = (0, 0);
    for decision in 1..=200 {
        tick(&mut world, decision, |d| {
            d.units
                .extend((0..150).map(|id| villager(id, decision as i32 % 2)));
            if decision % 10 == 0 {
                let n = decision as i32 / 10 - 1;
                let (x, y) = (172 + 4 * (n % 4), 172 + 4 * (n / 4));
                d.buildings.push(house(300 + n as u32, x, y));
            }
            if decision == 105 {
                d.buildings.push(house(400, 10, 8));
            }
        });
        if decision % 10 == 5 {
            let shown = decision as i32 / 10;
            world.apply(M::FogState(FogState {
                revision: 1,
                tick: Tick(decision),
                region: TileRect::from_xywh(0, 0, SIDE, SIDE),
                disabled: false,
                tiles: (0..SIDE * SIDE)
                    .map(|i| u8::from(!corner(i % SIDE, i / SIDE, shown)) * 2)
                    .collect(),
                overview: Vec::new(),
            }));
        }
        let near = TileCoord::new(40, 40);
        let site = world.find_build_site(BuildingKind::House, near, 10, 1, &[]);
        assert!(site.is_some(), "decision {decision}");
        let (tiles, reuses) = world.walked();
        if reuses == 0 {
            rebuilds += 1;
            most = most.max(tiles);
        }
    }
    // The first decision, and the house beside a villager.
    assert_eq!(rebuilds, 2, "most tiles in one walk: {most}");
    assert!(most <= 16_384, "{most} tiles in one walk");
}

#[test]
fn newly_revealed_water_changes_the_answer() {
    let beyond = TileCoord::new(96, 96);
    let ring =
        move |x: i32, y: i32| (10..14).contains(&(x - beyond.x).abs().max((y - beyond.y).abs()));
    let mut world = map(
        move |x, y| (!ring(x, y), ring(x, y)),
        move |x, y| !ring(x, y),
    );
    let search = |world: &World| world.find_build_site(BuildingKind::House, beyond, 0, 0, &[]);
    assert_eq!(search(&world), Some(beyond));
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(2),
        region: TileRect::from_xywh(0, 0, SIDE, SIDE),
        disabled: false,
        tiles: vec![2; (SIDE * SIDE) as usize],
        overview: Vec::new(),
    }));
    assert_eq!(search(&world), None);
}

/// A kept walk must answer as one made from nothing does, or a loaded game
/// would play differently from the running one. Over 200 decisions villagers
/// move, hidden land and water come to light, trees are felled and houses and
/// walls go up and come down.
#[test]
fn every_answer_of_the_kept_walk_is_the_answer_of_a_fresh_one() {
    let lake = |x: i32, y: i32| (x - 60).pow(2) + (y - 120).pow(2) < 12 * 12;
    let hidden = |x: i32, y: i32, shown: i32| (x / 12 + y / 12) % 4 == 3 && x >= shown * 5;
    // A wood closed round (100, 100), and a belt running down the map.
    let ring = |x: i32, y: i32| (x - 100).abs().max((y - 100).abs()) == 7;
    let belt = |x: i32, y: i32| x == 140 && y < 150;
    let trees: Vec<_> = (0..SIDE * SIDE)
        .map(|i| (i % SIDE, i / SIDE))
        .filter(|&(x, y)| ring(x, y) || belt(x, y))
        .zip(1000_u64..)
        .map(|((x, y), id)| (id, TileCoord::new(x, y)))
        .collect();
    let mut world = wooded(
        move |x, y| (!lake(x, y), lake(x, y)),
        move |x, y| !hidden(x, y, 0),
        &trees,
    );
    let villager = |id: i32, step: i32| {
        let mut worker = unit(100 + id as u32, ME, UnitKind::Villager);
        // A few stand in the wood's clearing; the rest wander.
        let tile = if id < 4 {
            TileCoord::new(98 + id, 100 + step % 3)
        } else {
            TileCoord::new(8 + 10 * (id % 15) + step % 4, 8 + 12 * (id / 15))
        };
        worker.position = WorldPosition::from_tile_center(tile).unwrap();
        worker
    };
    // Houses and lengths of wall, strewn over the map by their number.
    let raised = |n: u32| {
        let at = |m: u32| 6 + (n * m % 170) as i32;
        let mut building = building(300 + n, ME, ConstructionState::Complete);
        let (width, height) = if n.is_multiple_of(3) {
            (1, 14)
        } else if n % 3 == 1 {
            (14, 1)
        } else {
            (2, 2)
        };
        if n % 3 != 2 {
            building.kind = BuildingKind::PalisadeWall;
        }
        building.footprint = TileRect::from_xywh(at(37), at(59), width, height);
        building
    };
    let (mut found, mut refused) = (0, 0);
    for decision in 1..=200_u64 {
        let n = decision as u32;
        tick(&mut world, decision, |d| {
            d.units
                .extend((0..60).map(|id| villager(id, decision as i32 / 3)));
            if n.is_multiple_of(3) {
                d.buildings.push(raised(n / 3));
            }
            if n.is_multiple_of(7) {
                d.building_removals.push(EntityId(300 + n / 7));
            }
        });
        if n.is_multiple_of(9) {
            // Every third felling takes from the wood round the clearing.
            let changes = (0..3)
                .map(|k| &trees[((n * 13 + k * 101) as usize) % trees.len()])
                .map(|&(id, _)| aoe_protocol::ResourceAmount { id, remaining: 0 })
                .collect();
            world.apply(M::ResourceState(aoe_protocol::ResourceState {
                subscription_revision: 1,
                from_revision: Some(0),
                revision: 1,
                changes,
                snapshot_page: None,
            }));
        }
        if n.is_multiple_of(5) {
            let shown = decision as i32 / 5;
            world.apply(M::FogState(FogState {
                revision: 1,
                tick: Tick(decision),
                region: TileRect::from_xywh(0, 0, SIDE, SIDE),
                disabled: false,
                tiles: (0..SIDE * SIDE)
                    .map(|i| u8::from(!hidden(i % SIDE, i / SIDE, shown)) * 2)
                    .collect(),
                overview: Vec::new(),
            }));
        }
        let turn = (decision as i32 * 23) % 150;
        for (kind, x, y, radius) in [
            (BuildingKind::House, 100, 100, 3),
            (BuildingKind::House, 160, 60, 4),
            (BuildingKind::Barracks, 20 + turn, 170 - turn, 6),
        ] {
            let near = TileCoord::new(x, y);
            let kept = world.find_build_site(kind, near, radius, 1, &[]);
            let mut fresh = world.clone();
            fresh.reset_land_index();
            let scratch = fresh.find_build_site(kind, near, radius, 1, &[]);
            assert_eq!(kept, scratch, "decision {decision}: {kind:?} near {near:?}");
            found += usize::from(kept.is_some());
            refused += usize::from(kept.is_none());
        }
    }
    assert!(found > 0 && refused > 0, "{found} found, {refused} refused");
}
