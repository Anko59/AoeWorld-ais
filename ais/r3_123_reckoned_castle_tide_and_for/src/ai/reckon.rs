//! The fight reckoned before it is fought: what one man of a kind does to another (attack, armour,
//! reload, health, class bonus), and two mixed forces set against each other by the square law.
//! (The table and the sums are those of Counter Ledger, r3_100.)
use aoe_sdk::{Unit, UnitKind as U, rules};
use std::collections::BTreeMap;

/// A body of men: how many (weighted by health) of each kind.
pub type Force = BTreeMap<U, f64>;

#[derive(Clone, Copy)]
struct Stat {
    hp: f64,
    blow: f64,
    shot: bool,
    skin: f64,
    hide: f64,
    beat: f64,
    fast: bool,
}

fn stat(kind: U) -> Stat {
    let row = |hp, blow, shot, skin, hide, beat, fast| Stat { hp, blow, shot, skin, hide, beat, fast };
    match kind {
        U::Villager => row(25., 3., false, 0., 0., 2., false),
        U::Scout => row(45., 5., false, 0., 2., 2., true),
        U::Militia => row(40., 4., false, 0., 1., 2., false),
        U::ManAtArms => row(45., 6., false, 0., 1., 2., false),
        U::LongSwordsman => row(60., 9., false, 1., 1., 2., false),
        U::TwoHandedSwordsman => row(65., 12., false, 1., 1., 2., false),
        U::Champion => row(70., 14., false, 1., 1., 2., false),
        U::Spearman => row(45., 3., false, 0., 0., 3., false),
        U::Pikeman => row(55., 4., false, 0., 0., 3., false),
        U::Halberdier => row(60., 6., false, 0., 0., 3., false),
        U::Archer => row(30., 4., true, 0., 0., 2., false),
        U::Crossbowman => row(35., 5., true, 0., 0., 2., false),
        U::Arbalester => row(40., 6., true, 0., 0., 2., false),
        U::Skirmisher => row(30., 2., true, 0., 3., 3., false),
        U::EliteSkirmisher => row(35., 3., true, 0., 4., 3., false),
        U::Knight => row(100., 10., false, 2., 2., 1.8, true),
        U::Cavalier => row(120., 12., false, 2., 2., 1.8, true),
        U::Paladin => row(160., 14., false, 2., 3., 1.9, true),
        U::LightCavalry => row(60., 7., false, 0., 2., 2., true),
        U::Hussar => row(75., 7., false, 0., 2., 1.9, true),
        U::CavalryArcher => row(50., 6., true, 0., 0., 2., true),
        U::HeavyCavalryArcher => row(60., 7., true, 1., 0., 2., true),
        U::CamelRider => row(100., 6., false, 0., 0., 2., true),
        U::HeavyCamelRider => row(120., 7., false, 0., 0., 2., true),
        U::HandCannoneer => row(40., 17., true, 1., 0., 3.45, false),
        U::Scorpion => row(40., 14., true, 0., 7., 3.6, false),
        U::Mangonel => row(50., 40., false, 0., 6., 6., false),
        _ => {
            // Somebody else's own unit: like the common one that fights the same way.
            let p = rules::unit_profile(kind);
            if p.siege || !p.armed {
                row(175., 0., false, -3., 180., 5., false)
            } else if rules::unit_counter_bonus(U::Spearman, kind) > 5 {
                stat(if p.range >= 3 { U::CavalryArcher } else { U::Knight })
            } else {
                stat(if p.range >= 3 { U::Crossbowman } else { U::LongSwordsman })
            }
        }
    }
}

/// Damage a second of one of `a` on one of `b`, the walk under fire taken off.
fn sting(a: U, b: U) -> f64 {
    let (x, y) = (stat(a), stat(b));
    if x.blow <= 0. {
        return 0.;
    }
    let armour = if x.shot { y.hide } else { y.skin };
    let bonus = f64::from(rules::unit_counter_bonus(a, b));
    let walk = match (x.shot, y.shot, x.fast) {
        (false, true, false) => 0.72,
        (false, true, true) => 0.94,
        (false, false, _) => 0.92,
        _ => 1.,
    };
    ((x.blow - armour).max(0.) + bonus).max(1.) / x.beat * walk
}

/// The part of one `b` that one `a` fells in a second.
pub fn toll(a: U, b: U) -> f64 {
    sting(a, b) / stat(b).hp
}

/// The part of one `b` that a fort full of men fells in a second: some eight arrows of six.
pub fn arrow_toll(b: U) -> f64 {
    let y = stat(b);
    8.0 * (6.0 - y.hide).max(1.0) / 2.0 / y.hp
}

pub fn shoots(kind: U) -> bool {
    stat(kind).shot
}

/// Our strength over theirs: 1 is an even fight.
pub fn odds(ours: &Force, theirs: &Force) -> f64 {
    let (n, m) = (ours.values().sum::<f64>(), theirs.values().sum::<f64>());
    if m < 0.5 {
        return 99.;
    }
    if n < 0.5 {
        return 0.01;
    }
    let rate = |a: &Force, b: &Force, size: f64| {
        a.iter()
            .map(|(x, k)| {
                k * b.iter().map(|(y, j)| j / size * sting(*x, *y) / stat(*y).hp).sum::<f64>()
            })
            .sum::<f64>()
    };
    (rate(ours, theirs, m) * n / (rate(theirs, ours, n) * m).max(1e-9)).sqrt().min(99.)
}

pub fn force<'a>(units: impl IntoIterator<Item = &'a Unit>) -> Force {
    let mut all = Force::new();
    for u in units {
        *all.entry(u.kind()).or_default() += 0.25 + 0.75 * f64::from(u.health());
    }
    all
}
