//! Plans tried out on paper before anybody marches. Each rival is played through second by second:
//! our men against his, his forts shooting, his schools sending one man after another, our stragglers
//! coming up late. What is won, what is lost and what the empty town at home risks make one number,
//! and the best plan is taken or none. The same play decides in the field whether a host fights on.
use super::reckon::{self, Force};
use super::{Ai, Known, Turn, gap, near, trains};
use aoe_sdk::{BuildingKind as B, TileCoord, UnitKind as U, rules};
use std::collections::BTreeMap;

/// What a man is worth in food, wood and gold; 70 is a swordsman.
fn price(kind: U) -> f64 {
    let c = rules::unit_cost(kind);
    let sum = c.food + c.wood + c.gold;
    if sum == 0 { 1.0 } else { f64::from(sum) / 70.0 }
}

pub fn value(force: &Force) -> f64 {
    force.iter().map(|(k, n)| price(*k) * n).sum()
}

pub fn scaled(force: &Force, by: f64) -> Force {
    force.iter().map(|(k, n)| (*k, n * by)).collect()
}

/// One side of a fight: who is there, and who comes later and when.
#[derive(Default)]
pub struct Side {
    pub now: Force,
    pub later: Vec<(f64, Force)>,
    /// Forts that shoot for this side.
    pub forts: f64,
}

pub struct Outcome {
    /// Worth of the men left on our side and on theirs.
    pub kept: f64,
    pub left: f64,
    pub lost: f64,
    pub killed: f64,
    pub won: bool,
}

/// Seconds between two looks at the fight on paper.
const STEP: f64 = 2.0;

/// Plays a fight for at most four minutes.
pub fn play(ours: &Side, theirs: &Side) -> Outcome {
    let kinds = |side: &Side| {
        let mut all: BTreeMap<U, f64> = BTreeMap::new();
        for (k, n) in side.later.iter().flat_map(|(_, f)| f) {
            *all.entry(*k).or_default() += n * 0.0;
        }
        for (k, n) in &side.now {
            *all.entry(*k).or_default() += n;
        }
        all.into_iter().collect::<Vec<(U, f64)>>()
    };
    let (mut a, mut b) = (kinds(ours), kinds(theirs));
    // How much of one `y` a single `x` takes off in a second.
    let table = |x: &[(U, f64)], y: &[(U, f64)]| -> Vec<Vec<f64>> {
        x.iter()
            .map(|(i, _)| y.iter().map(|(j, _)| reckon::toll(*i, *j)).collect())
            .collect()
    };
    let (hit, back) = (table(&a, &b), table(&b, &a));
    let shot_a: Vec<f64> = a.iter().map(|(k, _)| reckon::arrow_toll(*k)).collect();
    let shot_b: Vec<f64> = b.iter().map(|(k, _)| reckon::arrow_toll(*k)).collect();
    let sum = |x: &[(U, f64)]| x.iter().map(|(_, n)| n).sum::<f64>();
    let worth = |x: &[(U, f64)]| x.iter().map(|(k, n)| price(*k) * n).sum::<f64>();
    let total = |s: &Side| value(&s.now) + s.later.iter().map(|(_, f)| value(f)).sum::<f64>();
    let (all_a, all_b) = (total(ours), total(theirs));
    let mut clock = 0.0;
    let mut wave = (0, 0);
    let join = |side: &Side, at: &mut usize, x: &mut Vec<(U, f64)>, clock: f64| {
        while side.later.get(*at).is_some_and(|(t, _)| *t <= clock) {
            for (k, n) in &side.later[*at].1 {
                if let Some(e) = x.iter_mut().find(|e| e.0 == *k) {
                    e.1 += n;
                }
            }
            *at += 1;
        }
    };
    while clock < 240.0 {
        join(ours, &mut wave.0, &mut a, clock);
        join(theirs, &mut wave.1, &mut b, clock);
        let (n, m) = (sum(&a), sum(&b));
        let more = (wave.0 < ours.later.len(), wave.1 < theirs.later.len());
        if (n < 0.5 && !more.0) || (m < 0.5 && !more.1) {
            break;
        }
        // Only so many blades find room round an enemy; arrows find it always.
        let room = |x: &[(U, f64)], own: f64, foe: f64| -> Vec<f64> {
            let part = ((3.0 * foe + 8.0) / own.max(1.0)).min(1.0);
            x.iter().map(|(k, c)| c * if reckon::shoots(*k) { 1.0 } else { part }).collect()
        };
        let (strike_a, strike_b) = (room(&a, n, m), room(&b, m, n));
        let loss = |rate: &[Vec<f64>], strikers: &[f64], y: &[(U, f64)], size: f64| -> Vec<f64> {
            y.iter()
                .enumerate()
                .map(|(j, (_, c))| {
                    let blows: f64 =
                        strikers.iter().zip(rate).map(|(s, row)| s * row[j]).sum::<f64>();
                    blows * c / size.max(1.0) * STEP
                })
                .collect()
        };
        let mut off_b = loss(&hit, &strike_a, &b, m);
        let mut off_a = loss(&back, &strike_b, &a, n);
        for (j, (_, c)) in b.iter().enumerate() {
            off_b[j] += ours.forts * shot_b[j] * c / m.max(1.0) * STEP;
        }
        for (i, (_, c)) in a.iter().enumerate() {
            off_a[i] += theirs.forts * shot_a[i] * c / n.max(1.0) * STEP;
        }
        for (e, off) in a.iter_mut().zip(off_a) {
            e.1 = (e.1 - off).max(0.0);
        }
        for (e, off) in b.iter_mut().zip(off_b) {
            e.1 = (e.1 - off).max(0.0);
        }
        clock += STEP;
    }
    let rest = |side: &Side, at: usize| side.later[at..].iter().map(|(_, f)| value(f)).sum::<f64>();
    let kept = worth(&a) + rest(ours, wave.0);
    let left = worth(&b) + rest(theirs, wave.1);
    Outcome {
        kept,
        left,
        lost: (all_a - kept).max(0.0),
        killed: (all_b - left).max(0.0),
        won: left < all_b * 0.1 && kept > 1.0,
    }
}

