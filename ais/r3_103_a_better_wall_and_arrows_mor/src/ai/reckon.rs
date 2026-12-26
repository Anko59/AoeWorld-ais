//! Reckoning: a fight is played through in numbers before a man moves. Two bodies of men, with
//! their arrivals, their steel and the forts over them, are stepped second by second. The war
//! council asks it whom to attack and with how many, a host whether to stand or to fall back, the
//! town who must stay at home, and the schools which man they should make next.
//! (The numbers are the engine's own, web/interface/menu/units.js.)
use aoe_sdk::{Tech, Unit, UnitKind as U, rules};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub struct Stat {
    pub hp: f64,
    pub blow: f64,
    pub skin: f64,
    pub hide: f64,
    pub beat: f64,
    pub range: f64,
    pub speed: f64,
    pub price: f64,
    pub siege: bool,
    pub rider: bool,
}

pub fn stat(kind: U) -> Stat {
    let row = |hp, blow, skin, hide, beat, range, speed, price| Stat {
        hp,
        blow,
        skin,
        hide,
        beat,
        range,
        speed,
        price,
        siege: false,
        rider: speed > 1.3,
    };
    let siege = |hp, blow, skin, hide, beat, range, price| Stat {
        hp,
        blow,
        skin,
        hide,
        beat,
        range,
        speed: 0.62,
        price,
        siege: true,
        rider: false,
    };
    match kind {
        U::Villager => row(25., 3., 0., 0., 2., 1., 0.8, 50.),
        U::Scout => row(45., 5., 0., 2., 2., 1., 1.55, 80.),
        U::Militia => row(40., 4., 0., 1., 2., 1., 0.9, 70.),
        U::ManAtArms => row(45., 6., 0., 1., 2., 1., 0.96, 70.),
        U::LongSwordsman => row(60., 9., 1., 1., 2., 1., 0.96, 70.),
        U::TwoHandedSwordsman => row(65., 12., 1., 1., 2., 1., 0.96, 70.),
        U::Champion => row(70., 14., 1., 1., 2., 1., 0.96, 70.),
        U::Spearman => row(45., 3., 0., 0., 3., 1., 1.0, 60.),
        U::Pikeman => row(55., 4., 0., 0., 3., 1., 1.0, 60.),
        U::Halberdier => row(60., 6., 0., 0., 3., 1., 1.0, 60.),
        U::Archer => row(30., 4., 0., 0., 2., 4., 0.96, 70.),
        U::Crossbowman => row(35., 5., 0., 0., 2., 5., 0.96, 70.),
        U::Arbalester => row(40., 6., 0., 0., 2., 5., 0.96, 70.),
        U::Skirmisher => row(30., 2., 0., 3., 3., 4., 0.96, 60.),
        U::EliteSkirmisher => row(35., 3., 0., 4., 3., 5., 0.96, 60.),
        U::Knight => row(100., 10., 2., 2., 1.8, 1., 1.35, 135.),
        U::Cavalier => row(120., 12., 2., 2., 1.8, 1., 1.35, 135.),
        U::Paladin => row(160., 14., 2., 3., 1.9, 1., 1.35, 135.),
        U::LightCavalry => row(60., 7., 0., 2., 2., 1., 1.5, 80.),
        U::Hussar => row(75., 7., 0., 2., 1.9, 1., 1.5, 80.),
        U::CavalryArcher => row(50., 6., 0., 0., 2., 4., 1.4, 100.),
        U::HeavyCavalryArcher => row(60., 7., 1., 0., 2., 4., 1.4, 100.),
        U::CamelRider => row(100., 6., 0., 0., 2., 1., 1.45, 115.),
        U::HeavyCamelRider => row(120., 7., 0., 0., 2., 1., 1.45, 115.),
        U::HandCannoneer => row(40., 17., 1., 0., 3.45, 7., 0.96, 95.),
        U::General => row(350., 22., 5., 6., 1.8, 1., 1.4, 400.),
        U::Monk => row(30., 0., 0., 0., 2., 1., 0.7, 100.),
        U::Mangonel => siege(50., 40., 0., 6., 6., 7., 295.),
        U::Onager | U::SiegeOnager => siege(65., 60., 0., 8., 6., 8., 295.),
        U::Scorpion => siege(40., 11., 0., 7., 3.6, 7., 150.),
        U::HeavyScorpion => siege(60., 14., 1., 8., 3.6, 7., 150.),
        U::BombardCannon => siege(80., 40., 2., 5., 6.5, 12., 450.),
        _ => {
            // Somebody's own unit: like the common one that fights the same way.
            let p = rules::unit_profile(kind);
            if p.siege || !p.armed {
                siege(200., 1., -3., 180., 5., 1., 235.)
            } else if rules::unit_counter_bonus(U::Spearman, kind) > 5 {
                stat(if p.range >= 3 { U::CavalryArcher } else { U::Knight })
            } else {
                stat(if p.range >= 3 { U::Crossbowman } else { U::LongSwordsman })
            }
        }
    }
}

