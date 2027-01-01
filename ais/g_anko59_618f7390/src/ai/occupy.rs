//! Seats are occupied now, not hit. At half health the men of one side who stand within ten tiles
//! of a Town Center for twenty seconds take it with its whole domain, if nobody defends it. One
//! soldier inside counts as a defender. So: a warden in every seat of ours, and wherever a seat of
//! somebody else is that weak, whoever broke it, a party that clears its yard and stands there.
use super::{Ai, NONE, Out, View, court, gap, near, toward};
use aoe_sdk::{Building, BuildingKind as B, EntityId, Order, PlayerId, TileCoord, Unit, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

struct Party {
	men: BTreeSet<EntityId>,
	seat: EntityId,
	at: TileCoord,
	owner: PlayerId,
	since: u64,
	until: u64,
}

#[derive(Default)]
pub struct Occupy {
	/// A warden on his way to a seat.
	posted: BTreeMap<EntityId, (EntityId, u64)>,
	told: BTreeMap<EntityId, u64>,
	/// Weak seats of others and when they were last seen like that.
	weak: BTreeMap<EntityId, (u64, u32)>,
	party: Option<Party>,
	tired: BTreeMap<EntityId, u64>,
	pub sent: u32,
	pub wardens: u32,
}

impl Occupy {
	/// Men on an errand: the war leaves them alone.
	pub fn away(&self) -> impl Iterator<Item = EntityId> + '_ {
		self.party.iter().flat_map(|p| p.men.iter().copied())
	}
}

fn health(b: &Building) -> u32 {
	u32::from(b.state.hp) * 100 / u32::from(b.state.max_hp.max(1))
}

impl Ai {
	/// Whether this soldier under a roof stays there: the first one of every seat.
	pub fn warden(&self, b: &Building, id: EntityId) -> bool {
		court::seat(b)
			&& b.garrison().iter().find(|g| super::war::soldier(g.kind)).is_some_and(|g| g.id == id)
	}

	/// One soldier in every seat, the capital and the hurt ones first.
	pub fn post_wardens(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
		let now = v.now;
		self.occupy.posted.retain(|_, (id, until)| {
			now < *until && v.w.unit(*id).is_some_and(|u| u.mine && u.alive())
		});
		// A seat that is being broken needs its man at once; the others when the army can spare one.
		let hurt = v.b.iter().any(|b| court::seat(b) && health(b) <= 65 && v.foes.iter().any(|e| self.armed(v, e) && near(e.tile(), b.center(), 14)));
		if (hurt || v.men.len() >= 12) && self.due("wardens", now, if hurt { 2 } else { 4 }) {
			let here = self.court.seat.unwrap_or(v.home);
			let front = self.war.front().unwrap_or(v.home);
			let held = |b: &Building| b.garrison().iter().any(|g| super::war::soldier(g.kind));
			let inside = v.b.iter().filter(|b| court::seat(b) && held(b)).count() + self.occupy.posted.len();
			let mut empty: Vec<_> = v.b.iter()
				.filter(|b| court::seat(b) && !held(b) && !self.occupy.posted.contains_key(&b.id()))
				.filter(|b| b.garrison().len() < usize::from(b.garrison_capacity()))
				.map(|b| {
					let c = b.center();
					let broken = health(b) <= 65
						&& v.foes.iter().any(|e| self.armed(v, e) && near(e.tile(), c, 14));
					(!broken, health(b) > 60, !near(c, here, 4), distance_squared(c, front), b.id(), c)
				})
				.collect();
			empty.sort_unstable();
			let most = ((v.men.len() + inside) / 7).saturating_sub(inside).min(4);
			let mut used: BTreeSet<EntityId> = self.occupy.posted.values().map(|p| p.0).collect();
			for (i, (calm, sound, _, _, building, at)) in empty.into_iter().enumerate() {
				if calm && i >= most {
					break;
				}
				let next = v.men.iter()
					.filter(|u| {
						let t = self.of(u.kind());
						!t.siege && !super::battery::bolt(u.kind()) && !used.contains(&u.id())
							&& (!calm || u.state.attack_target.is_none()
								// The host that has just taken a town leaves a man in it.
								&& (!self.war.marching(u.id()) || !sound && near(u.tile(), at, 22)))
							&& near(u.tile(), at, if calm { 55 } else { 20 })
					})
					.min_by_key(|u| {
						let t = self.of(u.kind());
						(distance_squared(u.tile(), at) + if calm { (t.worth * 200.0) as i64 } else { 0 }, u.id())
					})
					.map(|u| u.id());
				let Some(unit) = next else { continue };
				used.insert(unit);
				self.occupy.wardens += 1;
				self.occupy.posted.insert(building, (unit, now + if calm { 45 } else { 12 }));
				self.send(o, Order::Garrison { unit, building }, "warden", NONE, 0);
			}
		}
		let gone: BTreeSet<EntityId> = self.occupy.posted.values().map(|p| p.0).collect();
		if !gone.is_empty() {
			v.men.retain(|u| !gone.contains(&u.id()));
		}
	}

