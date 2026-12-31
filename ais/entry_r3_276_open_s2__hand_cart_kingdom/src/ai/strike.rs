//! The first strike: a company that exists anyway goes for the town of a neighbour who has almost
//! no soldiers yet, long before the great hosts. Nothing is bought for it. Arming it on purpose
//! cost a third of our growth (study -2) or came too late, when Champions met it (-3 and -4).
use super::{Ai, FOE, View, gap, near};
use aoe_sdk::{BuildingKind as B, PlayerId, TileCoord};
use std::collections::BTreeMap;

/// The most a victim may lie from our nearest town, in tiles.
const REACH: f64 = 185.0;
/// After this moment the great hosts of the later war are the better plan.
const LATE: u64 = 2300;
pub const BLADES: usize = 19;

#[derive(Default)]
pub struct Strike {
    pub goal: Option<(PlayerId, TileCoord)>,
    said: Option<PlayerId>,
    pub left: u64,
}

impl Ai {
    /// Names the neighbour, or nobody when the land, the time or his strength speak against it.
    pub fn aim_strike(&mut self, v: &View<'_>) {
        if !v.castle() || v.now > LATE || self.strike.left > 0 || self.war.launched() > 0 {
            self.strike.goal = None;
            return;
        }
        if !self.due("strike", v.now, 8) {
            return;
        }
        let mut seats: BTreeMap<PlayerId, (f64, TileCoord)> = BTreeMap::new();
        for (id, k) in &self.known {
            if k.kind != B::TownCenter || self.banned(FOE, u64::from(id.0)) {
                continue;
            }
            let at = k.at();
            let score = gap(v.hold(at), at) - if k.royal { 45.0 } else { 0.0 };
            if gap(v.hold(at), at) > REACH
                || self.known.values().any(|c| c.kind == B::Castle && near(c.at(), at, 17))
            {
                continue;
            }
            let entry = seats.entry(k.owner).or_insert((score, at));
            if score < entry.0 {
                *entry = (score, at);
            }
        }
        // A neighbour with many towns has many soldiers, seen or not: the small one is the prey.
        let towns = |p: PlayerId| {
            self.known.values().filter(|k| k.owner == p && k.kind == B::TownCenter).count() as f64
        };
        let mut ranked: Vec<(f64, PlayerId, TileCoord)> = seats
            .into_iter()
            .map(|(p, (score, at))| (score + 5.0 * self.war.force_of(p) + 22.0 * towns(p), p, at))
            .filter(|(_, p, _)| self.war.force_of(*p) < 13.0)
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.strike.goal =
            ranked.into_iter().find(|(_, _, at)| v.approach(*at)).map(|(_, p, at)| (p, at));
        if self.strike.goal.map(|g| g.0) != self.strike.said {
            self.strike.said = self.strike.goal.map(|g| g.0);
            eprintln!("{}s strike at {:?}", v.now, self.strike.goal);
        }
    }
}
