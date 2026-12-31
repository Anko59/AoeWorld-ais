//! The first town. Price a period of continued growth in terms of
//! what can be harvested without a new field. Revisit the estimate
//! when the scout brings a herd in or a patch of berries runs out.
use super::{Ai, Out, View, B, near, around, NODE};
use aoe_sdk::{ResourceKind as R, Tech, EntityId, TileCoord};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Opening {
	pub forage: usize,
	pub fruit: usize,
	pub flock: usize,
	pub logs: usize,
	pub sheep: BTreeMap<EntityId, (TileCoord, u64)>,
}

impl Ai {
	pub fn provisions(&mut self, v: &View<'_>) {
		if v.castle() || !self.due("pantry", v.now, 8) {return;}
		let drops: Vec<_> = v.b.iter()
			.filter(|b| matches!(b.kind(), B::TownCenter|B::Mill))
			.map(|b| b.center()).collect();
		let mut fruit = 0;
		let mut forage = 0;
		for n in v.w.resources_in(Some(R::Food), around(v.home, 18)) {
			if v.w.known_water(n.tile) || self.banned(NODE,n.id) || self.detour(n.tile)>6 { continue; }
			let good = drops.iter().any(|t| near(n.tile, *t, 7));
			fruit += n.remaining as usize;
			forage += n.remaining as usize / if good {1} else {3};
		}
		let mut flock = 0;
		for a in v.w.animals() {
			if a.food_remaining == 0 || a.kind.is_predator() ||
				self.banned(super::FOE, u64::from(a.id.0)) {continue;}
			let at=a.position.tile_floor();
			if !near(at, v.home, 14) || self.detour(at)>6 {continue;}
			if a.hp == 0 || a.kind.is_herdable() &&
				(a.owner.is_none() || a.owner == v.w.me()) {
				flock += a.food_remaining as usize;
			}
		}
		let logs = v.w.resources_in(Some(R::Wood),around(v.home,7)).iter()
			.filter(|t| near(t.tile,v.home,7) && !self.banned(NODE,t.id) && self.detour(t.tile)<=3)
			.map(|t| t.remaining as usize).sum();
		self.opening.forage=forage;
		self.opening.fruit=fruit;
		self.opening.flock=flock;
		self.opening.logs=logs;
	}

	pub fn first_drops(&mut self, v:&View<'_>, o:&mut Out<'_>) {
		let n=v.count;
		let wood = v.total(B::LumberCamp)==0 && (!self.town.narrow || n>=16);
		let food = v.total(B::Mill)==0;
		let berries = self.opening.fruit>130 && self.opening.forage*2<self.opening.fruit;
		// A few trees touching the hall can pay for the second
		// camp. If timber itself is a long walk, pay the loggers first.
		let mill = self.opening.logs>=185 || berries && self.opening.logs>=80;
		if food && mill && (n>=5 || n>=3 && self.opening.fruit>=270 && self.opening.flock<260 && v.now>=16) { self.first_camp(v,o,R::Food); }
		if wood && n>=5 { self.first_camp(v,o,R::Wood); }
		if food && !mill && n>=7 { self.first_camp(v,o,R::Food); }
	}

	pub fn early_plots(&self, v:&View<'_>, goal:usize) -> usize {
		let n=v.count;
		let food=self.opening.forage.min(940) + self.opening.flock.min(710);
		let price=v.building_cost(B::Farm);
		let available=v.eco.stockpile().wood;
		let raising=v.studying(Tech::FeudalAge);
		let mut cap = if food>=1000 {1} else if food>=640 {2} else if food>=430 {3}
			else if food>=235 {4} else {6};
		if raising && available<300 && v.eco.state.recent_deliveries[0] > n as u64 * 8 {
			cap=cap.min(2);
		}
		if n<9 || n<=11 && food>=500 || available < price.wood {return 0;}
		let floor = if n>=16 && self.opening.flock<260 { 3 } else {0};
		goal.saturating_sub(food/170).min(cap).max(floor)
	}
}
