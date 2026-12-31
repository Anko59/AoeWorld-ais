use crate::{Age, BuildingKind, Event, UnitKind, UnitTask, Visibility, World};
use aoe_core::{EntityId, PlayerId, Tick, TileCoord, TileRect, WorldPosition};
use aoe_protocol::{
    ConstructionState, FogState, GameplayBuildingState, GameplayPlayerState,
    GameplayServerMessage as M, GameplayUnitState, HitState, MarketPrices, Stockpile,
};

#[path = "build_site.rs"]
mod build_site;
#[path = "build_site_scale.rs"]
mod build_site_scale;
#[path = "dock.rs"]
mod dock;
#[path = "land.rs"]
mod land;
mod observed;
mod pockets;
mod seen;
mod sites;
mod storage;
const ME: PlayerId = PlayerId(3);
const FOE: PlayerId = PlayerId(4);

#[test]
fn authoritative_move_queues_replace_the_current_subscription_and_ignore_stale_frames() {
    let mut world = World::from_welcome(&welcome()).unwrap();
    world.subscription = 2;
    let p = WorldPosition::new(512, 1536);
    let queue = aoe_protocol::MoveQueue {
        entity_id: EntityId(1),
        destinations: vec![p],
        attack_move_mask: 1,
        order_ids: vec![0],
    };
    world.apply(M::MoveQueues {
        revision: 1,
        tick: Tick(1),
        queues: vec![queue.clone()],
    });
    assert!(world.move_queue(EntityId(1)).is_empty());
    world.apply(M::MoveQueues {
        revision: 2,
        tick: Tick(1),
        queues: vec![queue],
    });
    assert_eq!(world.move_queue(EntityId(1)), [p]);
    world.apply(M::MoveQueues {
        revision: 2,
        tick: Tick(2),
        queues: vec![],
    });
    assert!(world.move_queue(EntityId(1)).is_empty());
}

fn welcome() -> M {
    M::Welcome {
        version: 3,
        world_id: 11,
        map_content_hash: None,
        map_metadata: None,
        width_tiles: 200,
        height_tiles: 200,
        coordinate_precision: 1024,
        tick_hz: 20,
        primary_unit_id: EntityId(1),
        resume_token: aoe_protocol::ResumeToken([1; 24]),
    }
}

pub(super) fn unit(id: u32, player: PlayerId, kind: UnitKind) -> GameplayUnitState {
    GameplayUnitState {
        id: EntityId(id),
        player,
        position: WorldPosition::from_tile_center(TileCoord::new(50 + id as i32, 50)).unwrap(),
        moving: false,
        planning: false,
        facing: 0,
        kind,
        task: UnitTask::Idle,
        carried: None,
        gathering: None,
        hp: 25,
        max_hp: 25,
        attack_target: None,
        last_hit: None,
        death_tick: None,
        hunt_target: None,
        death_hunt: None,
        auto_scout: false,
        can_auto_scout: false,
        sergeant: false,
        cargo: 0,
        native_action: None,
        home_castle: None,
        managed_by: None,
        commanded_by: None,
        captain: None,
        stance: Default::default(),
    }
}

fn building(id: u32, player: PlayerId, state: ConstructionState) -> GameplayBuildingState {
    GameplayBuildingState {
        id: EntityId(id),
        player,
        kind: BuildingKind::House,
        footprint: TileRect::from_xywh(60, 60, 2, 2),
        construction: state,
        progress_permille: if state == ConstructionState::Complete {
            1000
        } else {
            100
        },
        hp: 100,
        max_hp: 100,
        los: 4,
        food_remaining: None,
        production_queue: Vec::new(),
        last_hit: None,
        age: aoe_protocol::Age::Dark,
        flags: Default::default(),
        rally_point: None,
        farm_reseeds: 0,
        upkeep: None,
        garrison: Vec::new(),
        bridge_span: None,
    }
}
fn player(researched: u128, age: aoe_protocol::Age) -> GameplayPlayerState {
    GameplayPlayerState {
        reserve: Default::default(),
        player: ME,
        stockpile: Stockpile {
            food: 200,
            wood: 200,
            gold: 100,
            stone: 200,
        },
        population_used: 4,
        population_cap: 5,
        age,
        researched,
        recent_deliveries: [0; 4],
        unit_counts: [0; aoe_protocol::UnitKind::COUNT],
        held_tiles: 0,
        held_share_ppm: 0,
        food_upkeep_per_minute: 0,
        food_upkeep_shortage: false,
        wood_upkeep_per_minute: 0,
        wood_upkeep_shortage: false,
        field_heroes: Vec::new(),
        research_discounts: Vec::new(),
        spies: Default::default(),
        market_prices: MarketPrices::default(),
    }
}

