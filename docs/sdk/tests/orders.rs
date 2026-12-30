use crate::{BuildingKind, Order, Tech, TradeResource, UnitKind};
use aoe_core::{EntityId, TileCoord, WorldPosition};
use aoe_protocol::{GameplayClientMessage as M, decode_gameplay_client, encode_gameplay_client};

fn id(n: u32) -> EntityId {
    EntityId(n)
}

fn all_orders() -> Vec<Order> {
    let tile = TileCoord::new(10, 20);
    vec![
        Order::ManagerReserve { share: None },
        Order::ManagerReserve { share: Some(25) },
        Order::SetStance {
            units: vec![id(1), id(2)],
            stance: crate::CombatStance::StandGround,
        },
        Order::Garrison {
            unit: id(2),
            building: id(7),
        },
        Order::Ungarrison {
            building: id(7),
            unit: None,
        },
        Order::Ungarrison {
            building: id(7),
            unit: Some(id(2)),
        },
        Order::Load {
            units: vec![id(1), id(2)],
            transport: id(3),
        },
        Order::Unload {
            transport: id(3),
            to: tile,
        },
        Order::SetFormation {
            units: vec![id(1), id(2)],
            formation: crate::Formation::Box,
        },
        Order::FormationMove {
            units: vec![id(1), id(2)],
            formation: crate::Formation::Line,
            to: tile,
            queued: false,
            attack_move: true,
        },
        Order::AutoScout {
            unit: id(1),
            enabled: true,
        },
        Order::Move {
            unit: id(1),
            to: tile,
        },
        Order::MoveTo {
            unit: id(1),
            to: WorldPosition::new(5_000, 6_000),
        },
        Order::Stop { unit: id(1) },
        Order::QueueMove {
            unit: id(1),
            to: tile,
            attack_move: true,
        },
        Order::Gather {
            unit: id(2),
            resource: 77,
        },
        Order::Build {
            builders: vec![id(3), id(4)],
            kind: BuildingKind::House,
            origin: tile,
        },
        Order::BuildBridge {
            builders: vec![id(3)],
            from: tile,
            to: TileCoord::new(14, 20),
        },
        Order::BuildWall {
            builders: vec![id(3)],
            kind: BuildingKind::StoneWall,
            from: tile,
            to: TileCoord::new(14, 20),
        },
        Order::Construct {
            builders: vec![id(3)],
            building: id(9),
        },
        Order::CancelConstruction { building: id(9) },
        Order::Farm {
            unit: id(5),
            farm: id(6),
        },
        Order::FarmReseed {
            building: id(7),
            add: true,
        },
        Order::Train {
            building: id(7),
            kind: UnitKind::Spearman,
        },
        Order::CancelProduction {
            building: id(7),
            entry_id: 3,
            batch: false,
        },
        Order::SetRally {
            building: id(7),
            target: crate::RallyTarget::Ground(WorldPosition::new(512, 1024)),
        },
        Order::SetRally {
            building: id(7),
            target: crate::RallyTarget::Resource(77),
        },
        Order::SetRally {
            building: id(7),
            target: crate::RallyTarget::Building(id(9)),
        },
        Order::SetRally {
            building: id(7),
            target: crate::RallyTarget::Animal(id(12)),
        },
        Order::Research {
            building: id(7),
            tech: Tech::FeudalAge,
        },
        Order::CancelProduction {
            building: id(7),
            entry_id: 6,
            batch: true,
        },
        Order::Attack {
            unit: id(8),
            target: id(99),
        },
        Order::Hunt {
            units: vec![id(2), id(3)],
            animal: id(55),
        },
        Order::MarketBuy {
            building: id(10),
            resource: TradeResource::Wood,
        },
        Order::MarketSell {
            building: id(10),
            resource: TradeResource::Stone,
        },
        Order::Delete {
            entities: vec![id(1), id(7)],
        },
        Order::TownBell { building: id(7) },
        Order::BackToWork { building: id(7) },
        Order::Patrol {
            units: vec![id(1), id(2)],
            to: WorldPosition::new(512, 1536),
        },
        Order::MoveSelection {
            units: vec![id(1), id(2)],
            formation: crate::Formation::Line,
            to: WorldPosition::new(512, 1536),
            queued: true,
            attack_move: false,
        },
        Order::AttackSelection {
            units: vec![id(1), id(2)],
            target: id(9),
        },
        Order::GatherSelection {
            units: vec![id(1), id(2)],
            resource: 77,
        },
        Order::GarrisonSelection {
            units: vec![id(1), id(2)],
            building: id(7),
        },
        Order::DropOffSelection {
            units: vec![id(1), id(2)],
            building: id(7),
        },
        Order::TrainBatch {
            buildings: vec![id(7), id(7), id(8)],
            kind: UnitKind::Militia,
        },
        Order::AlliedTrade { unit: id(1), tile },
        Order::AlliedVictory { enabled: true },
        Order::AlliedFlare { tile },
        Order::Chat {
            audience: aoe_protocol::MatchChatAudience::Private(aoe_core::PlayerId(2)),
            body: aoe_protocol::MatchChatBody::Taunt(3),
        },
    ]
}

#[test]
fn out_of_range_market_lots_are_rejected_before_sending() {
    for lots in [0, aoe_protocol::MARKET_MAX_LOTS + 1] {
        let order = Order::MarketTrade {
            building: id(10),
            resource: TradeResource::Wood,
            buy: false,
            lots,
        };
        assert!(order.message(9).is_none(), "lots = {lots}");
    }
}

#[test]
fn every_order_maps_to_a_wire_message_that_round_trips() {
    let orders = all_orders();
    let mut seen = std::collections::BTreeSet::new();
    for (index, order) in orders.iter().enumerate() {
        let sequence = index as u64 + 1;
        let message = order.message(sequence).expect("encodable");
        let bytes = encode_gameplay_client(&message).unwrap();
        assert_eq!(decode_gameplay_client(&bytes).unwrap(), message);
        seen.insert(bytes[0]);
    }
    // Move, Stop, Gather, Build, BuildBridge, BuildWall, Construct, CancelConstruction, Farm,
    // Training, construction, combat, rally, queued moves, reseeds and auto-scout
    // Garrison and Ungarrison add two ordinary authenticated wire variants;
    // selective and all-unit ejection use the same current Ungarrison order.
    // Bridge, garrison/ejection, load/unload and formation share the current combined wire.
    // Combat stance adds one bounded group command.
    // Delete, bell, back to work, patrol, selections, batches, allied orders and chat add 14.
    assert_eq!(seen.len(), 42, "distinct wire variants: {seen:?}");
}

mod hierarchy;

#[test]
fn tournament_six_training_sites_never_send_an_undecodable_message() {
    let order = |sites| Order::TrainBatch {
        buildings: (1..=sites).map(id).collect(),
        kind: UnitKind::Militia,
    };
    let message = order(5).message(1).unwrap();
    let bytes = encode_gameplay_client(&message).unwrap();
    assert_eq!(decode_gameplay_client(&bytes).unwrap(), message);
    assert_eq!(order(6).message(1), None);
    assert_eq!(order(0).message(1), None);
}
