use super::world::{started, unit};
use crate::{
    AllianceOffer, DiplomacySeat, DiplomacyView, DiplomaticStance, EntityId, Order, PlayerId,
    UnitKind,
};
use aoe_protocol::{GameplayClientMessage as C, GameplayServerMessage as S};

#[test]
fn diplomacy_filters_combat_queries_without_hiding_the_allied_unit() {
    let mut world = started();
    let other = PlayerId(1);
    world
        .units
        .insert(EntityId(10), unit(10, other, UnitKind::Militia));
    assert_eq!(world.visible_enemies().len(), 1);
    let view = DiplomacyView {
        revision: world.subscription,
        viewer: world.me().unwrap(),
        met: vec![other],
        seats: vec![DiplomacySeat {
            player: other,
            name: None,
            stance: DiplomaticStance::Ally,
            offer: AllianceOffer::None,
            truce_seconds: 0,
        }],
        ..DiplomacyView::default()
    };
    world.apply(S::Diplomacy(view));
    assert_eq!(world.met_realms(), &[other]);
    assert!(world.visible_enemies().is_empty());
    assert!(world.unit(EntityId(10)).is_some());
    assert_eq!(
        Order::Diplomacy {
            player: other,
            stance: DiplomaticStance::Ally
        }
        .message(7),
        Some(C::DiplomacyOrder {
            sequence: 7,
            player: other,
            stance: DiplomaticStance::Ally
        }),
    );
    world.subscription += 1;
    assert!(world.visible_enemies().is_empty());
    world.apply(S::Diplomacy(DiplomacyView {
        revision: world.subscription - 1,
        viewer: world.me().unwrap(),
        ..DiplomacyView::default()
    }));
    assert!(world.visible_enemies().is_empty());
}

#[test]
fn own_and_hostile_units_are_read_by_id_without_the_dying_and_the_allied() {
    let mut world = started();
    let me = world.me().unwrap();
    let (foe, ally) = (PlayerId(4), PlayerId(5));
    for (id, player) in [(60, foe), (31, me), (50, ally), (40, foe)] {
        let state = unit(id, player, UnitKind::Militia);
        world.units.insert(state.id, state);
    }
    for (id, player) in [(30, me), (41, foe)] {
        let mut state = unit(id, player, UnitKind::Militia);
        state.task = crate::UnitTask::Dying;
        world.units.insert(state.id, state);
    }
    world.apply(S::Diplomacy(DiplomacyView {
        revision: world.subscription,
        viewer: me,
        seats: vec![DiplomacySeat {
            player: ally,
            name: None,
            stance: DiplomaticStance::Ally,
            offer: AllianceOffer::None,
            truce_seconds: 0,
        }],
        ..Default::default()
    }));
    let own = |kind| world.own_units(kind).map(|u| u.id().0).collect::<Vec<_>>();
    assert_eq!(own(None), [1, 2, 31]);
    assert_eq!(own(Some(UnitKind::Militia)), [31]);
    assert!(world.own_units(None).all(|u| u.mine));
    let hostile: Vec<_> = world.enemy_units().map(|u| (u.id().0, u.mine)).collect();
    assert_eq!(hostile, [(40, false), (60, false)]);
}

#[test]
fn diplomacy_resubscribe_empty_view_clears_the_previous_offer() {
    let mut world = started();
    let me = world.me().unwrap();
    world.apply(S::Diplomacy(DiplomacyView {
        revision: world.subscription,
        viewer: me,
        seats: vec![DiplomacySeat {
            player: PlayerId(12),
            name: None,
            stance: DiplomaticStance::Enemy,
            offer: AllianceOffer::Received,
            truce_seconds: 0,
        }],
        ..Default::default()
    }));
    assert_eq!(
        world.diplomacy().unwrap().seats[0].offer,
        AllianceOffer::Received
    );
    world.subscription += 1;
    world.apply(S::Diplomacy(DiplomacyView {
        revision: world.subscription,
        viewer: me,
        ..Default::default()
    }));
    assert!(world.diplomacy().unwrap().seats.is_empty());
}

#[test]
fn neutrals_are_visible_contacts_and_never_ordinary_combat_targets() {
    let mut world = started();
    let other = PlayerId(1);
    world
        .units
        .insert(EntityId(10), unit(10, other, UnitKind::Scout));
    world.apply(S::Diplomacy(DiplomacyView {
        revision: world.subscription,
        viewer: world.me().unwrap(),
        seats: vec![DiplomacySeat {
            player: other,
            name: None,
            stance: DiplomaticStance::Neutral,
            offer: AllianceOffer::None,
            truce_seconds: 0,
        }],
        ..Default::default()
    }));
    assert!(world.visible_enemies().is_empty());
    assert_eq!(
        world
            .visible_neutrals()
            .iter()
            .map(|unit| unit.id())
            .collect::<Vec<_>>(),
        [EntityId(10)]
    );
}

