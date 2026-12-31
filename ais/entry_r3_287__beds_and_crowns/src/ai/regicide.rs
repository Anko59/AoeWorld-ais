//! Regicide. A King who dies anywhere, in his yard as well as in his keep, leaves his whole
//! kingdom to the killer: people, towns and stores. Many realms leave theirs standing beside the
//! Town Center from the first minute, without a guard before minute 16. He has 75 hit points and
//! the yard with only an officer in it answers with two arrows. So the rider looks into the yards
//! of the neighbours first; where a King stands outside, a Barracks and a handful of men come
//! before the next age. The company does not fight for the town. It runs for the man.
use super::{Ai, GOAL, Known, NONE, Out, TECH, View, gap, key, near, toward};
use aoe_sdk::{
	Age, BuildingKind as B, CombatStance, EntityId, Order, PlayerId, Tech, TileCoord, Unit, UnitKind as U,
	Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const AROUND: [(i32, i32); 8] = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
/// How far a company walks for a crown, by the number of tiles on the way.
const REACH: usize = 175;

struct Mark {
	id: EntityId,
	at: TileCoord,
	seen: u64,
	/// Seen twice on the same tile: he stands there for good.
	still: bool,
}

/// The window of the camera as it was during the last two decisions.
struct Lens([Option<TileCoord>; 2]);

impl Lens {
	/// Whether people on this tile would have been shown by now.
	fn lens(&self, t: TileCoord) -> bool {
		self.0.iter().all(|c| c.is_some_and(|c| (c.x - t.x).abs() < 56 && (c.y - t.y).abs() < 56))
	}
}

#[derive(Default)]
pub struct Regicide {
	kings: BTreeMap<PlayerId, Mark>,
	/// Realms whose yard was looked at from all sides without finding him.
	seated: BTreeMap<PlayerId, u64>,
	views: BTreeMap<EntityId, u8>,
	squad: BTreeSet<EntityId>,
	target: Option<PlayerId>,
	marching: bool,
	best: i64,
	advanced: u64,
	arrived: u64,
	/// All of them are there and nobody waits any more.
	struck: bool,
	/// When men on the longest way round should have come near.
	eta: u64,
	waited: u64,
	/// Where the men gather: on his side of the town, not on the far one.
	stage: Option<TileCoord>,
	told: BTreeMap<EntityId, (TileCoord, u64)>,
	/// Failed attempts on somebody, and when the next one may start.
	tries: BTreeMap<PlayerId, (u32, u64)>,
	roads: BTreeMap<PlayerId, (TileCoord, TileCoord, u64, Option<usize>)>,
	ride: BTreeMap<EntityId, (TileCoord, u64)>,
	rode: BTreeMap<TileCoord, u64>,
	last: BTreeMap<EntityId, (TileCoord, u64)>,
	meek: BTreeSet<EntityId>,
	/// The soldier who looks into the yards once no scout is left.
	eye: Option<EntityId>,
	eyes_lost: u32,
	/// Realms the men came home from without a fight.
	detours: BTreeSet<PlayerId>,
	pub crowns: usize,
	pub launched: u32,
	pub focus: Option<TileCoord>,
	/// Men are in his yard: nothing else is worth a look for half a minute.
	pub striking: bool,
	/// Where the camera was sent in the last two decisions. People are only shown in its window.
	pub camera: [Option<TileCoord>; 2],
}

impl Regicide {
	/// How often the men were killed in this yard.
	fn beaten(&self, p: PlayerId) -> u32 {
		let all = self.tries.get(&p).map_or(0, |t| t.0);
		all.saturating_sub(u32::from(self.detours.contains(&p)))
	}
	/// Nobody signs a peace with a neighbour whose crown lies in the open.
	pub fn prey(&self) -> impl Iterator<Item = PlayerId> + '_ {
		self.kings.keys().copied()
	}
	pub fn crowns_outside(&self) -> impl Iterator<Item = (PlayerId, TileCoord)> + '_ {
		self.kings.iter().map(|(p, m)| (*p, m.at))
	}
	pub fn doubtful(&self, p: PlayerId) -> bool {
		!self.seated.contains_key(&p)
	}
	pub fn describe(&self) -> String {
		format!(
			"kings {:?} seated {} squad {} on {:?} marches {} crowns {}",
			self.kings.iter().map(|(p, m)| (p.0, m.at.x, m.at.y, m.still)).collect::<Vec<_>>(),
			self.seated.len(),
			self.squad.len(),
			self.target,
			self.launched,
			self.crowns
		)
	}
}

