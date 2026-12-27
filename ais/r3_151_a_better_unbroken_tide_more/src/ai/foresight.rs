//! Fights on paper before anybody walks: each rival in reach is played through in steps of two
//! seconds, our men against his, his forts shooting, his schools sending one man after another, and
//! what the empty town at home risks meanwhile is played as well. The same play says whether the
//! guard meets a raid in the open or under its roofs, and whether a band may leave at all.
//! (The play is that of Paper War, r3_123, as r3_137 uses it; band and roofs are changed.)
use super::reckon::{self, Force};
use super::{Ai, Ask, Turn, gap, near, trains};
use aoe_sdk::{BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind as U, distance_squared, rules};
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
#[derive(Clone, Default)]
pub struct Side {
    pub now: Force,
    pub later: Vec<(f64, Force)>,
    /// Forts that shoot for this side.
    pub forts: f64,
}

pub struct Outcome {
    /// Worth of the men left on our side.
    pub kept: f64,
    pub left: f64,
    pub lost: f64,
    pub killed: f64,
    pub won: bool,
}

/// Seconds between two looks at the fight on paper.
const STEP: f64 = 2.0;

fn kinds(side: &Side) -> Vec<(U, f64)> {
    let mut all: BTreeMap<U, f64> = side.now.clone();
    for k in side.later.iter().flat_map(|(_, f)| f.keys()) {
        all.entry(*k).or_default();
    }
    all.into_iter().collect()
}

