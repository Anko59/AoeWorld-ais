//! The purse: the next four minutes of the town are reckoned ahead. What will be trained, housed,
//! sown and built has a price in each resource, and the hands are divided by it before the store
//! is empty, not after. Upgrades of the fields and saws are bought when they pay for themselves.
//! (The parent stood on under 60 planks from minute 16 to 50 with one Lumber Camp and learnt the
//! Double-Bit Axe at minute 49; the realm that won had it at 18 and earned twice as much.)
use super::{Ai, Ask, Turn};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, Order, Tech, UnitKind as U, rules,
};

/// Minutes that are planned ahead.
const AHEAD: f64 = 4.;

#[derive(Default)]
pub struct Purse {
    /// What the next minutes cost: food, wood, gold, stone.
    pub need: [f64; 4],
    /// Which part of the hands belongs to each.
    pub share: [f64; 4],
}

impl Purse {
    pub fn describe(&self) -> String {
        let n = self.need.map(|x| x as i32);
        let s = self.share.map(|x| (x * 100.) as i32);
        format!("need {n:?} share {s:?}")
    }

    /// As a Steward wants it: hundredths, never all zero.
    pub fn weights(&self) -> [u8; 4] {
        let sum = self.need.iter().sum::<f64>().max(1.);
        let mut w = self.need.map(|n| (n / sum * 100.).round().clamp(0., 90.) as u8);
        w[0] = w[0].max(20);
        w[1] = w[1].max(12);
        w
    }
}

pub struct Outlook {
    pub count: usize,
    pub soldiers: usize,
    pub quota: usize,
    pub cap: usize,
    pub schools_short: usize,
    pub town_wanted: bool,
    pub next_age: Option<Tech>,
}

impl Ai {
    pub fn plan_purse(
        &mut self,
        turn: &Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        look: &Outlook,
    ) {
        let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let age = eco.age();
        let castle = age >= Age::Castle;
        let n = look.count as f64;
        // --- What the town will make.
        let growth = (done(B::TownCenter) as f64 * 2.3 * AHEAD)
            .min(look.cap.saturating_sub(look.count) as f64);
        let schools = (done(B::Barracks) + done(B::ArcheryRange) + done(B::Stable)) as f64;
        let owed = (look.quota as f64 + growth * 0.5 - look.soldiers as f64).max(schools * 2.);
        let men = if age == Age::Dark { 0. } else { owed.min(schools * 2.6 * AHEAD) };
        // --- What a man costs: the best three of the reckoning.
        let mut man = [50., 0., 20.];
        let picks: Vec<U> = self.war.picks.iter().take(3).map(|p| p.1).collect();
        if castle && !picks.is_empty() {
            man = [0.; 3];
            for kind in &picks {
                let c = turn.unit_cost(*kind);
                let part = 1. / picks.len() as f64;
                man[0] += f64::from(c.food) * part;
                man[1] += f64::from(c.wood) * part;
                man[2] += f64::from(c.gold) * part;
            }
        }
        let farms = buildings.iter().filter(|b| b.kind() == B::Farm).count() as f64;
        let farm = f64::from(turn.building_cost(B::Farm).wood);
        let sown = (self.farm_goal as f64 - farms).clamp(0., growth * 0.6 + 6.);
        // A field is eaten up in nine to thirteen minutes and sown again.
        let life = if eco.has_researched(Tech::HeavyPlow) {
            13.
        } else if eco.has_researched(Tech::HorseCollar) {
            11.
        } else {
            9.
        };
        let house = f64::from(turn.building_cost(B::House).wood)
            / f64::from(rules::building_population(B::House).max(1));
        let school = f64::from(turn.building_cost(B::Barracks).wood);
        let town = f64::from(turn.building_cost(B::TownCenter).wood);
        let mut need = [
            growth * 50. + men * man[0],
            (growth + men) * house
                + sown * farm
                + farms * farm * AHEAD / life
                + look.schools_short.min(3) as f64 * school
                + if look.town_wanted { town } else { 0. }
                + men * man[1]
                + 90.,
            men * man[2] + if age == Age::Dark { 0. } else { 60. },
            if castle && look.count >= 44 { 120. } else { 0. },
        ];
        if let Some(tech) = look.next_age {
            let c = turn.tech_cost(tech);
            // Only as much of it as four minutes can bring.
            need[0] += f64::from(c.food).min(n * 14.);
            need[2] += f64::from(c.gold).min(n * 9.);
        }
        self.purse.need = need;
        // --- Hands: what is missing, by what a hand brings home in a minute.
        let s = eco.stockpile();
        let have = [s.food, s.wood, s.gold, s.stone].map(f64::from);
        let saw = 1.
            + if eco.has_researched(Tech::DoubleBitAxe) { 0.2 } else { 0. }
            + if eco.has_researched(Tech::BowSaw) { 0.2 } else { 0. };
        let brings = [18., 17. * saw, 19., 17.];
        let mut hands = [0.; 4];
        for i in 0..4 {
            hands[i] = (need[i] - have[i] * 0.8).max(need[i] * 0.12) / brings[i];
        }
        let sum: f64 = hands.iter().sum::<f64>().max(0.1);
        let mut share = hands.map(|h| h / sum);
        // Nobody farms fields that are not there: those hands cut the planks for them.
        let fed = (farms + 8.) / n.max(1.);
        if age != Age::Dark && share[0] > fed {
            share[1] += share[0] - fed;
            share[0] = fed;
        }
        share[1] = share[1].clamp(0.2, 0.52);
        share[2] = share[2].clamp(if age == Age::Dark { 0. } else { 0.06 }, 0.32);
        // The mix follows slowly: whoever changes his trade at every purchase only walks.
        let old = self.purse.share;
        let fresh = old.iter().sum::<f64>() < 0.1;
        for i in 0..4 {
            self.purse.share[i] = if fresh { share[i] } else { old[i] * 0.85 + share[i] * 0.15 };
        }
    }

