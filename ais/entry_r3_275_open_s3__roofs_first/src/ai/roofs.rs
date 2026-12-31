//! Roofs first. Late in a game the woods are gone and every plank is dear. A field costs 60 and feeds one
//! man, a House costs 25 and holds five; yet the fields were paid first, and realms with 1800 food in
//! store stood at the last bed for a fifth of all minutes after the first hour. Food that nobody can eat
//! is the sign: then the beds come before new crops, several in one decision, on the turns between two
//! town plans as well.
use super::{Ai, KIND, Out, View, near};
use aoe_sdk::{BuildingKind as B, TileCoord};

#[derive(Default)]
pub struct Roofs {
	/// The last decision that laid Houses, so that one second never lays them twice.
	last: u64,
	pub laid: usize,
}

impl Ai {
	/// Beds missing for the recruits that the store and the schools could give us before new Houses stand.
	pub fn beds_short(&self, v: &View<'_>) -> usize {
		let cap = v.eco.population_cap() as usize;
		let people = v.eco.population() as usize;
		let coming = 5 * (v.total(B::House) - v.done(B::House));
		let schools = v.done(B::Barracks) + v.done(B::Stable) + v.towns.len();
		let food = v.eco.stockpile().food as usize;
		// A recruit eats 60 on average; a school turns out one or two while a House goes up.
		let recruits = (food / 60).min(schools * 3 / 2 + 2);
		(people + recruits).saturating_sub(cap + coming)
	}

	pub fn roofs(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let food = v.eco.stockpile().food;
		if !v.castle() || v.count < 60 || food < 260 || self.roofs.last == v.now || o.sent >= 70 {
			return;
		}
		let short = self.beds_short(v);
		if short == 0 {
			return;
		}
		// Crops that keep the present people alive go on; only a real surplus stands before them.
		let hungry = u64::from(food) < u64::from(v.eco.state.food_upkeep_per_minute) / 2;
		if hungry {
			return;
		}
		self.roofs.last = v.now;
		let raid = self.war.danger() > 3.0;
		let mut quiet: Vec<TileCoord> = v
			.towns
			.iter()
			.copied()
			.filter(|t| !raid || !v.foes.iter().take(120).any(|e| near(e.tile(), *t, 22) && self.armed(v, e)))
			.collect();
		if quiet.is_empty() {
			quiet.push(v.home);
		}
		let want = short.div_ceil(5).clamp(1, if v.count > 235 { 6 } else { 3 });
		let turn = (v.now / 2) as usize;
		let price = v.building_cost(B::House);
		for i in 0..want {
			// The pause after a House only keeps two plans from asking for the same plot. A ban
			// for want of a plot in one town says nothing about the next.
			self.bans.remove(&(KIND, B::House as u64));
			if !o.has(price) {
				// What is there already waits for the rest of this one House, no longer.
				o.save(price);
				break;
			}
			if self.build(v, o, B::House, quiet[(turn * 5 + i) % quiet.len()], 21, 1) {
				self.roofs.laid += 1;
			}
		}
	}
}
