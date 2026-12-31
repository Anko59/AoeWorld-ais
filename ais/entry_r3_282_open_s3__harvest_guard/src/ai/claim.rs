//! Watch moving Kings and recently captured towns. The army can be
//! days away from the border when a third party captures a domain.
//! Keep soldiers in the occupation ring even if their column moves on.
use super::{Ai, NONE, Out, View, court, near};
use aoe_sdk::{EntityId, Order, PlayerId, TileCoord, UnitKind, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Watch {
	seen: BTreeMap<PlayerId, (TileCoord, u64)>,
	seats: BTreeMap<PlayerId, (EntityId, u64)>,
	// For a short time after we lose a seat commit more nearby troops.
	lost: BTreeMap<EntityId, u64>,
	pub stay: BTreeSet<EntityId>,
	inbound: BTreeMap<EntityId,(EntityId,u64)>,
	orders: BTreeMap<EntityId,(EntityId,u64)>,
	pub battle: Option<TileCoord>,
	// Previous health, last attack, damage in the recent burst.
	health: BTreeMap<EntityId, (u16, u64, u32)>,
	pub alarm: Option<(TileCoord, f64)>,
	pub marks: BTreeMap<PlayerId, TileCoord>,
}

impl Watch {
	pub fn damage(&mut self, v: &View<'_>, court: Option<TileCoord>) {
		self.alarm = None;
		let mut priority = 0.0;
		for b in v.b.iter().filter(|b| court::seat(b)) {
			let at = b.center();
			let hp = b.state.hp;
			let (last, when, damage) = self.health.entry(b.id()).or_insert((hp, 0, 0));
			if v.now > *when + 8 {
				*damage = 0;
			}
			if hp < *last {
				*damage = (*damage * 3 / 5 + u32::from(*last - hp)).min(8000);
				*when = v.now;
			}
			*last = hp;
			if *when == 0 || v.now > *when + 16 {
				continue;
			}
			let royal = court.is_some_and(|p| near(p, at, 3));
			let force = (4.0 + f64::from(*damage) / 8.0).min(70.);
			let weight = if royal { 100.0 } else { 0.0 }
				+ force / (1.0 + (v.now - *when) as f64 / 4.0);
			if weight > priority {
				self.alarm = Some((at, force));
				priority = weight;
			}
		}
		// A recapture resets the health baseline.
		self.health.retain(|id, _| v.w.building(*id).is_some_and(|b| b.mine));
	}

	pub fn likely(&self, player: PlayerId, id: EntityId) -> bool {
		self.seats.get(&player).is_some_and(|s| s.0 == id)
	}

	pub fn loss(&mut self, town: EntityId, now: u64) {
		self.lost.insert(town, now + 65);
	}
}

impl Ai {
	/// Buy the live report only with surplus gold. Spies charges
	/// for every current war, even if only one army needs directions.
	pub fn find_courts(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		use aoe_sdk::{Age, BuildingKind, Tech};
		if v.age != Age::Imperial || v.done(BuildingKind::Castle) == 0
			|| v.men.len() < 90 || v.studying(Tech::Spies)
			|| !self.due("intelligence", v.now, 24)
		{ return; }
		let quote = &v.eco.state.spies;
		if quote.gold == 0 || o.bank.gold < quote.gold.saturating_add(585)
			|| !quote.kings.is_empty() || self.war.danger() > 25.
			|| !quote.targets.iter().any(|p| self.war.victims().contains(p))
		{ return; }
		if let Some((0, building)) = v.desks[BuildingKind::Castle as usize] {
			o.bank.gold -= quote.gold;
			o.unspent.gold=o.unspent.gold.saturating_sub(quote.gold);
			o.busy.insert(building);
			self.send(o, Order::Research { building, tech: Tech::Spies }, "spies", super::TECH, Tech::Spies as u64);
			self.put_off("intelligence", v.now + 200);
		}
	}

	// When a King vanishes on a visible tile next to a seat, make
	// this the new priority until another sighting or a change of flag.
	pub fn track(&mut self, v: &View<'_>) {
		let w = &mut self.watch;
		w.marks.clear();
		for &(owner, at, confidence) in &v.eco.state.spies.kings {
			if confidence < 50 { continue; }
			w.marks.insert(owner, at);
			if let Some((&id, _)) = self.known.iter().find(|(_, k)| {
				k.owner == owner && matches!(k.kind, aoe_sdk::BuildingKind::TownCenter
					| aoe_sdk::BuildingKind::Castle) && k.area.contains(at)
			}) {
				w.seats.insert(owner, (id, v.now));
			} else {
				w.seats.remove(&owner);
			}
		}
		for u in &v.foes {
			if u.kind() == UnitKind::King {
				w.seen.insert(u.owner(), (u.tile(), v.now));
				w.seats.remove(&u.owner());
			}
		}
		w.seats
			.retain(|p, (id, t)| {
				v.now < *t + 700 && self.known.get(id).is_some_and(|k| k.owner == *p)
			});
		w.seen
			.retain(|&p, &mut (at, last)| {
				if last == v.now {
					return true;
				}
				if v.now <= last + 8
					&& v.w.visibility(at) == aoe_sdk::Visibility::Visible
					&& let Some(b) = v.hostile.iter()
						.filter(|b| b.owner() == p && b.visible && court::seat(b))
						.min_by_key(|b| (distance_squared(at, b.center()), b.id()))
					&& near(at, b.center(), 7)
				{
					w.seats.insert(p, (b.id(), last));
					return false;
				}
				v.now <= last + 6
			});
	}

	/// One infantryman under cover prevents both occupation and
	/// abandonment. With the army away the reserve must be in place
	/// before a raid arrives, especially when our view is elsewhere.
	pub fn sentries(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		let now=v.now;
		self.watch.stay.clear();
		self.watch.inbound.retain(|_,(_,end)|*end>now);
		if now<720 {return;}
		let capital=match v.w.king() {
			Some(aoe_sdk::CrownState::Seated{capital,..})=>Some(capital),
			_=>None,
		};
		// Count posted soldiers too so reaching the reserve threshold
		// cannot cause an alternating sortie and recall.
		let n=v.men.len()+v.b.iter().filter(|b|court::seat(b) &&
			b.garrison().iter().any(|g|super::war::soldier(g.kind))).count();
		let mut needs=Vec::new();
		let review=self.due("manning",now,12);
		for b in v.b.iter().filter(|b|court::seat(b)) {
			let id=b.id();
			let royal=Some(id)==capital;
			let castle=b.kind()==super::B::Castle;
			let wounded=u32::from(b.state.hp)*5<=u32::from(b.state.max_hp)*3;
			let urgent=wounded || self.keep.posts.contains(&id) ||
				self.watch.alarm.is_some_and(|(t,_)|near(t,b.center(),3));
			let post=urgent || royal && n>=17 || castle && n>=35 ||
				n>=55+v.towns.len()*5;
			if !post {self.watch.inbound.remove(&id);continue;}
			if let Some(g)=b.garrison().iter().find(|g|super::war::soldier(g.kind)) {
				self.watch.stay.insert(g.id);
				self.watch.inbound.remove(&id);
				continue;
			}
			if let Some(&(unit,_))=self.watch.inbound.get(&id) {
				if v.w.unit(unit).is_some_and(|u|u.mine && u.alive()) {
					o.busy.insert(unit);
					continue;
				}
				self.watch.inbound.remove(&id);
			}
			if (!urgent && !review) || n==0 || b.garrison().len()>=usize::from(b.garrison_capacity()) {continue;}
			needs.push((!royal,!urgent,!castle,id,b.center()));
		}
		needs.sort_unstable();
		let mut sent=0;
		for (province,quiet,town,building,at) in needs.into_iter().take(12) {
			let radius=if !quiet {27} else if !province {40} else {16};
			let spare=v.men.iter().filter(|u| {
				let t=self.of(u.kind());
				!t.siege && !super::battery::bolt(u.kind()) && (!town || !t.rider) &&
					!o.busy.contains(&u.id()) && near(u.tile(),at,radius) &&
					(!quiet || u.state.attack_target.is_none()) &&
					self.outriders.sortie.as_ref().is_none_or(|g|!g.members.contains(&u.id()))
			}).min_by_key(|u|{
				let extra=if self.of(u.kind()).spear {0} else {24};
				(distance_squared(u.tile(),at)+extra+ i64::from(u.state.hp)/2,u.id())
			});
			let Some(u)=spare else {continue;};
			let unit=u.id();
			o.busy.insert(unit);
			let eta=super::gap(at,u.tile()) as u64;
			self.watch.inbound.insert(building,(unit,now+eta+9));
			self.send(o,Order::Garrison{unit,building},"sentry",NONE,0);
			sent+=1;
			if sent>=3 {break;}
		}
	}

	/// Everyone in the ring matters, even a lone Scout or a third
	/// realm's soldier behind the town. Engage those blockers in
	/// small teams, leaving a separate party on the damaged walls.
	pub fn claim(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		use super::{occupation, battery, war, B};
		self.watch.battle=None;
		if v.now<720 || v.men.is_empty() {return;}
		self.watch.lost.retain(|_,t|v.now<*t);
		self.watch.orders.retain(|_,(_,until)|v.now<*until);
		let mut targets=Vec::new();
		for b in v.hostile.iter().filter(|b|b.visible && court::seat(b)) {
			let hp=(100*u32::from(b.state.hp)).div_ceil(u32::from(b.state.max_hp).max(1));
			if hp>55 {continue;}
			let lost=self.watch.lost.contains_key(&b.id());
			let crown=self.watch.likely(b.owner(),b.id()) ||
				self.known.get(&b.id()).is_some_and(|k|k.royal);
			targets.push((!crown,!lost,hp,b.id(),b));
		}
		targets.sort_unstable_by_key(|x|(x.0,x.1,x.2,x.3));
		let mut budget=10;
		for (_,away,hp,target,b) in targets.into_iter().take(6) {
			if budget==0 || o.sent>=71 {break;}
			let at=b.center();
			let area=b.footprint();
			let ring=|p:TileCoord|occupation::in_ring(p.x-area.min.x,p.y-area.min.y,area.width(),area.height());
			let mut local=Vec::new();
			for u in &v.men {
				if !near(u.tile(),at,if away {20} else {29}) || o.busy.contains(&u.id()) ||
					battery::bolt(u.kind()) || u.kind()==UnitKind::Petard ||
					self.outriders.sortie.as_ref().is_some_and(|g|g.members.contains(&u.id())) {continue;}
				let t=self.of(u.kind());
				if u.state.attack_target.is_some_and(|id|id!=target &&
					self.known.get(&id).is_some_and(|k|matches!(k.kind,B::Castle|B::TownCenter))) {continue;}
				local.push((!ring(u.tile()),!t.siege,u.state.attack_target!=Some(target),
					distance_squared(u.tile(),at),u));
			}
			if local.is_empty() {continue;}
			local.sort_unstable_by_key(|x|(x.0,x.1,x.2,x.3,x.4.id()));
			let mut foes:Vec<_>=v.foes.iter().filter(|u|(war::soldier(u.kind()) ||
				u.kind()==UnitKind::Scout) && u.alive() && ring(u.tile())).collect();
			foes.sort_unstable_by_key(|e|(e.state.hp/30,distance_squared(e.tile(),at),e.id()));
			let plan=occupation::divide(hp,local.len(),foes.len(),!away);
			if plan.anchor+plan.hammer==0 {continue;}
			if local.iter().any(|x|!x.0) {self.watch.battle.get_or_insert(at);}
			let mut jobs=BTreeMap::<EntityId,Vec<EntityId>>::new();
			let stationed=plan.anchor+plan.hammer;
			for &(_,_,_,_,u) in local.iter().take(stationed) {
				o.busy.insert(u.id());
				if plan.anchor>0 && ring(u.tile()) && !u.state.moving &&
					(u.idle() || u.state.attack_target.is_some_and(|id|foes.iter().any(|e|e.id()==id))) {continue;}
				if u.state.attack_target!=Some(target) {jobs.entry(target).or_default().push(u.id());}
			}
			let mut assigned=0;
			for e in foes.iter().take(5) {
				if assigned>=plan.chase {break;}
				let mut choices:Vec<_>=local.iter().skip(stationed).filter(|x|x.1 &&
					!o.busy.contains(&x.4.id())).map(|x|x.4).collect();
				choices.sort_unstable_by_key(|u|(u.state.attack_target!=Some(e.id()),
					distance_squared(u.tile(),e.tile()),u.id()));
				let team=if e.state.hp<30 {2} else {4};
				for u in choices.into_iter().take(team.min(plan.chase-assigned)) {
					o.busy.insert(u.id());
					assigned+=1;
					if u.state.attack_target!=Some(e.id()) {jobs.entry(e.id()).or_default().push(u.id());}
				}
			}
			for (goal,mut units) in jobs {
				units.retain(|id|self.watch.orders.get(id).is_none_or(|x|x.0!=goal));
				if units.is_empty() {continue;}
				for id in &units {self.watch.orders.insert(*id,(goal,v.now+6));}
				self.send(o,Order::AttackSelection{units,target:goal},"occupation",NONE,0);
				budget-=1;
				if budget==0 {break;}
			}
		}
	}
}
