//! The timetable: what the realm must have by when. Everything else reads it, and scouting bends it.

/// (second, Villagers, soldiers, Barracks and other schools, Town Centers)
const TABLE: [(u64, u32, u32, u32, u32); 10] = [
    (0, 3, 0, 0, 1),
    (420, 22, 0, 0, 1),
    (660, 30, 6, 1, 1),
    (900, 40, 18, 3, 1),
    (1200, 56, 34, 4, 2),
    (1800, 95, 70, 7, 3),
    (2400, 130, 130, 11, 4),
    (3000, 160, 200, 16, 5),
    (3600, 180, 260, 20, 6),
    (5400, 200, 400, 28, 7),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct Targets {
    pub villagers: u32,
    pub soldiers: u32,
    pub schools: u32,
    pub towns: u32,
}

/// The targets at `second`, between two rows in proportion.
pub fn at(second: u64) -> Targets {
    let mut last = TABLE[0];
    for row in TABLE {
        if row.0 >= second {
            let span = (row.0 - last.0).max(1);
            let part = second.saturating_sub(last.0).min(span);
            let mix = |a: u32, b: u32| a + ((u64::from(b.saturating_sub(a)) * part) / span) as u32;
            return Targets {
                villagers: mix(last.1, row.1),
                soldiers: mix(last.2, row.2),
                schools: mix(last.3, row.3),
                towns: mix(last.4, row.4),
            };
        }
        last = row;
    }
    Targets { villagers: last.1, soldiers: last.2, schools: last.3, towns: last.4 }
}
