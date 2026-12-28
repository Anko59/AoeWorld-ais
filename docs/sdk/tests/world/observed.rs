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

#[test]
fn repeated_ids_keep_the_last_change_relative_to_the_held_record() {
    let mut mirror = Mirror::new(&welcome()).unwrap();
    let held = unit(1, ME, UnitKind::Scout);
    let mut moving = held;
    moving.moving = true;
    for (n, units) in [vec![held], vec![held], vec![moving, held]]
        .into_iter()
        .enumerate()
    {
        assert!(
            mirror
                .observe(Observation {
                    tick: Tick(n as u64),
                    units,
                    players: vec![player(0, Age::Dark)],
                    ..Default::default()
                })
                .is_empty()
        );
    }
    assert_eq!(mirror.world().unit(held.id).unwrap().state, moving);
}

#[test]
fn unchanged_casualties_stay_quiet_after_the_death_history_fills() {
    let mut mirror = Mirror::new(&welcome()).unwrap();
    let mut socket = World::from_welcome(&welcome()).unwrap();
    socket.subscription = 1;
    let players = vec![player(0, Age::Dark)];
    mirror.observe(Observation {
        players: players.clone(),
        ..Default::default()
    });
    socket.apply(M::Snapshot {
        revision: 1,
        tick: Tick(0),
        units: vec![],
        buildings: vec![],
        players,
    });
    // More simultaneous casualties than the bounded set can remember.
    // Only the socket's first tick lists them all as changed.
    let mut units: Vec<_> = (1..=9_000)
        .map(|id| {
            let mut u = unit(1, FOE, UnitKind::Scout);
            u.id = EntityId(id);
            u.hp = 0;
            u.task = UnitTask::Dying;
            u.death_tick = Some(Tick(1));
            u
        })
        .collect();
    for n in 1..=4 {
        let changed_units = match n {
            1 => units.clone(),
            3 => {
                units[0].facing = 1;
                vec![units[0]]
            }
            _ => vec![],
        };
        let events = mirror.observe(Observation {
            tick: Tick(n),
            units: units.clone(),
            ..Default::default()
        });
        let reference = socket.apply(M::Tick {
            revision: 1,
            tick: Tick(n),
            changed_units,
            removals: vec![],
            changed_players: vec![],
            changed_buildings: vec![],
            building_removals: vec![],
        });
        assert_eq!(events.len(), reference.len(), "tick {n}");
        assert_eq!(events, reference);
        if n == 2 || n == 4 {
            assert!(events.is_empty());
        }
    }
}

#[test]
fn a_whole_observation_keeps_the_received_records_in_place() {
    let mut mirror = Mirror::new(&welcome()).unwrap();
    let mut last = None;
    for n in 0..3 {
        let units: Vec<_> = (1..=200)
            .map(|id| unit(id, ME, UnitKind::Villager))
            .collect();
        let pointer = units.as_ptr();
        let players = vec![player(0, Age::Dark)];
        mirror.observe(Observation {
            units,
            tick: Tick(n),
            players,
            ..Default::default()
        });
        if n > 0 {
            let world = mirror.world();
            assert!(std::ptr::eq(
                world.units.get(&EntityId(1)).unwrap(),
                pointer
            ));
            // The test census lists zero villagers. A reservation hint
            // must never change which units a guest sees.
            assert_eq!(world.my_units(Some(UnitKind::Villager)).len(), 200);
            assert!(world.visible_enemies().is_empty());
            last = Some(world.clone());
        }
    }
    let newcomer = unit(201, FOE, UnitKind::Scout);
    mirror.apply(M::Tick {
        revision: 1,
        tick: Tick(3),
        changed_units: vec![newcomer],
        removals: vec![EntityId(2)],
        changed_buildings: vec![],
        building_removals: vec![],
        changed_players: vec![],
    });
    let snapshot = last.unwrap();
    assert_eq!(snapshot.my_units(None).len(), 200);
    assert!(snapshot.visible_enemies().is_empty());
    assert_eq!(mirror.world().my_units(None).len(), 199);
    assert_eq!(mirror.world().visible_enemies()[0].state, newcomer);
}

#[test]
fn a_guest_collecting_its_own_records_knows_the_remaining_count() {
    fn check(mut records: impl Iterator, n: usize) {
        for left in (0..=n).rev() {
            assert_eq!(records.size_hint(), (left, Some(left)));
            assert_eq!(records.next().is_some(), left > 0);
        }
    }

    let mut mirror = Mirror::new(&welcome()).unwrap();
    let mut dying = unit(3, ME, UnitKind::Scout);
    dying.death_tick = Some(Tick(0));
    let mut dead = unit(4, ME, UnitKind::Scout);
    dead.hp = 0;
    for n in 0..4 {
        let buildings = (1..=12)
            .map(|id| {
                let mine = id > n * 3;
                building(
                    id,
                    if mine { ME } else { FOE },
                    ConstructionState::UnderConstruction,
                )
            })
            .collect();
        mirror.observe(Observation {
            tick: Tick(u64::from(n)),
            units: vec![
                unit(1, ME, UnitKind::Villager),
                unit(2, FOE, UnitKind::Scout),
                dying,
                dead,
                unit(5, ME, UnitKind::Scout),
            ],
            buildings,
            buildings_full: n == 0,
            players: vec![player(0, Age::Dark)],
            ..Default::default()
        });
        let world = mirror.world();
        if n > 0 {
            check(world.own_units(None).map(|u| u.id()), 2);
        }
        check(
            world.own_buildings(None).map(|b| b.id()),
            12 - 3 * n as usize,
        );
        assert_eq!(world.known_enemy_buildings().len(), 3 * n as usize);
        assert_eq!(world.own_units(Some(UnitKind::Scout)).count(), 1);
    }
}
