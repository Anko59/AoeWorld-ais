//! Counting and countering. Every enemy soldier seen stands in the ledger until he is known dead
//! or long out of sight. From the engine's combat table (health, blow, armour, reload, class
//! bonus) comes what one man is worth against another; from that the army we train, whom we march
//! against, when a host turns round, and who strikes at whom.
//! (From Counted Tide, r3_104; the table from Counter Ledger, r3_100.)
use super::{Ai, Turn, gap, near};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Tech, TileCoord, Unit, UnitKind as U, rules,
};
use std::collections::BTreeMap;

/// A body of men: how many (weighted by health) of each kind.
pub type Force = BTreeMap<U, f64>;

#[derive(Clone, Copy)]
pub struct Stat {
    pub hp: f64,
    pub blow: f64,
    pub shot: bool,
    pub skin: f64,
    pub hide: f64,
    pub beat: f64,
    pub fast: bool,
    pub price: f64,
}

/// The numbers of the engine (web/interface/menu/units.js); the public rules do not tell them.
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

/// The answers of the tables, kept: the public ones are searched on every question.
#[derive(Default)]
pub struct Book {
    stats: BTreeMap<U, Stat>,
    hits: BTreeMap<(U, U), f64>,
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

    /// How many of `b` one of `a` holds in the open (square law).
    pub fn edge(&mut self, a: U, b: U) -> f64 {
        let (give, take) = (self.hit(a, b), self.hit(b, a));
        if give <= 0. { 0.05 } else { (give / take.max(give / 16.)).sqrt() }
    }

    /// Our strength over theirs: 1 is an even fight.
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

#[derive(Clone, Copy)]
pub struct Seen {
    pub owner: u64,
    pub kind: U,
    pub tile: TileCoord,
    pub at: u64,
    pub worth: f64,
}

#[derive(Default)]
pub struct Ledger {
    pub seen: BTreeMap<EntityId, Seen>,
    /// When a scout was last sent to look at each realm.
    pub visited: BTreeMap<u64, u64>,
    /// The army we want: share of its price for each line.
    pub want: BTreeMap<U, f64>,
    /// What we have of each line, in resources, recruits included.
    pub have: BTreeMap<U, f64>,
}

impl Ledger {
    /// The army of one realm as far as anybody saw it.
    pub fn army(&self, owner: u64, now: u64, hz: u64) -> Force {
        let mut all = Force::new();
        for s in self.seen.values().filter(|s| s.owner == owner) {
            *all.entry(s.kind).or_default() += if now < s.at + 150 * hz { 1. } else { 0.6 };
        }
        all
    }

    /// Who stood near a place since a moment.
    pub fn around(&self, at: TileCoord, reach: i32, since: u64) -> Force {
        let mut all = Force::new();
        for s in self.seen.values().filter(|s| s.at >= since && near(s.tile, at, reach)) {
            *all.entry(s.kind).or_default() += 1.;
        }
        all
    }

