//! A Monk turns an enemy in the very moment he is told to, from nine tiles away, and then rests for a
//! minute. Whoever brings ten of them to a fight is twenty swords better off after the first blow,
//! and somebody else has paid for the men he wins. So Monks go wherever our men fight, each of them
//! takes another enemy, and theirs die first.
use super::{Ai, NONE, Out, TECH, View, near, toward};
use aoe_sdk::{
	EntityId, Order, Tech, TileCoord, Unit, UnitKind as U, distance_squared,
};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

/// Whom a Monk was sent at.
struct Cast {
	target: EntityId,
	kind: U,
	at: TileCoord,
	since: u64,
}

#[derive(Default)]
pub struct Clergy {
	casts: BTreeMap<EntityId, Cast>,
	/// When each of them has his strength back.
	rest: BTreeMap<EntityId, u64>,
	/// The highest number among our people so far: whoever is won gets a new one.
	top: u32,
	pub turned: u32,
	pub tried: u32,
}

impl Clergy {
	pub fn describe(&self, monks: usize) -> String {
		format!("monks {monks} turned {} of {}", self.turned, self.tried)
	}
	fn ready(&self, id: EntityId, now: u64) -> bool {
		!self.casts.contains_key(&id) && self.rest.get(&id).is_none_or(|t| *t <= now)
	}
	/// Whether somebody is about to change sides.
	pub fn claims(&self, id: EntityId) -> bool {
		self.casts.values().any(|c| c.target == id)
	}
}

/// The square of the distance in tiles times 1024.
fn span(a: &Unit, b: &Unit) -> i64 {
	let (p, q) = (a.position(), b.position());
	let (x, y) = (i64::from(p.x) - i64::from(q.x), i64::from(p.y) - i64::from(q.y));
	(x * x + y * y) / 1024
}

fn within(tiles: i64) -> i64 {
	tiles * tiles * 1024
}

impl Ai {
	/// What became of the last attempts. Whoever is won comes back as another man at the same place.
	pub fn confess(&mut self, v: &View<'_>) {
		let now = v.now;
		let rest = if v.eco.has_researched(Tech::Illumination) { 31 } else { 62 };
		let c = &mut self.clergy;
		c.rest.retain(|_, t| *t > now);
		let people = || v.men.iter().chain(&v.v).chain(&v.monks);
		let fresh: Vec<&Unit> = people().filter(|u| u.id().0 > c.top).collect();
		c.top = fresh.iter().map(|u| u.id().0).max().unwrap_or(c.top);
		for (id, mut cast) in std::mem::take(&mut c.casts) {
			let Some(u) = v.w.unit(id).filter(|u| u.mine && u.alive()) else { continue };
			if let Some(t) = v.w.unit(cast.target).filter(|t| t.alive() && !t.mine) {
				if u.state.attack_target == Some(cast.target) && now <= cast.since + 8 {
					cast.at = t.tile();
					c.casts.insert(id, cast);
				}
				continue;
			}
			if fresh.iter().any(|m| m.kind() == cast.kind && near(m.tile(), cast.at, 4)) {
				c.turned += 1;
				c.rest.insert(id, now + rest);
			}
		}
	}

	/// What somebody is worth to us on our side; nothing if no Monk can turn him.
	fn prize(&self, v: &View<'_>, e: &Unit) -> i64 {
		let t = self.of(e.kind());
		match e.kind() {
			U::Villager => 60,
			U::TradeCart => 50,
			U::Scout => 40,
			U::Monk => if v.eco.has_researched(Tech::Atonement) { 200 } else { 0 },
			kind if t.siege => {
				if v.eco.has_researched(Tech::Redemption) && kind != U::Petard { 220 } else { 0 }
			}
			kind if super::war::soldier(kind) && e.is_military() && !t.naval => {
				(t.worth * 100.0) as i64
			}
			_ => 0,
		}
	}

