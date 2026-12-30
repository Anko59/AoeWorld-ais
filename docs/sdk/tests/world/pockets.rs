//! Closed grounds between buildings and the cheapest way out of one.
use super::*;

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