pub(super) fn started() -> World {
    let mut world = World::from_welcome(&welcome()).unwrap();
    world.subscription = 1;
    world.apply(M::Snapshot {
        revision: 1,
        tick: Tick(0),
        units: vec![
            unit(1, ME, UnitKind::Scout),
            unit(2, ME, UnitKind::Villager),
        ],
        players: vec![player(0, aoe_protocol::Age::Dark)],
        buildings: vec![building(20, ME, ConstructionState::UnderConstruction)],
    });
    world
}

fn tick(world: &mut World, n: u64, f: impl FnOnce(&mut Delta)) -> Vec<Event> {
    let mut delta = Delta::default();
    f(&mut delta);
    world.apply(M::Tick {
        revision: 1,
        tick: Tick(n),
        changed_units: delta.units,
        removals: delta.removals,
        changed_players: delta.players,
        changed_buildings: delta.buildings,
        building_removals: delta.building_removals,
    })
}

#[derive(Default)]
struct Delta {
    units: Vec<GameplayUnitState>,
    removals: Vec<EntityId>,
    players: Vec<GameplayPlayerState>,
    buildings: Vec<GameplayBuildingState>,
    building_removals: Vec<EntityId>,
}

#[test]
fn enemy_buildings_are_fog_memory_until_their_tiles_are_seen() {
    let mut world = started();
    tick(&mut world, 2, |d| {
        d.buildings
            .push(building(30, FOE, ConstructionState::Complete))
    });
    let known = world.known_enemy_buildings();
    assert_eq!(known.len(), 1);
    assert!(!known[0].visible, "no fog message says it is in sight");
    let region = TileRect::from_xywh(50, 50, 20, 20);
    let mut tiles = vec![0_u8; 400];
    tiles[(10 * 20 + 10) as usize] = 2;
    world.apply(M::FogState(FogState {
        revision: 1,
        tick: Tick(2),
        region,
        disabled: false,
        tiles,
        overview: Vec::new(),
    }));
    assert!(world.known_enemy_buildings()[0].visible);
    assert_eq!(
        world.visibility(TileCoord::new(60, 60)),
        Visibility::Visible
    );
}

#[test]
fn messages_for_an_old_subscription_are_ignored() {
    let mut world = started();
    world.subscription = 2;
    let events = tick(&mut world, 30, |d| {
        d.units.push(unit(9, ME, UnitKind::Villager))
    });
    assert!(events.is_empty());
    assert_eq!(world.tick(), 0, "a stale revision does not move the clock");
    assert!(world.unit(EntityId(9)).is_none());
}

#[test]
fn resource_snapshot_pages_accumulate_and_a_new_snapshot_clears_old_amounts() {
    use aoe_protocol::{MAX_RESOURCE_CHANGES, ResourceAmount, ResourceState};
    let mut world = started();
    let total = MAX_RESOURCE_CHANGES + 1;
    for (offset, count) in [(0, MAX_RESOURCE_CHANGES), (MAX_RESOURCE_CHANGES, 1)] {
        world.apply(M::ResourceState(ResourceState {
            subscription_revision: 1,
            from_revision: None,
            revision: total as u64,
            changes: (offset..offset + count)
                .map(|id| ResourceAmount {
                    id: id as u64 * 2,
                    remaining: 0,
                })
                .collect(),
            snapshot_page: Some((offset as u32, total as u32)),
        }));
    }
    assert_eq!(world.amounts.len(), total);
    assert_eq!(world.amounts.get(&0), Some(&0));
    assert_eq!(
        world.amounts.get(&(MAX_RESOURCE_CHANGES as u64 * 2)),
        Some(&0)
    );
    world.apply(M::ResourceState(ResourceState {
        subscription_revision: 1,
        from_revision: None,
        revision: total as u64,
        changes: Vec::new(),
        snapshot_page: None,
    }));
    assert!(world.amounts.is_empty());
}

#[test]
fn a_price_is_within_reach_when_the_stock_and_a_minute_of_harvest_bring_it() {
    let mut state = player(0, aoe_protocol::Age::Castle);
    state.recent_deliveries = [0, 0, 10, 0];
    let mut cost = state.stockpile;
    let economy = crate::Economy { state };
    cost.gold += 10;
    assert!(economy.within_reach(cost) && !economy.can_afford(cost));
    cost.gold += 1;
    assert!(!economy.within_reach(cost));
}
