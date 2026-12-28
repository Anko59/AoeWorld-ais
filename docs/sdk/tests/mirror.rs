//! `Mirror`: the in-process client state. It is what the socket session keeps
//! (the world model, the follow-view subscription, the wanted map chunks)
//! without the socket, so a seat played inside the server sees what a socket
//! client sees.
//!
//! The interface these tests pin, for the implementer (`crates/sdk/src/mirror.rs`,
//! exported as `aoe_sdk::Mirror`, with the socket session using the same code):
//! - `Mirror::new(&Welcome) -> Option<Mirror>`: `None` for any other message;
//!   the world starts at subscription revision 1 like a joined session, with
//!   the default `ViewPolicy`.
//! - `apply(&mut self, GameplayServerMessage) -> Vec<Event>`.
//! - `take_subscribe(&mut self) -> Option<GameplayClientMessage>`: the next
//!   `Subscribe` the follow view wants (`desired_region`, `drifted`,
//!   `RESUBSCRIBE_MIN_TICKS`), at most once per drift; it advances the world's
//!   subscription revision.
//! - `wanted_chunks(&mut self, limit: usize) -> Vec<([u8; 32], (i32, i32))>`:
//!   map hash and chunk of what the fog knows and was not yet requested.
//! - `insert_chunk(&mut self, (i32, i32), Result<CompactChunk, String>)`: a
//!   failed fetch lets the chunk be requested again.
//! - `world(&self) -> &World`.
use crate::{Mirror, UnitKind, UnitTask, World};
use aoe_core::{EntityId, PlayerId, Tick, TileCoord, TileRect, WorldPosition};
use aoe_protocol::{
    FogState, GameplayClientMessage, GameplayPlayerState, GameplayServerMessage as M,
    GameplayUnitState, MarketPrices, Stockpile,
};

const ME: PlayerId = PlayerId(3);
const FOE: PlayerId = PlayerId(4);

fn welcome(hash: Option<[u8; 32]>) -> M {
    M::Welcome {
        version: 3,
        world_id: 11,
        map_content_hash: hash,
        map_metadata: None,
        width_tiles: 200,
        height_tiles: 200,
        coordinate_precision: 1024,
        tick_hz: 20,
        primary_unit_id: EntityId(1),
        resume_token: aoe_protocol::ResumeToken([1; 24]),
    }
}

fn unit(id: u32, player: PlayerId, at: TileCoord) -> GameplayUnitState {
    GameplayUnitState {
        id: EntityId(id),
        player,
        position: WorldPosition::from_tile_center(at).unwrap(),
        moving: false,
        planning: false,
        facing: 0,
        kind: UnitKind::Villager,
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
        general: None,
        stance: Default::default(),
    }
}

fn player() -> GameplayPlayerState {
    GameplayPlayerState {
        player: ME,
        stockpile: Stockpile {
            food: 200,
            wood: 200,
            gold: 100,
            stone: 200,
        },
        population_used: 2,
        population_cap: 5,
        age: aoe_protocol::Age::Dark,
        researched: 0,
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
        market_prices: MarketPrices::default(),
    }
}

fn snapshot(units: Vec<GameplayUnitState>) -> M {
    M::Snapshot {
        revision: 1,
        tick: Tick(0),
        units,
        players: vec![player()],
        buildings: Vec::new(),
    }
}

fn tick(n: u64, revision: u64, changed: Vec<GameplayUnitState>) -> M {
    M::Tick {
        revision,
        tick: Tick(n),
        changed_units: changed,
        removals: Vec::new(),
        changed_players: Vec::new(),
        changed_buildings: Vec::new(),
        building_removals: Vec::new(),
    }
}

fn fog(region: TileRect, lit: usize) -> M {
    let mut tiles = vec![0_u8; (region.width() * region.height()) as usize];
    tiles[lit] = 2;
    M::FogState(FogState {
        revision: 1,
        tick: Tick(2),
        region,
        disabled: false,
        tiles,
        overview: Vec::new(),
    })
}

fn home() -> TileCoord {
    TileCoord::new(100, 100)
}