/// Plays a fight for at most four minutes.
pub fn play(ours: &Side, theirs: &Side) -> Outcome {
    let (mut a, mut b) = (kinds(ours), kinds(theirs));
    // How much of one `y` a single `x` takes off in a second.
    let table = |x: &[(U, f64)], y: &[(U, f64)]| -> Vec<Vec<f64>> {
        x.iter().map(|(i, _)| y.iter().map(|(j, _)| reckon::toll(*i, *j)).collect()).collect()
    };
    let (hit, back) = (table(&a, &b), table(&b, &a));
    let shot = |x: &[(U, f64)]| x.iter().map(|(k, _)| reckon::arrow_toll(*k)).collect::<Vec<_>>();
    let (shot_a, shot_b) = (shot(&a), shot(&b));
    let bows = |x: &[(U, f64)]| x.iter().map(|(k, _)| reckon::shoots(*k)).collect::<Vec<_>>();
    let (bows_a, bows_b) = (bows(&a), bows(&b));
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
        let room = |x: &[(U, f64)], bow: &[bool], own: f64, foe: f64| -> Vec<f64> {
            let part = ((3.0 * foe + 8.0) / own.max(1.0)).min(1.0);
            x.iter().zip(bow).map(|((_, c), shoots)| c * if *shoots { 1.0 } else { part }).collect()
        };
        let (strike_a, strike_b) = (room(&a, &bows_a, n, m), room(&b, &bows_b, m, n));
        let loss = |rate: &[Vec<f64>], who: &[f64], y: &[(U, f64)], size: f64, forts: f64, shot: &[f64]| {
            y.iter()
                .enumerate()
                .map(|(j, (_, c))| {
                    let blows: f64 = who.iter().zip(rate).map(|(s, row)| s * row[j]).sum();
                    (blows + forts * shot[j]) * c / size.max(1.0) * STEP
                })
                .collect::<Vec<f64>>()
        };
        let off_b = loss(&hit, &strike_a, &b, m, ours.forts, &shot_b);
        let off_a = loss(&back, &strike_b, &a, n, theirs.forts, &shot_a);
        for (e, off) in a.iter_mut().zip(off_a).chain(b.iter_mut().zip(off_b)) {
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

/// The army an average living realm keeps at this minute, in swordsmen.
pub fn usual(minute: f64) -> f64 {
    const ROW: [(f64, f64); 8] = [
        (0.0, 0.0),
        (20.0, 4.0),
        (30.0, 16.0),
        (40.0, 36.0),
        (50.0, 74.0),
        (60.0, 124.0),
        (75.0, 230.0),
        (90.0, 350.0),
    ];
    for w in ROW.windows(2) {
        if minute < w[1].0 {
            return w[0].1 + (w[1].1 - w[0].1) * (minute - w[0].0) / (w[1].0 - w[0].0);
        }
    }
    350.0
}

/// A march worth making: at whom, with what part of the army, and what it promises.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub victim: u64,
    pub share: f64,
    pub gain: f64,
}

impl Ai {
    /// His side as it will stand when we arrive: men seen, men never seen, forts, schools.
    fn defence(&self, minute: f64, owner: u64) -> Side {
        let mut now = self.war.host_of(owner);
        let (mut forts, mut schools) = (0.0_f64, 0.0_f64);
        for k in self.known.values().filter(|k| k.owner == owner) {
            match k.kind {
                B::TownCenter => forts += 1.0,
                B::Castle | B::Keep => forts += 1.6,
                B::Barracks | B::ArcheryRange | B::Stable => schools += 1.0,
                _ => {}
            }
        }
        // What nobody saw is not nothing: half of what is usual, more where only a corner is known.
        let part = if schools >= 2.0 { 0.45 } else { 0.6 };
        let hidden = usual(minute).min(170.0) * part - value(&now);
        let sword = match minute {
            m if m < 28.0 => U::ManAtArms,
            m if m < 58.0 => U::LongSwordsman,
            _ => U::TwoHandedSwordsman,
        };
        if hidden > 0.0 {
            *now.entry(sword).or_default() += hidden;
        }
        let later = (1..=4)
            .map(|i| (f64::from(i) * 25.0, Force::from([(sword, schools.clamp(1.0, 14.0))])))
            .collect();
        // A host meets one town after the other, never all forts at once.
        Side { now, later, forts: forts.min(3.0) * 0.6 }
    }

    /// Every rival in reach is attacked on paper with several parts of the men at hand; what stays
    /// behind is set against the strongest neighbour who might come meanwhile.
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
        let mut close: Vec<(u64, f64, f64)> =
            rivals.into_iter().map(|(who, (far, prize))| (who, far, prize)).collect();
        close.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        close.truncate(9);
        let sides: Vec<(u64, f64, f64, Side)> = close
            .into_iter()
            .map(|(who, far, prize)| (who, far, prize, self.defence(minute, who)))
            .collect();
        let mut best: Option<Plan> = None;
        for share in shares {
            let host = Side { now: scaled(men, *share), ..Side::default() };
            // At home the roofs shoot for us.
            let guard = Side { now: scaled(men, 1.0 - share), later: Vec::new(), forts: 1.0 };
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
            for (who, far, prize, side) in &sides {
                let mut side = side.clone();
                if rams >= 2 {
                    side.forts *= 0.55;
                }
                let end = play(&host, &side);
                if !end.won {
                    continue;
                }
                let risk =
                    raids.iter().filter(|(other, _)| other != who).map(|r| r.1).fold(0.0, f64::max);
                let mut gain = prize.min(160.0) + end.killed - 1.3 * end.lost - far * 0.35 - risk;
                if self.war.feared(*who, turn.now) {
                    gain -= 60.0;
                }
                if best.is_none_or(|b| gain > b.gain) {
                    best = Some(Plan { victim: *who, share: *share, gain });
                }
            }
        }
        best
    }

    /// The Feudal band burns camps outside the arrows: it goes only where it beats the men he
    /// has, seen or not, and brings most of its own home. The parent sent eight men, lost eight
    /// for one, and had nobody at the gate five minutes later (s0063-07).
    pub fn band_pays(&self, turn: &Turn<'_>, men: &Force, owner: u64) -> bool {
        let minute = turn.world.seconds() as f64 / 60.0;
        let mut now = self.war.host_of(owner);
        let hidden = usual(minute + 2.0) * 0.8 - value(&now);
        if hidden > 0.0 {
            *now.entry(U::ManAtArms).or_default() += hidden;
        }
        let end = play(
            &Side { now: men.clone(), ..Side::default() },
            &Side { now, ..Side::default() },
        );
        end.won && end.kept > 0.6 * value(men)
    }

    /// A raid that the guard beats in the open is met in the open. Against one that it does not
    /// beat, men on foot go under the roof that is attacked, where each of them is one arrow more,
    /// and sally when the play says so. Returns whether the guard loses in the open.
    pub fn man_roofs(&mut self, turn: &mut Turn<'_>, reserve: &[Unit], armed: &[Unit]) -> bool {
        let now = turn.now;
        self.war.entering.retain(|_, until| *until > now);
        let world = turn.world;
        if (armed.is_empty() && self.war.manned == 0) || !self.due("defenders", now, 2 * turn.hz) {
            return self.war.losing && !armed.is_empty();
        }
        let roofs: Vec<_> = self.roofs.iter().filter_map(|id| world.building(*id)).collect();
        let mut lost = false;
        let mut under = 0;
        for roof in roofs {
            let at = roof.center();
            let inside: Vec<(EntityId, U)> = roof
                .garrison()
                .iter()
                .filter(|g| g.kind != U::Villager && g.kind != U::Steward)
                .map(|g| (g.id, g.kind))
                .collect();
            under += inside.len() as u32;
            let foes: Vec<Unit> = armed.iter().filter(|e| near(e.tile(), at, 20)).copied().collect();
            let mut out = foes.len() < 2;
            if !out {
                let mut ours = reckon::force(reserve.iter().filter(|u| near(u.tile(), at, 23)));
                for (_, kind) in &inside {
                    *ours.entry(*kind).or_default() += 0.6;
                }
                let end = play(
                    &Side { now: ours, later: Vec::new(), forts: 0.8 },
                    &Side { now: reckon::force(&foes), ..Side::default() },
                );
                // Out again only for a clear victory, in again only for a clear defeat.
                out = end.won && end.killed > 1.3 * end.lost;
                let beaten = !end.won && end.killed < 0.9 * end.lost;
                lost |= beaten;
                if !out && foes.len() >= 4 {
                    let most: usize = if roof.kind() == B::Castle { 20 } else { 10 };
                    let room = usize::from(roof.garrison_capacity())
                        .saturating_sub(roof.garrison().len())
                        .min(most.saturating_sub(inside.len()));
                    let mut hands: Vec<(bool, i64, EntityId)> = Vec::new();
                    for u in reserve {
                        let p = self.profile(u.kind());
                        if (beaten || u.health() < 0.55)
                            && !p.rider
                            && !p.siege
                            && !self.war.entering.contains_key(&u.id())
                            && near(u.tile(), at, 14)
                        {
                            hands.push((u.health() > 0.55, distance_squared(u.tile(), at), u.id()));
                        }
                    }
                    hands.sort_unstable();
                    let units: Vec<EntityId> = hands.into_iter().take(room).map(|h| h.2).collect();
                    if !units.is_empty() {
                        for id in &units {
                            self.war.entering.insert(*id, now + 9 * turn.hz);
                        }
                        under += units.len() as u32;
                        let order = Order::GarrisonSelection { units, building: roof.id() };
                        self.send(turn, order, Ask::Other("under the roof"));
                    }
                }
            }
            if out && !inside.is_empty() {
                for (id, _) in inside.into_iter().take(12) {
                    let order = Order::Ungarrison { building: roof.id(), unit: Some(id) };
                    self.send(turn, order, Ask::Other("sally"));
                }
            }
        }
        self.war.manned = under;
        self.war.losing = lost;
        lost
    }
}
