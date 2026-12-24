use crate::{Event, UnitKind, UnitTask};
use aoe_core::{EntityId, Tick};
use aoe_protocol::HitState;

use super::{ME, started, tick, unit};

#[test]
fn own_units_hit_and_killed_raise_events() {
    let mut world = started();
    let mut hit = unit(2, ME, UnitKind::Villager);
    hit.last_hit = Some(HitState {
        attacker: EntityId(40),
        tick: Tick(9),
    });
    hit.hp = 10;
    let events = tick(&mut world, 9, |d| d.units.push(hit));
    assert_eq!(
        events,
        [Event::UnderAttack {
            target: EntityId(2),
            attacker: Some(EntityId(40)),
            building: false,
            tile: hit.position.tile_floor(),
        }]
    );
    hit.task = UnitTask::Dying;
    hit.hp = 0;
    hit.death_tick = Some(Tick(10));
    let events = tick(&mut world, 10, |d| d.units.push(hit));
    assert!(matches!(events[..], [Event::UnitDied { mine: true, .. }]));
    assert_eq!(world.my_units(Some(UnitKind::Villager)).len(), 0);
}

#[test]
fn a_villager_returning_from_shelter_only_reports_new_damage() {
    let mut world = started();
    let mut worker = unit(2, ME, UnitKind::Villager);
    worker.last_hit = Some(HitState {
        attacker: EntityId(40),
        tick: Tick(9),
    });
    assert!(
        tick(&mut world, 9, |d| d.units.push(worker))
            .iter()
            .any(Event::is_threat)
    );
    tick(&mut world, 10, |d| d.removals.push(worker.id));

    assert!(
        !tick(&mut world, 15, |d| d.units.push(worker))
            .iter()
            .any(Event::is_threat)
    );
    tick(&mut world, 16, |d| d.removals.push(worker.id));

    worker.last_hit = Some(HitState {
        attacker: EntityId(40),
        tick: Tick(17),
    });
    assert!(
        tick(&mut world, 17, |d| d.units.push(worker))
            .iter()
            .any(Event::is_threat)
    );
}
