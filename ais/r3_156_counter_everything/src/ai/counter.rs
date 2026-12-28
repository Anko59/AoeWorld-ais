//! Weighing. What one man is worth against another comes from the engine's combat table (health,
//! blow, armour, reload, class bonus); from that come the odds of a fight, the army that answers
//! what the ledger holds, and the schools and the steel that army needs.
//! (The table and the square law come from Counter Ledger r3_100 and Counted Tide r3_104.)
use super::{Ai, View, gap};
use aoe_sdk::{BuildingKind as B, Tech, Unit, UnitKind as U, rules};
use std::collections::BTreeMap;

/// A body of men: how many of each kind, the wounded for less.
pub type Force = BTreeMap<U, f64>;

#[derive(Clone, Copy)]
pub struct Stat {
    hp: f64,
    blow: f64,
    shot: bool,
    skin: f64,
    hide: f64,
    beat: f64,
    fast: bool,
    pub price: f64,
}

fn stat(kind: U) -> Stat {
    let row = |hp, blow, shot, skin, hide, beat, fast, price| Stat {
        hp,
        blow,
        shot,
        skin,
        hide,
        beat,
        fast,
        price,
    };
    match kind {
        U::Villager => row(25., 3., false, 0., 0., 2., false, 50.),
        U::Scout => row(45., 3., false, 0., 2., 2., true, 80.),
        U::Militia => row(40., 4., false, 0., 1., 2., false, 70.),
        U::ManAtArms => row(45., 6., false, 0., 1., 2., false, 70.),
        U::LongSwordsman => row(60., 9., false, 1., 1., 2., false, 70.),
        U::TwoHandedSwordsman => row(65., 12., false, 1., 1., 2., false, 70.),
        U::Champion => row(70., 14., false, 1., 1., 2., false, 70.),
        U::Spearman => row(45., 3., false, 0., 0., 3., false, 60.),
        U::Pikeman => row(55., 4., false, 0., 0., 3., false, 60.),
        U::Halberdier => row(60., 6., false, 0., 0., 3., false, 60.),
        U::Archer => row(30., 4., true, 0., 0., 2., false, 70.),
        U::Crossbowman => row(35., 5., true, 0., 0., 2., false, 70.),
        U::Arbalester => row(40., 6., true, 0., 0., 2., false, 70.),
        U::Skirmisher => row(30., 2., true, 0., 3., 3., false, 60.),
        U::EliteSkirmisher => row(35., 3., true, 0., 4., 3., false, 60.),
        U::Knight => row(100., 10., false, 2., 2., 1.8, true, 135.),
        U::Cavalier => row(120., 12., false, 2., 2., 1.8, true, 135.),
        U::Paladin => row(160., 14., false, 2., 3., 1.9, true, 135.),
        U::LightCavalry => row(60., 7., false, 0., 2., 2., true, 80.),
        U::Hussar => row(75., 7., false, 0., 2., 1.9, true, 80.),
        U::CavalryArcher => row(50., 6., true, 0., 0., 2., true, 100.),
        U::HeavyCavalryArcher => row(60., 7., true, 1., 0., 2., true, 100.),
        U::CamelRider => row(100., 6., false, 0., 0., 2., true, 115.),
        U::HeavyCamelRider => row(120., 7., false, 0., 0., 2., true, 115.),
        U::HandCannoneer => row(40., 17., true, 1., 0., 3.45, false, 95.),
        U::Scorpion => row(40., 11., true, 0., 7., 3.6, false, 150.),
        U::Mangonel => row(50., 40., false, 0., 6., 6., false, 295.),
        _ => {
            // Somebody's own unit: like the common one that fights the same way.
            let p = rules::unit_profile(kind);
            if p.siege || !p.armed {
                row(175., 0., false, -3., 180., 5., false, 235.)
            } else if rules::unit_counter_bonus(U::Spearman, kind) > 5 {
                stat(if p.range >= 3 { U::CavalryArcher } else { U::Knight })
            } else {
                stat(if p.range >= 3 { U::Crossbowman } else { U::LongSwordsman })
            }
        }
    }
}

/// The answers of the tables, kept, and the army we want.
#[derive(Default)]
pub struct Book {
    stats: BTreeMap<U, Stat>,
    hits: BTreeMap<(U, U), f64>,
    stamp: Option<(aoe_sdk::Age, usize)>,
    rosters: BTreeMap<u16, Vec<(U, U)>>,
    /// The share of our army each line should have, by price.
    pub want: BTreeMap<U, f64>,
    /// What each line has now, recruits included, by price.
    pub have: BTreeMap<U, f64>,
}

impl Book {
    pub fn stat(&mut self, kind: U) -> Stat {
        *self.stats.entry(kind).or_insert_with(|| stat(kind))
    }

