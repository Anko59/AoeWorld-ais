//! Gold without a mine. Every realm at peace with us opens its Markets to our carts. A cart runs by
//! itself to the farthest of them and back and is paid at both ends, 20 to 30 gold a minute: as much
//! as a man in a mine, but there a tile has room for five, while the road has room for all. The road
//! still pays when the forests are felled and the fields are gone, and a hundred gold make a Monk,
//! who takes no food to train and weighs in the end as much as the gold he cost.
//!
//! Two carts that meet in a gap one tile wide stand there for ever, and the next ones behind them.
//! Whoever makes no way on the road out turns round and starts again.
use super::{Ai, NONE, Out, TECH, View, near, town::closing};
use aoe_sdk::{
	Building, BuildingKind as B, DiplomaticStance as Stance, EntityId, Order, Tech, TileCoord, Unit,
	UnitKind as U, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// Where a cart was when it last made way.
struct Leg {
	at: TileCoord,
	since: u64,
	/// Away from our Market, not back to it.
	out: bool,
	jams: u32,
}

#[derive(Default)]
pub struct Caravan {
	road: BTreeMap<EntityId, Leg>,
	fleet: usize,
	/// When carts were lost, for the last seven minutes.
	lost: Vec<u64>,
	/// Carts on their way with a load.
	pub earning: usize,
	pub stuck: usize,
	/// The next cart is being saved for.
	owed: bool,
}

impl Caravan {
	pub fn describe(&self) -> String {
		format!("carts {} earning {} stuck {} lost {}", self.fleet, self.earning, self.stuck, self.lost.len())
	}
}

fn port<'a>(shops: &[&'a Building], at: TileCoord) -> Option<&'a Building> {
	shops.iter().copied().min_by_key(|b| (distance_squared(b.center(), at), b.id()))
}

impl Ai {
	/// The Markets of our friends and what one trip to them pays, the best first. The formula is the
	/// engine's; friends' Markets are listed on dark ground too.
	fn partners(&self, v: &View<'_>, from: TileCoord) -> Vec<(u32, TileCoord)> {
		let Some(d) = v.w.diplomacy() else { return Vec::new() };
		let (w, h) = v.w.map_size();
		let edge = f64::from(w.min(h).max(1));
		let me = v.w.me();
		let mut list: Vec<(u32, TileCoord)> = d
			.markets
			.iter()
			.filter(|m| {
				m.kind == B::Market
					&& Some(m.player) != me
					&& d.stance(m.player) == Stance::Ally
					&& !self.conquered.contains(&m.player)
			})
			.map(|m| {
				let far = |a: i32, b: i32| f64::from(((a - b).abs() - 5).max(0));
				let way = far(m.tile.x, from.x).hypot(far(m.tile.y, from.y));
				((0.46 * (way / edge + 0.3) * way) as u32, m.tile)
			})
			.collect();
		list.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
		list
	}

