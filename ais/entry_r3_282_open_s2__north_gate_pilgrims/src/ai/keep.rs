//! A castle is a shelter for the court and an extra seat even after
//! the town falls. Site the first one between the court and its
//! supporting towns. A second row may cover mine and workshop clusters.
use super::{Ai, View, Out, NONE, near, fort, gap, toward};
use aoe_sdk::{TileCoord, EntityId, BuildingKind as B, Order, UnitTask, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Keep {
	pending: BTreeMap<EntityId, (u64,usize)>,
	pub alarm: BTreeMap<EntityId,u64>,
	aims: BTreeMap<EntityId,(EntityId,u64)>,
	pub posts: BTreeSet<EntityId>,
}

impl Keep {
	pub fn arriving(&self,id:EntityId)->usize {
		self.pending.get(&id).map_or(0,|t|t.1)
	}
}

impl Ai {
	pub fn stronghold(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		if v.count < 43 || !v.castle() || !v.can(B::Castle) || v.towns.is_empty()
			|| v.total(B::Castle) != v.done(B::Castle) || self.retreat.travelling
			|| !o.has(v.building_cost(B::Castle)) || !self.due("stone sites", v.now, 22) {
			return;
		}
		let cost = v.building_cost(B::Castle);
		let first = v.total(B::Castle) == 0;
		if !first && (v.total(B::Castle) > v.towns.len() / 3 || o.bank.stone < cost.stone + 115) { return; }
		if v.towns.len() < 3 && !self.treeless(v) && o.bank.stone < cost.stone + 100 { return; }
		let home = self.court.seat.unwrap_or(v.home);
		let mut shortlist = Vec::new();
		for &town in &v.towns {
			if first && !near(town, home, 20) { continue; }
			if v.b.iter().any(|b| b.kind() == B::Castle && near(town, b.center(), 17)) { continue; }
			let front = self.known.values().filter(|k| fort(k.kind))
				.min_by_key(|k| distance_squared(k.at(), town)).map(|k| k.at());
			let mut candidates = vec![town];
			if let Some(f) = front { candidates.push(toward(town, f, 6)); }
			for b in v.b.iter().filter(|b| matches!(b.kind(), B::TownCenter | B::Monastery | B::MiningCamp)
				&& near(b.center(), town, 18) && !near(b.center(), town, 6)).take(4) {
				candidates.push(toward(town, b.center(), 6));
			}
			for t in candidates {
				if self.covered(t, 15) || v.foes.iter().any(|u| self.armed(v, u) && near(u.tile(), t, 10))
					|| self.cursed(t, 5) { continue; }
				let mut score = 0_i32;
				for b in &v.b {
					if !near(b.center(), t, 12) { continue; }
					score += match b.kind() {
						B::TownCenter => 30,
						B::MiningCamp | B::Monastery => 14,
						B::Barracks | B::SiegeWorkshop | B::Stable => 7,
						B::Farm | B::Mill => 3,
						B::Castle => - 90,
						_ => 0,
					};
				}
				if first && near(t, home, 10) { score += 85; }
				let workers = v.v.iter().filter(|u| near(u.tile(), t, 17)).take(13).count();
				if workers < 4 { continue; }
				let approach = front.map_or(0, |p| (90 - gap(p, t) as i32).max(0) / 3);
				shortlist.push((score + approach + workers as i32 * 2, t));
			}
		}
		if let Some((_, at)) = shortlist.into_iter().max() {
			let origin = TileCoord::new(at.x - 2, at.y - 2);
			self.build(v, o, B::Castle, origin, 10, (v.count / 10).clamp(6, 12));
		}
	}

	/// The King contributes no arrows to a town. Put a few of the
	/// nearest workers under a roof while attackers are approaching,
	/// even if there is already friendly infantry on the ground.
	pub fn man_walls(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let now = v.now;
		self.keep.pending.retain(|_, t|t.0 > now);
		self.keep.alarm.retain(|_, t| *t > now);
		self.keep.aims.retain(|_,t|t.1+14>now);
		self.keep.posts.clear();
		let threats: Vec<_> = v.foes.iter().filter(|e| self.armed(v, e)).map(|u| u.tile()).collect();
		self.keep.posts.extend(self.keep.alarm.keys().copied());
		if threats.is_empty() && self.watch.alarm.is_none() { return; }
		let castle = v.castle();
		let court = self.court.seat.unwrap_or(v.home);
		let mut posts = Vec::new();
		for b in v.b.iter().filter(|b| super::court::seat(b)) {
			let t = b.center();
			let royal = near(court, t, 7);
			let d = if b.kind() == B::Castle { 17 } else { 14 };
			let n = threats.iter().filter(|p| near(**p, t, d)).take(22).count();
			let hurt=self.watch.alarm.is_some_and(|(p,_)|near(p,t,3));
			if n==0 && !hurt {continue;}
			let n=if hurt {n.max(3)} else {n};
			self.keep.alarm.insert(b.id(),now+if hurt || n>3 {14} else {6});
			self.keep.posts.insert(b.id());
			let capacity = usize::from(b.garrison_capacity()).saturating_sub(2);
			let need = if n >= 9 { capacity } else if n >= 3 { 4 + n } else { n + 1 };
			let quota = need.min(capacity).saturating_sub(b.garrison().len());
			if quota > 0 && !self.keep.pending.contains_key(&b.id()) {
				posts.push((!royal, b.kind() != B::Castle, 22 - n, b.id(), quota, t));
			}
		}
		posts.sort_unstable();
		for (_, _, _, building, quota, t) in posts.into_iter().take(4) {
			let mut list = Vec::new();
			for u in &v.v {
				if !near(u.tile(), t, if castle { 11 } else { 8 }) || o.busy.contains(&u.id())
					|| matches!(u.state.task, UnitTask::Building|UnitTask::Seeding) { continue; }
				let d = distance_squared(u.tile(), t);
				list.push((d + if u.idle() { 0 } else { 10 }, u.id()));
			}
			list.sort_unstable();
			let units: Vec<_> = list.into_iter().take(quota).map(|p| p.1).collect();
			if !units.is_empty() {
				self.keep.pending.insert(building, (now + 9,units.len()));
				o.busy.extend(units.iter().copied());
				self.land.sheltering.extend(units.iter().map(|u| (*u, now + 8)));
				self.send(o, Order::GarrisonSelection { units, building }, "walls", NONE, 0);
			}
		}
	}
}

impl Ai {
	/// Stock volleys tend to land on the first unit in, often a ram.
	/// Have a captain find a soft target for each firing position.
	pub fn volleys(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		use aoe_sdk::{Tech, UnitKind as U};
		if v.foes.is_empty() && !v.hostile.iter().any(|b| b.visible && super::court::seat(b)) {
			return;
		}
		let extra=[Tech::Fletching,Tech::BodkinArrow,Tech::Bracer]
			.iter().filter(|t|v.eco.has_researched(**t)).count() as i32;
		let inside=v.eco.has_researched(Tech::MurderHoles);
		let mut assigned=BTreeMap::<EntityId,i32>::new();
		let mut orders=0;
		for b in v.b.iter().filter(|b|b.complete() && fort(b.kind())) {
			let town=b.kind()==B::TownCenter;
			let crew=b.garrison().iter().filter(|g|g.kind!=U::King).count() as i32;
			if town && crew==0 {continue;}
			let radius=if town {6} else {8+extra};
			let a=b.footprint();
			let at=b.center();
			let mut best=None;
			// Stops coordinating once the enemies in range have
			// already drawn a full volley. Keep firing at a King.
			for e in &v.foes {
				if !near(e.tile(),at,radius+4) {continue;}
				let p=e.position();
				let dx=i64::from(p.x-p.x.clamp(a.min.x*1024,a.max.x*1024));
				let dy=i64::from(p.y-p.y.clamp(a.min.y*1024,a.max.y*1024));
				let d=dx*dx+dy*dy;
				if d>i64::from(radius*radius)*1048576 || !town && !inside && d<1048576 {continue;}
				let hp=i32::from(e.state.hp);
				let value=match e.kind() {
					U::King=>2000,
					U::Monk=>395,
					U::Petard=>525,
					U::Villager if !e.state.moving=>106,
					U::Villager=>48,
					U::BatteringRam|U::CappedRam|U::SiegeRam=>continue,
					U::Scorpion|U::HeavyScorpion|U::Mangonel|U::Onager|U::SiegeOnager=>252,
					_ if self.armed(v,e)=>165,
					_=>continue,
				};
				let focus=assigned.get(&e.id()).copied().unwrap_or(0);
				let score=value+if e.state.attack_target==Some(b.id()) {55}else{0}
					+if e.state.moving {0}else{48} - hp.min(130)*2/3
					- if focus>=hp {120} else {0};
				best=best.max(Some((score,e.id())));
			}
			// One hit can instantly flip an ungarrisoned seat.
			for e in v.hostile.iter().filter(|e|e.visible && super::court::seat(e)
				&& near(e.center(),at,radius+6) && u32::from(e.state.hp)*2<=u32::from(e.state.max_hp)) {
				let t=e.footprint();
				let dx=(a.min.x-t.max.x).max(t.min.x-a.max.x).max(0);
				let dy=(a.min.y-t.max.y).max(t.min.y-a.max.y).max(0);
				let d=dx*dx+dy*dy;
				if d<=radius*radius && (town || inside || d>=1) {
					let score=if self.keep.aims.get(&b.id()).is_some_and(|(id,_)|*id==e.id()) {102} else {570};
					best=best.max(Some((score,e.id())));
				}
			}
			let Some((_,target))=best else {self.keep.aims.remove(&b.id());continue;};
			let arrows=if town {(1+crew).min(11)} else if b.kind()==B::Castle {5+crew} else {1};
			*assigned.entry(target).or_default()+=arrows*(3+extra);
			if self.keep.aims.get(&b.id()).is_some_and(|(id,t)| *id==target && v.now<t+6) {continue;}
			self.keep.aims.insert(b.id(),(target,v.now));
			self.send(o,Order::Attack{unit:b.id(),target},"volley",NONE,0);
			orders+=1;
			if orders>=8 {break;}
		}
	}
}