#[test]
fn applied_to_a_recorded_sequence_a_mirror_gives_the_socket_sessions_world_and_events() {
    let recorded = vec![
        snapshot(vec![unit(1, ME, home()), unit(2, ME, home())]),
        tick(
            5,
            1,
            vec![unit(3, ME, home()), unit(40, FOE, TileCoord::new(104, 100))],
        ),
        fog(TileRect::from_xywh(90, 90, 20, 20), 5),
        M::CommandAck {
            sequence: 4,
            result: crate::CommandResult::RejectedInsufficientResources,
            applied_tick: Tick(5),
        },
        tick(8, 1, vec![]),
        // A frame of a subscription that is gone changes nothing.
        tick(9, 7, vec![unit(9, ME, home())]),
    ];
    // What the socket session keeps: a model joined at subscription 1.
    let mut socket = World::from_welcome(&welcome(None)).unwrap();
    socket.subscription = 1;
    let mut mirror = Mirror::new(&welcome(None)).expect("a mirror from the welcome");
    for message in recorded {
        let expected = socket.apply(message.clone());
        assert_eq!(mirror.apply(message.clone()), expected, "{message:?}");
    }
    assert_eq!(format!("{:?}", mirror.world()), format!("{socket:?}"));
    assert_eq!(mirror.world().me(), Some(ME));
    assert_eq!(mirror.world().my_units(None).len(), 3);
    assert_eq!(mirror.world().visible_enemies().len(), 1);
    assert!(
        Mirror::new(&tick(1, 1, vec![])).is_none(),
        "only a Welcome builds one"
    );
}

#[test]
fn the_follow_view_resubscribes_once_the_units_drift_and_never_before_the_minimum_ticks() {
    let far = TileCoord::new(170, 170);
    let mut mirror = Mirror::new(&welcome(None)).unwrap();
    mirror.apply(snapshot(vec![unit(1, ME, far)]));
    // The window opened at the map's centre; the units are far outside it, but
    // the view is held for the minimum number of ticks (20).
    assert_eq!(mirror.take_subscribe(), None);
    mirror.apply(tick(19, 1, vec![]));
    assert_eq!(mirror.take_subscribe(), None);
    mirror.apply(tick(20, 1, vec![]));
    let Some(GameplayClientMessage::Subscribe {
        revision,
        region,
        unit_zoom,
    }) = mirror.take_subscribe()
    else {
        panic!("the drifted view must ask for a new window");
    };
    assert_eq!(revision, 2);
    assert!(!unit_zoom);
    assert!(region.contains(far), "{region:?} lost the units");
    assert_eq!(mirror.take_subscribe(), None, "once per drift");
    // The old view stays current until the new one arrives, and not longer.
    mirror.apply(tick(40, 1, vec![unit(9, ME, far)]));
    assert_eq!(mirror.world().tick(), 40);
    assert_eq!(mirror.world().my_units(None).len(), 2);
    let mut answer = snapshot(vec![unit(1, ME, far)]);
    if let M::Snapshot { revision, tick, .. } = &mut answer {
        (*revision, *tick) = (2, Tick(41));
    }
    mirror.apply(answer);
    assert_eq!(mirror.world().my_units(None).len(), 1);
    assert!(mirror.apply(tick(42, 1, vec![unit(9, ME, far)])).is_empty());
    assert_eq!(mirror.world().tick(), 41);
}

#[test]
fn the_follow_view_of_a_slot_without_units_holds_its_buildings() {
    use crate::{ViewPolicy, mirror::desired_region};
    let mut world = super::world::started();
    world.units.clear();
    let corner = world.my_buildings(None)[0].footprint().min;
    let region = desired_region(&world, ViewPolicy::default()).unwrap();
    assert!(region.contains(corner), "{region:?} lost {corner:?}");
    world.buildings.clear();
    assert_eq!(desired_region(&world, ViewPolicy::default()), None);
}

