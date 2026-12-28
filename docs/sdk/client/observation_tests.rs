use super::*;

/// A small deterministic generator: the cases must not change between runs.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

fn entry_id(entry: &(u32, u8)) -> EntityId {
    EntityId(entry.0)
}

#[test]
fn one_walk_finds_the_changes_and_removals_the_lookups_found() {
    let mut dice = Dice(7);
    let mut both = 0;
    for case in 0..400 {
        let ids = 1 + dice.roll(40) as u32;
        let mut some = |ids: u32| -> Vec<(u32, u8)> {
            (0..ids)
                .filter_map(|id| {
                    if dice.roll(3) > 0 {
                        Some((id, dice.roll(3) as u8))
                    } else {
                        None
                    }
                })
                .collect()
        };
        let held: BTreeMap<EntityId, (u32, u8)> = some(ids)
            .into_iter()
            .map(|entry| (EntityId(entry.0), entry))
            .collect();
        let seen = some(ids + 3);
        let expected = difference_by_lookup(&held, &seen, entry_id);
        let walked = difference(&held, &seen, entry_id);
        assert_eq!(walked, expected, "case {case}: {held:?} then {seen:?}");
        both += usize::from(!walked.0.is_empty() && !walked.1.is_empty());
    }
    assert!(both > 100, "the cases must change and remove entries");
}

#[test]
fn nothing_held_or_nothing_seen_is_all_new_or_all_removed() {
    let held: BTreeMap<EntityId, (u32, u8)> = [(EntityId(3), (3, 0)), (EntityId(9), (9, 1))].into();
    let seen = vec![(3, 0), (9, 1)];
    assert_eq!(
        difference(&BTreeMap::<EntityId, (u32, u8)>::new(), &seen, entry_id),
        (seen.clone(), Vec::new())
    );
    assert_eq!(
        difference(&held, &[], entry_id),
        (Vec::new(), vec![EntityId(3), EntityId(9)])
    );
    assert_eq!(difference(&held, &seen, entry_id), (Vec::new(), Vec::new()));
}

#[test]
fn a_list_out_of_order_or_naming_an_id_twice_is_still_answered() {
    let held: BTreeMap<EntityId, (u32, u8)> = [
        (EntityId(1), (1, 0)),
        (EntityId(2), (2, 0)),
        (EntityId(5), (5, 0)),
    ]
    .into();
    for seen in [
        vec![(5, 0), (1, 1), (7, 0)],
        vec![(2, 0), (2, 1), (5, 0)],
        vec![(7, 0), (5, 1), (2, 0), (1, 0)],
    ] {
        assert_eq!(
            difference(&held, &seen, entry_id),
            difference_by_lookup(&held, &seen, entry_id),
            "{seen:?}"
        );
    }
    assert_eq!(
        difference(&held, &[(5, 0), (1, 1), (7, 0)], entry_id),
        (vec![(1, 1), (7, 0)], vec![EntityId(2)])
    );
}