	/// Every Monk who has his strength takes the dearest enemy in reach, each of them another one.
	/// Returns those who found nobody.
	pub fn preach<'a>(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		monks: &[&'a Unit],
		foes: &[Unit],
		stretch: i64,
	) -> Vec<&'a Unit> {
		let now = v.now;
		let reach = if v.eco.has_researched(Tech::BlockPrinting) { 12 } else { 9 };
		let mut taken: BTreeSet<EntityId> = self.clergy.casts.values().map(|c| c.target).collect();
		let prey: Vec<(i64, &Unit)> =
			foes.iter().map(|e| (self.prize(v, e), e)).filter(|(p, _)| *p > 0).collect();
		let mut left = Vec::new();
		// Whoever has an enemy nearest to him chooses first.
		let mut order: Vec<(i64, &'a Unit)> = monks
			.iter()
			.map(|m| (prey.iter().map(|(_, e)| span(m, e)).min().unwrap_or(i64::MAX), *m))
			.collect();
		order.sort_by_key(|(d, m)| (*d, m.id()));
		for (d, m) in order {
			if !self.clergy.ready(m.id(), now) || d > within(reach + stretch) || o.sent >= 80 {
				left.push(m);
				continue;
			}
			let best = prey
				.iter()
				.filter(|(_, e)| !taken.contains(&e.id()))
				.map(|(p, e)| (span(m, e), *p, *e))
				.filter(|(d, _, _)| *d <= within(reach + stretch))
				// Whoever stands within reach is won at once, the others only after a walk.
				.min_by_key(|(d, p, e)| (Reverse(p - if *d > within(reach) { 60 } else { 0 }), *d, e.id()));
			let Some((_, _, e)) = best else {
				left.push(m);
				continue;
			};
			taken.insert(e.id());
			let cast = Cast { target: e.id(), kind: e.kind(), at: e.tile(), since: now };
			self.clergy.casts.insert(m.id(), cast);
			self.clergy.tried += 1;
			self.send(o, Order::Attack { unit: m.id(), target: e.id() }, "convert", NONE, 0);
		}
		left
	}

	/// Two men for each of their Monks, from among those who are near: he turns one man a minute, and
	/// he has thirty hit points. Returns the men who were sent.
	pub fn silence(
		&mut self,
		o: &mut Out<'_>,
		men: &[&Unit],
		foes: &[Unit],
		at: TileCoord,
		reach: i32,
	) -> BTreeSet<EntityId> {
		let mut gone = BTreeSet::new();
		let mut clerks: Vec<&Unit> = foes
			.iter()
			.filter(|e| e.kind() == U::Monk && near(e.tile(), at, reach) && !self.clergy.claims(e.id()))
			.collect();
		if clerks.is_empty() {
			return gone;
		}
		clerks.sort_by_key(|e| (distance_squared(e.tile(), at), e.id()));
		let mut on: BTreeMap<EntityId, usize> = BTreeMap::new();
		for t in men.iter().filter_map(|u| u.state.attack_target) {
			*on.entry(t).or_default() += 1;
		}
		let ids: BTreeSet<EntityId> = clerks.iter().map(|e| e.id()).collect();
		let mut free: Vec<&Unit> = men
			.iter()
			.filter(|u| {
				!self.of(u.kind()).siege && u.state.attack_target.is_none_or(|t| !ids.contains(&t))
			})
			.copied()
			.collect();
		// Never more than half of them run after Monks.
		let mut most = men.len() / 2;
		for e in clerks.into_iter().take(16) {
			let lack = 2_usize.saturating_sub(on.get(&e.id()).copied().unwrap_or(0)).min(most);
			if lack == 0 || o.sent >= 80 {
				continue;
			}
			free.sort_by_key(|u| (distance_squared(u.tile(), e.tile()), u.id()));
			let n = free.iter().take(lack).filter(|u| near(u.tile(), e.tile(), 14)).count();
			let units: Vec<EntityId> = free.drain(..n).map(|u| u.id()).collect();
			if units.is_empty() {
				continue;
			}
			most -= units.len();
			gone.extend(units.iter().copied());
			self.send(o, Order::AttackSelection { units, target: e.id() }, "silence", NONE, 0);
		}
		gone
	}

	/// Those who are with no company: behind the hosts, beside whoever defends a town, else at home.
	pub fn clergy(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		if v.monks.is_empty() {
			return;
		}
		let monks: Vec<&Unit> = v.monks.iter().collect();
		// Farmers and carts only from those with whom we are at war.
		let victims = self.war.victims();
		let foes: Vec<Unit> = v
			.foes
			.iter()
			.filter(|e| self.armed(v, e) || victims.contains(&e.owner()))
			.copied()
			.collect();
		let idle = self.preach(v, o, &monks, &foes, 2);
		if self.due("sermon", v.now, 300) {
			eprintln!("{}s {}", v.now, self.clergy.describe(monks.len()));
		}
		if !self.due("clergy", v.now, 4) {
			return;
		}
		let mut posts: Vec<(TileCoord, usize)> = Vec::new();
		if let Some((at, danger)) = self.war.raid(v.now) {
			posts.push((toward(at, v.hold(at), 6), 6 + danger as usize / 2));
		}
		for (at, men) in self.war.camps() {
			if men >= 16 {
				posts.push((toward(at, v.hold(at), 4), (men / 6).clamp(4, 40)));
			}
		}
		// All of them where all are needed.
		let sum: usize = posts.iter().map(|p| p.1).sum();
		if sum > 0 && sum < monks.len() {
			for p in &mut posts {
				p.1 *= monks.len().div_ceil(sum);
			}
		}
		self.shepherd(v, o, idle, &foes, posts);
	}

	/// Where the Monks go who have nobody to turn: away from whoever comes too near, up to somebody
	/// within a short walk, else to the nearest place that still lacks one.
	pub fn shepherd(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		idle: Vec<&Unit>,
		foes: &[Unit],
		mut posts: Vec<(TileCoord, usize)>,
	) {
		let now = v.now;
		let home = self.war.post(v, v.home);
		let reach = if v.eco.has_researched(Tech::BlockPrinting) { 12 } else { 9 };
		let blades: Vec<&Unit> = foes
			.iter()
			.filter(|e| self.armed(v, e) && e.kind() != U::Monk && !self.of(e.kind()).siege)
			.collect();
		let mut groups: BTreeMap<TileCoord, Vec<&Unit>> = BTreeMap::new();
		for m in idle {
			let ready = self.clergy.ready(m.id(), now);
			let foe = blades.iter().map(|e| (span(m, e), e.tile())).min();
			if let Some((d, from)) = foe
				&& d < within(if ready { 3 } else { 6 })
			{
				let to = toward(from, m.tile(), 12);
				let to = if from == m.tile() || self.covered(to, 10) { v.hold(m.tile()) } else { to };
				groups.entry(to).or_default().push(m);
				continue;
			}
			// He is there in ten seconds.
			if ready
				&& let Some((d, from)) = foe
				&& d < within(18)
				&& !self.covered(from, 11)
			{
				groups.entry(toward(from, m.tile(), reach - 1)).or_default().push(m);
				continue;
			}
			let next = posts
				.iter_mut()
				.filter(|p| p.1 > 0)
				.min_by_key(|p| (distance_squared(p.0, m.tile()), p.0));
			let to = match next {
				Some(p) if near(p.0, m.tile(), 170) => {
					p.1 -= 1;
					p.0
				}
				_ => home,
			};
			groups.entry(to).or_default().push(m);
		}
		for (to, group) in groups {
			let to = self.standable(v, to);
			self.march(o, now, &group, to, 4, false);
		}
	}

	/// What makes Monks better, once there are enough of them to repay it.
	pub fn canon(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let n = v.monks.len();
		if n < 14 || super::town::closing(v.now, 25) || self.clergy.turned < 8 {
			return;
		}
		for (tech, least) in [
			(Tech::Illumination, 14),
			(Tech::BlockPrinting, 30),
			(Tech::Fervor, 24),
			(Tech::Redemption, 45),
			(Tech::Atonement, 60),
		] {
			if n < least || v.eco.has_researched(tech) || v.studying(tech) {
				continue;
			}
			let Some(building) = self.desk(v, tech, 1) else { continue };
			let cost = v.tech_cost(tech);
			if !o.pay(cost) {
				// Ten Monks more would do less.
				if tech == Tech::Illumination && v.eco.state.recent_deliveries[2] * 2 > u64::from(cost.gold) {
					o.save(cost);
				}
				return;
			}
			self.send(o, Order::Research { building, tech }, "canon", TECH, tech as u64);
			return;
		}
	}
}