/// A server answers a moved view with what came into it and what left it.
#[test]
fn a_moved_view_keeps_what_stayed_and_follows_the_ticks_of_the_new_one() {
    let far = TileCoord::new(170, 170);
    let ids = |mirror: &Mirror| -> Vec<u32> {
        let units = mirror.world().my_units(None);
        let mut ids: Vec<_> = units.iter().map(|unit| unit.id().0).collect();
        ids.sort_unstable();
        ids
    };
    let moved = |revision, tick, entered: Vec<u32>, left: Vec<u32>| M::ViewMoved {
        revision,
        tick: Tick(tick),
        entered: entered.into_iter().map(|id| unit(id, ME, far)).collect(),
        left: left.into_iter().map(EntityId).collect(),
    };
    let mut mirror = Mirror::new(&welcome(None)).unwrap();
    mirror.apply(snapshot(vec![unit(1, ME, far), unit(2, ME, far)]));
    mirror.apply(moved(2, 5, vec![7], vec![1]));
    assert_eq!(ids(&mirror), [1, 2], "nobody asked for this view");
    mirror.apply(tick(20, 1, vec![]));
    assert!(mirror.take_subscribe().is_some());
    // A tick between the question and its answer belongs to the old view, and
    // the server counts it as held.
    mirror.apply(tick(21, 1, vec![unit(3, ME, far)]));
    mirror.apply(moved(2, 21, vec![4], vec![1]));
    assert_eq!(ids(&mirror), [2, 3, 4]);
    mirror.apply(tick(22, 1, vec![unit(8, ME, far)]));
    mirror.apply(tick(22, 2, vec![unit(5, ME, far)]));
    assert_eq!(ids(&mirror), [2, 3, 4, 5]);
    assert_eq!(mirror.world().tick(), 22);
}

#[test]
fn a_mirror_wants_the_chunks_the_fog_knows_and_asks_again_after_a_failed_fetch() {
    let hash = [7_u8; 32];
    let mut mirror = Mirror::new(&welcome(Some(hash))).unwrap();
    mirror.apply(snapshot(vec![unit(1, ME, home())]));
    assert!(
        mirror.wanted_chunks(4).is_empty(),
        "no fog message, no chunk"
    );
    mirror.apply(fog(TileRect::from_xywh(0, 0, 10, 10), 0));
    assert_eq!(mirror.wanted_chunks(4), vec![(hash, (0, 0))]);
    assert!(mirror.wanted_chunks(4).is_empty(), "already requested");
    mirror.insert_chunk((0, 0), Err("unavailable".to_owned()));
    assert_eq!(mirror.wanted_chunks(4), vec![(hash, (0, 0))]);
}

#[test]
fn a_match_without_a_map_hash_wants_no_chunks() {
    let mut mirror = Mirror::new(&welcome(None)).unwrap();
    mirror.apply(snapshot(vec![unit(1, ME, home())]));
    mirror.apply(fog(TileRect::from_xywh(0, 0, 10, 10), 0));
    assert!(mirror.wanted_chunks(4).is_empty());
}

#[test]
fn a_limited_terrain_request_resumes_even_when_the_coverage_did_not_change() {
    let hash = [7; 32];
    let mut mirror = Mirror::new(&welcome(Some(hash))).unwrap();
    let mut view = FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(31, 31, 34, 34),
        disabled: false,
        tiles: vec![0; 34 * 34],
        overview: vec![(u16::MAX, 1)],
    };
    view.tiles[0] = 2;
    view.tiles[1] = 2;
    view.tiles[34] = 2;
    let ask = |mirror: &mut Mirror, view: &FogState, limit| {
        mirror.apply(M::FogState(view.clone()));
        mirror.wanted_chunks(limit)
    };
    assert!(ask(&mut mirror, &view, 0).is_empty());
    assert_eq!(ask(&mut mirror, &view, 1), [(hash, (0, 0))]);
    assert_eq!(ask(&mut mirror, &view, 1), [(hash, (0, 1))]);
    view.tiles[1] = 0;
    assert_eq!(ask(&mut mirror, &view, 3), [(hash, (6, 6))]);
    view.tiles[1] = 1;
    assert_eq!(ask(&mut mirror, &view, 3), [(hash, (1, 0))]);
    view.tiles.fill(0);
    view.overview.clear();
    mirror.insert_chunk((0, 0), Err("failed".into()));
    assert!(ask(&mut mirror, &view, 3).is_empty());
    mirror.insert_chunk((6, 6), Err("failed".into()));
    assert_eq!(mirror.wanted_chunks(3), [(hash, (6, 6))]);
    view.tiles[0] = 1;
    assert_eq!(ask(&mut mirror, &view, 3), [(hash, (0, 0))]);
}

#[test]
fn visibility_changes_keep_the_terrain_request_current() {
    let mut mirror = Mirror::new(&welcome(Some([1; 32]))).unwrap();
    let region = TileRect::from_xywh(17, 7, 128, 128);
    mirror.apply(fog(region, 3));
    let before = mirror.world().fog().terrain_revision();
    assert_eq!(mirror.wanted_chunks(2).len(), 1);
    // Different tiles in the same lit row.
    mirror.apply(fog(region, 4));
    assert_eq!(mirror.world().fog().terrain_revision(), before);
    assert!(mirror.wanted_chunks(2).is_empty());
    mirror.apply(fog(region, 35));
    assert_eq!(mirror.wanted_chunks(2).len(), 1);
}