/// Men for one crown: later there are guards in the yard, and they need a few seconds with him.
fn company(now: u64, tries: u32) -> usize {
	(match now {
		0..=719 => 5,
		720..=959 => 6,
		960..=1199 => 7,
		1200..=1499 => 9,
		1500..=1799 => 13,
		1800..=2699 => 16,
		2700..=3599 => 24,
		_ => 36,
	}) + tries as usize * 2
}

impl Ai {
	/// What the world shows of the other crowns.
	pub fn mark_kings(&mut self, v: &View<'_>) {
		let now = v.now;
		let r = &mut self.regicide;
		r.focus = None;
		r.striking = false;
		for k in v.foes.iter().filter(|u| u.kind() == U::King) {
			let old = r.kings.get(&k.owner());
			let still = old.is_some_and(|m| m.still || m.seen < now && near(m.at, k.tile(), 1));
			if old.is_none() {
				eprintln!("{now}s King of {:?} in the open at {:?}", k.owner(), k.tile());
			}
			r.seated.remove(&k.owner());
			r.kings.insert(k.owner(), Mark { id: k.id(), at: k.tile(), seen: now, still });
		}
		// Whoever fell to somebody else has no crown left to take.
		for fall in v.w.conquests() {
			if fall.kind == aoe_sdk::ConquestKind::KingdomTaken {
				r.kings.remove(&fall.loser);
			}
		}
		let conquered = &self.conquered;
		let allies: BTreeSet<PlayerId> = v
			.w
			.diplomacy()
			.map(|d| {
				d.seats
					.iter()
					.filter(|s| s.stance == aoe_sdk::DiplomaticStance::Ally || s.truce_seconds > 0)
					.map(|s| s.player)
					.collect()
			})
			.unwrap_or_default();
		let mut hidden = Vec::new();
		let lens = Lens(r.camera);
		let mut glance = None;
		r.kings.retain(|p, m| {
			if conquered.contains(p) || allies.contains(p) {
				return false;
			}
			// He runs when the first blade touches him; the men behind him have not lost him yet.
			if r.struck && r.target == Some(*p) && now < m.seen + 24 {
				return true;
			}
			// Somebody looks at the place and he is gone.
			if now > m.seen + 3 && v.w.visibility(m.at) == Visibility::Visible {
				if !lens.lens(m.at) {
					if now > m.seen + 20 {
						glance = Some(m.at);
					}
					return true;
				}
				hidden.push(*p);
				return false;
			}
			now < m.seen + if m.still { 1800 } else { 1000 }
		});
		for p in hidden {
			r.seated.insert(p, now);
		}
		if now < 3600 {
			let hostile = v.w.known_enemy_buildings();
			for b in hostile.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
				if r.kings.contains_key(&b.owner()) || r.seated.contains_key(&b.owner()) {
					continue;
				}
				let c = b.center();
				if !lens.lens(c) {
					if v.w.visibility(TileCoord::new(c.x, c.y + 4)) == Visibility::Visible
						|| v.w.visibility(TileCoord::new(c.x, c.y - 4)) == Visibility::Visible
						|| v.w.visibility(TileCoord::new(c.x + 4, c.y)) == Visibility::Visible
						|| v.w.visibility(TileCoord::new(c.x - 4, c.y)) == Visibility::Visible
					{
						glance = Some(c);
					}
					continue;
				}
				let mask = r.views.entry(b.id()).or_insert(0);
				for (i, (x, y)) in AROUND.iter().enumerate() {
					let t = TileCoord::new(c.x + x * 3, c.y + y * 3);
					if v.w.visibility(t) == Visibility::Visible {
						*mask |= 1 << i;
					}
				}
				if mask.count_ones() >= 7 {
					r.seated.insert(b.owner(), now);
				}
			}
		}
		// Somebody of ours stands in a yard the camera does not show: look there next.
		if now % 30 < 10 {
			r.focus = glance;
		}
		// The camera stays where it was until it is sent elsewhere.
		r.camera[1] = r.camera[0];
		// A King who went in may be out again later.
		r.seated.retain(|_, t| now < *t + 420);
	}

	/// The length of the way to a mark, measured now and then.
	fn road(&mut self, v: &View<'_>, p: PlayerId, at: TileCoord) -> Option<usize> {
		let base = v.hold(at);
		if let Some((from, to, until, length)) = self.regicide.roads.get(&p)
			&& *from == base && near(*to, at, 3) && v.now < *until
		{
			return *length;
		}
		// The nearest town may lie behind a river; the men stand at home or at the gate.
		let goal = self.standable(v, at);
		let (span, reach) = if v.now < 1800 { (150, REACH) } else { (190, REACH + 45) };
		let mut length = None;
		for start in [base, v.home] {
			if length.is_none() && near(start, at, span) {
				let door = self.standable(v, toward(start, at, 4));
				length = v.w.land_route(door, goal).map(|r| r.len()).filter(|n| *n <= reach);
			}
		}
		let wait = if length.is_some() { 240 } else { 60 };
		self.regicide.roads.insert(p, (base, at, v.now + wait, length));
		length
	}

	/// The nearest crown in the open that a company can walk to.
	fn quarry(&mut self, v: &View<'_>) -> Option<PlayerId> {
		let marks: Vec<(PlayerId, TileCoord)> = self
			.regicide
			.kings
			.iter()
			.filter(|(p, _)| self.regicide.tries.get(p).is_none_or(|t| t.0 < 3 && v.now >= t.1))
			.map(|(p, m)| (*p, m.at))
			.collect();
		let mut best = None;
		for (p, at) in marks {
			let Some(way) = self.road(v, p, at) else { continue };
			// A Castle in the yard ends the matter.
			if self.known.values().any(|k| k.kind == B::Castle && near(k.at(), at, 12)) {
				continue;
			}
			let guards = v
				.foes
				.iter()
				.filter(|e| e.is_military() && e.kind() != U::King && near(e.tile(), at, 12))
				.count();
			let score = way + guards * 12;
			if best.is_none_or(|b| (score, p) < b) {
				best = Some((score, p));
			}
		}
		best.map(|b| b.1)
	}

	/// Whether wood and food go to the company before the plan of the town.
	pub fn regicidal(&self, v: &View<'_>) -> bool {
		// There is no gold in the Dark Age but the first hundred. Less than four men are none.
		if v.age == Age::Dark && v.total(B::Barracks) == 0 && v.eco.stockpile().gold < 80 {
			return false;
		}
		// A village that is behind already catches up with hands, not with swords.
		if v.age == Age::Feudal && v.now > 900 && v.count < 22 && v.men.len() < 4 {
			return false;
		}
		self.regicide.target.is_some_and(|p| self.regicide.beaten(p) == 0)
			&& if v.castle() {
				v.now < 1740
			} else {
				// Far marks wait for long swords: two minutes on the road cost more than the men.
				let way = self.regicide.target.and_then(|p| self.regicide.roads.get(&p)).and_then(|r| r.3);
				v.now < 1500 && way.is_some_and(|n| n <= 115)
			}
	}

	/// The Barracks and the first men, as soon as somebody is worth them.
	pub fn arm_company(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		if !self.regicidal(v) || v.count < 7 {
			return;
		}
		let s = v.eco.stockpile();
		let open_house = v.total(B::House) > v.done(B::House);
		if v.eco.free_population() <= 2 && !open_house && s.wood >= 25 {
			self.build(v, o, B::House, v.home, 20, 1);
		}
		if v.total(B::Barracks) == 0 {
			if v.total(B::LumberCamp) == 0 && s.wood < 175 {
				return;
			}
			let price = v.building_cost(B::Barracks);
			if s.wood >= price.wood {
				self.build(v, o, B::Barracks, v.home, 22, 3);
			}
			o.bank.wood = o.bank.wood.saturating_sub(price.wood);
			return;
		}
		if v.done(B::Barracks) == 0 {
			// The food of the first two is there when the doors open.
			if s.food > 60 {
				o.bank.food = o.bank.food.saturating_sub(60);
			}
			return;
		}
		let tries = self
			.regicide
			.target
			.map_or(0, |p| self.regicide.beaten(p));
		// One company is a bargain. A second one before the Castle Age costs ten Villagers.
		if tries > 0 {
			return;
		}
		let goal = (company(v.now, 0) + 1).min(9);
		// Six points a blow instead of four: he falls in three blows less.
		if v.age != Age::Dark
			&& v.men.len() + self.regicide.squad.len() >= 3
			&& (s.gold >= 100 || v.castle())
			&& let Some(desk) = self.desk(v, Tech::ManAtArms, 1)
		{
			let price = v.tech_cost(Tech::ManAtArms);
			if o.pay(price) {
				let order = Order::Research { building: desk, tech: Tech::ManAtArms };
				self.send(o, order, "armoury", TECH, Tech::ManAtArms as u64);
			} else {
				o.save(price);
				return;
			}
		}
		let queued: usize = v
			.b
			.iter()
			.filter(|b| b.kind() == B::Barracks)
			.map(|b| b.state.queued_units().count())
			.sum();
		let mut have = v.men.len() + self.regicide.squad.len() + queued;
		let civ = v.w.civilisation();
		let kind = v
			.options(B::Barracks)
			.into_iter()
			.filter(|k| {
				let p = civ
					.and_then(|c| c.unit_profile(*k))
					.unwrap_or_else(|| rules::unit_profile(*k));
				p.armed && !p.siege && p.line != U::Spearman
			})
			.max_by_key(|k| {
				let c = v.unit_cost(*k);
				(o.has(c), std::cmp::Reverse(c.food + c.wood + c.gold), *k)
			});
		let spear = v.options(B::Barracks).into_iter().find(|k| *k == U::Spearman);
		let Some(kind) = kind.filter(|k| s.gold >= v.unit_cost(*k).gold).or(spear) else { return };
		let cost = v.unit_cost(kind);
		for b in v.b.iter().filter(|b| b.kind() == B::Barracks && b.complete()) {
			if have >= goal {
				break;
			}
			if b.state.production_queue.len() >= 2 {
				continue;
			}
			if o.pay(cost) {
				have += 1;
				self.send(o, Order::Train { building: b.id(), kind }, "avenger", NONE, 0);
			} else if b.state.production_queue.is_empty() {
				o.save(cost);
			}
		}
	}

	/// A full Town Center kills a man every two seconds. The men gather out of its range where the
	/// last run to the King is shortest under it, and do not pass the town on their way there.
	fn staging(&self, v: &View<'_>, p: PlayerId, at: TileCoord) -> Option<TileCoord> {
		let towns: Vec<TileCoord> = self
			.known
			.values()
			.filter(|k| k.owner == p && matches!(k.kind, B::TownCenter | B::Castle | B::WatchTower))
			.map(Known::at)
			.collect();
		let from = v.hold(at);
		let goal = self.standable(v, at);
		let door = self.standable(v, toward(from, at, 4));
		let direct = v.w.land_route(door, goal).map(|r| r.len())?;
		let under = |a: TileCoord, b: TileCoord, range: i32| {
			let steps = (gap(a, b) as i32).max(1);
			(0..=steps)
				.filter(|i| {
					let q = TileCoord::new(a.x + (b.x - a.x) * i / steps, a.y + (b.y - a.y) * i / steps);
					towns.iter().any(|t| near(*t, q, range))
				})
				.count() as i64
		};
		let mut best = None;
		for (x, y) in AROUND {
			let r = if x * y == 0 { 16 } else { 12 };
			let want = TileCoord::new(at.x + x * r, at.y + y * r);
			let post = self.standable(v, want);
			if !near(post, want, 5) || towns.iter().any(|t| near(*t, post, 11)) || !v.walk(from, post) {
				continue;
			}
			// The far bank of his river is "his side" as well, and two hundred tiles away.
			let Some(way) = v.w.land_route(door, post).map(|r| r.len()).filter(|n| *n <= direct + 30) else {
				continue;
			};
			let last = v.w.land_route(post, goal).map_or(usize::MAX, |r| r.len());
			if last > 34 {
				continue;
			}
			let score = under(post, at, 9) * 8 + under(from, post, 11) * 5 + way as i64;
			if best.is_none_or(|b| (score, post) < b) {
				best = Some((score, post));
			}
		}
		best.map(|b| b.1)
	}

	/// The company is kept apart from the men the war disposes of.
	pub fn hunt_kings(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
		let now = v.now;
		if let Some(p) = self.regicide.target
			&& self.conquered.contains(&p)
		{
			self.regicide.crowns += 1;
			self.regicide.target = None;
			self.regicide.marching = false;
			self.regicide.tries.remove(&p);
			eprintln!("{now}s crown of {p:?} taken, {} men left", self.regicide.squad.len());
		}
		self.regicide.squad.retain(|id| v.w.unit(*id).is_some_and(|u| u.mine && u.alive()));
		self.regicide.told.retain(|id, _| v.w.unit(*id).is_some_and(|u| u.mine && u.alive()));
		let known = self.regicide.target.is_some_and(|p| self.regicide.kings.contains_key(&p));
		if !known {
			if self.regicide.target.is_some() && self.regicide.marching {
				eprintln!("{now}s the King of {:?} is gone", self.regicide.target);
			}
			self.regicide.target = None;
			self.regicide.marching = false;
		}
		if self.regicide.target.is_none() && self.due("quarry", now, 4) {
			self.regicide.target = self.quarry(v);
		}
		let Some(p) = self.regicide.target else {
			// Between two crowns the men belong to the town.
			self.regicide.squad.clear();
			return;
		};
		let Some(mark) = self.regicide.kings.get(&p) else { return };
		let (king, at) = (mark.id, mark.at);
		let tries = self.regicide.beaten(p);
		// The clock knows the usual guard. Whoever has seen the men of this realm knows better.
		let seen = (self.war.seen_of(p) * 1.5) as usize + 9 + tries as usize * 3;
		let news = now < mark.seen + 200;
		let need = company(now, tries).min(if news { seen } else { usize::MAX });
		let pressed = self.war.danger() > 0.5 * v.men.len() as f64 + 2.0;
		if !self.regicide.marching {
			// Whoever is nearest joins, one more than needed.
			let mut pool: Vec<(i64, EntityId)> = v
				.men
				.iter()
				.filter(|u| {
					let t = self.of(u.kind());
					!t.siege && !t.ranged && u.health() > 0.5 && !super::battery::bolt(u.kind())
				})
				.map(|u| (distance_squared(u.tile(), at), u.id()))
				.collect();
			pool.sort_unstable();
			let stay = if !v.castle() { 0 } else if now < 2100 { 2 } else { v.men.len() / 3 };
			let free = v.men.len().saturating_sub(stay);
			let squad: BTreeSet<EntityId> =
				pool.into_iter().take((need + 2).min(free)).map(|x| x.1).collect();
			let forging = !v.castle() && v.studying(Tech::ManAtArms);
			if squad.len() < need || pressed || forging {
				self.regicide.squad.clear();
				return;
			}
			self.regicide.squad = squad;
			self.regicide.marching = true;
			self.regicide.launched += 1;
			self.regicide.best = i64::MAX;
			self.regicide.advanced = now;
			// Round a lake the straight distance does not shrink for a minute or two.
			self.regicide.eta = now + 40 + self.road(v, p, at).map_or(60, |n| n as u64 * 3 / 2);
			self.regicide.arrived = 0;
			self.regicide.struck = false;
			self.regicide.waited = 0;
			self.regicide.stage = self.staging(v, p, at);
			self.regicide.told.clear();
			eprintln!("{now}s {} men for the King of {p:?} at {at:?}", self.regicide.squad.len());
		} else if self.regicide.squad.len() < 6 + need / 2 {
			// Those trained later follow.
			let late: Vec<EntityId> = v
				.men
				.iter()
				.filter(|u| !v.castle() && !self.of(u.kind()).siege)
				.map(Unit::id)
				.collect();
			self.regicide.squad.extend(late);
		}
		let men: Vec<Unit> =
			self.regicide.squad.iter().filter_map(|id| v.w.unit(*id)).collect();
		v.men.retain(|u| !self.regicide.squad.contains(&u.id()));
		let front = men.iter().map(|u| distance_squared(u.tile(), at)).min().unwrap_or(i64::MAX);
		if front + 9 < self.regicide.best {
			self.regicide.best = front;
			self.regicide.advanced = now;
		}
		if front < 60 && self.regicide.arrived == 0 {
			self.regicide.arrived = now;
		}
		let shown = v.foes.iter().any(|u| u.id() == king);
		let beaten = men.len() < 2 && need > 2;
		// A chase over open ground is no standstill.
		if shown && front < 16 * 16 && self.regicide.arrived > 0 && now < self.regicide.arrived + 170 {
			self.regicide.advanced = now;
		}
		let stuck = now > self.regicide.advanced + if front < 400 { 45 } else { 70 }
			&& (self.regicide.arrived > 0 || now > self.regicide.eta);
		if beaten || stuck {
			eprintln!("{now}s the attempt on {p:?} failed, {} men left", men.len());
			let t = self.regicide.tries.entry(p).or_insert((0, 0));
			// Those who come home whole have learnt nothing about his guards.
			let whole = self.regicide.arrived == 0 && men.len() >= need;
			*t = (t.0 + 1, now + if whole { 240 } else { 150 });
			if whole {
				self.regicide.detours.insert(p);
			}
			self.regicide.target = None;
			self.regicide.marching = false;
			self.regicide.squad.clear();
			return;
		}
		if front < 34 * 34 {
			self.regicide.focus = Some(at);
			self.regicide.striking = true;
		}
		// The first ones wait for the rest outside the range of the arrows.
		// Eleven arrows kill five men who come one after the other; the same five together
		// need eight seconds.
		let post = self.regicide.stage.unwrap_or(at);
		let tail = men.iter().filter(|u| !near(u.tile(), post, 7) && !near(u.tile(), at, 13)).count();
		let first = men.iter().any(|u| near(u.tile(), post, 6)) || front < 12 * 12;
		if !self.regicide.struck && first {
			if self.regicide.waited == 0 {
				self.regicide.waited = now;
			}
			if tail * 6 <= men.len() || front < 7 * 7 || now > self.regicide.waited + 34 {
				self.regicide.struck = true;
				self.regicide.told.clear();
				eprintln!("{now}s {} men strike from {post:?}, {tail} behind", men.len());
			}
		}
		let hold = !self.regicide.struck;
		let mut blades = Vec::new();
		let mut walkers = Vec::new();
		for u in &men {
			let d = distance_squared(u.tile(), at);
			if shown && !hold && d < 26 * 26 {
				if u.state.attack_target != Some(king) {
					blades.push(u.id());
				}
				continue;
			}
			let to = if !hold {
				at
			} else if near(u.tile(), post, 4) {
				u.tile()
			} else {
				post
			};
			if self.regicide.told.get(&u.id()).is_some_and(|(t, when)| {
				near(*t, to, 3) && now < when + if u.idle() { 4 } else { 30 }
			}) {
				continue;
			}
			self.regicide.told.insert(u.id(), (to, now));
			if to == at || to == post {
				walkers.push(u.id());
			}
		}
		if !blades.is_empty() {
			self.send(o, Order::AttackSelection { units: blades, target: king }, "regicide", NONE, 0);
		}
		if !walkers.is_empty() {
			// One by one: a formation gathers round its middle first and loses half a minute.
			let to = if hold { post } else { self.standable(v, at) };
			for unit in walkers {
				self.send(o, Order::Move { unit, to }, "avengers", GOAL, key(to));
			}
		}
	}

	/// Once the scouts are dead one soldier goes round the neighbours, the fastest there is.
	pub fn lend_an_eye(&mut self, v: &mut View<'_>, o: &mut Out<'_>, riders: usize) {
		if riders > 0 || !(900..3300).contains(&v.now) {
			if let Some(id) = self.regicide.eye.take() {
				self.enlist_again(o, id);
			}
			return;
		}
		let alive = self.regicide.eye.and_then(|id| v.men.iter().find(|u| u.id() == id).copied());
		if self.regicide.eye.is_some() && alive.is_none() {
			self.regicide.eye = None;
			self.regicide.eyes_lost += 1;
			self.timers.insert("eye", v.now + 90);
		}
		let next = alive.or_else(|| {
			if v.men.len() < 8 || self.regicide.eyes_lost >= 5 || !self.due("eye", v.now, 20) {
				return None;
			}
			v.men
				.iter()
				.filter(|u| !self.of(u.kind()).siege && u.health() > 0.7)
				.filter(|u| !self.regicide.squad.contains(&u.id()))
				.min_by_key(|u| (!self.of(u.kind()).rider, distance_squared(u.tile(), v.home), u.id()))
				.copied()
		});
		let Some(man) = next else { return };
		if !self.seek_kings(v, o, &man) {
			self.regicide.eye = None;
			self.enlist_again(o, man.id());
			self.timers.insert("eye", v.now + 60);
			return;
		}
		self.regicide.eye = Some(man.id());
		v.men.retain(|u| u.id() != man.id());
	}

	fn enlist_again(&mut self, o: &mut Out<'_>, id: EntityId) {
		if self.regicide.meek.remove(&id) {
			let order = Order::SetStance { units: vec![id], stance: CombatStance::Aggressive };
			self.send(o, order, "rejoin", NONE, 0);
		}
	}

	/// The rider first finds the towns of the neighbours, then looks into each yard from all sides.
	pub fn seek_kings(&mut self, v: &View<'_>, o: &mut Out<'_>, spy: &Unit) -> bool {
		let now = v.now;
		if !(60..3300).contains(&now) {
			return false;
		}
		let from = spy.tile();
		let id = spy.id();
		if self.regicide.meek.insert(id) {
			let order = Order::SetStance { units: vec![id], stance: CombatStance::NoAttack };
			self.send(o, order, "scout stance", NONE, 0);
		}
		if self.regicide.last.get(&id).is_none_or(|(t, _)| !near(*t, from, 2)) {
			self.regicide.last.insert(id, (from, now));
		}
		let stalled = self.regicide.last.get(&id).is_some_and(|(_, t)| now >= t + 8);
		// Two riders do not look for the same place.
		let others: Vec<TileCoord> =
			self.regicide.ride.iter().filter(|(k, r)| **k != id && r.1 > now).map(|(_, r)| r.0).collect();
		let bold = spy.health() > 0.42;
		// --- A yard nobody has seen all of.
		let mut yard = None;
		if bold {
			let hostile = v.w.known_enemy_buildings();
			for b in hostile.iter().filter(|b| b.kind() == B::TownCenter) {
				let p = b.owner();
				if self.regicide.kings.contains_key(&p)
					|| self.regicide.seated.contains_key(&p)
					|| self.conquered.contains(&p)
					|| !near(b.center(), v.home, 140)
				{
					continue;
				}
				let c = b.center();
				let mask = self.regicide.views.get(&b.id()).copied().unwrap_or(0);
				for (i, (x, y)) in AROUND.iter().enumerate() {
					if mask & (1 << i) != 0 {
						continue;
					}
					let r = if x * y == 0 { 7 } else { 5 };
					let t = TileCoord::new(c.x + x * r, c.y + y * r);
					if self.banned(GOAL, key(t)) || v.w.known_water(t) || others.iter().any(|q| near(*q, t, 12)) {
						continue;
					}
					let score = gap(from, t) as i64;
					if yard.is_none_or(|y: (i64, TileCoord)| (score, t) < y) {
						yard = Some((score, t));
					}
				}
			}
		}
		if let Some((_, t)) = yard {
			if near(from, t, 24) {
				self.regicide.focus = Some(from);
			}
			let fresh = self.regicide.ride.get(&id).is_none_or(|(g, until)| !near(*g, t, 2) || now > *until);
			if fresh || spy.idle() || stalled {
				if stalled && near(from, t, 5) {
					// A shed or a tree stands on this side.
					self.ban(GOAL, key(t), now + 90);
				}
				let to = self.standable(v, t);
				// Dark ground is never "reachable": ride to its edge, or straight at it from there.
				let to = if v.walk(from, to) {
					to
				} else if v.w.land_known(to) {
					self.ban(GOAL, key(t), now + 240);
					return true;
				} else {
					match v.w.land_frontier(from, to) {
						Some(edge) if !near(edge, from, 3) => edge,
						_ => {
							self.ban(GOAL, key(t), now + 60);
							to
						}
					}
				};
				self.regicide.ride.insert(id, (t, now + 25));
				self.send(o, Order::Move { unit: id, to }, "yard", GOAL, key(to));
			}
			return true;
		}
		// --- New land, from the near ring outwards.
		if let Some((goal, until)) = self.regicide.ride.get(&id).copied()
			&& now < until && !spy.idle() && !stalled && !near(from, goal, 7)
			&& v.w.visibility(goal) == Visibility::Unexplored
		{
			return true;
		}
		let (w, h) = v.w.map_size();
		// A hut without a known town: its people live close by.
		let seats: BTreeSet<PlayerId> = v
			.w
			.known_enemy_buildings()
			.iter()
			.filter(|b| b.kind() == B::TownCenter)
			.map(|b| b.owner())
			.collect();
		let mut hints: Vec<TileCoord> = v
			.w
			.known_enemy_buildings()
			.iter()
			.filter(|b| !seats.contains(&b.owner()) && !self.conquered.contains(&b.owner()))
			.map(|b| b.center())
			.collect();
		hints.extend(v.foes.iter().filter(|u| u.kind() == U::Villager && !seats.contains(&u.owner())).map(Unit::tile));
		hints.truncate(24);
		// Nobody lives nearer than forty. One lap there, and then farther out with every minute.
		let ring = 46.0 + (now as f64 - 60.0) / 11.0;
		let ring = ring.min(104.0);
		let mut spots = Vec::new();
		for y in (6..h - 5).step_by(9) {
			for x in (6..w - 5).step_by(9) {
				let t = TileCoord::new(x, y);
				let r = gap(t, v.home);
				if !(24.0..135.0).contains(&r)
					|| v.w.known_water(t)
					|| v.w.visibility(t) != Visibility::Unexplored
					|| others.iter().any(|q| near(*q, t, 36))
					|| self.regicide.rode.get(&t).is_some_and(|until| now < *until)
					|| self.banned(GOAL, key(t))
					|| self.known.values().any(|k| super::fort(k.kind) && near(k.at(), t, 10))
				{
					continue;
				}
				// Ground whose surroundings are dark as well shows more.
				let dark = AROUND
					.iter()
					.filter(|(dx, dy)| {
						let q = TileCoord::new((t.x + dx * 7).clamp(0, w - 1), (t.y + dy * 7).clamp(0, h - 1));
						v.w.visibility(q) == Visibility::Unexplored
					})
					.count() as i64;
				let far = (r - ring).max(0.0) * 1.1 + (ring - 8.0 - r).max(0.0) * 1.5;
				let hint = if hints.iter().any(|q| near(*q, t, 26)) { 48 } else { 0 };
				spots.push((gap(t, from) as i64 + far as i64 - dark * 5 - hint, t));
			}
		}
		spots.sort_unstable();
		let mut looked = 0;
		for (_, t) in spots.into_iter().take(60) {
			if looked >= 12 {
				break;
			}
			// What lies behind a lake now may be reached once its shores are known.
			// The map answers "no way" for all dark ground: there the edge of the known land counts.
			looked += 1;
			let to = if v.w.land_known(t) {
				if !v.walk(from, t) && !v.reach(from, t) {
					self.regicide.rode.insert(t, now + 40);
					continue;
				}
				self.standable(v, t)
			} else {
				let Some(edge) = v.w.land_frontier(from, t) else {
					self.regicide.rode.insert(t, now + 40);
					continue;
				};
				// An edge that is no nearer to the goal than the rider is the shore of something.
				if gap(edge, t) + 2.0 > gap(from, t) && !near(from, t, 12) {
					self.regicide.rode.insert(t, now + 60);
					continue;
				}
				if near(edge, from, 5) { t } else { edge }
			};
			if self.banned(GOAL, key(to)) {
				continue;
			}
			self.regicide.rode.insert(t, now + if near(to, t, 6) { 150 } else { 12 });
			self.regicide.ride.insert(id, (t, now + 12 + gap(from, t) as u64));
			self.send(o, Order::Move { unit: id, to }, "seek", GOAL, key(to));
			return true;
		}
		false
	}

	/// A capital with ten Villagers in it shoots eleven arrows and stands about half a minute against
	/// eighteen long swords. Before minute 34 hardly anybody has a dozen soldiers to stop them, so
	/// the first company goes without rams at the nearest neighbour who shows no army and no Castle.
	pub fn plan_coup(&mut self, v: &View<'_>) {
		// In 60 large games the 86 kingdoms that fell between minutes 36 and 42 had 13 soldiers four
		// minutes before, and those who took them 28: swords, hardly ever a ram.
		let young = v.castle() && v.now < 2940 && self.war.at_rest();
		if !young || Self::lacks(v, aoe_sdk::Tech::LongSwordsman) {
			self.coup = None;
			return;
		}
		if !self.due("coup", v.now, 10) {
			return;
		}
		let marks: Vec<(PlayerId, TileCoord)> = self
			.known
			.values()
			.filter(|k| k.kind == B::TownCenter && k.royal && !self.conquered.contains(&k.owner))
			.map(|k| (k.owner, k.at()))
			.collect();
		let mut best = None;
		for (p, at) in marks {
			if self.war.afraid_of(p)
				|| self.known.values().any(|k| k.kind == B::Castle && near(k.at(), at, 16))
			{
				continue;
			}
			let Some(way) = self.road(v, p, at) else { continue };
			let score = way as i64 + (self.war.seen_of(p) * 8.0) as i64;
			if way <= 150 && best.is_none_or(|b| (score, p) < b) {
				best = Some((score, p));
			}
		}
		let next = best.map(|b| b.1);
		if next != self.coup {
			eprintln!("{}s coup against {next:?}", v.now);
		}
		self.coup = next;
	}

	/// Whether the Dark Age still belongs to the hunt.
	pub fn early(&self, v: &View<'_>) -> bool {
		v.age == Age::Dark && self.regicidal(v)
	}
}
