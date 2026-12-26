//! The lie of the land, which nobody tells us. A hit from above does five quarters of its damage and
//! one from below three, whatever the difference in height: so every hit we see is a match between
//! two tiles, and it says which of them lies higher. The ground gets a rating from these matches,
//! as chess players do. Where nothing was fought yet water is the first guess: land rises from it,
//! and how far that guess is to be trusted on this map is learnt from the hits as well.
use super::{Ai, Turn, gap, near, toward};
use aoe_sdk::{EntityId, PlayerId, TileCoord, Unit};
use std::collections::BTreeMap;

const CELL: i32 = 4;
const DROPS: usize = 72;

type Cell = (i32, i32);

fn cell(t: TileCoord) -> Cell {
    (t.x.div_euclid(CELL), t.y.div_euclid(CELL))
}

/// How much one kind of ours or theirs takes off another: how often each loss was seen, and what
/// the hit does on level ground once that is sure.
struct Blows {
    seen: [u16; DROPS],
    count: u32,
    level: Option<usize>,
}

/// +1 from above, 0 on the level, -1 from below; None for two hits at once and the like.
fn side(drop: usize, level: usize) -> Option<i32> {
    let (up, down) = (level * 5, level * 3);
    if drop == level {
        Some(0)
    } else if drop == up / 4 || drop == up.div_ceil(4) {
        Some(1)
    } else if drop == down / 4 || drop == down.div_ceil(4) {
        Some(-1)
    } else {
        None
    }
}

impl Blows {
    fn fit(&mut self) {
        let mut best = (0_u32, 0_u32, 0_usize, false);
        for level in 4..DROPS * 4 / 5 {
            let mut sums = [0_u32; 3];
            for (drop, n) in self.seen.iter().enumerate().filter(|(_, n)| **n > 0) {
                if let Some(s) = side(drop, level) {
                    sums[(s + 1) as usize] += u32::from(*n);
                }
            }
            let all: u32 = sums.iter().sum();
            // Only three different losses say for certain which of them is the level one.
            let sure = sums.iter().all(|s| *s * 25 >= self.count.max(1));
            if (all, sums[1]) > (best.0, best.1) {
                best = (all, sums[1], level, sure);
            }
        }
        self.level = (best.3 && best.0 * 2 > self.count).then_some(best.2);
        if self.count > 500 {
            // Armour and arrowheads change: old hits fade.
            self.count = 0;
            for n in &mut self.seen {
                *n /= 2;
                self.count += u32::from(*n);
            }
        }
    }
}

#[derive(Default)]
pub struct Ground {
    rating: BTreeMap<Cell, (f64, u32)>,
    blows: BTreeMap<(u16, usize, u16, usize), Blows>,
    health: BTreeMap<EntityId, (u16, u64)>,
    owners: Vec<PlayerId>,
    /// Tiles to the next water, and until when that answer holds.
    shore: BTreeMap<Cell, (f64, u64)>,
    /// How often water told the right side, and the wrong one.
    guess: (u32, u32),
    /// Our hits from above, level and below, then theirs.
    pub tally: [[u32; 3]; 2],
    /// Fights begun on a perch.
    pub perches: u32,
}

impl Ground {
    pub fn describe(&self) -> String {
        let [ours, theirs] = self.tally;
        format!(
            "ground {} cells, hits below/level/above ours {ours:?} theirs {theirs:?}, water {:?}, perches {}",
            self.rating.len(),
            self.guess,
            self.perches
        )
    }

    fn owner(&mut self, player: PlayerId) -> usize {
        self.owners.iter().position(|p| *p == player).unwrap_or_else(|| {
            self.owners.push(player);
            self.owners.len() - 1
        })
    }

    pub fn watch(&mut self, turn: &Turn<'_>) {
        let mut health = BTreeMap::new();
        for v in turn.units.iter().chain(turn.enemies.iter()) {
            let hit = v.state.last_hit;
            let at = hit.map_or(0, |h| h.tick.0);
            if v.state.hp < v.state.max_hp || at > 0 {
                health.insert(v.id(), (v.state.hp, at));
            }
            let Some(hit) = hit.filter(|h| h.tick.0 + 12 > turn.now) else { continue };
            // Whoever was not on the list had lost nothing yet.
            let (hp, last) = self.health.get(&v.id()).copied().unwrap_or((v.state.max_hp, 0));
            if at <= last || hp <= v.state.hp {
                continue;
            }
            let drop = usize::from(hp - v.state.hp);
            let Some(a) = turn.world.unit(hit.attacker) else { continue };
            if drop >= DROPS || a.owner() == v.owner() {
                continue;
            }
            self.learn(turn, &a, v, drop);
        }
        self.health = health;
    }

