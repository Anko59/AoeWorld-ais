//! Timber. Recordings of large realms end the same way: the store holds a few dozen wood, Houses
//! take every plank, no camp or field is ever paid again, and hundreds of hands stand idle.
//! Here the next camp, the seeds and the fields are paid before roofs while wood is short, trees
//! that are gone but still on the map are struck off for good, and gold or a food glut buys planks.
use super::{Ai, KIND, NODE, NONE, Out, View};
use aoe_sdk::{
    BuildingKind as B, CommandResult, Order, ResourceNode, TradeResource as T, Unit,
};

#[derive(Default)]
pub struct Timber {
    /// Short of wood in this decision.
    pub short: bool,
    /// Hands without work in this decision.
    pub idle: usize,
    /// Trees and mines struck off, for the report.
    pub ghosts: usize,
}

/// The price of one lot at the Market with its fee.
fn lot(price: u16) -> u32 {
    u32::from(price) * 4 / 3 + 5
}

impl Ai {
    /// A node under fog keeps its last known stock. One refusal tells the truth: nobody is sent
    /// there again and no camp is planned beside it.
    pub fn ghost(&mut self, node: u64, r: CommandResult, now: u64) -> bool {
        if r != CommandResult::RejectedInvalidResource {
            return false;
        }
        self.timber.ghosts += 1;
        self.ban(NODE, node, now + 3600);
        true
    }

    pub fn standing(&self, node: &ResourceNode) -> bool {
        node.remaining > 0 && !self.banned(NODE, node.id)
    }

    pub fn measure_timber(&mut self, v: &View<'_>) {
        let n = v.count;
        self.timber.idle = v.v.iter().filter(|u| Unit::idle(u)).count();
        self.timber.short = v.castle()
            && n >= 36
            && v.eco.stockpile().wood < 260
            && (v.eco.state.recent_deliveries[1] as usize) < n * 2;
    }

    /// Many hands wait for work and the land near them gives none.
    pub fn jobless(&self, n: usize) -> bool {
        n >= 36 && self.timber.idle > 3 + n / 10
    }

    /// Seeds and fields before roofs. True when the seeds were seen to.
    pub fn bread_before_roofs(&mut self, v: &View<'_>, o: &mut Out<'_>) -> bool {
        if !self.timber.short || !v.can(B::Farm) {
            return false;
        }
        self.renew(v, o);
        let n = v.count;
        if !self.jobless(n)
            || v.eco.stockpile().food > 900
            || v.total(B::Farm) >= n * 3 / 5
            || self.banned(KIND, B::Farm as u64)
        {
            return true;
        }
        let price = v.building_cost(B::Farm);
        // Every fifth decision the roofs have their turn.
        if !self.field(v, o) && !o.has(price) && v.now / 2 % 5 != 0 {
            o.save(price);
        }
        true
    }

    /// The gold of one lot is kept from the recruits while hands wait for planks.
    pub fn keep_for_planks(&self, v: &View<'_>, o: &mut Out<'_>, danger: f64) {
        if self.timber.short && self.jobless(v.count) && danger < 4.0 && v.done(B::Market) > 0 {
            let price = lot(v.eco.market_prices().wood);
            // Beyond this wood is too dear, and swords are the better use.
            if price < 260 {
                o.bank.gold = o.bank.gold.saturating_sub(price + 62);
            }
        }
    }

    /// A mountain of food and no wood: food becomes gold, and gold becomes wood.
    pub fn barter(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let s = v.eco.stockpile();
        if !v.castle() || s.food < 3500 || s.wood > 600 || !self.due("barter", v.now, 4) {
            return;
        }
        let Some(market) = v.b.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let building = market.id();
        let lots = ((s.food - 2500) / 1000).clamp(1, 6);
        if s.gold < 1500 {
            let order = Order::MarketTrade { building, resource: T::Food, buy: false, lots };
            self.send(o, order, "sell", NONE, 0);
        }
        let price = lot(v.eco.market_prices().wood);
        let gold = s.gold.saturating_sub(self.town.purse);
        if gold > price * 2 + 60 {
            let lots = (gold / (price * 2)).clamp(1, 4);
            let order = Order::MarketTrade { building, resource: T::Wood, buy: true, lots };
            self.send(o, order, "buy", NONE, 0);
        }
    }
}
