//! Two stops that cost a growing realm more than any lost battle: nobody can be born for want of a
//! bed, and nobody can work for want of wood. Beds are ordered before anything else may take the
//! wood. In a famine of wood the great plans wait, and the first planks go to a camp at trees that
//! still stand, then to a Market, beds and fields.
use super::{Ai, GOAL, KIND, NONE, Out, View, key, near};
use aoe_sdk::{BuildingKind as B, Order, Tech, TradeResource as T};

#[derive(Default)]
pub struct Relief {
	since: u64,
	/// Wood is out and many hands stand idle.
	pub lean: bool,
	district: usize,
	camp_again: u64,
}

/// Beds to have in hand while the next Houses go up.
pub fn beds_ahead(yards: usize, busy: usize, meals: usize, people: usize) -> usize {
	let output = busy.max(meals.min(yards));
	(3 + yards.min(8) + output * 3 / 2).min(people / 6 + 4).min(90)
}

impl Ai {
	pub fn feel_famine(&mut self, v: &View<'_>) {
		let s = v.eco.stockpile();
		let n = v.v.len();
		let idle = v.v.iter().filter(|u| u.idle()).count();
		let was = self.relief.lean;
		if v.castle() && n >= 40 && s.wood < 130 && idle * 7 > n {
			if self.relief.since == 0 {
				self.relief.since = v.now.max(1);
			}
			if v.now >= self.relief.since + 25 {
				self.relief.lean = true;
			}
		} else if !was || s.wood >= 330 || idle * 14 < n || n < 30 {
			self.relief.since = 0;
			self.relief.lean = false;
		}
		if was != self.relief.lean {
			eprintln!("{} wood famine {} idle {idle} of {n} stock {s:?}", v.now, self.relief.lean);
		}
	}

	/// Whether the Market was seen to. Only what the next buildings cost is bought: every lot of
	/// wood makes the following one dearer.
	pub fn lifeline(&mut self, v: &View<'_>, o: &mut Out<'_>) -> bool {
		let s = v.eco.stockpile();
		if s.wood >= 190 {
			return false;
		}
		let Some(market) = v.b.iter().find(|b| b.complete() && b.kind() == B::Market) else {
			return false;
		};
		let p = v.eco.market_prices();
		let fee = if v.eco.has_researched(Tech::Guilds) { 15 } else { 30 };
		let price = u32::from(p.wood) * (100 + fee) / 100;
		let (resource, buy, lots) = if s.gold >= price {
			let lots = if s.wood < 90 && s.gold >= price * 2 + 20 { 2 } else { 1 };
			o.bank.gold = o.bank.gold.saturating_sub((price + 4 * (lots - 1)) * lots);
			(T::Wood, true, lots)
		} else {
			let lack = price - s.gold;
			let lots = |stock: u32, keep: u32, price: u16| {
				let each = (u32::from(price) * (100 - fee) / 100).saturating_sub(4);
				let lots = lack.div_ceil(each.max(1));
				(each >= 9 && lots <= 6 && stock >= keep + lots * 100).then_some(lots)
			};
			if let Some(k) = lots(s.stone, 0, p.stone) {
				o.bank.stone = o.bank.stone.saturating_sub(k * 100);
				(T::Stone, false, k)
			} else if let Some(k) = lots(s.food, 120, p.food) {
				o.bank.food = o.bank.food.saturating_sub(k * 100);
				(T::Food, false, k)
			} else {
				return false;
			}
		};
		let order = Order::MarketTrade { building: market.id(), resource, buy, lots };
		self.send(o, order, "lifeline", NONE, 0);
		true
	}

	/// The first wood of a famine opens the next forest, whatever the ordinary plan for camps thinks
	/// of the trees it already has.
	pub fn next_forest(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let camps = v.total(B::LumberCamp);
		if camps > v.done(B::LumberCamp) || v.now < self.relief.camp_again {
			return;
		}
		let flow = v.eco.state.recent_deliveries[1] as usize;
		let cutters = self.work.census[1];
		let idle = v.v.iter().filter(|u| u.idle()).count();
		// Enough trees within a short walk and wood coming in: hands are missing there, not a camp.
		if camps > 0 && self.work.timber >= cutters + idle / 2 && flow >= cutters * 9 {
			return;
		}
		let Some(at) = self.claim(v, 0, true) else {
			self.relief.camp_again = v.now + 20;
			return;
		};
		if !o.has(v.building_cost(B::LumberCamp)) {
			o.save(v.building_cost(B::LumberCamp));
			return;
		}
		self.bans.remove(&(KIND, B::LumberCamp as u64));
		let hands = (3 + idle / 10).min(8);
		if self.build(v, o, B::LumberCamp, at, 5, hands) {
			eprintln!("{} famine camp at {at:?}, {cutters} cutters bring {flow}", v.now);
			self.relief.camp_again = v.now + 45;
		} else {
			self.relief.camp_again = v.now + 10;
		}
		self.ban(GOAL, key(at), v.now + 180);
	}

	pub fn beds(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		if v.towns.is_empty() || o.sent >= 46 {
			return;
		}
		let (mut yards, mut busy) = (0, 0);
		for b in v.b.iter().filter(|b| b.complete()) {
			if matches!(b.kind(), B::TownCenter | B::Barracks | B::Stable | B::ArcheryRange
				| B::SiegeWorkshop | B::Castle)
			{
				yards += 1;
				busy += usize::from(!b.idle());
			}
		}
		let s = v.eco.stockpile();
		let meals = (s.food as usize + v.eco.state.recent_deliveries[0] as usize / 2) / 55;
		let mut goal = beds_ahead(yards, busy, meals, v.count);
		if self.relief.lean {
			goal = goal.min(6);
		}
		let free = v.eco.free_population() as usize;
		let open = v.total(B::House) - v.done(B::House);
		let due = goal.saturating_sub(free + 5 * open).div_ceil(5);
		if due == 0 || open >= 2 + yards / 3 {
			return;
		}
		let cost = v.building_cost(B::House);
		let hurry = free < 3 + busy / 2;
		if !o.has(cost) {
			if hurry && open == 0 {
				o.save(cost);
			}
			return;
		}
		let most = if v.count >= 220 { 3 } else if v.count >= 90 { 2 } else { 1 };
		let (mut placed, mut tried) = (0, 0);
		while placed < due.min(most) && tried < most + 2 && o.has(cost) {
			let at = v.towns[self.relief.district % v.towns.len()];
			self.relief.district += 1;
			tried += 1;
			if v.towns.len() > 2
				&& v.foes.iter().take(120).any(|f| near(f.tile(), at, 15) && self.armed(v, f))
			{
				continue;
			}
			if tried > 1 {
				self.bans.remove(&(KIND, B::House as u64));
			}
			let hands = if hurry && v.count < 110 { 2 } else { 1 };
			placed += usize::from(self.build(v, o, B::House, at, if hurry { 24 } else { 20 }, hands));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::beds_ahead;

	#[test]
	fn beds_follow_the_yards() {
		assert_eq!(beds_ahead(3, 3, 0, 40), 10);
		assert_eq!(beds_ahead(20, 0, 0, 300), 11);
		assert_eq!(beds_ahead(20, 20, 0, 300), 41);
		assert_eq!(beds_ahead(200, 200, 0, 900), 90);
	}
}