	/// A seat somebody else has broken stands open to the first who comes. The men at home go
	/// there together while nobody of note is seen beside it.
	pub fn send_party(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let now = v.now;
		for b in v.w.enemy_buildings().filter(|b| court::seat(b)) {
			if b.visible && health(&b) <= 50 && !self.conquered.contains(&b.owner()) {
				self.occupy.weak.insert(b.id(), (now, health(&b)));
			} else if b.visible {
				self.occupy.weak.remove(&b.id());
			}
		}
		self.occupy.weak.retain(|id, (t, _)| now < *t + 150 && self.known.contains_key(id));
		self.occupy.tired.retain(|_, t| now < *t);
		if let Some(mut p) = self.occupy.party.take() {
			p.men.retain(|id| v.w.unit(*id).is_some_and(|u| u.mine && u.alive()));
			let men: Vec<Unit> = v.men.iter().filter(|u| p.men.contains(&u.id())).copied().collect();
			let theirs = self.guards(v, p.owner, p.at, 13);
			let ours = self.worth(&men);
			let over = !self.known.contains_key(&p.seat) || self.conquered.contains(&p.owner);
			let whole = v.w.building(p.seat).is_some_and(|b| b.visible && health(&b) > 60);
			if over || whole || men.len() < 4 || now > p.until || theirs > ours + 2.0 || self.war.danger() > 9.0 {
				eprintln!("{now}s party home from {:?}: over {over} healed {whole} men {} theirs {theirs:.0} after {}", p.at, men.len(), now - p.since);
				self.occupy.tired.insert(p.seat, now + if over { 1 } else { 260 });
			} else {
				self.war.reserve(&p.men);
				let far: Vec<&Unit> = men.iter().filter(|u| !near(u.tile(), p.at, 12)).collect();
				let front = men.iter().map(|u| distance_squared(u.tile(), p.at)).min().unwrap_or(0);
				// Together: the first wait at eighteen tiles for the last.
				let late = men.iter().filter(|u| !near(u.tile(), p.at, 26)).count();
				let hold = front >= 14 * 14 && late * 4 > men.len() && now < p.since + 90;
				let goal = if hold { toward(p.at, v.hold(p.at), 18) } else { p.at };
				if !far.is_empty() {
					let to = self.standable(v, goal);
					self.march(o, now, &far, to, 4, true);
				}
				if front < 30 * 30 {
					self.regicide.focus.get_or_insert(p.at);
				}
				self.occupy.party = Some(p);
				return;
			}
		}
		if v.now < 780 || self.war.danger() > 3.0 || !self.due("party", now, 4) {
			return;
		}
		let mut best = None;
		for (&id, &(seen, hp)) in &self.occupy.weak {
			let Some(k) = self.known.get(&id) else { continue };
			if self.occupy.tired.contains_key(&id) || self.pact.friend(k.owner) {
				continue;
			}
			let at = k.at();
			let way = gap(at, v.hold(at));
			if way > 85.0 || !v.approach(at) {
				continue;
			}
			let score = way as i64 + hp as i64 / 2 + (now - seen) as i64 / 4;
			if best.is_none_or(|(s, i, _, _)| (score, id) < (s, i)) {
				best = Some((score, id, at, k.owner));
			}
		}
		let Some((_, seat, at, owner)) = best else { return };
		let theirs = self.guards(v, owner, at, 16);
		let mut near_by: Vec<&Unit> = v.men.iter()
			.filter(|u| {
				let t = self.of(u.kind());
				!t.siege && u.health() > 0.4 && near(u.tile(), at, 100)
					&& !super::battery::bolt(u.kind()) && !self.war.marching(u.id())
			})
			.collect();
		near_by.sort_by_key(|u| (distance_squared(u.tile(), at), u.id()));
		let stay = if v.men.len() < 14 { 1 } else { v.men.len() / 4 };
		near_by.truncate(v.men.len().saturating_sub(stay));
		let need = theirs * 1.7 + 7.0;
		let mut men = BTreeSet::new();
		let mut sum = 0.0;
		for u in near_by {
			if sum >= need * 1.6 {
				break;
			}
			sum += self.of(u.kind()).worth;
			men.insert(u.id());
		}
		if sum < need || men.len() < 7 {
			return;
		}
		eprintln!("{now}s {} men occupy the seat of {owner:?} at {at:?}, {theirs:.0} there", men.len());
		self.occupy.sent += 1;
		let until = now + 80 + (gap(at, v.hold(at)) * 2.2) as u64;
		self.occupy.party = Some(Party { men, seat, at, owner, since: now, until });
	}