#[test]
fn discovery_in_a_known_column_requests_only_the_new_row() {
    let hash = [2; 32];
    let mut mirror = Mirror::new(&welcome(Some(hash))).unwrap();
    let mut view = FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(0, 0, 32, 32),
        disabled: false,
        tiles: vec![0; 1024],
        overview: vec![(0, 2)],
    };
    view.tiles[5] = 2;
    mirror.apply(M::FogState(view.clone()));
    assert_eq!(mirror.wanted_chunks(10), [(hash, (0, 0))]);
    let original = mirror.world().fog().terrain_revision();
    let mut dusk = view.clone();
    dusk.tick = Tick(2);
    dusk.tiles[5] = 1;
    dusk.overview[0].1 = 1;
    mirror.apply(M::FogDelta(view.delta_to(&dusk).unwrap()));
    assert_eq!(mirror.world().fog().terrain_revision(), original);
    assert!(mirror.wanted_chunks(10).is_empty());

    view.tick = Tick(3);
    view.overview.push((64 * 256, 2));
    mirror.apply(M::FogDelta(dusk.delta_to(&view).unwrap()));
    assert_eq!(mirror.wanted_chunks(10), [(hash, (0, 1))]);
}

#[test]
fn batches_resume_across_words_and_restart_for_earlier_keys() {
    let hash = [3; 32];
    let mut greeting = welcome(Some(hash));
    let M::Welcome {
        width_tiles,
        height_tiles,
        ..
    } = &mut greeting
    else {
        unreachable!()
    };
    // Each strategic pixel maps to exactly one chunk.
    *width_tiles = 8192;
    *height_tiles = 8192;
    let mut mirror = Mirror::new(&greeting).unwrap();
    let mut view = FogState {
        revision: 1,
        tick: Tick(1),
        region: TileRect::from_xywh(0, 0, 1, 1),
        disabled: false,
        tiles: vec![0],
        overview: vec![
            (1, 1),
            (62 * 256, 1),
            (63 * 256, 2),
            (64 * 256, 1),
            (65 * 256, 1),
        ],
    };
    let ask = |mirror: &mut Mirror, view: &FogState, limit| {
        mirror.apply(M::FogState(view.clone()));
        mirror.wanted_chunks(limit)
    };
    assert_eq!(
        ask(&mut mirror, &view, 2),
        [(hash, (0, 62)), (hash, (0, 63))]
    );
    assert_eq!(ask(&mut mirror, &view, 1), [(hash, (0, 64))]);
    view.tiles[0] = 2;
    assert_eq!(
        ask(&mut mirror, &view, 2),
        [(hash, (0, 0)), (hash, (0, 65))]
    );
    mirror.insert_chunk((0, 62), Err("failed".into()));
    assert_eq!(mirror.wanted_chunks(2), [(hash, (0, 62)), (hash, (1, 0))]);
    assert!(ask(&mut mirror, &view, 2).is_empty());

    view.disabled = true;
    view.tiles.clear();
    view.overview.clear();
    view.region = TileRect::from_xywh(32, 32, 64, 64);
    assert_eq!(ask(&mut mirror, &view, 2), [(hash, (1, 1)), (hash, (2, 1))]);
    assert_eq!(ask(&mut mirror, &view, 2), [(hash, (1, 2)), (hash, (2, 2))]);
    assert!(ask(&mut mirror, &view, 2).is_empty());
}

#[test]
fn a_mirror_accepts_only_supported_world_dimensions() {
    let max = aoe_core::MAX_WORLD_DIMENSION_TILES;
    for hash in [None, Some([1; 32])] {
        for side in [i32::MIN, 0, 1, max, max + 1, 1 << 30, i32::MAX] {
            for (width, height) in [(side, 200), (200, side), (side, side)] {
                let mut message = welcome(hash);
                let M::Welcome {
                    width_tiles,
                    height_tiles,
                    ..
                } = &mut message
                else {
                    unreachable!()
                };
                *width_tiles = width;
                *height_tiles = height;
                assert_eq!(Mirror::new(&message).is_some(), (1..=max).contains(&side));
            }
        }
    }
}
