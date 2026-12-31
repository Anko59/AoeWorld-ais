//! A mine runs out, but two friendly markets can pay both ways for
//! an entire game. Test the road with one cart before committing.
//! The value of the next delivery appears on the cart, not in the
//! recent deliveries of the miners.
use super::{Ai, View, Out, NONE, TECH};
use aoe_sdk::{
    Order, Tech, UnitKind as U, BuildingKind as B, EntityId, TileCoord, distance_squared,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Road {
    next: u64,
    lost: u32,
    ordered: u32,
    count: usize,
    // Markets beyond this trader are reachable if the cart is more
    // than a few tiles from home, with a priced load.
    trips: BTreeMap<EntityId, (TileCoord, u64)>,
}

impl Ai {
    pub fn caravans(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if self.pact.friends == 0 || !v.castle() || v.count < 38
            || v.done(B::Market) == 0 || v.now < self.road.next
            || v.eco.free_population() < 3 || self.war.danger() > 20.
        {
            return;
        }
        self.road.next = v.now + 6;
        let carts = v.w.my_units(Some(U::TradeCart));
        let queued = v
            .b
            .iter()
            .filter(|b| b.kind() == B::Market)
            .map(|b| b.state.queued_units().filter(|u| *u == U::TradeCart).count())
            .sum::<usize>();
        let fleet = carts.len() + queued;
        if fleet < self.road.count {
            self.road.lost += (self.road.count - fleet) as u32;
            // Another cart is unlikely to survive an ambush at the
            // same crossing. Let the road clear first.
            if fleet < 3 || self.road.lost * 3 > self.road.ordered {
                self.road.next = v.now + 130;
            }
        }
        self.road.count = fleet;
        if self.road.next > v.now + 6 || fleet >= 58
            || (self.road.lost > 6 && 2 * self.road.lost > self.road.ordered)
        {
            return;
        }
        let mut earning = 0;
        let mut rich = 0;
        for cart in &carts {
            let at = cart.tile();
            let tracking = self.road.trips.entry(cart.id()).or_insert((at, v.now));
            if distance_squared(at, tracking.0) > 9 {
                *tracking = (at, v.now);
            }
            if let Some(load) = cart.state.carried && load.amount >= 8
                && v.now < tracking.1 + 36
            {
                earning += 1;
                rich += usize::from(load.amount >= 45);
            }
        }
        if fleet > 0 && (earning == 0 || earning * 3 < fleet) {
            return;
        }
        let n = v.count;
        let scarce = self.lumber_short(v);
        let wanted = if rich * 2 > fleet { n / 9 + 2 } else { n / 16 + 1 };
        if fleet >= wanted || !v.options(B::Market).contains(&U::TradeCart) {
            return;
        }
        let cost = v.unit_cost(U::TradeCart);
        let timber = if self.treeless(v) && fleet < 3 {
            25
        } else if scarce {
            165
        } else if fleet == 0 {
            55
        } else {
            105
        };
        let gold = if fleet == 0 { 55 } else if v.count < 95 { 110 } else { 45 };
        if earning >= 3 && o.bank.food >= 375 && o.bank.gold >= 190
            && let Some(building) = self.desk(v, Tech::Caravan, 1)
            && o.pay(v.tech_cost(Tech::Caravan))
        {
            self.send(
                o,
                Order::Research {
                    building,
                    tech: Tech::Caravan,
                },
                "wheel",
                TECH,
                Tech::Caravan as u64,
            );
            return;
        }
        if earning >= 5 && v.total(B::Market) < (n / 115 + 1).min(5) && o.bank.wood > 620
            && self.due("second market", v.now, 48)
        {
            self.build(v, o, B::Market, v.home, 24, 2);
        }
        for b in v.b.iter().filter(|b| b.complete() && b.kind() == B::Market && b.idle())
        {
            if self.road.count >= wanted || o.bank.gold < gold + cost.gold
                || o.bank.wood < timber + cost.wood || !o.pay(cost)
            {
                break;
            }
            self.road.count += 1;
            self.road.ordered += 1;
            self.send(
                o,
                Order::Train {
                    building: b.id(),
                    kind: U::TradeCart,
                },
                "merchant",
                NONE,
                0,
            );
            if fleet == 0 {
                break;
            }
        }
    }
}
