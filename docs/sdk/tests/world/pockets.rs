//! Closed grounds between buildings and the cheapest way out of one.
use super::*;
use aoe_protocol::ResourceKind;
use std::sync::Arc;

const YARD: TileCoord = TileCoord::new(60, 60);

fn placed(id: u32, player: PlayerId, kind: BuildingKind, rect: [i32; 4]) -> GameplayBuildingState {
    let mut state = building(id, player, ConstructionState::Complete);
    state.kind = kind;
    state.footprint = TileRect::from_xywh(rect[0], rect[1], rect[2], rect[3]);
    state
}

/// A yard of four tiles at (60, 60): a House north of it, a Mill south, a
/// Barracks west and a House of another player east.
fn yard() -> Vec<GameplayBuildingState> {
    vec![
        placed(10, ME, BuildingKind::House, [59, 58, 4, 2]),
        placed(11, ME, BuildingKind::Mill, [59, 62, 4, 2]),
        placed(12, ME, BuildingKind::Barracks, [58, 60, 2, 2]),
        placed(13, FOE, BuildingKind::House, [62, 60, 2, 2]),
    ]
}

fn world(buildings: Vec<GameplayBuildingState>) -> World {
    let mut world = started();
    world.buildings.clear();
    for state in buildings {
        world.buildings.insert(state.id, state);
    }
    world
}

/// The way out of the yard for soldiers worth more than any.
fn out(world: &World, price: &dyn Fn(BuildingKind) -> Option<u32>) -> Option<(EntityId, u32)> {
    let way = world.way_out(&[(YARD, 1_000)], price);
    way.map(|(_, building, cost)| (building, cost))
}

fn price(kind: BuildingKind) -> Option<u32> {
    match kind {
        BuildingKind::House => Some(75),
        BuildingKind::Mill => Some(150),
        BuildingKind::Barracks => Some(225),
        _ => None,
    }
}

#[test]
fn a_yard_between_buildings_is_closed_until_one_of_them_falls() {
    let mut world = world(yard());
    let inside = TileCoord::new(61, 61);
    let outside = TileCoord::new(10, 10);
    let closed = world.closed_grounds(&[inside, outside, YARD]);
    let tiles = [(60, 60), (61, 60), (60, 61), (61, 61)].map(|(x, y)| TileCoord::new(x, y));
    assert_eq!(closed, [tiles.to_vec()]);
    world.buildings.remove(&EntityId(12));
    assert!(world.closed_grounds(&[inside, outside, YARD]).is_empty());
    assert_eq!(out(&world, &price), None, "it is open already");
}

#[test]
fn the_way_out_takes_the_cheapest_own_building_and_no_other_player_s() {
    let world = world(yard());
    assert_eq!(out(&world, &price), Some((EntityId(10), 75)));
    let no_house = |kind| price(kind).filter(|_| kind != BuildingKind::House);
    assert_eq!(out(&world, &no_house), Some((EntityId(11), 150)));
    assert_eq!(out(&world, &|_| None), None);
}

#[test]
fn the_first_place_whose_soldiers_are_worth_the_way_is_opened() {
    // A second yard, shut in by a Castle and three Mills.
    let mut buildings = yard();
    buildings.extend([
        placed(30, ME, BuildingKind::Castle, [79, 78, 4, 2]),
        placed(31, ME, BuildingKind::Mill, [79, 82, 4, 2]),
        placed(32, ME, BuildingKind::Mill, [78, 80, 2, 2]),
        placed(33, ME, BuildingKind::Mill, [82, 80, 2, 2]),
    ]);
    let world = world(buildings);
    let other = TileCoord::new(80, 80);
    let open = TileCoord::new(10, 10);
    let way = |places: &[(TileCoord, u32)]| world.way_out(places, &price);
    assert_eq!(way(&[]), None);
    assert_eq!(way(&[(open, 900), (other, 149), (YARD, 74)]), None);
    let first = way(&[(other, 149), (YARD, 75)]);
    assert_eq!(first, Some((1, EntityId(10), 75)));
    let first = way(&[(other, 150), (YARD, 75)]);
    assert_eq!(
        first.map(|(number, _, cost)| (number, cost)),
        Some((0, 150))
    );
}

#[test]
fn a_way_out_through_a_second_closed_yard_counts_both_walls() {
    // North of the House lies another yard with two Houses round it.
    let mut buildings = yard();
    buildings.extend([
        placed(20, ME, BuildingKind::House, [58, 55, 2, 3]),
        placed(21, ME, BuildingKind::Castle, [62, 55, 2, 3]),
        placed(22, ME, BuildingKind::House, [59, 53, 4, 2]),
        placed(23, ME, BuildingKind::Castle, [58, 58, 1, 2]),
        placed(24, ME, BuildingKind::Castle, [63, 58, 1, 2]),
    ]);
    let world = world(buildings);
    let stand = [YARD, TileCoord::new(60, 56)];
    assert_eq!(world.closed_grounds(&stand).len(), 2);
    // Through both Houses for 150, or through the Mill for 151.
    let dear_mill = |kind| match kind {
        BuildingKind::Mill => Some(151),
        kind => price(kind),
    };
    assert_eq!(out(&world, &dear_mill), Some((EntityId(10), 150)));
}

#[test]
fn a_gate_or_a_field_beside_a_yard_leaves_it_open() {
    for kind in [
        BuildingKind::PalisadeGate,
        BuildingKind::Farm,
        BuildingKind::Road,
    ] {
        let mut buildings = yard();
        buildings[2].kind = kind;
        assert!(world(buildings).closed_grounds(&[YARD]).is_empty());
    }
}

#[test]
fn a_tree_shuts_a_yard_and_a_felled_one_opens_it() {
    let mut buildings = yard();
    buildings[3].footprint = TileRect::from_xywh(62, 60, 2, 1);
    let mut world = world(buildings);
    assert!(world.closed_grounds(&[YARD]).is_empty());
    let node = crate::catalog::Node {
        id: 7,
        tile: TileCoord::new(62, 61),
        kind: ResourceKind::Wood,
        initial: 100,
        blocks_walk: true,
    };
    Arc::make_mut(&mut world.starting).insert(node);
    assert_eq!(world.closed_grounds(&[YARD]).len(), 1);
    Arc::make_mut(&mut world.amounts).insert(7, 0);
    assert!(world.closed_grounds(&[YARD]).is_empty());
}

#[test]
fn a_wide_maze_of_streets_without_an_exit_is_closed_too() {
    // One lane of 5 rows and 80 columns between long houses: far more tiles
    // than a yard, and no way out.
    let lane = |id, x, y, w, h| placed(id, ME, BuildingKind::House, [x, y, w, h]);
    let world = world(vec![
        lane(10, 20, 58, 82, 2),
        lane(11, 20, 65, 82, 2),
        lane(12, 20, 60, 1, 5),
        lane(13, 101, 60, 1, 5),
    ]);
    let closed = world.closed_grounds(&[YARD]);
    assert_eq!(closed.iter().map(Vec::len).collect::<Vec<_>>(), [400]);
}