    pub fn describe(&self) -> String {
        let mut foes: BTreeMap<U, u32> = BTreeMap::new();
        for s in self.seen.values() {
            *foes.entry(s.kind).or_default() += 1;
        }
        let want: Vec<String> =
            self.want.iter().map(|(k, v)| format!("{k:?} {:.0}%", v * 100.)).collect();
        format!("foes {foes:?} want {}", want.join(" "))
    }
}

pub const SCHOOLS: [B; 3] = [B::Barracks, B::ArcheryRange, B::Stable];

/// Upgrades that only serve some lines: which, and how many men of them make it worth the price.
pub fn serves(tech: Tech) -> Option<(&'static [U], f64)> {
    const BOWS: &[U] = &[U::Archer, U::Skirmisher, U::CavalryArcher];
    const RIDERS: &[U] = &[U::Knight, U::Scout, U::CavalryArcher, U::CamelRider];
    Some(match tech {
        Tech::Pikeman => (&[U::Spearman], 6.),
        Tech::Halberdier => (&[U::Spearman], 14.),
        Tech::EliteSkirmisher => (&[U::Skirmisher], 5.),
        Tech::Crossbowman => (&[U::Archer], 6.),
        Tech::Arbalester => (&[U::Archer], 14.),
        Tech::Fletching => (BOWS, 8.),
        Tech::BodkinArrow => (BOWS, 14.),
        Tech::Bracer => (BOWS, 25.),
        Tech::PaddedArcherArmor => (BOWS, 16.),
        Tech::LeatherArcherArmor => (BOWS, 26.),
        Tech::LightCavalry => (&[U::Scout], 5.),
        Tech::Hussar => (&[U::Scout], 25.),
        Tech::Bloodlines => (RIDERS, 14.),
        Tech::ScaleBardingArmor => (RIDERS, 14.),
        Tech::ChainBardingArmor => (RIDERS, 24.),
        _ => return None,
    })
}

impl Ai {
    /// Strikes the dead off and enters whom we see.
    pub fn take_stock(&mut self, turn: &Turn<'_>, enemies: &[Unit]) {
        let (now, hz) = (turn.now, turn.hz);
        for e in enemies.iter().filter(|e| super::dangerous(turn.world, e)) {
            let owner = self.owner_index(e.owner());
            let worth = self.profile(e.kind()).worth;
            let entry = Seen { owner, kind: e.kind(), tile: e.tile(), at: now, worth };
            self.ledger.seen.insert(e.id(), entry);
        }
        let dead = &self.fallen;
        self.ledger.seen.retain(|id, s| now < s.at + 420 * hz && !dead.contains(id));
    }

    /// Units a building can train now that fight in the field: kind and line.
    pub fn fighters(&mut self, turn: &Turn<'_>, age: Age, at: B) -> Vec<(U, U)> {
        // The answer only changes with an age or a technology.
        let stamp = (age, turn.research.len());
        if self.course_stamp != Some(stamp) {
            self.course_stamp = Some(stamp);
            self.courses.clear();
        }
        if let Some(men) = self.courses.get(&at) {
            return men.clone();
        }
        let list = match turn.world.civilisation() {
            Some(c) => c.training_options(at, age, &turn.research),
            None => rules::training_options(at, age, &turn.research),
        };
        let men: Vec<(U, U)> = list
            .into_iter()
            .filter(|k| !matches!(k, U::Monk | U::Scout | U::Villager))
            .filter(|k| {
                let p = rules::unit_profile(*k);
                p.armed && !p.siege && !p.naval
            })
            .map(|k| (k, self.profile(k).line))
            .collect();
        self.courses.insert(at, men.clone());
        men
    }

