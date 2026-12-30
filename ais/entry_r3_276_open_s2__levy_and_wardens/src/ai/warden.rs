//! Wardens. A Town Center nobody sits in changes hands at half its health; with a Steward inside
//! it holds to the last stone, twice as long. Direct labour leaves the first Steward without work,
//! so he sits in the town the enemy reaches first, with a cap of nobody: he employs no hands, and
//! none are hidden when a rider passes. A rich realm trains more of them. The King's own seat
//! needs none, he holds it himself.
use super::{Ai, KIND, NONE, Out, View, fort, gap, near, trains};
use aoe_sdk::{Building, BuildingKind as B, EntityId, Order, UnitKind as U, distance_squared};

#[derive(Default)]
pub struct Warden {
    /// Who walks to which town, and until when he is expected.
    walks: std::collections::BTreeMap<EntityId, (EntityId, u64)>,
    /// Told to employ nobody while they were still outside. A Steward who sits down first takes
    /// every hand in reach within a second, and the engine then hides those from every rider.
    ruled: std::collections::BTreeMap<EntityId, u64>,
    pub seated: usize,
    pub trained: u32,
}

const IDLE: [u8; 4] = [50, 28, 18, 4];

impl Ai {
    /// How soon an enemy would stand before this town: the distance to his nearest fort or school.
    fn exposure(&self, b: &Building) -> i64 {
        let at = b.center();
        let near_foe = self
            .known
            .values()
            .filter(|k| fort(k.kind) || trains(k.kind))
            .map(|k| gap(k.at(), at))
            .fold(400.0, f64::min);
        let hurt = f64::from(b.state.hp) / f64::from(b.state.max_hp.max(1));
        (near_foe + 40.0 * hurt) as i64
    }

    pub fn wardens(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        // Hands are led by our own orders until the realm is large and scattered.
        self.work.growth = self.work.growth.max(v.count);
        let employs = self.work.growth >= 155;
        let sits = |b: &Building| b.garrison().iter().any(|g| g.kind == U::Steward);
        let towns: Vec<&Building> =
            v.b.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        self.warden.seated = towns.iter().filter(|b| sits(b)).count();
        self.warden.walks.retain(|_, w| w.1 > v.now);
        if !self.due("wardens", v.now, if employs { 14 } else { 6 }) {
            return;
        }
        if !employs {
            for u in v.w.my_units(Some(U::Steward)) {
                if !self.warden.ruled.contains_key(&u.id()) {
                    self.warden.ruled.insert(u.id(), v.now);
                    let order =
                        Order::StewardSettings { unit: u.id(), weights: IDLE, cap: 0, training: false };
                    self.send(o, order, "warden rule", NONE, 0);
                }
            }
        }
        let s = v.eco.stockpile();
        for b in &towns {
            for g in b.garrison().iter().filter(|g| g.kind == U::Steward) {
                // Before the second town he finds groves; the King holds the first one.
                if !employs && (v.towns.len() < 2 || !v.castle()) {
                    let order = Order::Ungarrison { building: b.id(), unit: Some(g.id) };
                    self.send(o, order, "office", NONE, 0);
                    continue;
                }
                let weights = if !employs {
                    IDLE
                } else if s.wood > 1600 {
                    [74, 4, 20, 2]
                } else if s.wood < 180 {
                    [49, 32, 15, 4]
                } else if s.gold > 1500 {
                    [64, 26, 6, 4]
                } else {
                    [56, 22, 18, 4]
                };
                let cap = if employs { 100 } else { 0 };
                if g.steward.as_ref().is_none_or(|r| r.weights != weights || r.cap != cap || r.training) {
                    let order = Order::StewardSettings { unit: g.id, weights, cap, training: false };
                    self.send(o, order, "warden rule", NONE, 0);
                }
            }
        }
        if !v.castle() || v.towns.len() < 2 {
            return;
        }
        let seat = self.court.seat;
        let mut open: Vec<(i64, &Building)> = towns
            .iter()
            .filter(|b| !sits(b) && !seat.is_some_and(|k| near(k, b.center(), 3)))
            .filter(|b| b.garrison().len() < usize::from(b.garrison_capacity()))
            .filter(|b| !self.warden.walks.values().any(|w| w.0 == b.id()))
            .map(|b| (self.exposure(b), *b))
            .collect();
        open.sort_by_key(|(e, b)| (*e, b.id()));
        for u in v.w.my_units(Some(U::Steward)).iter().take(12) {
            let ruled = self.warden.ruled.get(&u.id()).is_some_and(|t| v.now > *t + 5);
            if self.warden.walks.contains_key(&u.id()) || !employs && !ruled {
                continue;
            }
            // Nobody walks into a siege or past an enemy fort.
            let place = open.iter().position(|(_, b)| {
                near(b.center(), u.tile(), 190)
                    && v.reach(u.tile(), b.center())
                    && self.open_road(v, u.tile(), b.center())
            });
            let Some(i) = place else { continue };
            let (_, b) = open.remove(i);
            let way = (distance_squared(b.center(), u.tile()) as f64).sqrt() as u64;
            self.warden.walks.insert(u.id(), (b.id(), v.now + 30 + way * 2));
            self.send(o, Order::Garrison { unit: u.id(), building: b.id() }, "warden", NONE, 0);
        }
        // A thousand of each is much for a growing realm and little for a great one.
        let ageing = self.town.purse > 0 && v.age < aoe_sdk::Age::Imperial;
        let wanted = 1 + v.towns.len() / 3;
        let stewards = self.warden.seated
            + v.w.my_units(Some(U::Steward)).len()
            + v.b.iter().flat_map(|b| b.state.queued_units()).filter(|k| *k == U::Steward).count();
        if v.count >= 170
            && !ageing
            && stewards < wanted
            && s.food > 2600
            && s.gold > 2000
            && self.war.danger() < 4.0
            && !self.banned(KIND, 1000)
            && let Some((_, b)) = open.iter().find(|(_, b)| b.state.production_queue.is_empty())
            && o.pay(v.unit_cost(U::Steward))
        {
            self.warden.trained += 1;
            self.ban(KIND, 1000, v.now + 45);
            self.send(o, Order::Train { building: b.id(), kind: U::Steward }, "train warden", NONE, 0);
        }
    }
}