    /// Axes, collars and barrows that pay for themselves within eight minutes come before the
    /// next field. The best one is put aside for, one at a time.
    pub fn learn_trades(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building]) {
        if eco.age() == Age::Dark {
            return;
        }
        let r = eco.state.recent_deliveries.map(|d| d as f64);
        let total: f64 = r.iter().sum();
        let farms = buildings.iter().filter(|b| b.kind() == B::Farm).count() as f64;
        let list: [(Tech, f64); 11] = [
            (Tech::DoubleBitAxe, r[1].max(60.) * 0.2),
            (Tech::HorseCollar, farms * 60. / 9. * 0.3),
            (Tech::Wheelbarrow, total * 0.09),
            (Tech::BowSaw, r[1] * 0.18),
            (Tech::HeavyPlow, farms * 60. / 11. * 0.3 + farms * 0.8),
            (Tech::GoldMining, r[2] * 0.15),
            (Tech::HandCart, total * 0.08),
            (Tech::GoldShaftMining, r[2] * 0.13),
            (Tech::TwoManSaw, r[1] * 0.1),
            (Tech::CropRotation, farms * 60. / 13. * 0.3),
            (Tech::StoneMining, r[3] * 0.1),
        ];
        let mut best: Option<(f64, Tech, aoe_sdk::EntityId)> = None;
        for (tech, gain) in list {
            if eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || self.lacks(turn, tech)
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
            {
                continue;
            }
            let Some(row) = rules::technology(tech) else { continue };
            if row.age > eco.age() || row.prerequisite.is_some_and(|p| !eco.has_researched(p)) {
                continue;
            }
            let Some(place) = buildings
                .iter()
                .filter(|b| b.kind() == row.building && b.complete())
                .min_by_key(|b| (b.state.production_queue.len(), b.id()))
                .filter(|b| b.state.production_queue.len() < 3)
            else {
                continue;
            };
            let c = turn.tech_cost(tech);
            let price = f64::from(c.food + c.wood + c.gold + c.stone).max(1.);
            let worth = gain * 8. / price;
            if worth > 1. && best.is_none_or(|b| worth > b.0) {
                best = Some((worth, tech, place.id()));
            }
        }
        let Some((worth, tech, building)) = best else { return };
        let cost = turn.tech_cost(tech);
        if turn.pay(cost) {
            eprintln!("{}s learns {tech:?}, worth {worth:.1}", turn.world.seconds());
            self.send(turn, Order::Research { building, tech }, Ask::Study(tech));
        } else if worth > 1.25 {
            turn.save(cost);
        }
    }
}