/// A march worth making: at whom, with what part of the army, and what it promises.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub victim: u64,
    pub share: f64,
    pub gain: f64,
}

impl Ai {
    /// The army an average realm keeps at this minute: what nobody saw is not nothing.
    fn usual(&self, minute: f64) -> f64 {
        let row = [(0.0, 0.0), (20.0, 5.0), (30.0, 14.0), (40.0, 28.0), (50.0, 55.0), (60.0, 90.0)];
        for w in row.windows(2) {
            if minute < w[1].0 {
                return w[0].1 + (w[1].1 - w[0].1) * (minute - w[0].0) / (w[1].0 - w[0].0);
            }
        }
        90.0
    }

    /// His side as it will stand when we arrive: men seen, men never seen, forts, schools.
    fn defence(&self, minute: f64, owner: u64) -> Side {
        let mut now = self.war.host_of(owner);
        let mut blades = 0.0;
        let mut forts: f64 = 0.0;
        let mut schools: f64 = 0.0;
        for k in self.known.values().filter(|k| k.owner == owner) {
            match k.kind {
                B::TownCenter => forts += 1.0,
                B::Castle | B::Keep => forts += 1.6,
                B::Barracks | B::ArcheryRange | B::Stable => schools += 1.0,
                _ => {}
            }
        }
        // Half of what is usual, unless more of it was seen already. Where only a corner of the
        // realm is known the rest may hold anything.
        let seen: f64 = value(&now);
        let hidden = self.usual(minute) * if schools >= 2.0 { 0.5 } else { 0.65 } - seen;
        if hidden > 0.0 {
            blades += hidden;
        }
        let sword = if minute < 28.0 { U::ManAtArms } else { U::LongSwordsman };
        if blades > 0.0 {
            *now.entry(sword).or_default() += blades;
        }
        let later = (1..=4)
            .map(|i| (f64::from(i) * 25.0, Force::from([(sword, f64::max(schools, 1.0))])))
            .collect();
        // A host meets one town after the other, never all forts at once.
        Side { now, later, forts: forts.clamp(0.0, 3.0) * 0.6 }
    }