/// What the Blacksmith gave a realm.
#[derive(Clone, Copy, Debug, Default)]
pub struct Steel {
    pub cut: f64,
    pub arrow: f64,
    pub reach: f64,
    pub mail: (f64, f64),
    pub barding: (f64, f64),
    pub quilt: (f64, f64),
    pub horse: f64,
}

impl Steel {
    pub fn ours(known: &[Tech]) -> Self {
        let has = |t: Tech| if known.contains(&t) { 1. } else { 0. };
        let last = |t: Tech| if known.contains(&t) { 2. } else { 0. };
        let suit = |a, b, c| (has(a) + has(b) + has(c), has(a) + has(b) + last(c));
        Self {
            cut: has(Tech::Forging) + has(Tech::IronCasting) + last(Tech::BlastFurnace),
            arrow: has(Tech::Fletching) + has(Tech::BodkinArrow) + has(Tech::Bracer),
            reach: has(Tech::Fletching) + has(Tech::BodkinArrow) + has(Tech::Bracer),
            mail: suit(Tech::ScaleMailArmor, Tech::ChainMailArmor, Tech::PlateMailArmor),
            barding: suit(
                Tech::ScaleBardingArmor,
                Tech::ChainBardingArmor,
                Tech::PlateBardingArmor,
            ),
            quilt: suit(Tech::PaddedArcherArmor, Tech::LeatherArcherArmor, Tech::RingArcherArmor),
            horse: 20. * has(Tech::Bloodlines),
        }
    }

    /// Nobody tells what the enemy has forged. By this time most have so much.
    pub fn guess(seconds: u64) -> Self {
        let n = match seconds / 60 {
            0..=24 => 0.,
            25..=37 => 1.,
            38..=54 => 1.6,
            _ => 2.6,
        };
        Self {
            cut: n,
            arrow: n,
            reach: n,
            mail: (n * 0.7, n * 0.7),
            barding: (n * 0.5, n * 0.5),
            quilt: (n * 0.4, n * 0.4),
            horse: if n > 1. { 14. } else { 0. },
        }
    }
}

/// Men of one kind who come to the fight together.
#[derive(Clone, Copy, Debug)]
pub struct Squad {
    pub kind: U,
    pub n: f64,
    pub health: f64,
    /// Seconds until they are there.
    pub at: f64,
}

/// One side of a fight.
#[derive(Clone, Debug, Default)]
pub struct Body {
    pub squads: Vec<Squad>,
    pub steel: Steel,
    /// Arrows from roofs in one volley of two seconds, and what each one does.
    pub arrows: f64,
    pub bolt: f64,
}

impl Body {
    pub fn new(steel: Steel) -> Self {
        Self { squads: Vec::new(), steel, arrows: 0., bolt: 6. }
    }

    pub fn add(&mut self, kind: U, n: f64, health: f64, at: f64) {
        if n <= 0. {
            return;
        }
        // Arrivals are counted in steps of six seconds.
        let at = (at / 6.).floor().max(0.) * 6.;
        let same = self.squads.iter_mut().find(|s| s.kind == kind && s.at == at);
        if let Some(s) = same {
            s.health = (s.health * s.n + health * n) / (s.n + n);
            s.n += n;
        } else {
            self.squads.push(Squad { kind, n, health, at });
        }
    }