#[test]
fn the_guest_can_negotiate_and_never_targets_a_truce_partner() {
    use crate::{DealAction::*, DealTerms};
    let mut world = started();
    let player = PlayerId(1);
    world
        .units
        .insert(EntityId(10), unit(10, player, UnitKind::Militia));
    world.apply(S::Diplomacy(DiplomacyView {
        revision: world.subscription,
        viewer: world.me().unwrap(),
        seats: vec![DiplomacySeat {
            player,
            name: None,
            stance: DiplomaticStance::Enemy,
            offer: AllianceOffer::None,
            truce_seconds: 30,
        }],
        ..Default::default()
    }));
    assert_eq!(world.diplomacy().unwrap().truce_seconds(player), 30);
    assert!(world.visible_enemies().is_empty());
    assert!(world.unit(EntityId(10)).is_some());
    for action in [
        Seats,
        Offer(DealTerms {
            truce_seconds: 60,
            ..Default::default()
        }),
        Accept { offer: 1 },
        Refuse { offer: 2 },
        Withdraw { offer: 3 },
    ] {
        let order = Order::Deal {
            player,
            action: action.clone(),
        };
        assert_eq!(
            order.message(5),
            Some(C::DealOrder {
                sequence: 5,
                player,
                action
            })
        );
    }
    assert!(
        Order::Deal {
            player,
            action: Offer(DealTerms::default())
        }
        .message(5)
        .is_none()
    );
}

#[test]
fn the_king_and_recent_captures_follow_the_viewers_replacement() {
    use crate::{
        ConquestEvent, ConquestKind, CrownState, DiplomacyEntry, DiplomacyMessage, TileCoord,
    };
    let mut world = started();
    let viewer = world.me().unwrap();
    let crown = CrownState::Away {
        king: EntityId(10),
        exile_at: 2345,
    };
    let event = ConquestEvent {
        attacker: None,
        tick: 40,
        winner: viewer,
        loser: PlayerId(2),
        entity: EntityId(20),
        at: TileCoord::new(8, 3),
        kind: ConquestKind::SeatCaptured,
    };
    let frame = DiplomacyView {
        revision: world.subscription,
        viewer,
        ..Default::default()
    };
    world.apply(S::Diplomacy(DiplomacyView {
        crown: Some(crown),
        log: vec![DiplomacyEntry {
            id: 2,
            from: event.loser,
            to: viewer,
            message: DiplomacyMessage::Conquest(event),
        }],
        ..frame.clone()
    }));
    assert_eq!(world.king(), Some(crown));
    assert_eq!(world.conquests().collect::<Vec<_>>(), vec![event]);
    world.apply(S::Diplomacy(frame));
    assert!(world.king().is_none());
    assert_eq!(world.conquests().count(), 0);
}

#[test]
fn the_first_decision_can_see_its_own_seated_king_before_the_diplomacy_frame() {
    use crate::{BuildingKind, ConstructionState, CrownState, GarrisonUnitState};
    let mut world = started();
    let viewer = world.me().unwrap();
    let capital = EntityId(20);
    let king = EntityId(30);
    let mut town = world.buildings.get(&capital).unwrap().state();
    town.kind = BuildingKind::TownCenter;
    town.construction = ConstructionState::Complete;
    town.progress_permille = 1000;
    town.garrison.push(GarrisonUnitState {
        id: king,
        kind: UnitKind::King,
        hp: 75,
        max_hp: 75,
        steward: None,
        governor: None,
        vassal: None,
    });
    town.player = PlayerId(viewer.0 + 1);
    world.buildings.insert(capital, town.clone());
    assert_eq!(world.king(), None);
    town.player = viewer;
    world.buildings.insert(capital, town);
    assert_eq!(world.king(), Some(CrownState::Seated { king, capital }));
    assert_eq!(world.domain_seats().next().unwrap().id(), capital);
    let away = CrownState::Away {
        king,
        exile_at: 3000,
    };
    world.apply(S::Diplomacy(DiplomacyView {
        revision: world.subscription,
        viewer,
        crown: Some(away),
        ..Default::default()
    }));
    assert_eq!(world.king(), Some(away));
}