    /// Every rival in reach is attacked on paper with a half, two thirds and four fifths of the men
    /// at hand; what stays behind is set against the strongest neighbour who might come meanwhile.
    pub fn best_plan(
        &self,
        turn: &Turn<'_>,
        men: &Force,
        rams: usize,
        from: TileCoord,
        taken: &[u64],
        shares: &[f64],
    ) -> Option<Plan> {
        let minute = turn.world.seconds() as f64 / 60.0;
        let mut rivals: BTreeMap<u64, (f64, f64)> = BTreeMap::new();
        for (id, k) in self.known.iter().filter(|(_, k)| trains(k.kind)) {
            if self.bad_target(*id) || taken.contains(&k.owner) {
                continue;
            }
            let entry = rivals.entry(k.owner).or_insert((f64::MAX, 0.0));
            entry.0 = entry.0.min(gap(k.center(), from));
            // The last Town Center brings the whole realm.
            entry.1 += if k.kind == B::TownCenter { 45.0 } else { 8.0 };
        }
        let mut near_by: Vec<(u64, f64, f64)> =
            rivals.into_iter().map(|(who, (far, prize))| (who, far, prize)).collect();
        near_by.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        near_by.truncate(8);
        let sides: Vec<(u64, f64, f64, Side)> = near_by
            .into_iter()
            .map(|(who, far, prize)| (who, far, prize, self.defence(minute, who)))
            .collect();
        let mut best: Option<Plan> = None;
        for share in shares {
            let host = Side { now: scaled(men, *share), ..Side::default() };
            // At home the roofs shoot for us.
            let guard = Side { now: scaled(men, 1.0 - share), later: Vec::new(), forts: 1.0 };
            // Each neighbour's raid is played once for this guard, whoever the victim is.
            let raids: Vec<(u64, f64)> = sides
                .iter()
                .filter(|(_, far, _, _)| *far < 110.0)
                .map(|(who, far, _, side)| {
                    // Seldom does a neighbour send more than half of his men.
                    let raid = Side { now: scaled(&side.now, 0.5), ..Side::default() };
                    let end = play(&guard, &raid);
                    (*who, (end.left - end.kept).max(0.0) * (1.2 - far / 110.0))
                })
                .collect();
            let risk = |victim: u64| {
                raids.iter().filter(|(who, _)| *who != victim).map(|r| r.1).fold(0.0, f64::max)
            };
            for (who, far, prize, side) in &sides {
                let mut side = Side {
                    now: side.now.clone(),
                    later: side.later.clone(),
                    forts: side.forts,
                };
                if rams >= 2 {
                    side.forts *= 0.55;
                }
                let end = play(&host, &side);
                if !end.won {
                    continue;
                }
                let mut gain = prize.min(160.0) + end.killed - 1.3 * end.lost - far * 0.35;
                if self.war.feared(*who, turn.now) {
                    gain -= 60.0;
                }
                gain -= risk(*who);
                if best.is_none_or(|b| gain > b.gain) {
                    best = Some(Plan { victim: *who, share: *share, gain });
                }
            }
        }
        best
    }

    /// Whether men at `at` stand under the arrows of an enemy fort.
    pub fn under_fire(&self, at: TileCoord, reach: i32) -> bool {
        self.known.values().any(|k: &Known| {
            matches!(k.kind, B::TownCenter | B::Castle | B::Keep | B::GuardTower | B::WatchTower)
                && near(k.center(), at, reach)
        })
    }
}
