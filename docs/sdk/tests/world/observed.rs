//! A complete delivery and a sequence of socket frames must tell the same story.
use super::*;
use crate::{Mirror, Observation};

fn compare(mirror: &Mirror, socket: &World) {
    let seen = mirror.world();
    assert_eq!(seen.tick(), socket.tick());
    assert_eq!(seen.me(), socket.me());
    for kind in [None, Some(UnitKind::Scout), Some(UnitKind::Villager)] {
        assert_eq!(seen.my_units(kind), socket.my_units(kind));
        assert_eq!(seen.idle_units(kind), socket.idle_units(kind));
    }
    assert_eq!(seen.visible_enemies(), socket.visible_enemies());
    assert_eq!(seen.visible_neutrals(), socket.visible_neutrals());
    for id in 0..50 {
        assert_eq!(seen.unit(EntityId(id)), socket.unit(EntityId(id)));
    }
}

#[test]
fn whole_rosters_match_socket_events_through_hits_deaths_removals_and_reentry() {
    let mut mirror = Mirror::new(&welcome()).unwrap();
    let mut socket = World::from_welcome(&welcome()).unwrap();
    socket.subscription = 1;
    let mut previous = Vec::<GameplayUnitState>::new();
    for n in 0..80 {
        let mut units = Vec::new();
        for id in 1..50 {
            let phase = (u64::from(id) * 7 + n) % 17;
            if phase == 0 || phase == 11 {
                continue;
            }
            let owner = if id % 4 == 0 { FOE } else { ME };
            let kind = if id % 3 == 0 {
                UnitKind::Scout
            } else {
                UnitKind::Villager
            };
            let mut u = unit(id, owner, kind);
            u.moving = phase < 4;
            if phase >= 6 {
                u.last_hit = Some(HitState {
                    tick: Tick(n.saturating_sub(phase - 6)),
                    attacker: EntityId(50),
                });
            }
            if phase >= 13 {
                u.hp = 0;
                u.task = UnitTask::Dying;
                u.death_tick = Some(Tick(n.saturating_sub(phase - 13)));
            }
            units.push(u);
        }
        // An observation from a caller that did not sort its records.
        if n % 7 == 3 {
            units.reverse();
        }
        let players = vec![player(0, Age::Dark)];
        let frame = if n == 0 {
            M::Snapshot {
                revision: 1,
                tick: Tick(n),
                units: units.clone(),
                players: players.clone(),
                buildings: vec![],
            }
        } else {
            M::Tick {
                revision: 1,
                tick: Tick(n),
                changed_units: units
                    .iter()
                    .filter(|u| !previous.contains(u))
                    .copied()
                    .collect(),
                removals: previous
                    .iter()
                    .filter(|old| !units.iter().any(|u| u.id == old.id))
                    .map(|old| old.id)
                    .collect(),
                changed_buildings: vec![],
                building_removals: vec![],
                changed_players: vec![],
            }
        };
        let held = mirror.world().clone();
        previous = units.clone();
        let events = mirror.observe(Observation {
            tick: Tick(n),
            units,
            players,
            ..Default::default()
        });
        assert_eq!(events, socket.apply(frame), "at tick {n}");
        compare(&mirror, &socket);
        if n > 0 {
            assert_eq!(held.tick(), n - 1);
        }
        // A camera move can remove and introduce units between observations.
        if n % 9 == 8 {
            let entered = unit(49, ME, UnitKind::Scout);
            previous.retain(|u| !matches!(u.id.0, 1 | 49));
            previous.push(entered);
            let moved = M::ViewMoved {
                revision: 1,
                tick: Tick(n),
                entered: vec![entered],
                left: vec![EntityId(1)],
            };
            assert_eq!(mirror.apply(moved.clone()), socket.apply(moved));
            compare(&mirror, &socket);
        }
    }
}
