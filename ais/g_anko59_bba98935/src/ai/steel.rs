//! Steel as an investment. Castle technologies cost four times the old price and Imperial ones
//! twelve times, while a realm is measured by the soldiers it holds and not by what they have
//! learnt. So a rank or a plate is bought only when it adds more fighting strength to the men who
//! will carry it than the same food and gold spent on more men would.
use super::{Ai, View};
use aoe_sdk::{Age, BuildingKind as B, Stockpile, Tech, UnitKind as U, rules};

/// Who gains from a technology.
#[derive(Clone, Copy, PartialEq)]
enum Class {
    Foot,
    Spears,
    Knights,
    Light,
    Bolts,
}

/// What the army is worth in resources, by class, and what the next minutes add to it.
#[derive(Clone, Copy, Default)]
pub struct Steel {
    foot: f64,
    spears: f64,
    knights: f64,
    light: f64,
    bolts: f64,
    /// Everybody.
    pub all: f64,
    /// Resources that go into soldiers during the next eight minutes.
    pub coming: f64,
}

fn sum(c: Stockpile) -> f64 {
    f64::from(c.food + c.wood + c.gold + c.stone)
}

impl Ai {
    /// Once every few seconds: the host by classes.
    pub fn weigh_host(&mut self, v: &View<'_>) {
        if self.steel.all > 0.0 && !self.due("weigh", v.now, 6) {
            return;
        }
        let mut s = Steel::default();
        for u in &v.men {
            let kind = u.kind();
            let t = self.of(kind);
            let price = f64::from(t.price);
            if super::battery::bolt(kind) {
                s.bolts += price;
            } else if t.siege || t.ranged {
            } else if t.rider && t.price > 90 {
                s.knights += price;
            } else if t.rider {
                s.light += price;
            } else if t.spear {
                s.spears += price;
            } else {
                s.foot += price;
            }
            s.all += price;
        }
        let flow: u64 = v.eco.state.recent_deliveries.iter().sum();
        s.coming = flow as f64 * 8.0 * if v.count < 60 { 0.24 } else { 0.32 };
        self.steel = s;
    }

    /// The resources in men of one class that will carry a new technology: those who stand and
    /// their share of those who come.
    fn carriers(&self, class: Class) -> f64 {
        let s = self.steel;
        let (have, base) = match class {
            Class::Foot => (s.foot, 350.0),
            Class::Spears => (s.spears, 0.0),
            Class::Knights => (s.knights, 0.0),
            Class::Light => (s.light, 0.0),
            Class::Bolts => (s.bolts, 0.0),
        };
        have + s.coming * (have + base) / (s.all + 350.0)
    }

    /// The share by which a technology multiplies its men: as many more men would fight as well.
    /// From health and blows against a Long Swordsman with the first armour, by the square law.
    fn edge(&self, v: &View<'_>, tech: Tech) -> f64 {
        use Class::*;
        use Tech as T;
        let melee = |x: f64| {
            x * (self.carriers(Foot) + self.carriers(Spears) + self.carriers(Knights) + self.carriers(Light))
        };
        let walkers = |x: f64| x * (self.carriers(Foot) + self.carriers(Spears));
        let riders = |x: f64| x * (self.carriers(Knights) + self.carriers(Light));
        match tech {
            T::ManAtArms => 0.45 * self.carriers(Foot),
            T::LongSwordsman => 0.55 * self.carriers(Foot),
            T::TwoHandedSwordsman => 0.22 * self.carriers(Foot),
            T::Champion => 0.13 * self.carriers(Foot),
            T::Pikeman => 0.25 * self.carriers(Spears),
            T::Halberdier => 0.22 * self.carriers(Spears),
            T::Forging => melee(0.08),
            T::IronCasting => melee(0.065),
            T::BlastFurnace => melee(0.12),
            // The arrows of towns hurt less too.
            T::ScaleMailArmor => walkers(0.09),
            T::ChainMailArmor => walkers(0.085),
            T::PlateMailArmor => walkers(0.10),
            T::ScaleBardingArmor => riders(0.09),
            T::ChainBardingArmor => riders(0.08),
            T::PlateBardingArmor => riders(0.10),
            T::Bloodlines => riders(0.12),
            T::Husbandry => riders(0.03),
            T::Cavalier => 0.20 * self.carriers(Knights),
            T::Paladin => 0.24 * self.carriers(Knights),
            T::LightCavalry => 0.40 * self.carriers(Light),
            T::Hussar => 0.12 * self.carriers(Light),
            T::HeavyScorpion => 0.36 * self.carriers(Bolts),
            T::SiegeEngineers => 0.10 * self.carriers(Bolts),
            T::Squires => walkers(0.04),
            T::Arson => 0.05 * self.carriers(Foot),
            T::Gambesons => 0.05 * self.carriers(Foot),
            // Rams open towns; a hundred men with stronger rams take no more of them.
            T::CappedRam | T::SiegeRam => 0.02 * self.steel.all,
            T::Conscription => 0.04 * self.steel.coming,
            T::Fletching | T::BodkinArrow | T::Bracer => {
                0.012 * (self.steel.all + self.steel.coming) + 45.0 * v.towns.len() as f64
            }
            _ => self.native_edge(v, tech),
        }
    }

