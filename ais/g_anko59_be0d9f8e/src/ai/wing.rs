//! The bow wing: which bow this people draws best, how many stand behind the swords, and when the
//! arrows are worth their steel. Bows cost wood and gold where swords cost food, so a realm with
//! both arms every man of its harvest. Without Ballistics an arrow misses whoever walks: until it
//! is known the wing stays small, and it is studied before all other steel.
use super::{Ai, Out, TECH, View};
use aoe_sdk::{BuildingKind as B, Order, Tech, UnitKind as U, rules};

/// What a people's bow does today, from its own table with the technologies it knows.
#[derive(Clone, Copy)]
pub struct Draw {
    pub attack: i32,
    pub range: f64,
    pub hp: f64,
    pub period: f64,
}

#[derive(Default)]
pub struct Wing {
    pub bow: Option<U>,
    pub count: usize,
    pub goal: usize,
    /// How much more our best bow gives for its price than the common one, in percent.
    pub gift: i32,
    /// Seconds with a raid in our land that our men there could not simply brush aside.
    raided: u64,
    /// Wood and gold laid aside for Ballistics.
    fund: (u32, u32),
}

impl Ai {
    pub(super) fn draw_of(v: &View<'_>, kind: U) -> Draw {
        let has = |t: Tech| v.eco.has_researched(t);
        let far = [Tech::Fletching, Tech::BodkinArrow, Tech::Bracer]
            .into_iter()
            .filter(|t| has(*t))
            .count() as i32;
        let steel = far + i32::from(has(Tech::Chemistry));
        let base = rules::unit_profile(kind);
        let plain = |attack: i32, range: i32, hp: u16, period: u32| Draw {
            attack: attack + steel,
            range: f64::from(range + far),
            hp: f64::from(hp),
            period: f64::from(period.max(50)) / 100.0,
        };
        let Some(row) = v.w.civilisation().and_then(|c| c.unit(kind)) else {
            let attack = match kind {
                U::Archer => 4,
                U::Crossbowman => 5,
                U::HeavyCavalryArcher => 7,
                U::Skirmisher => 2,
                U::EliteSkirmisher => 3,
                U::HandCannoneer => 24 - steel,
                _ => 6,
            };
            return plain(attack, i32::from(base.range), 40, 200);
        };
        let mask = v.techs.iter().fold(0_u128, |m, t| m | 1_u128 << (*t as u32));
        let now = row.combat_at(mask);
        let old = row.combat;
        // Some tables already count the smith's work, others leave it to the rules.
        let mut d = plain(i32::from(old.attack), i32::from(old.range), now.hp, now.attack_period_centiseconds);
        if now.attack > old.attack {
            d.attack = i32::from(now.attack);
        }
        if now.range > old.range {
            d.range = f64::from(now.range);
        }
        d
    }

    /// What a bow is worth for its price: its strike on a sword's mail and its life.
    fn bow_value(d: &Draw, price: f64, aim: f64) -> f64 {
        let strike = f64::from((d.attack - 3).max(1)) / d.period * aim * (0.6 + d.range * 0.08);
        (strike * d.hp).sqrt() / price
    }

    /// Our own bow beside the common one of the same kind with the same smith's work, in percent.
    /// Peoples with cheaper, quicker, tougher or longer bows stand well above a hundred.
    fn bow_gift(v: &View<'_>, kind: U) -> i32 {
        let has = |t: Tech| v.eco.has_researched(t);
        let far = [Tech::Fletching, Tech::BodkinArrow, Tech::Bracer].into_iter().filter(|t| has(*t)).count() as i32;
        let steel = far + i32::from(has(Tech::Chemistry));
        let (attack, range, hp) = match kind {
            U::Archer => (4, 4, 30.0),
            U::Crossbowman => (5, 5, 35.0),
            U::Arbalester => (6, 5, 40.0),
            U::CavalryArcher => (6, 4, 50.0),
            U::HeavyCavalryArcher => (7, 4, 60.0),
            // A bow nobody else has is a gift by itself.
            _ => return 115,
        };
        let quick = if has(Tech::ThumbRing) { 1.7 } else { 2.0 };
        let common = Draw { attack: attack + steel, range: f64::from(range + far), hp, period: quick };
        let c = rules::unit_cost(kind);
        let own = v.unit_cost(kind);
        // Gold is what bows lack: it counts twice.
        let price = |c: &aoe_sdk::Stockpile| f64::from(c.food + c.wood + 2 * c.gold).max(20.0);
        let ours = Self::bow_value(&Self::draw_of(v, kind), price(&own), 1.0);
        (ours / Self::bow_value(&common, price(&c), 1.0) * 100.0).round() as i32
    }