    /// The answer to everything the ledger knows. For each enemy kind the men who beat it most
    /// cheaply get the share it has among our worries; near and fresh enemies, and whoever a host
    /// of ours is fighting, worry us most.
    pub fn muster(&mut self, turn: &Turn<'_>, age: Age, home: TileCoord, buildings: &[Building]) {
        let mine: Vec<U> = turn
            .world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && Some(u.id()) != self.war.spy)
            .map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
            .filter(|k| !matches!(k, U::Villager | U::Steward | U::FishingShip | U::Scout))
            .collect();
        let mut have: BTreeMap<U, f64> = BTreeMap::new();
        for k in mine {
            let line = self.profile(k).line;
            *have.entry(line).or_default() += self.book.stat(k).price;
        }
        self.ledger.have = have;
        if !self.ledger.want.is_empty() && !self.due("muster", turn.now, 5 * turn.hz) {
            return;
        }
        let castle = age >= Age::Castle;
        // What everybody brings when nobody has been counted yet.
        let mut fear: BTreeMap<U, f64> = if castle {
            [(U::Knight, 120.), (U::Crossbowman, 100.), (U::Pikeman, 100.), (U::LongSwordsman, 160.)]
        } else {
            [(U::Archer, 60.), (U::ManAtArms, 120.), (U::Scout, 20.), (U::Spearman, 80.)]
        }
        .into_iter()
        .collect();
        let far = |t: TileCoord| 1. / (1. + gap(t, home) / 70.);
        for k in self.known.values().filter(|k| near(k.center(), home, 140)) {
            let kind = match (k.kind, castle) {
                (B::Stable, true) => U::Knight,
                (B::Stable, false) => U::Scout,
                (B::ArcheryRange, true) => U::Crossbowman,
                (B::ArcheryRange, false) => U::Archer,
                (B::Barracks, true) => U::LongSwordsman,
                (B::Barracks, false) => U::ManAtArms,
                _ => continue,
            };
            *fear.entry(kind).or_default() += 90. * far(k.center());
        }
        let hunted = self.war.victims();
        let seen: Vec<Seen> = self.ledger.seen.values().copied().collect();
        for s in seen {
            let mut w = self.book.stat(s.kind).price * far(s.tile);
            if turn.now > s.at + 120 * turn.hz {
                w *= 0.6;
            }
            if hunted.contains(&s.owner) || near(s.tile, home, 45) {
                w *= 2.2;
            }
            *fear.entry(s.kind).or_default() += w;
        }
        // What is scarce in the store is dear.
        let dear = |have: u32| (500. / (f64::from(have) + 180.)).clamp(0.55, 1.7);
        let s = turn.bank;
        let (food, wood, gold) = (dear(s.food), dear(s.wood), dear(s.gold));
        let mut men: Vec<(U, U, f64)> = Vec::new();
        for school in SCHOOLS {
            for (k, line) in self.fighters(turn, age, school) {
                let c = turn.unit_cost(k);
                let price = f64::from(c.food) * food
                    + f64::from(c.wood) * wood
                    + f64::from(c.gold) * gold;
                if price > 0. {
                    men.push((k, line, price));
                }
            }
        }
        let mut share: BTreeMap<U, f64> = BTreeMap::new();
        for (foe, w) in &fear {
            let p = self.book.stat(*foe).price;
            let list: Vec<(U, f64)> = men
                .iter()
                .map(|(k, line, price)| (*line, self.book.edge(*k, *foe) * p / price))
                .collect();
            let best = list.iter().map(|x| x.1).fold(0., f64::max);
            let good: Vec<&(U, f64)> = list.iter().filter(|x| x.1 >= best * 0.75).collect();
            let sum: f64 = good.iter().map(|x| x.1 * x.1).sum();
            for (line, v) in good {
                *share.entry(*line).or_default() += w * v * v / sum.max(1e-9);
            }
        }
        // Blades are the body of the tide: they hold the line and take the houses down.
        let total: f64 = share.values().sum::<f64>().max(1.);
        let foot = self
            .fighters(turn, age, B::Barracks)
            .into_iter()
            .map(|x| x.1)
            .find(|line| *line == U::Militia)
            .or_else(|| {
                let own = self.fighters(turn, age, B::Barracks);
                own.into_iter().map(|x| x.1).find(|line| *line != U::Spearman)
            });
        if let Some(line) = foot {
            let blades = share.get(&line).copied().unwrap_or(0.);
            let horses = fear.iter().filter(|(k,_)| self.book.stat(**k).fast)
                .map(|(_,n)| *n).sum::<f64>() / fear.values().sum::<f64>().max(1.);
            let floor = if horses>0.38 {0.48} else if castle {0.78} else {0.88};
            if blades < total * floor {
                *share.entry(line).or_default() += (total * floor - blades) / (1. - floor);
            }
        }
        let total: f64 = share.values().sum::<f64>().max(1e-9);
        let old = std::mem::take(&mut self.ledger.want);
        let keep = if old.is_empty() { 0. } else { 0.6 };
        for (line, v) in share {
            *self.ledger.want.entry(line).or_default() += v / total * (1. - keep);
        }
        for (line, v) in old {
            *self.ledger.want.entry(line).or_default() += v * keep;
        }
        let total: f64 = self.ledger.want.values().sum::<f64>().max(1e-9);
        self.ledger.want.values_mut().for_each(|v| *v /= total);
    }

    /// How much of the army each kind of school has to deliver.
    pub fn school_share(&mut self, turn: &Turn<'_>, age: Age, school: B) -> f64 {
        let mut lines: Vec<U> =
            self.fighters(turn, age, school).into_iter().map(|(_, line)| line).collect();
        lines.sort();
        lines.dedup();
        lines.iter().filter_map(|l| self.ledger.want.get(l)).sum()
    }

    /// How many men of these lines we have.
    pub fn men_of(&mut self, lines: &[U]) -> f64 {
        lines
            .iter()
            .map(|l| {
                self.ledger.have.get(l).copied().unwrap_or(0.) / self.book.stat(*l).price.max(1.)
            })
            .sum()
    }
}
