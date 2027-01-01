//! What a purchase brings against what it costs today. Castle Age technologies cost four times and
//! Imperial ones twelve times their old price. Champion is 9,000 food and 4,200 gold: a realm that
//! puts that aside stands with twenty men for a quarter of an hour beside full stores. So steel is
//! bought for the men who will carry it, and until then the gold becomes men.
use super::{Ai, View};
use aoe_sdk::Tech;

/// Military technologies are weighed against the army.
pub const STEEL: bool = true;
/// So is the Imperial Age, which sells little but goods at twelve times their price.
pub const LATE: bool = true;
/// About twenty men when the first hosts march.
pub const GUARD: bool = false;
/// Camps burnt in a raid are raised again where they stood.
pub const REBUILD: bool = false;

pub fn watch_strength(now: u64) -> usize {
    match now {
        0..=1559 => 0,
        1560..=2219 => 6 + (now as usize - 1560) / 44,
        _ => (21 + (now as usize - 2220) / 60).min(30),
    }
}

/// How much stronger a line of troops fights with it, in hundredths.
fn edge(tech: Tech) -> u64 {
    match tech {
        Tech::ManAtArms => 60,
        Tech::LongSwordsman => 45,
        Tech::Pikeman => 35,
        Tech::TwoHandedSwordsman | Tech::Champion | Tech::Halberdier | Tech::Cavalier
        | Tech::Paladin | Tech::LightCavalry | Tech::Hussar | Tech::HeavyScorpion => 22,
        // Before it an arrow hits only who stands still.
        Tech::Ballistics => 60,
        Tech::Crossbowman | Tech::Arbalester | Tech::HeavyCavalryArcher => 24,
        Tech::Fletching | Tech::BodkinArrow | Tech::Bracer => 20,
        Tech::ThumbRing => 16,
        Tech::PaddedArcherArmor | Tech::LeatherArcherArmor | Tech::RingArcherArmor => 10,
        Tech::Forging | Tech::IronCasting | Tech::BlastFurnace | Tech::ScaleMailArmor
        | Tech::ChainMailArmor | Tech::PlateMailArmor | Tech::Bloodlines
        | Tech::ScaleBardingArmor | Tech::ChainBardingArmor | Tech::PlateBardingArmor => 13,
        Tech::Squires | Tech::Gambesons | Tech::Arson | Tech::Conscription
        | Tech::SiegeEngineers | Tech::Husbandry | Tech::CappedRam | Tech::SiegeRam => 6,
        _ => 5,
    }
}

impl Ai {
    /// Whether steel is worth its price: the men who carry it, and those whom a third of eight
    /// minutes' harvest will still buy, times what it adds to each. The techs of a single people
    /// (`special`) renew a whole line.
    pub fn steel_pays(&self, v: &View<'_>, tech: Tech, special: bool) -> bool {
        if !STEEL {
            return true;
        }
        let c = v.tech_cost(tech);
        let price = u64::from(c.food + c.wood + c.gold + c.stone);
        let host = v.men.len().max(1) as u64;
        let worth = host * 75 + v.eco.state.recent_deliveries.iter().sum::<u64>() * 14 / 5;
        // A line that is a tenth of the host is a tenth of its future too.
        let [foot, spears, mounted, engines] = self.town.host.map(|k| k as u64);
        let guns = v.men.iter().filter(|u| super::battery::bolt(u.kind())).count() as u64;
        let part = match tech {
            Tech::Pikeman | Tech::Halberdier => spears,
            Tech::ManAtArms | Tech::LongSwordsman | Tech::TwoHandedSwordsman | Tech::Champion => {
                foot.saturating_sub(guns)
            }
            Tech::ScaleMailArmor | Tech::ChainMailArmor | Tech::PlateMailArmor | Tech::Squires
            | Tech::Gambesons | Tech::Arson => (foot + spears).saturating_sub(guns),
            Tech::Bloodlines | Tech::ScaleBardingArmor | Tech::ChainBardingArmor
            | Tech::PlateBardingArmor | Tech::Husbandry | Tech::LightCavalry | Tech::Hussar
            | Tech::Cavalier | Tech::Paladin => mounted,
            Tech::HeavyScorpion | Tech::SiegeEngineers => guns,
            Tech::CappedRam | Tech::SiegeRam => engines,
            // The wing will be a third of the host once it can aim.
            Tech::Ballistics | Tech::Fletching if self.wing.goal > 0 => (host * 7 / 20).max(self.wing.count as u64),
            Tech::Crossbowman | Tech::Arbalester | Tech::HeavyCavalryArcher | Tech::BodkinArrow
            | Tech::Bracer | Tech::ThumbRing | Tech::PaddedArcherArmor | Tech::LeatherArcherArmor
            | Tech::RingArcherArmor => self.wing.count as u64,
            _ => host,
        }
        .min(host);
        worth * part / host * if special { 22 } else { edge(tech) } >= price * 100
    }

    pub fn imperial_pays(&self, v: &View<'_>) -> bool {
        if !LATE {
            return true;
        }
        let s = v.eco.stockpile();
        let c = v.tech_cost(Tech::ImperialAge);
        v.count >= 130 && v.men.len() >= 45
            || v.count >= 80 && s.food > c.food + 500 && s.gold > c.gold + 400
    }
}
