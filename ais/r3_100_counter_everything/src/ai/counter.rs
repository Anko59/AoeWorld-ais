//! Counting and countering. Every enemy soldier ever seen stands in a ledger until he is known dead
//! or long out of sight. The rules' own numbers (attack, armour, reload, health, class bonus) say
//! what one man of a kind is worth against one of another; from that come the army we train, the
//! blacksmith's order book, the odds of a fight before it begins, and who strikes at whom.
use super::{Ai, Turn, gap, near};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Tech, TileCoord, Unit, UnitKind as U, rules,
};
use std::collections::BTreeMap;

/// A body of men: how many (weighted by health) of each kind.
pub type Force = BTreeMap<U, f64>;

/// The combat table of the engine (web/interface/menu/units.js); the public rules only tell the
/// class bonus and the range.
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

pub fn stat(kind: U) -> Stat {
    let row = |hp, blow, shot, skin, hide, beat, fast, price| Stat {
        hp, blow, shot, skin, hide, beat, fast, price,
    };
    match kind {
        U::Villager => row(25., 3., false, 0., 0., 2., false, 50.),
        U::Scout => row(45., 5., false, 0., 2., 2., true, 80.),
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
        U::Scorpion => row(40., 14., true, 0., 7., 3.6, false, 150.),
        U::Mangonel => row(50., 40., false, 0., 6., 6., false, 295.),
        _ => {
            // Somebody else's own unit: like the common one that fights the same way.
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

/// How many of `b` one of `a` holds in the open (square law).
pub fn edge(a: U, b: U) -> f64 {
    let (x, y) = (stat(a), stat(b));
    let (give, take) = (sting(a, b) / y.hp, sting(b, a) / x.hp);
    if give <= 0. {
        return 0.05;
    }
    (give / take.max(give / 64.)).sqrt()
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

#[derive(Clone, Copy)]
pub struct Seen {
    pub owner: u64,
    pub kind: U,
    pub tile: TileCoord,
    pub at: u64,
}

#[derive(Default)]
pub struct Ledger {
    pub seen: BTreeMap<EntityId, Seen>,
    /// When a scout last stood before each realm's town.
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

    /// Who stood near a place within the last seconds.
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

/// What each upgrade serves: technology, lines, least Villagers, least men of those lines.
const ARMS: [(Tech, &[U], usize, f64); 36] = [
    (Tech::ManAtArms, &[U::Militia], 20, 4.),
    (Tech::Pikeman, &[U::Spearman], 30, 8.),
    (Tech::Crossbowman, &[U::Archer], 34, 9.),
    (Tech::EliteSkirmisher, &[U::Skirmisher], 34, 9.),
    (Tech::LongSwordsman, &[U::Militia], 34, 9.),
    (Tech::Fletching, &[U::Archer, U::Skirmisher, U::CavalryArcher], 28, 8.),
    (Tech::Forging, &[U::Militia, U::Spearman, U::Knight, U::Scout], 30, 12.),
    (Tech::ScaleMailArmor, &[U::Militia, U::Spearman], 30, 10.),
    (Tech::BodkinArrow, &[U::Archer, U::Skirmisher, U::CavalryArcher], 45, 14.),
    (Tech::LightCavalry, &[U::Scout], 50, 9.),
    (Tech::ScaleBardingArmor, &[U::Knight, U::Scout, U::CavalryArcher], 45, 9.),
    (Tech::IronCasting, &[U::Militia, U::Spearman, U::Knight, U::Scout], 50, 20.),
    (Tech::PaddedArcherArmor, &[U::Archer, U::Skirmisher, U::CavalryArcher], 45, 18.),
    (Tech::Bloodlines, &[U::Knight, U::Scout, U::CavalryArcher], 55, 14.),
    (Tech::ChainMailArmor, &[U::Militia, U::Spearman], 50, 20.),
    (Tech::Squires, &[U::Militia, U::Spearman], 55, 25.),
    (Tech::ChainBardingArmor, &[U::Knight, U::Scout, U::CavalryArcher], 60, 16.),
    (Tech::LeatherArcherArmor, &[U::Archer, U::Skirmisher, U::CavalryArcher], 60, 24.),
    (Tech::Ballistics, &[U::Archer, U::Skirmisher, U::CavalryArcher], 85, 30.),
    (Tech::ThumbRing, &[U::Archer, U::CavalryArcher], 80, 25.),
    (Tech::Husbandry, &[U::Knight, U::Scout, U::CavalryArcher], 80, 22.),
    (Tech::Arbalester, &[U::Archer], 60, 14.),
    (Tech::TwoHandedSwordsman, &[U::Militia], 60, 14.),
    (Tech::Halberdier, &[U::Spearman], 60, 16.),
    (Tech::Cavalier, &[U::Knight], 60, 14.),
    (Tech::Champion, &[U::Militia], 70, 22.),
    (Tech::Bracer, &[U::Archer, U::Skirmisher, U::CavalryArcher], 70, 25.),
    (Tech::BlastFurnace, &[U::Militia, U::Spearman, U::Knight, U::Scout], 70, 30.),
    (Tech::PlateMailArmor, &[U::Militia, U::Spearman], 80, 32.),
    (Tech::PlateBardingArmor, &[U::Knight, U::Scout, U::CavalryArcher], 80, 26.),
    (Tech::RingArcherArmor, &[U::Archer, U::Skirmisher, U::CavalryArcher], 80, 32.),
    (Tech::Hussar, &[U::Scout], 80, 25.),
    (Tech::Paladin, &[U::Knight], 110, 40.),
    (Tech::CappedRam, &[U::BatteringRam], 70, 3.),
    (Tech::SiegeRam, &[U::BatteringRam], 110, 5.),
    (Tech::Conscription, &[U::Militia, U::Spearman, U::Archer, U::Knight, U::Skirmisher], 110, 60.),
];

impl Ai {
    /// Strikes the dead off and enters whom we see.
    pub fn take_stock(&mut self, turn: &Turn<'_>, enemies: &[Unit]) {
        let (now, hz) = (turn.now, turn.hz);
        for e in enemies.iter().filter(|e| super::dangerous(turn.world, e)) {
            let owner = self.owner_index(e.owner());
            let entry = Seen { owner, kind: e.kind(), tile: e.tile(), at: now };
            self.ledger.seen.insert(e.id(), entry);
        }
        let dead = &self.fallen;
        self.ledger.seen.retain(|id, s| now < s.at + 420 * hz && !dead.contains(id));
    }

    /// Units a building can train now that fight in the field.
    pub fn fighters(&self, turn: &Turn<'_>, age: Age, at: B) -> Vec<U> {
        let mut list = match turn.world.civilisation() {
            Some(c) => c.training_options(at, age, &turn.research),
            None => rules::training_options(at, age, &turn.research),
        };
        list.retain(|k| {
            let p = rules::unit_profile(*k);
            p.armed && !p.siege && !p.naval && *k != U::Monk
        });
        list
    }

    /// The answer to everything the ledger knows. For each enemy kind the men who beat it most
    /// cheaply get the share it has among our worries; near and fresh enemies worry us most.
    pub fn muster(&mut self, turn: &Turn<'_>, age: Age, home: TileCoord, buildings: &[Building]) {
        let mut have: BTreeMap<U, f64> = BTreeMap::new();
        let mine: Vec<U> = turn.world.my_units(None).iter().filter(|u| u.is_military()).map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
            .filter(|k| !matches!(k, U::Villager | U::Steward | U::FishingShip))
            .collect();
        for k in mine {
            *have.entry(self.profile(k).line).or_default() += stat(k).price;
        }
        self.ledger.have = have;
        if !self.ledger.want.is_empty() && !self.due("muster", turn.now, 6 * turn.hz) {
            return;
        }
        let castle = age >= Age::Castle;
        // What everybody brings when nobody has been counted yet.
        let mut fear: BTreeMap<U, f64> = if castle {
            [(U::Knight, 150.), (U::Crossbowman, 150.), (U::EliteSkirmisher, 70.), (U::Pikeman, 60.), (U::LongSwordsman, 70.)]
        } else {
            [(U::Archer, 130.), (U::ManAtArms, 60.), (U::Scout, 40.), (U::Spearman, 40.), (U::Skirmisher, 30.)]
        }
        .into_iter()
        .collect();
        let far = |t: TileCoord| 1. / (1. + gap(t, home) / 70.);
        for k in self.known.values().filter(|k| near(k.center(), home, 140)) {
            let kind = match k.kind {
                B::Stable => if castle { U::Knight } else { U::Scout },
                B::ArcheryRange => if castle { U::Crossbowman } else { U::Archer },
                B::Barracks => if castle { U::LongSwordsman } else { U::ManAtArms },
                _ => continue,
            };
            *fear.entry(kind).or_default() += 110. * far(k.center());
        }
        let raider = self.guard.raid.filter(|r| turn.now < r.3 + 240 * turn.hz).map(|r| r.1);
        let hunted = self.war.victims();
        for s in self.ledger.seen.values() {
            let mut w = stat(s.kind).price * far(s.tile);
            if turn.now > s.at + 120 * turn.hz {
                w *= 0.6;
            }
            if raider == Some(s.owner) {
                w *= 2.5;
            } else if hunted.contains(&s.owner) {
                w *= 2.;
            }
            *fear.entry(s.kind).or_default() += w;
        }
        // What is scarce in the store is dear.
        let dear = |have: u32| (500. / (f64::from(have) + 180.)).clamp(0.55, 1.7);
        let s = turn.bank;
        let (food, wood, gold) = (dear(s.food), dear(s.wood), dear(s.gold));
        let mut men: Vec<(U, U, f64)> = Vec::new();
        for school in SCHOOLS {
            for k in self.fighters(turn, age, school) {
                let c = turn.unit_cost(k);
                let price = f64::from(c.food) * food + f64::from(c.wood) * wood + f64::from(c.gold) * gold;
                let line = self.profile(k).line;
                // A Scout in the Feudal Age is no soldier.
                if price > 0. && k != U::Scout {
                    men.push((k, line, price));
                }
            }
        }
        let mut share: BTreeMap<U, f64> = BTreeMap::new();
        for (foe, w) in &fear {
            let p = stat(*foe).price;
            let list: Vec<(U, f64)> =
                men.iter().map(|(k, line, price)| (*line, edge(*k, *foe) * p / price)).collect();
            let best = list.iter().map(|x| x.1).fold(0., f64::max);
            let good: Vec<&(U, f64)> = list.iter().filter(|x| x.1 >= best * 0.75).collect();
            let sum: f64 = good.iter().map(|x| x.1 * x.1).sum();
            for (line, v) in good {
                *share.entry(*line).or_default() += w * v * v / sum.max(1e-9);
            }
        }
        // Somebody must hold the line and break houses: blades or lances, a quarter at least.
        let total: f64 = share.values().sum::<f64>().max(1.);
        let blades = share.get(&U::Militia).copied().unwrap_or(0.) + share.get(&U::Knight).copied().unwrap_or(0.);
        if blades < total * 0.27 {
            let front = men.iter().filter(|m| matches!(m.1, U::Militia | U::Knight)).min_by(|a, b| {
                (a.2 / stat(a.0).price).total_cmp(&(b.2 / stat(b.0).price))
            });
            if let Some(m) = front {
                *share.entry(m.1).or_default() += total * 0.36 - blades;
            }
        }
        let total: f64 = share.values().sum::<f64>().max(1.);
        let old = std::mem::take(&mut self.ledger.want);
        let keep = if old.is_empty() { 0. } else { 0.65 };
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
            self.fighters(turn, age, school).into_iter().map(|k| self.profile(k).line).collect();
        lines.sort();
        lines.dedup();
        lines.iter().filter_map(|l| self.ledger.want.get(l)).sum()
    }

    /// The upgrades of the men we have and are about to have, the most useful first, and whether
    /// each is worth saving for.
    pub fn orders_of_the_smith(&self, count: usize, soldiers: usize) -> Vec<(Tech, bool)> {
        let men = |line: &U| {
            let price = stat(*line).price;
            let have = self.ledger.have.get(line).copied().unwrap_or(0.) / price;
            have + self.ledger.want.get(line).copied().unwrap_or(0.) * (soldiers as f64) * 0.4
        };
        let mut list: Vec<(f64, usize, Tech, bool)> = ARMS
            .iter()
            .enumerate()
            .filter_map(|(at, (tech, lines, villagers, least))| {
                let n: f64 = lines.iter().map(men).sum();
                (count >= *villagers && n >= *least)
                    .then_some((least / n, at, *tech, n >= least * 1.8))
            })
            .collect();
        list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        list.into_iter().map(|(_, _, tech, hold)| (tech, hold)).collect()
    }
}