	fn guards(&self, v: &View<'_>, owner: PlayerId, at: TileCoord, reach: i32) -> f64 {
		self.worth(v.foes.iter().filter(|e| {
			self.armed(v, e) && near(e.tile(), at, reach) && (e.owner() == owner || !self.pact.friend(e.owner()))
		}))
	}

	/// Whoever of ours is near a weak seat clears its yard and stands there until it is ours.
	pub fn take_seats(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		if v.now < 600 || o.sent >= 89 {
			return;
		}
		let now = v.now;
		self.occupy.told.retain(|_, t| now < *t);
		let mut targets = Vec::new();
		for b in v.w.enemy_buildings().filter(|b| b.visible && court::seat(b)) {
			let hp = health(&b);
			if hp > 50 || self.occupy.told.contains_key(&b.id()) {
				continue;
			}
			targets.push((!self.retaken(b.id()), hp, b.id(), b.center(), b.kind() == B::Castle));
		}
		targets.sort_unstable();
		let mut used = BTreeSet::new();
		for (away, hp, target, at, _) in targets.into_iter().take(6) {
			let men: Vec<&Unit> = v.men.iter()
				.filter(|u| {
					let t = self.of(u.kind());
					!t.siege && !used.contains(&u.id()) && near(u.tile(), at, if away { 22 } else { 34 })
				})
				.collect();
			if men.is_empty() {
				continue;
			}
			let foes: Vec<&Unit> = v.foes.iter()
				.filter(|e| e.is_military() && near(e.tile(), at, 13) && self.armed(v, e))
				.collect();
			let theirs = self.worth(foes.iter().copied());
			let ours = self.worth(men.iter().copied());
			if ours < theirs * 0.8 || (hp > 50 && men.len() < 4) {
				continue;
			}
			self.occupy.told.insert(target, now + 4);
			// --- Nobody takes it while one defender lives beside it.
			let nearest = foes.iter().min_by_key(|e| (distance_squared(e.tile(), at), e.id())).map(|e| e.tile());
			if hp <= 50 && let Some(foe) = nearest {
				let quota = (foes.len() * 3 + 6).max(men.len() * 2 / 3);
				let mut free: Vec<&Unit> = men.iter()
					.filter(|u| u.state.attack_target.is_none_or(|t| t == target || self.known.contains_key(&t)))
					.copied()
					.collect();
				free.sort_by_key(|u| (distance_squared(u.tile(), foe), u.id()));
				free.truncate(quota);
				used.extend(free.iter().map(|u| u.id()));
				if !free.is_empty() {
					let to = self.standable(v, foe);
					self.march(o, now, &free, to, 1, true);
				}
				continue;
			}
			// --- A manager or the King inside holds it down to a quarter.
			let mut order: Vec<&Unit> = men.clone();
			order.sort_by_key(|u| (distance_squared(u.tile(), at), u.id()));
			let hands = if hp > 50 { 14 } else if hp > 25 { (men.len() / 2).clamp(3, 14) } else { 0 };
			let mut blows = Vec::new();
			let mut stand = Vec::new();
			for (i, u) in order.iter().take(30).enumerate() {
				used.insert(u.id());
				if i < hands {
					if u.state.attack_target != Some(target) {
						blows.push(u.id());
					}
				} else if hp <= 50 && !near(u.tile(), at, 9) {
					stand.push(*u);
				}
			}
			if !blows.is_empty() {
				self.send(o, Order::AttackSelection { units: blows, target }, "claim", NONE, 0);
			}
			if !stand.is_empty() {
				let to = self.standable(v, toward(at, stand[0].tile(), 5));
				self.march(o, now, &stand, to, 3, false);
			}
		}
	}
}