    pub fn men<'a>(&mut self, units: impl IntoIterator<Item = &'a Unit>, at: impl Fn(&Unit) -> f64) {
        for u in units {
            self.add(u.kind(), 1., f64::from(u.health()), at(u));
        }
    }

    pub fn fort(&mut self, arrows: f64, bolt: f64) {
        self.arrows += arrows;
        self.bolt = self.bolt.max(bolt);
    }

    /// Everybody at once: price of the men, by their health.
    pub fn worth(&self) -> f64 {
        self.squads.iter().map(|s| s.n * stat(s.kind).price * (0.3 + 0.7 * s.health)).sum()
    }

    pub fn heads(&self) -> f64 {
        self.squads.iter().map(|s| s.n).sum()
    }

    /// Many small late squads cost time and say nothing: the smallest join the next bigger one.
    fn compact(&self) -> Vec<Squad> {
        let mut list = self.squads.clone();
        list.sort_by(|a, b| {
            b.n.total_cmp(&a.n).then((a.kind as u16).cmp(&(b.kind as u16))).then(a.at.total_cmp(&b.at))
        });
        while list.len() > 14 {
            let Some(last) = list.pop() else { break };
            let ranged = |k: U| stat(k).range > 2.;
            let to = list
                .iter()
                .position(|s| s.kind == last.kind)
                .or_else(|| list.iter().position(|s| ranged(s.kind) == ranged(last.kind)))
                .unwrap_or(0);
            let s = &mut list[to];
            s.health = (s.health * s.n + last.health * last.n) / (s.n + last.n);
            s.at = (s.at * s.n + last.at * last.n) / (s.n + last.n);
            s.n += last.n;
        }
        list
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Outcome {
    /// What is left of each side, as a part of what it brought.
    pub ours: f64,
    pub theirs: f64,
    /// What each side lost, in resources.
    pub paid: f64,
    pub took: f64,
    pub seconds: f64,
}

impl Outcome {
    /// Resources won, with our own weighed by `care`.
    pub fn gain(&self, care: f64) -> f64 {
        self.took - self.paid * care
    }
    pub fn won(&self) -> bool {
        self.theirs < 0.12 && self.ours > 0.12
    }
}

struct Line {
    st: Stat,
    n: f64,
    first: f64,
    hp: f64,
    ready: f64,
    ranged: bool,
}

fn lines(body: &Body, apart: f64) -> Vec<Line> {
    body.compact()
        .into_iter()
        .map(|s| {
            let mut st = stat(s.kind);
            let ranged = st.range > 2.;
            if st.siege {
                // Rams and engines get nothing from the smith.
            } else if ranged {
                st.blow += body.steel.arrow;
                st.range += body.steel.reach;
                st.skin += body.steel.quilt.0;
                st.hide += body.steel.quilt.1;
            } else {
                st.blow += body.steel.cut;
                let suit = if st.rider { body.steel.barding } else { body.steel.mail };
                st.skin += suit.0;
                st.hide += suit.1;
            }
            if st.rider {
                st.hp += body.steel.horse;
            }
            let ready = s.at + (apart - st.range).max(0.) / (st.speed + 0.5);
            let hp = st.hp * s.health.max(0.15);
            Line { st, n: s.n, first: s.n, hp, ready, ranged }
        })
        .collect()
}

/// How many of a crowd can strike at the same time.
fn active(n: f64, ranged: bool, foes: f64) -> f64 {
    if ranged {
        n.min(24. + 9. * n.sqrt())
    } else {
        n.min(8. + 5.5 * n.sqrt()).min(4. + foes * 3.5)
    }
}

/// Plays the fight for at most `horizon` seconds. With `flee` our men only run: nobody strikes,
/// and nobody slower than they are strikes at them.
pub fn fight(ours: &Body, theirs: &Body, apart: f64, horizon: f64, flee: bool) -> Outcome {
    let kinds = |body: &Body| -> Vec<U> { body.compact().iter().map(|s| s.kind).collect() };
    let (ka, kb) = (kinds(ours), kinds(theirs));
    let (mut a, mut b) = (lines(ours, apart), lines(theirs, apart));
    let hit = |x: &Line, kx: U, y: &Line, ky: U| -> f64 {
        if x.st.blow <= 0. {
            return 0.;
        }
        let armour = if x.ranged { y.st.hide } else { y.st.skin };
        let bonus = f64::from(rules::unit_counter_bonus(kx, ky));
        // A big stone falls on several men.
        let splash = if x.st.siege && x.st.blow > 30. { 2.2 } else { 1. };
        ((x.st.blow - armour).max(0.) + bonus).max(1.) / x.st.beat * splash
    };
    let table = |x: &[Line], kx: &[U], y: &[Line], ky: &[U]| -> Vec<f64> {
        let mut t = Vec::with_capacity(x.len() * y.len());
        for (i, p) in x.iter().enumerate() {
            for (j, q) in y.iter().enumerate() {
                t.push(hit(p, kx[i], q, ky[j]));
            }
        }
        t
    };
    let ta = table(&a, &ka, &b, &kb);
    let tb = table(&b, &kb, &a, &ka);
    let slow = a.iter().filter(|l| !l.st.siege).map(|l| l.st.speed).fold(2., f64::min);
    const STEP: f64 = 1.5;
    let mut t = 0.;
    // Damage one side deals to each line of the other in a step.
    let strike = |x: &[Line], y: &[Line], dmg: &[f64], arrows: f64, bolt: f64, t: f64, flee: bool| {
        let mut out = vec![0.; y.len()];
        let foes: f64 = y.iter().filter(|l| l.ready <= t + 6.).map(|l| l.n).sum();
        if foes < 0.05 {
            return out;
        }
        let near = |l: &Line| if l.ready <= t + 6. { l.n } else { 0. };
        let front: f64 = y.iter().filter(|l| !l.ranged && !l.st.siege).map(near).sum();
        for (i, l) in x.iter().enumerate() {
            if l.n < 0.02 || l.ready > t || (flee && !l.ranged && l.st.speed <= slow + 0.05) {
                continue;
            }
            let men = active(l.n, l.ranged, foes);
            let mut weight = [0.; 16];
            let mut sum = 0.;
            for (j, m) in y.iter().enumerate() {
                let d = dmg[i * y.len() + j];
                let mut w = near(m);
                if !l.ranged && (m.ranged || m.st.siege) && front > 1. {
                    // Who stands behind a wall of blades is hardly reached on foot.
                    let open = 1. - (front / (front + foes * 0.35)).min(0.8);
                    w *= if l.st.rider { open.max(0.45) } else { open };
                } else if l.ranged && (m.ranged || m.st.siege) && front > 1. {
                    w *= 0.6;
                }
                // Everybody goes for whom he hurts most.
                w *= (d / m.hp).sqrt();
                weight[j] = w;
                sum += w;
            }
            if sum <= 0. {
                continue;
            }
            for (j, w) in weight.iter().take(y.len()).enumerate() {
                out[j] += men * dmg[i * y.len() + j] * w / sum * STEP * 0.85;
            }
        }
        if arrows > 0. {
            for (j, m) in y.iter().enumerate() {
                let each = (bolt - m.st.hide).max(1.);
                out[j] += arrows / 2. * each * STEP * near(m) / foes * 0.9;
            }
        }
        out
    };
    while t < horizon {
        let blows = if flee {
            vec![0.; b.len()]
        } else {
            strike(&a, &b, &ta, ours.arrows, ours.bolt, t, false)
        };
        let wounds = strike(&b, &a, &tb, theirs.arrows, theirs.bolt, t, flee);
        for (l, d) in b.iter_mut().zip(blows) {
            l.n = (l.n - d / l.hp).max(0.);
        }
        for (l, d) in a.iter_mut().zip(wounds) {
            l.n = (l.n - d / l.hp).max(0.);
        }
        t += STEP;
        let left = |x: &[Line]| x.iter().map(|l| l.n).sum::<f64>();
        if left(&a) < 0.4 || left(&b) < 0.4 {
            break;
        }
    }
    let sum = |x: &[Line]| {
        x.iter().fold((0., 0.), |(was, lost), l| {
            (was + l.first * l.st.price, lost + (l.first - l.n) * l.st.price)
        })
    };
    let ((wa, la), (wb, lb)) = (sum(&a), sum(&b));
    Outcome {
        ours: if wa > 0. { 1. - la / wa } else { 0. },
        theirs: if wb > 0. { 1. - lb / wb } else { 0. },
        paid: la,
        took: lb,
        seconds: t,
    }
}

/// The army everybody has by this time when nobody has seen it: soldiers of a middling realm.
pub fn usual(seconds: u64) -> f64 {
    let m = seconds as f64 / 60.;
    match seconds / 60 {
        0..=14 => 1.,
        15..=29 => (m - 15.) * 0.8 + 2.,
        30..=44 => (m - 30.) * 2.2 + 14.,
        45..=59 => (m - 45.) * 3.6 + 47.,
        _ => ((m - 60.) * 5. + 101.).min(300.),
    }
}

/// What such an army is made of.
pub fn common(seconds: u64) -> &'static [(U, f64)] {
    match seconds / 60 {
        0..=27 => &[(U::Archer, 0.45), (U::ManAtArms, 0.25), (U::Spearman, 0.15), (U::Skirmisher, 0.15)],
        28..=49 => &[
            (U::Crossbowman, 0.3),
            (U::Knight, 0.22),
            (U::LongSwordsman, 0.23),
            (U::Pikeman, 0.13),
            (U::EliteSkirmisher, 0.12),
        ],
        _ => &[
            (U::Arbalester, 0.22),
            (U::Cavalier, 0.22),
            (U::Champion, 0.22),
            (U::LightCavalry, 0.12),
            (U::Halberdier, 0.12),
            (U::EliteSkirmisher, 0.1),
        ],
    }
}

/// Kinds and numbers, for the report.
pub fn describe(body: &Body) -> String {
    let mut all: BTreeMap<u16, (U, f64)> = BTreeMap::new();
    for s in &body.squads {
        all.entry(s.kind as u16).or_insert((s.kind, 0.)).1 += s.n;
    }
    let list: Vec<String> = all.values().map(|(k, n)| format!("{k:?} {n:.0}")).collect();
    format!("{} arrows {:.0}", list.join(" "), body.arrows)
}