    /// The part of one `b` that one `a` kills in a second, the walk under fire taken off.
    fn hit(&mut self, a: U, b: U) -> f64 {
        if let Some(known) = self.hits.get(&(a, b)) {
            return *known;
        }
        let (x, y) = (self.stat(a), self.stat(b));
        let value = if x.blow <= 0. {
            0.
        } else {
            let armour = if x.shot { y.hide } else { y.skin };
            let walk = match (x.shot, y.shot, x.fast) {
                (false, true, false) => 0.72,
                (false, true, true) => 0.94,
                (false, false, _) => 0.92,
                _ => 1.,
            };
            let bonus = f64::from(rules::unit_counter_bonus(a, b));
            ((x.blow - armour).max(0.) + bonus).max(1.) / x.beat * walk / y.hp
        };
        self.hits.insert((a, b), value);
        value
    }

    /// How many of `b` one of `a` holds in the open.
    pub fn edge(&mut self, a: U, b: U) -> f64 {
        let (give, take) = (self.hit(a, b), self.hit(b, a));
        if give <= 0. { 0.05 } else { (give / take.max(give / 16.)).sqrt() }
    }

    /// Our strength over theirs by the square law: 1 is an even fight.
    pub fn odds(&mut self, ours: &Force, theirs: &Force) -> f64 {
        let (n, m) = (ours.values().sum::<f64>(), theirs.values().sum::<f64>());
        if m < 0.5 {
            return 99.;
        }
        if n < 0.5 {
            return 0.01;
        }
        let (mut give, mut take) = (0., 0.);
        for (x, k) in ours {
            for (y, j) in theirs {
                give += k * j / m * self.hit(*x, *y);
                take += j * k / n * self.hit(*y, *x);
            }
        }
        (give * n / (take * m).max(1e-9)).sqrt().min(99.)
    }
}

pub fn force<'a>(units: impl IntoIterator<Item = &'a Unit>) -> Force {
    let mut all = Force::new();
    for u in units {
        *all.entry(u.kind()).or_default() += 0.25 + 0.75 * f64::from(u.health());
    }
    all
}

pub const SCHOOLS: [B; 3] = [B::Barracks, B::ArcheryRange, B::Stable];

/// Steel that only serves some lines, and how many men of them make it worth the price.
pub fn serves(tech: Tech) -> Option<(&'static [U], f64)> {
    const BOWS: &[U] = &[U::Archer, U::Skirmisher, U::CavalryArcher];
    const RIDERS: &[U] = &[U::Knight, U::Scout, U::CavalryArcher, U::CamelRider];
    Some(match tech {
        Tech::Pikeman => (&[U::Spearman], 6.),
        Tech::Halberdier => (&[U::Spearman], 16.),
        Tech::EliteSkirmisher => (&[U::Skirmisher], 6.),
        Tech::Crossbowman => (&[U::Archer], 8.),
        Tech::Arbalester => (&[U::Archer], 16.),
        Tech::Fletching => (BOWS, 10.),
        Tech::BodkinArrow => (BOWS, 18.),
        Tech::Bracer => (BOWS, 30.),
        Tech::PaddedArcherArmor => (BOWS, 20.),
        Tech::LeatherArcherArmor => (BOWS, 32.),
        Tech::Hussar => (&[U::Scout], 25.),
        Tech::Bloodlines => (RIDERS, 16.),
        Tech::ScaleBardingArmor => (RIDERS, 16.),
        Tech::ChainBardingArmor => (RIDERS, 28.),
        _ => return None,
    })
}

impl Ai {
    /// Units a school can train now that fight in the field: kind and line.
    pub fn fighters(&mut self, v: &View<'_>, school: B) -> Vec<(U, U)> {
        // The answer only changes with an age or a technology.
        let stamp = Some((v.age, v.techs.len()));
        if self.book.stamp != stamp {
            self.book.stamp = stamp;
            self.book.rosters.clear();
        }
        if let Some(men) = self.book.rosters.get(&(school as u16)) {
            return men.clone();
        }
        let mut men = Vec::new();
        for kind in v.options(school) {
            self.meet(v.w, kind, true);
            let t = self.of(kind);
            let armed = rules::unit_profile(kind).armed;
            if armed && !t.siege && !t.naval && !matches!(kind, U::Monk | U::Scout | U::Villager) {
                men.push((kind, t.line));
            }
        }
        self.book.rosters.insert(school as u16, men.clone());
        men
    }