    /// The bow we would train here, by what it takes from swords for its price.
    fn best_bow(&self, v: &View<'_>) -> Option<U> {
        let ring = v.eco.has_researched(Tech::ThumbRing);
        v.options(B::ArcheryRange)
            .into_iter()
            .filter_map(|k| {
                let p = v
                    .w
                    .civilisation()
                    .and_then(|c| c.unit_profile(k))
                    .unwrap_or_else(|| rules::unit_profile(k));
                if !p.armed || p.naval || p.siege || p.range < 3 || p.min_range > 0 {
                    return None;
                }
                let c = v.unit_cost(k);
                let price = f64::from(c.food + c.wood + c.gold).max(20.0);
                let d = Self::draw_of(v, k);
                let rider = rules::unit_counter_bonus(U::Spearman, k) > 5;
                // Led well, riders killed half as many for each one lost as bows on foot in our
                // trials: they are taken where the people's own are clearly better.
                let aim = match (rider, ring) {
                    (true, false) => 0.55,
                    (true, true) => 1.0,
                    _ => 1.0,
                };
                let strike = f64::from((d.attack - 3).max(1)) / d.period * aim * (0.6 + d.range * 0.08);
                Some(((strike * d.hp).sqrt() / price, k))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
            .map(|x| x.1)
    }

    /// Ballistics and the yards cost what forty soldiers cost. In a small realm that slows the
    /// growth of everything for ten minutes, so only a realm that is raided again and again pays early.
    fn wing_time(&self, v: &View<'_>) -> bool {
        v.count >= 240 || v.count >= 160 && self.wing.raided >= 180
    }

    pub(super) fn muster_wing(&mut self, v: &View<'_>) {
        if self.war.danger() > 4.0 {
            self.wing.raided += 2;
        }
        let men = v.men.len();
        let able = v.castle()
            && v.can(B::ArcheryRange)
            && v.can(B::University)
            && !Self::lacks(v, Tech::Ballistics);
        self.wing.bow = if able { self.best_bow(v) } else { None };
        self.wing.gift = self.wing.bow.map_or(0, |k| Self::bow_gift(v, k));
        if self.wing.gift < 108 {
            self.wing.bow = None;
        }
        let queued = v.b.iter().filter(|b| b.kind() == B::ArcheryRange).flat_map(|b| b.state.queued_units()).count();
        self.wing.count = v.men.iter().filter(|u| self.bow(u.kind())).count() + queued;
        // Before Ballistics an arrow hits only who stands still: no bows until then. Afterwards they
        // are the guard at home, and riders, who ride them down, make them fewer.
        let aimed = v.eco.has_researched(Tech::Ballistics);
        let riders = self.war.riders();
        self.wing.goal = if self.wing.bow.is_none() || !aimed {
            0
        } else {
            32_usize.min(men).saturating_sub(riders / 2)
        };
    }

    /// Ballistics costs as much as twenty-seven men and never lies in stock by chance. So a part of
    /// every delivery is laid aside for it, before schools and soldiers spend the rest.
    pub(super) fn lay_aside(&mut self, v: &View<'_>, o: &mut Out<'_>, pressed: bool) {
        let tech = Tech::Ballistics;
        // The aim is learnt or nearly: the first two yards come at once, or it was learnt in vain.
        if self.wing.bow.is_some()
            && (v.eco.has_researched(tech) || v.studying(tech))
            && v.total(B::ArcheryRange) < 2
            && !pressed
            && self.wing_time(v)
        {
            self.build(v, o, B::ArcheryRange, self.gate(v), 20, 3);
            return;
        }
        if self.wing.bow.is_none()
            || v.eco.has_researched(tech)
            || v.studying(tech)
            || v.done(B::University) == 0
            || !self.wing_time(v)
            || v.towns.len() < 3
            || v.men.len() < 12
        {
            return;
        }
        let Some(building) = self.desk(v, tech, 1) else { return };
        let cost = v.tech_cost(tech);
        if o.pay(cost) {
            self.wing.fund = (0, 0);
            self.send(o, Order::Research { building, tech }, "ballistics", TECH, tech as u64);
            return;
        }
        // A decision is two seconds, and deliveries are counted by the minute.
        let flow = v.eco.state.recent_deliveries;
        let part = if pressed { 120 } else { 45 };
        let add = |have: u32, flow: u32, price: u32| (have + (flow / part).max(2)).min(price);
        self.wing.fund = (
            add(self.wing.fund.0, flow[1] as u32, cost.wood).min(v.eco.stockpile().wood),
            add(self.wing.fund.1, flow[2] as u32, cost.gold).min(v.eco.stockpile().gold),
        );
        o.bank.wood = o.bank.wood.saturating_sub(self.wing.fund.0);
        o.bank.gold = o.bank.gold.saturating_sub(self.wing.fund.1);
    }

    /// Yards for bows, and the house where their aim is learnt. Ballistics comes before the next
    /// town: all that follows is worth little without it.
    pub(super) fn wing_yards(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if self.wing.bow.is_none() || !self.wing_time(v) || v.towns.len() < 3 || v.done(B::Barracks) < 3 {
            return;
        }
        if v.total(B::University) == 0 {
            if o.bank.wood > 450 {
                self.build(v, o, B::University, v.home, 22, 4);
            }
            return;
        }
        let aimed = v.eco.has_researched(Tech::Ballistics);
        if !aimed && !v.studying(Tech::Ballistics) {
            return;
        }
        let have = v.total(B::ArcheryRange);
        let want = 2;
        let idle = v
            .b
            .iter()
            .filter(|b| b.kind() == B::ArcheryRange && b.complete() && b.idle())
            .count();
        if have < want && have == v.done(B::ArcheryRange) && idle == 0 && o.bank.wood > 260 {
            self.build(v, o, B::ArcheryRange, self.gate(v), 20, 3);
        }
    }

    /// What the wing studies, the most useful first.
    pub(super) fn wing_plan(&self) -> Vec<(Tech, bool)> {
        use Tech::*;
        if self.wing.bow.is_none() || self.wing.goal == 0 {
            return Vec::new();
        }
        // Thirty bows never repay a rank or a second steel: these cost what fifteen to thirty men cost.
        vec![(Fletching, false)]
    }
}