    /// Ranks that only one people has: strength is health times blows, so men count by its root.
    fn native_edge(&self, v: &View<'_>, tech: Tech) -> f64 {
        let Some(c) = v.w.civilisation() else { return 0.0 };
        let Some(row) = c.technologies().iter().find(|r| r.tech == tech) else { return 0.0 };
        let mut best = 0.0_f64;
        for to in &row.unlocks {
            let Some(new) = c.unit_profile(*to) else { continue };
            if !new.armed {
                continue;
            }
            let mut old = 0_u64;
            let mut held = 0.0;
            for u in &v.men {
                if let Some(p) = c.unit_profile(u.kind())
                    && p.line == new.line
                {
                    old = old.max(p.strength);
                    held += f64::from(self.of(u.kind()).price);
                }
            }
            if old == 0 || new.strength <= old {
                continue;
            }
            let more = (new.strength as f64 / old as f64).sqrt() - 1.0;
            best = best.max(more * (held + self.steel.coming * held / (self.steel.all + 350.0)));
        }
        best
    }

    /// Whether the same money in more men would fight worse than these men with this technology.
    pub fn pays(&self, v: &View<'_>, tech: Tech) -> bool {
        let price = sum(v.tech_cost(tech));
        // A hoard that nobody can turn into men buys what it can.
        let s = v.eco.stockpile();
        let full = v.eco.free_population() < 5 && v.count > 120;
        let hoard = s.food > 2500 && s.gold > 1500 || full && s.gold > 900 && s.food > 1200;
        // Men count for the realm at once, a rank only in a fight: a dear one must pay clearly.
        let clear = if price > 1500.0 { 1.3 } else { 1.0 };
        self.edge(v, tech) * if hoard { 3.0 } else { 1.0 } > price * clear
    }

    /// The Imperial Age opens the second rank of steel and nothing else that a war needs. It is
    /// worth its price when that rank is, both together, or when the stores overflow.
    pub fn crown_pays(&self, v: &View<'_>) -> bool {
        let s = v.eco.stockpile();
        if v.count >= 110 && s.food > 2200 && s.gold > 1500 {
            return true;
        }
        let age = sum(v.tech_cost(Tech::ImperialAge));
        let mut gain = 0.0;
        for tech in [Tech::TwoHandedSwordsman, Tech::Cavalier, Tech::PlateMailArmor, Tech::BlastFurnace] {
            if !Self::known_tech(v, tech) {
                continue;
            }
            let price = sum(v.w.civilisation().map_or_else(|| rules::tech_cost(tech), |c| c.tech_cost(tech, &v.techs)));
            gain += (self.edge(v, tech) - price).max(0.0);
        }
        if let Some(c) = v.w.civilisation() {
            for row in c.technologies().iter().filter(|r| {
                r.civilisation_specific
                    && r.age == Age::Imperial
                    && !r.unlocks.is_empty()
                    && matches!(r.building, B::Barracks | B::Stable)
            }) {
                gain += (self.native_edge(v, row.tech) - sum(v.tech_cost(row.tech))).max(0.0);
            }
        }
        gain > age
    }

    fn known_tech(v: &View<'_>, tech: Tech) -> bool {
        v.w.civilisation().is_none_or(|c| c.technologies().iter().any(|r| r.tech == tech))
    }

    /// Swords of the third rank: from here on the host may go to war.
    pub fn drilled(&self, v: &View<'_>) -> bool {
        v.eco.has_researched(Tech::LongSwordsman)
            || !Self::known_tech(v, Tech::LongSwordsman)
            || v.men.iter().filter(|u| self.of(u.kind()).price > 90 && self.of(u.kind()).rider).take(8).count() == 8
            || v.men.iter().filter(|u| u.kind() == U::LongSwordsman).take(8).count() == 8
    }
}
