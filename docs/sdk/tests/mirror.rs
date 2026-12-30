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
        captain: None,
        stance: Default::default(),
    }
}

fn player() -> GameplayPlayerState {
    GameplayPlayerState {
        reserve: Default::default(),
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
        spies: Default::default(),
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
fn spies_research_and_reports_use_the_slots_ordinary_order_and_snapshot() {
    let mut mirror = Mirror::new(&welcome(None)).unwrap();
    let mut message = snapshot(vec![unit(1, ME, home())]);
    let M::Snapshot { players, .. } = &mut message else {
        unreachable!()
    };
    players[0].spies = aoe_protocol::SpiesReport {
        gold: 400,
        targets: vec![FOE],
        kings: vec![(FOE, home(), 75)],
    };
    mirror.apply(message);
    let economy = mirror.world().economy().unwrap();
    assert_eq!(economy.state.spies.gold, 400);
    assert_eq!(economy.state.spies.targets, [FOE]);
    assert_eq!(economy.state.spies.kings, [(FOE, home(), 75)]);
    assert!(mirror.world().visible_enemies().is_empty());
    let order = crate::Order::Research {
        building: EntityId(8),
        tech: crate::Tech::Spies,
    };
    assert_eq!(
        order.message(3),
        Some(GameplayClientMessage::ResearchOrder {
            sequence: 3,
            building_id: EntityId(8),
            tech: crate::Tech::Spies
        })
    );
}
