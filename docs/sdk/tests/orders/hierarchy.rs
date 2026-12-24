use super::*;
use aoe_protocol::{AbbotCommand, GeneralCommand, GovernorCommand, RangerCommand};

fn check(expected: M, order: Order) {
    let message = order.message(17).expect("encodable hierarchy order");
    assert_eq!(message, expected);
    let bytes = encode_gameplay_client(&message).unwrap();
    assert_eq!(decode_gameplay_client(&bytes).unwrap(), expected);
}

// The same list constructs the wire examples and an exhaustive match. A new
// command cannot compile until it has an SDK example, even for unit variants.
macro_rules! commands {
    ($message:ident, $recipient:ident, $unit:ident, $kind:ident,
     $($variant:ident $({ $field:ident })? => $order:expr),+ $(,)?) => {{
        for command in [$($kind::$variant $({ $field })?),+] {
            let order = match command {
                $($kind::$variant $({ $field })? => $order),+
            };
            check(M::$message { sequence: 17, $recipient: $unit, command }, order);
        }
    }};
}

#[test]
fn every_hierarchy_command_has_a_matching_sdk_order() {
    let unit = id(7);
    let general = id(9);
    let at = TileCoord::new(21, 33);
    let near = at;
    let destination = WorldPosition::from_tile_center(at).unwrap();
    let weights = [40, 30, 20, 10];
    let enabled = true;
    let mix = [35, 25, 20, 15, 5];
    commands!(GeneralOrder, entity_id, unit, GeneralCommand,
        MoveAlone { destination } => Order::GeneralMove { unit, to: destination },
        SetTraining { enabled } => Order::GeneralTrain { unit, enabled },
        SetMix { mix } => Order::GeneralMix { unit, mix },
    );
    commands!(GovernorOrder, governor_id, unit, GovernorCommand,
        Focus { weights } => Order::GovernorFocus { unit, weights },
        FoundTown { near } => Order::GovernorFoundTown { unit, near },
        TrainSteward { at } => Order::GovernorTrainSteward { unit, at },
        Release => Order::GovernorRelease { unit },
    );
    commands!(AbbotOrder, abbot_id, unit, AbbotCommand,
        AttachGeneral { general } => Order::AbbotAttachGeneral { unit, general },
        AttachTown { at } => Order::AbbotAttachTown { unit, at },
        CollectRelics => Order::AbbotCollectRelics { unit },
        Release => Order::AbbotRelease { unit },
    );
    commands!(RangerOrder, ranger_id, unit, RangerCommand,
        Sweep { at } => Order::RangerSweep { unit, at },
        Watch { at } => Order::RangerWatch { unit, at },
        Release => Order::RangerRelease { unit },
    );

    let sequence = 17;
    let settings = [25, 50, 75];
    check(
        M::StewardSettingsOrder {
            sequence,
            steward_id: unit,
            weights,
            cap: 10,
            training: true,
        },
        Order::StewardSettings {
            unit,
            weights,
            cap: 10,
            training: true,
        },
    );
    check(
        M::StewardDismissOrder {
            sequence,
            steward_id: unit,
        },
        Order::StewardDismiss { unit },
    );
    check(
        M::VassalSettingsOrder {
            sequence,
            vassal_id: unit,
            settings,
        },
        Order::VassalSettings { unit, settings },
    );
    check(
        M::GeneralMoveAloneSelectionOrder {
            sequence,
            entity_ids: vec![unit, general],
            destination,
        },
        Order::GeneralMoveAloneSelection {
            units: vec![unit, general],
            to: destination,
        },
    );
}

#[test]
fn general_selection_is_bounded_and_unique_before_dispatch() {
    let to = WorldPosition::from_tile_center(TileCoord::new(21, 33)).unwrap();
    let message = |units| Order::GeneralMoveAloneSelection { units, to }.message(17);
    assert!(message(vec![]).is_none());
    assert!(message(vec![id(1), id(2), id(1)]).is_none());
    let limit = u32::try_from(aoe_core::MAX_FORMATION_MEMBERS).unwrap();
    assert!(message((1..=limit).map(id).collect()).is_some());
    assert!(message((0..=limit).map(id).collect()).is_none());
}