    fn learn(&mut self, turn: &Turn<'_>, a: &Unit, v: &Unit, drop: usize) {
        let key = (a.kind() as u16, self.owner(a.owner()), v.kind() as u16, self.owner(v.owner()));
        let blows = self
            .blows
            .entry(key)
            .or_insert_with(|| Blows { seen: [0; DROPS], count: 0, level: None });
        blows.seen[drop] = blows.seen[drop].saturating_add(1);
        blows.count += 1;
        if blows.count >= 16 && blows.count % 8 == 0 {
            blows.fit();
        }
        let Some(side) = blows.level.and_then(|level| side(drop, level)) else { return };
        self.tally[usize::from(!a.mine)][(side + 1) as usize] += 1;
        let (from, to) = (cell(a.tile()), cell(v.tile()));
        if from == to {
            return;
        }
        if side != 0 {
            let (wa, wv) = (self.water(turn, a.tile()), self.water(turn, v.tile()));
            if (wa - wv).abs() > 1.5 {
                if (wa > wv) == (side > 0) { self.guess.0 += 1 } else { self.guess.1 += 1 }
            }
        }
        let high = self.rating.get(&from).map_or(0.0, |r| r.0);
        let low = self.rating.get(&to).map_or(0.0, |r| r.0);
        let gap = high - low;
        // Above means above by one step at least, and level means level.
        let miss = match side {
            1 => (1.0 - gap).max(0.0),
            -1 => (-1.0 - gap).min(0.0),
            _ => -gap * 0.6,
        };
        for (at, step) in [(from, miss), (to, -miss)] {
            let r = self.rating.entry(at).or_insert((0.0, 0));
            r.0 = (r.0 + step * 0.22).clamp(-12.0, 12.0);
            r.1 += 1;
        }
    }

    /// Tiles to the nearest water that we know of, twelve at most.
    fn water(&mut self, turn: &Turn<'_>, tile: TileCoord) -> f64 {
        let at = cell(tile);
        if let Some((far, until)) = self.shore.get(&at)
            && *until > turn.now
        {
            return *far;
        }
        let mut far = 12.0_f64;
        for dy in (-12..=12_i32).step_by(3) {
            for dx in (-12..=12_i32).step_by(3) {
                let t = TileCoord::new(tile.x + dx, tile.y + dy);
                let away = f64::from(dx * dx + dy * dy).sqrt();
                if away < far && turn.world.known_water(t) {
                    far = away;
                }
            }
        }
        self.shore.insert(at, (far, turn.now + 400 * turn.hz));
        far
    }

    /// How high a tile lies, in steps against its surroundings.
    pub fn height(&mut self, turn: &Turn<'_>, tile: TileCoord) -> f64 {
        let (cx, cy) = cell(tile);
        let (mut sum, mut weight) = (0.0, 0.0);
        for dy in -1..=1 {
            for dx in -1..=1 {
                if let Some((h, n)) = self.rating.get(&(cx + dx, cy + dy)) {
                    let near = if dx == 0 && dy == 0 { 4.0 } else { 1.0 };
                    let w = near * f64::from((*n).min(12));
                    sum += h * w;
                    weight += w;
                }
            }
        }
        let learnt = if weight > 0.0 { sum / (weight + 4.0) } else { 0.0 };
        let (right, wrong) = (f64::from(self.guess.0) + 14.0, f64::from(self.guess.1) + 8.0);
        let trust = ((right - wrong) / (right + wrong)).max(0.0);
        let fade = 20.0 / (20.0 + weight);
        learnt + trust * fade * self.water(turn, tile) / 4.0
    }

    /// The share by which damage from `from` to `to` grows or shrinks.
    pub fn slope(&mut self, turn: &Turn<'_>, from: TileCoord, to: TileCoord) -> f64 {
        let rise = self.height(turn, from) - self.height(turn, to);
        0.25 * rise.clamp(-1.0, 1.0)
    }
}

impl Ai {
    /// The best ground within `reach` tiles of `at` to receive an enemy who comes from `foe`: he
    /// has to climb to us, and no arrow of his town reaches it. None when `at` is as good.
    pub fn perch(
        &mut self,
        turn: &Turn<'_>,
        at: TileCoord,
        foe: TileCoord,
        reach: i32,
    ) -> Option<TileCoord> {
        let world = turn.world;
        let mut ground = std::mem::take(&mut self.ground);
        let away = gap(at, foe);
        let mut rate = |tile: TileCoord| {
            // He stands five tiles before us, on his side.
            let before = toward(tile, foe, 5);
            let rise = (ground.height(turn, tile) - ground.height(turn, before)).clamp(-2.0, 2.0);
            rise - 0.06 * gap(tile, at)
        };
        let here = rate(at);
        let mut spots: Vec<(f64, TileCoord)> = Vec::new();
        for dy in (-reach..=reach).step_by(CELL as usize) {
            for dx in (-reach..=reach).step_by(CELL as usize) {
                let tile = TileCoord::new(at.x + dx, at.y + dy);
                if near(tile, at, reach)
                    && gap(tile, foe) > 8.0_f64.min(away * 0.6)
                    && world.passable(tile) == Some(true)
                    && !self.covered(tile)
                {
                    let score = rate(tile);
                    if score > here + 0.35 {
                        spots.push((score, tile));
                    }
                }
            }
        }
        self.ground = ground;
        spots.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        spots.into_iter().take(6).map(|(_, tile)| self.standable(world, tile)).find(|tile| {
            !self.covered(*tile) && (!world.land_known(at) || world.land_reachable(at, *tile))
        })
    }

    /// What the ground does for a group against these enemies: 1.0 on the level.
    pub fn footing(&mut self, turn: &Turn<'_>, ours: &[Unit], theirs: &[Unit]) -> f64 {
        if ours.is_empty() || theirs.is_empty() {
            return 1.0;
        }
        let mut sum = 0.0;
        for i in 0..8 {
            let a = ours[i * ours.len() / 8].tile();
            let b = theirs[i * theirs.len() / 8].tile();
            sum += self.ground.slope(turn, a, b);
        }
        1.0 + sum / 8.0
    }
}
