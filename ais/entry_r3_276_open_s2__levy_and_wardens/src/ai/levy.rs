//! How many men a realm owes itself. Over 1,320 seats of recorded games of twenty, the realms whose
//! army was worth less than half of their Villagers at minute 40 ended worst: seven in ten were
//! gone at the end, against four or five in ten of those between 0.7 and 1.1, at the same number
//! of Villagers. The levy follows that ratio, not a head count, so that dear and cheap soldiers
//! count for what they are; and it does not starve the yards while the gap is small.
use super::{Ai, Out, View};
use aoe_sdk::{Age, Building, BuildingKind as B, Order, Tech, UnitKind as U};

/// What a point of `worth` costs in resources, and a Villager.
const POINT: f64 = 70.0;
const HAND: f64 = 50.0;

impl Ai {
    /// The price of the next rank of swords is laid by while the Imperial Age is still being
    /// learnt, and again between the two ranks: recruits and small trades used to eat it, and
    /// the Two-Handed Sword came a minute and a half after the age that allows it.
    pub fn temper(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !v.studying(Tech::ImperialAge) {
            if v.age < Age::Imperial {
                self.imperial_since = None;
                return;
            }
        } else if v.now < *self.imperial_since.get_or_insert(v.now) + 95 {
            return;
        }
        if v.men.len() < 18 || !v.eco.has_researched(Tech::LongSwordsman) {
            return;
        }
        let taught = |tech: Tech| {
            v.w.civilisation().is_none_or(|c| c.technologies().iter().any(|r| r.tech == tech))
        };
        let next = [Tech::TwoHandedSwordsman, Tech::Champion]
            .into_iter()
            .find(|t| !v.eco.has_researched(*t) && !v.studying(*t) && taught(*t));
        let Some(tech) = next else { return };
        let price = v.tech_cost(tech);
        let school = v
            .b
            .iter()
            .filter(|b| b.kind() == B::Barracks && b.complete())
            .min_by_key(|b| (b.state.production_queue.len(), b.id()));
        let after = tech == Tech::Champion && !v.eco.has_researched(Tech::TwoHandedSwordsman);
        if v.age == Age::Imperial
            && !after
            && !self.banned(super::TECH, tech as u64)
            && let Some(school) = school
            && o.pay(price)
        {
            let order = Order::Research { building: school.id(), tech };
            self.send(o, order, "temper", super::TECH, tech as u64);
            self.ban(super::TECH, tech as u64, v.now + 6);
            return;
        }
        o.save(price);
    }

    /// The worth of the army a realm of `n` Villagers should have, in resources per Villager's price.
    fn ratio(n: usize) -> f64 {
        const STEPS: [(f64, f64); 6] =
            [(30., 0.2), (45., 0.42), (70., 0.72), (100., 0.94), (150., 1.1), (220., 1.2)];
        let n = n as f64;
        if n <= STEPS[0].0 {
            return STEPS[0].1;
        }
        for pair in STEPS.windows(2) {
            let ((a, x), (b, y)) = (pair[0], pair[1]);
            if n <= b {
                return x + (y - x) * (n - a) / (b - a);
            }
        }
        STEPS[STEPS.len() - 1].1
    }

    /// The share of the owed army that stands or is in training: below one, men are owed.
    pub fn levy(&self, v: &View<'_>, uneasy: bool) -> f64 {
        let queued: f64 = v
            .b
            .iter()
            .flat_map(|b| b.state.queued_units())
            .filter(|k| !matches!(k, U::Villager | U::Steward))
            .map(|k| self.of(k).worth)
            .sum();
        // The wounded count in full: they heal, and a second man for each would be paid twice.
        let army: f64 = v.men.iter().map(|u| self.of(u.kind()).worth).sum::<f64>() + queued;
        let mut owed = Self::ratio(v.count) * v.count as f64 * HAND / POINT;
        if uneasy {
            owed *= 1.35;
        }
        army / owed.max(1.0)
    }

    /// Recruits before Villagers, but while no enemy is near and most of the levy stands, every
    /// yard that is about to fall idle keeps the food of its next Villager.
    pub fn raise_levy(&mut self, v: &View<'_>, o: &mut Out<'_>, share: f64, uneasy: bool) {
        let yards = v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .filter(|b| Building::idle(b))
            .count() as u32;
        let price = v.unit_cost(U::Villager).food;
        let kept = if uneasy || share < 0.58 {
            0
        } else {
            (yards * price).min(if share > 0.75 { o.bank.food } else { o.bank.food / 2 })
        };
        o.bank.food -= kept;
        self.train(v, o, false);
        o.bank.food += kept;
    }
}
