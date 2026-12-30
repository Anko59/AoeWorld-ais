//! Hands without work. A budget in shares of the people says nothing about how many of them the
//! land can take: once the forests at the camps are gone, a third of the realm waits for trees.
//! Here the wishes are cut to the places that exist, the rest goes to mines, quarries and fields,
//! and what the mines bring buys the wood those fields cost. (From Working Harvest, r3_271.)
use super::{Ai, View};

const FOOD: usize = 0;
const WOOD: usize = 1;
const GOLD: usize = 2;
const STONE: usize = 3;

#[derive(Default)]
pub struct Slack {
    /// Working places beside our drop sites when they were last counted, by good.
    pub room: Option<[usize; 4]>,
    /// Idle hands: rises at once and sinks slowly, so that the wishes do not swing.
    loose: usize,
    since: Option<u64>,
    /// Many hands have been idle for a while.
    pub glut: bool,
}

impl Ai {
    pub fn slacken(&mut self, v: &View<'_>) {
        let n = v.v.len();
        let idle = v.v.iter().filter(|u| u.idle()).count();
        if idle > self.slack.loose {
            self.slack.loose = idle;
        } else if self.due("slack", v.now, 10) {
            self.slack.loose = self.slack.loose.saturating_sub(1 + n / 60).max(idle);
        }
        if !v.castle() || self.slack.loose <= 3 + n / 12 {
            self.slack.since = None;
            self.slack.glut = false;
            return;
        }
        let since = *self.slack.since.get_or_insert(v.now);
        self.slack.glut = v.now >= since + 20;
    }

    /// The wishes, cut to what the land offers. Their sum stays the number of hands.
    pub fn fit(&self, v: &View<'_>, want: [usize; 4]) -> [usize; 4] {
        let Some(room) = self.slack.room.filter(|_| v.castle()) else { return want };
        let s = v.eco.stockpile();
        let n = v.v.len();
        let mut fitted = want;
        // Two or three may still look for single trees far away.
        fitted[WOOD] = want[WOOD].min(room[WOOD] + 2 + n / 40);
        let cut = want[WOOD] - fitted[WOOD];
        let mut left = cut;
        if self.slack.glut {
            // Growers keep half of their share at least.
            left = left.max(self.slack.loose.min(cut + want[FOOD] / 2));
        }
        if left == 0 {
            return want;
        }
        // The survey counts five places a tile; a fifth of them is always blocked.
        let mine = if s.gold > 1600 { 0 } else { self.land.gold_room * 4 / 5 };
        let more = (left / 2).min(mine.saturating_sub(want[GOLD]));
        fitted[GOLD] += more;
        let quarry = if s.stone > 900 { 0 } else { self.land.stone_room * 4 / 5 };
        let more = (left - more).div_ceil(2).min(quarry.saturating_sub(want[STONE]));
        fitted[STONE] += more;
        fitted[FOOD] = n.saturating_sub(fitted[WOOD] + fitted[GOLD] + fitted[STONE]);
        fitted
    }
}