    /// The answer to everything the ledger knows. Each enemy kind is a worry, the near and the
    /// fresh ones the most; whoever beats it most cheaply gets its share of our army. What is
    /// scarce in the store is dear, so wood that piles up becomes spears and skirmishers.
    pub fn weigh(&mut self, v: &View<'_>) {
        let mut have: BTreeMap<U, f64> = BTreeMap::new();
        let queued = v.b.iter().flat_map(|b| b.state.queued_units());
        for kind in v.men.iter().map(|u| u.kind()).chain(queued) {
            if matches!(kind, U::Villager | U::Steward | U::FishingShip | U::Scout) {
                continue;
            }
            let line = self.of(kind).line;
            *have.entry(line).or_default() += self.book.stat(kind).price;
        }
        self.book.have = have;
        if !self.book.want.is_empty() && !self.due("weigh", v.now, 8) {
            return;
        }
        let castle = v.castle();
        // What everybody brings while nobody has been counted yet.
        let mut fear: Force = if castle {
            [(U::Knight, 90.), (U::Crossbowman, 80.), (U::Pikeman, 80.), (U::LongSwordsman, 260.)]
        } else {
            [(U::Archer, 50.), (U::ManAtArms, 140.), (U::Scout, 20.), (U::Spearman, 60.)]
        }
        .into_iter()
        .collect();
        let hunted = self.war.victims();
        for f in self.war.foes.values() {
            let mut w = f.worth * 70. / (1. + gap(f.tile, v.home) / 70.);
            if v.now > f.at + 120 {
                w *= 0.6;
            }
            if hunted.contains(&f.owner) || super::near(f.tile, v.home, 45) {
                w *= 2.2;
            }
            *fear.entry(f.kind).or_default() += w;
        }
        let dear = |have: u32| (500. / (f64::from(have) + 180.)).clamp(0.55, 1.7);
        let s = v.eco.stockpile();
        let (food, wood, gold) = (dear(s.food), dear(s.wood), dear(s.gold));
        let mut men: Vec<(U, U, f64)> = Vec::new();
        for school in SCHOOLS {
            for (kind, line) in self.fighters(v, school) {
                let c = v.unit_cost(kind);
                let price =
                    f64::from(c.food) * food + f64::from(c.wood) * wood + f64::from(c.gold) * gold;
                if price > 0. {
                    men.push((kind, line, price));
                }
            }
        }
        let mut share: BTreeMap<U, f64> = BTreeMap::new();
        for (foe, w) in &fear {
            let p = self.book.stat(*foe).price;
            let list: Vec<(U, f64)> = men
                .iter()
                .map(|(kind, line, price)| (*line, self.book.edge(*kind, *foe) * p / price))
                .collect();
            let best = list.iter().map(|x| x.1).fold(0., f64::max);
            let good: Vec<&(U, f64)> = list.iter().filter(|x| x.1 >= best * 0.78).collect();
            let sum: f64 = good.iter().map(|x| x.1 * x.1).sum();
            for (line, value) in good {
                *share.entry(*line).or_default() += w * value * value / sum.max(1e-9);
            }
        }
        // Blades hold the line and take the houses down: never less than half of the army.
        let total: f64 = share.values().sum::<f64>().max(1.);
        let foot = self.fighters(v, B::Barracks);
        let blade = foot
            .iter()
            .map(|x| x.1)
            .find(|l| *l == U::Militia)
            .or_else(|| foot.iter().map(|x| x.1).find(|l| *l != U::Spearman));
        self.town.blade = blade;
        if let Some(line) = blade {
            let now = share.get(&line).copied().unwrap_or(0.);
            if now < total * 0.5 {
                *share.entry(line).or_default() += (total * 0.5 - now) / 0.5;
            }
        }
        let total: f64 = share.values().sum::<f64>().max(1e-9);
        let old = std::mem::take(&mut self.book.want);
        let keep = if old.is_empty() { 0. } else { 0.6 };
        for (line, x) in share {
            *self.book.want.entry(line).or_default() += x / total * (1. - keep);
        }
        for (line, x) in old {
            *self.book.want.entry(line).or_default() += x * keep;
        }
        self.book.want.retain(|_, x| *x > 0.01);
        let total: f64 = self.book.want.values().sum::<f64>().max(1e-9);
        self.book.want.values_mut().for_each(|x| *x /= total);
    }

    /// How much of the wanted army one kind of school delivers.
    pub fn school_share(&mut self, v: &View<'_>, school: B) -> f64 {
        let mut lines: Vec<U> = self.fighters(v, school).into_iter().map(|x| x.1).collect();
        lines.sort_unstable();
        lines.dedup();
        lines.iter().filter_map(|l| self.book.want.get(l)).sum()
    }

    /// How many men of these lines we have.
    pub fn men_of(&mut self, lines: &[U]) -> f64 {
        lines
            .iter()
            .map(|l| {
                self.book.have.get(l).copied().unwrap_or(0.) / self.book.stat(*l).price.max(1.)
            })
            .sum()
    }
}