	/// Looks after the carts on the road and, if `buy`, trains more of them.
	pub fn caravans(&mut self, v: &View<'_>, o: &mut Out<'_>, buy: bool) {
		let now = v.now;
		if !v.castle() || v.done(B::Market) == 0 {
			return;
		}
		if !self.due("caravan", now, 4) {
			if self.caravan.owed && buy {
				o.save(v.unit_cost(U::TradeCart));
			}
			return;
		}
		self.caravan.owed = false;
		let shops: Vec<&Building> =
			v.b.iter().filter(|b| b.kind() == B::Market && b.complete()).collect();
		let carts: Vec<Unit> = v.w.my_units(Some(U::TradeCart));
		let ordered: usize = v
			.b
			.iter()
			.filter(|b| b.kind() == B::Market)
			.map(|b| b.state.queued_units().filter(|k| *k == U::TradeCart).count())
			.sum();
		let fleet = carts.len() + ordered;
		for _ in fleet..self.caravan.fleet {
			self.caravan.lost.push(now);
		}
		self.caravan.fleet = fleet;
		self.caravan.lost.retain(|t| now < t + 420);

		// --- The road.
		let alive: BTreeSet<EntityId> = carts.iter().map(Unit::id).collect();
		self.caravan.road.retain(|id, _| alive.contains(id));
		let (mut earning, mut stuck) = (0, 0);
		let mut again: Vec<(EntityId, u32, TileCoord)> = Vec::new();
		for cart in &carts {
			let at = cart.tile();
			let Some(home) = port(&shops, at).map(Building::center) else { break };
			let leg = self
				.caravan
				.road
				.entry(cart.id())
				.or_insert(Leg { at, since: now, out: true, jams: 0 });
			if !near(at, leg.at, 2) {
				leg.out = distance_squared(at, home) > distance_squared(leg.at, home);
				(leg.at, leg.since) = (at, now);
			}
			let still = now - leg.since;
			if still < 36 {
				earning += usize::from(cart.state.carried.as_ref().is_some_and(|l| l.amount >= 12));
				continue;
			}
			stuck += 1;
			// Who is on the way home has a claim to the pass.
			if still > if leg.out { 36 } else { 110 } && again.len() < 4 {
				leg.since = now;
				leg.jams += 1;
				again.push((cart.id(), leg.jams, at));
			}
		}
		(self.caravan.earning, self.caravan.stuck) = (earning, stuck);
		if fleet > 0 && self.due("caravan report", now, 300) {
			eprintln!("{now}s {}", self.caravan.describe());
		}
		for (unit, jams, at) in again {
			let Some(home) = port(&shops, at) else { break };
			let list = self.partners(v, home.center());
			if list.is_empty() {
				break;
			}
			// The third time he goes to somebody else.
			let order = if jams % 3 == 0 {
				Order::AlliedTrade { unit, tile: list[(jams as usize / 3) % list.len()].1 }
			} else {
				Order::Trade { unit, building: home.id() }
			};
			self.send(o, order, "turn round", NONE, 0);
		}

		// --- More of them, while they can still earn their price.
		let n = v.count;
		if !buy
			|| n < 72 || closing(now, 16)
			|| v.eco.free_population() < 3
			|| !v.options(B::Market).contains(&U::TradeCart)
			|| self.caravan.lost.len() * 4 > fleet + 4
			|| stuck * 3 > fleet
			|| !carts.is_empty() && earning == 0
			|| carts.is_empty() && ordered > 0
		{
			return;
		}
		let Some(from) = port(&shops, v.home).map(Building::center) else { return };
		let partners = self.partners(v, from);
		if partners.first().is_none_or(|x| x.0 < 18) {
			return;
		}
		// Wood that nobody will ever sow goes on wheels.
		let plenty = n >= 200 && self.land.lush && v.eco.stockpile().wood > 3000;
		let wanted = match n {
			..110 => n / 13,
			110..200 => n / 9,
			_ if plenty => n / 4,
			_ => n / 6,
		};
		let wanted = wanted.min(if plenty { 320 } else { 240 });
		// Before the first company has left, its swords come first: a cart earns too late for them.
		let ready = self.guests.quota <= v.men.len() || now > 2700;
		if n < 110 && !ready {
			return;
		}
		let free = n >= 110 && ready;
		let cost = v.unit_cost(U::TradeCart);
		let deep = 1 + usize::from(n >= 220) + usize::from(plenty);
		let mut coming = fleet;
		for shop in shops.iter().filter(|b| b.state.production_queue.len() < deep) {
			if coming >= wanted {
				break;
			}
			let (wood, gold) = if free { (30, 0) } else { (70, 45) };
			let rich = o.bank.wood >= cost.wood + wood && o.bank.gold >= cost.gold + gold;
			if !rich || !o.pay(cost) {
				// One cart at a time is put aside for; swords would eat every coin before.
				if free {
					self.caravan.owed = true;
					o.save(cost);
				}
				break;
			}
			coming += 1;
			let order = Order::Train { building: shop.id(), kind: U::TradeCart };
			self.send(o, order, "merchant", NONE, 0);
		}
		if earning < 3 || !free {
			return;
		}
		// --- Faster wheels for a large fleet: a fifth more gold from each.
		let price = v.tech_cost(Tech::Caravan);
		let left = (super::town::LAST.saturating_sub(now) / 60).min(30) as usize;
		let sum = (price.food + price.wood + price.gold) as usize;
		if earning * 5 * left > sum * 2
			&& let Some(building) = self.desk(v, Tech::Caravan, 2)
		{
			if o.pay(price) {
				let order = Order::Research { building, tech: Tech::Caravan };
				self.send(o, order, "wheels", TECH, Tech::Caravan as u64);
			} else if earning >= 14 {
				o.save(price);
			}
		}
		// --- A Market trains one cart a minute. The longer the road, the more every step of it pays.
		let halls = if plenty { (1 + n / 70).min(18) } else { (1 + n / 110).min(12) };
		if fleet + 2 < wanted
			&& v.total(B::Market) < halls
			&& v.total(B::Market) == v.done(B::Market)
			&& o.has(v.building_cost(B::Market))
			&& self.due("bazaar", now, 16)
		{
			let friend = partners[0].1;
			let at = v
				.towns
				.iter()
				.copied()
				.filter(|t| near(*t, v.home, 60))
				.max_by_key(|t| (distance_squared(*t, friend), *t))
				.unwrap_or(v.home);
			self.build(v, o, B::Market, at, 24, 3);
		}
	}

	/// Gold that finds no food to go with it becomes Monks. The first ones go before most other things:
	/// ten of them in a fight are worth twenty swords after the first blow.
	pub fn abbeys(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let n = v.count;
		if !v.castle()
			|| n < 140 || v.eco.free_population() < 2
			|| !v.can(B::Monastery)
			|| !v.options(B::Monastery).contains(&U::Monk)
		{
			return;
		}
		let price = v.unit_cost(U::Monk);
		let s = v.eco.stockpile();
		// A ram makes more of the last gold, as long as there is wood for it.
		let spare = if self.town.sellout {
			if s.wood > 500 && !self.war.ramless { 900 } else { 200 }
		} else {
			match v.monks.len() {
				0..=5 => 120,
				6..=19 => 250,
				_ => 450,
			}
		};
		let mut busy = true;
		for b in v.b.iter().filter(|b| b.kind() == B::Monastery && b.complete()) {
			let queue = b.state.production_queue.len();
			busy &= queue > 0;
			if queue >= 2 || o.bank.gold < spare + price.gold || !o.pay(price) {
				continue;
			}
			let order = Order::Train { building: b.id(), kind: U::Monk };
			self.send(o, order, "monk", NONE, 0);
		}
		if busy
			&& s.gold > if v.total(B::Monastery) == 0 { 250 } else { 800 }
			&& v.total(B::Monastery) < (2 + n / 35).min(36)
			&& v.total(B::Monastery) <= v.done(B::Monastery) + 1 + n / 400
			&& !closing(v.now, 7)
			&& self.due("abbey", v.now, 10)
		{
			let turn = (v.now / 10) as usize % v.towns.len().max(1);
			let at = v.towns.get(turn).copied().unwrap_or(v.home);
			self.build(v, o, B::Monastery, at, 22, 3);
		}
		self.canon(v, o);
	}
}
