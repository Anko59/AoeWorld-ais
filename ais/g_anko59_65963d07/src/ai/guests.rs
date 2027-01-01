//! The guests. Nearly every realm makes peace with whoever asks, and no tower, soldier or program
//! minds a friend's men in its streets. Between minutes 40 and 60 most Kings still sit in their
//! first Town Center, with less than a dozen soldiers near, and it is the only seat that shows
//! somebody inside. So a whole company walks there in peace and stands on all four sides; the
//! pact ends with the first blow. Thirty swords and a few rams bring the house to a quarter of its
//! health in a quarter of a minute: the King runs into their arms, or falls with the house twenty
//! seconds later, and his realm with him. Parties of less than twenty hardly ever took a seat, so
//! nobody leaves before the company is complete.
//!
//! The King's way out is known beforehand. Whoever leaves a house steps out on the first free tile
//! of a fixed round, and that is the corner where the round begins; his program needs one decision
//! to let him out and another to send him on. A third of the company stands about that corner and
//! strikes at whatever comes within reach.
use super::{Ai, GOAL, NONE, Out, View, court, gap, key, near, toward};
use aoe_sdk::{
	Building, BuildingKind as B, CombatStance, DiplomaticStance as Stance, EntityId, Formation, Order,
	PlayerId, TileCoord, TileRect, Unit, UnitKind as U, Visibility, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// A Town Center or Castle of somebody else, friends included.
#[derive(Clone, Copy)]
struct Seat {
	who: PlayerId,
	at: TileCoord,
	castle: bool,
	/// The town the realm was born in: the King lives there until something drives him out.
	first: bool,
	/// Somebody was inside when it was last seen.
	full: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
	/// By ship, a boatload at a time.
	Cross,
	Walk,
	Stand,
	Strike,
}

/// A soldier or Monk of the house, as he was last seen.
#[derive(Clone, Copy)]
struct Guard {
	worth: f64,
	monk: bool,
	at: TileCoord,
	seen: u64,
}

struct Visit {
	party: BTreeSet<EntityId>,
	/// Everybody under arms seen round the house. A Monk turns a man of ours with the first blow.
	watch: BTreeMap<EntityId, Guard>,
	/// Places round it nobody has looked at yet.
	posts: Vec<TileCoord>,
	page: u32,
	seat: EntityId,
	house: Seat,
	step: Step,
	since: u64,
	until: u64,
	/// On the road: when the men arrived. In the fight: when the rams get their next order.
	told: u64,
	/// Where the rams and the men wait on the way in.
	gate: TileCoord,
	yard: TileCoord,
	/// He still takes us for friends.
	quiet: bool,
	/// Wrong doors so far.
	turns: u32,
	/// When the rams and the hunters get their next places.
	berth: u64,
	lurk: u64,
	force: f64,
	/// Where each of them moved last, since when he stands there, and how often he went round.
	trail: BTreeMap<EntityId, (TileCoord, u64, u32)>,
	/// The shore where the ships land the company.
	sea: Option<TileCoord>,
	/// An ambush on the road: since when, when somebody hostile was last close, and our last order.
	brawl: (u64, u64, u64),
}

#[derive(Default)]
pub struct Guests {
	seats: BTreeMap<EntityId, Seat>,
	/// When each of them was last in sight.
	looked: BTreeMap<EntityId, u64>,
	visits: Vec<Visit>,
	skip: BTreeMap<EntityId, u64>,
	/// Friends we turned on: no new pact with them for a while.
	pub betrayed: BTreeMap<PlayerId, u64>,
	/// Who looks for the homes of our friends, where they ride, and since when.
	riders: Vec<(EntityId, TileCoord, u64)>,
	riders_lost: u32,
	next: u64,
	/// How long a complete company still waits for its rams.
	hurry: u64,
	/// What a blow at that house would have needed, in swords, and when that was counted.
	sized: BTreeMap<EntityId, (f64, u64)>,
	/// Soldiers and rams the next visit needs at home; zero while there is nobody to visit.
	pub quota: usize,
	pub rams: usize,
	/// The men who must be at home before the next company can leave: no war takes them away.
	pub claim: usize,
	top: u32,
	/// Since when nobody is left whom we could visit on foot; zero while there is somebody.
	pub lonely: u64,
	pub struck: u32,
	pub won: u32,
}

/// Whether companies are sent to friends at all.
pub const VISITS: bool = true;

impl Guests {
	pub fn holds(&self, id: &EntityId) -> bool {
		self.visits.iter().any(|q| q.party.contains(id))
	}

	/// Whether he is on his way to look at a friend's house.
	pub fn rides(&self, id: EntityId) -> bool {
		self.riders.iter().any(|r| r.0 == id)
	}

	/// How many men are out on visits.
	pub fn out(&self) -> usize {
		self.visits.iter().map(|q| q.party.len()).sum()
	}

	/// How many seats of others we know.
	pub fn homes(&self) -> usize {
		self.seats.len()
	}

	/// Whether we know where that realm's King may sit.
	pub fn knows(&self, who: PlayerId) -> bool {
		self.seats.values().any(|s| s.who == who && (s.first || s.full))
	}

	/// Whether a friend's house is in reach or being visited: then no pact is broken from afar.
	pub fn busy(&self) -> bool {
		self.quota > 0 || !self.visits.is_empty()
	}

	pub fn describe(&self) -> String {
		let now: Vec<String> = self
			.visits
			.iter()
			.map(|q| {
				format!("{:?} {} at {:?} of {:?}", q.step, q.party.len(), q.house.at, q.house.who)
			})
			.collect();
		format!("visits {} won {} seats {} {now:?}", self.struck, self.won, self.seats.len())
	}
}

fn seat_of(b: &Building) -> Seat {
	Seat {
		who: b.owner(),
		at: b.center(),
		castle: b.kind() == B::Castle,
		first: b.kind() == B::TownCenter && b.id().0 <= 3 + u32::from(b.owner().0) * 23,
		full: b.state.flags.occupied(),
	}
}

fn touches(u: &Unit, wall: TileRect) -> bool {
	let p = u.position();
	let x = i64::from(p.x - p.x.clamp(1024 * wall.min.x, 1024 * wall.max.x));
	let y = i64::from(p.y - p.y.clamp(1024 * wall.min.y, 1024 * wall.max.y));
	x * x + y * y <= 1300 * 1300
}

impl Ai {
	/// Takes the party out of the hands of the other captains and leads it.
	pub fn visits(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
		let now = v.now;
		self.guests.betrayed.retain(|_, t| *t > now);
		self.guests.skip.retain(|_, t| *t > now);
		self.guests.sized.retain(|_, x| x.1 + 420 > now);
		if VISITS && self.due("houses", now, 14) {
			self.houses(v);
		}
		if !VISITS || !v.castle() {
			return;
		}
		let mut left = Vec::new();
		for mut q in std::mem::take(&mut self.guests.visits) {
			// Whoever changes sides at the house belongs to the company from then on.
			let (at, fight) = (q.house.at, q.step == Step::Strike);
			let ours = |u: &Unit| q.party.contains(&u.id()) || fight && near(u.tile(), at, 13);
			let (party, rest): (Vec<Unit>, Vec<Unit>) =
				std::mem::take(&mut v.men).into_iter().partition(ours);
			let (monks, others): (Vec<Unit>, Vec<Unit>) =
				std::mem::take(&mut v.monks).into_iter().partition(ours);
			(v.men, v.monks) = (rest, others);
			// Whoever is aboard a ship is on no list.
			let afloat: Vec<EntityId> =
				q.party.iter().filter(|id| self.ferry.sails(v.w, **id)).copied().collect();
			q.party = party.iter().chain(&monks).map(Unit::id).chain(afloat).collect();
			if self.attend(v, o, &mut q, &party, &monks) {
				v.away.extend(party.iter().map(|u| u.kind()));
				left.push(q);
				continue;
			}
			v.monks.extend(monks);
			let units: Vec<EntityId> = party
				.iter()
				.filter(|u| lurks(u))
				.map(Unit::id)
				.collect();
			if !units.is_empty() {
				let order = Order::SetStance { units, stance: CombatStance::Aggressive };
				self.send(o, order, "at ease", NONE, 0);
			}
			self.guests.next = now + 6;
			v.men.extend(party);
		}
		self.guests.visits = left;
	}

	/// The camera belongs to the party while it is at work.
	pub fn gaze(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let pulse = v.now / 2;
		// The one that strikes is watched before those who walk.
		let busy = |q: &&Visit| q.step == Step::Strike;
		let hot = self.guests.visits.iter().filter(busy).count();
		let turn = pulse as usize / 2;
		let q = if hot > 0 {
			self.guests.visits.iter().filter(busy).nth(turn % hot)
		} else {
			self.guests.visits.get(turn % self.guests.visits.len().max(1))
		};
		let Some(q) = q else { return };
		let arrived = !matches!(q.step, Step::Walk | Step::Cross) || q.told > 0;
		let turn = match q.step {
			Step::Strike => pulse % 5 != 4,
			_ if arrived => pulse % 3 != 2,
			_ => pulse % 5 == 0,
		};
		if turn {
			let at = if !arrived {
				q.party.iter().find_map(|id| v.w.unit(*id)).map_or(q.house.at, |u| u.tile())
			} else {
				q.house.at
			};
			o.orders.focus_view(Some(at));
		}
	}

	/// Every seat of the others we ever saw. The oldest towns have the lowest numbers.
	fn houses(&mut self, v: &View<'_>) {
		let me = v.w.me();
		let far = v.w.met_realms().iter().map(|p| u32::from(p.0)).max().unwrap_or(0);
		let old = 1..=(far * 23 + 3).min(3000);
		let mut seats = BTreeMap::new();
		for id in old.map(EntityId).chain(self.grab.foreign()) {
			let Some(b) = v.w.building(id) else { continue };
			if Some(b.owner()) == me || !court::seat(&b) || self.conquered.contains(&b.owner()) {
				continue;
			}
			if b.visible {
				self.guests.looked.insert(id, v.now);
			}
			seats.insert(id, seat_of(&b));
		}
		self.guests.looked.retain(|id, _| seats.contains_key(id));
		self.guests.seats = seats;
	}

	/// Where a rider should look for the first town of a friend. Friends share no sight, but their
	/// Markets are on our trade map from the day of the pact, on dark ground too, and nearly all of
	/// them stand a dozen tiles from the first Town Center. Nobody stops a friend's rider there.
	pub fn signpost(
		&self,
		v: &View<'_>,
		from: TileCoord,
		others: &[TileCoord],
	) -> Option<(i64, TileCoord)> {
		if !VISITS || v.now < 780 {
			return None;
		}
		let d = v.w.diplomacy()?;
		let (w, h) = v.w.map_size();
		let mut best = None;
		for m in d.markets.iter().filter(|m| m.kind == B::Market && v.now < 6000) {
			if d.stance(m.player) != Stance::Ally
				|| !near(m.tile, v.hold(m.tile), 165)
				|| self.conquered.contains(&m.player)
				|| self.guests.seats.values().any(|s| s.first && s.who == m.player)
			{
				continue;
			}
			// First to the Market itself, then to whatever is still dark about it.
			for (x, y) in [
				(0, 0), (11, 0), (0, 11), (-11, 0), (0, -11), (8, 8), (-8, 8), (-8, -8), (8, -8),
			] {
				let t = TileCoord::new(m.tile.x + x, m.tile.y + y);
				if t.x < 2 || t.y < 2 || t.x > w - 3 || t.y > h - 3
					|| v.w.visibility(t) != Visibility::Unexplored
					|| v.w.known_water(t)
					|| self.banned(GOAL, key(t))
					|| others.iter().any(|q| near(*q, t, 14))
				{
					continue;
				}
				let score = gap(from, t) as i64 + i64::from(x != 0 || y != 0) * 15;
				if best.is_none_or(|b: (i64, TileCoord)| (score, t) < b) {
					best = Some((score, t));
				}
			}
		}
		if best.is_some() || v.now < 2100 {
			return best;
		}
		// Then the rounds: Kings move, and only a house seen lately is worth a march.
		// By minute 50 most of them have moved into a Castle.
		let late = v.now >= 2640;
		for (id, s) in &self.guests.seats {
			if s.castle && !late
				|| d.stance(s.who) != Stance::Ally
				|| !near(s.at, v.hold(s.at), 165)
				|| self.conquered.contains(&s.who)
				|| self.guests.looked.get(id)
					.is_some_and(|t| v.now < t + if late { 270 } else { 480 })
			{
				continue;
			}
			let post = [(0, 5), (5, 0), (0, -5), (-5, 0)]
				.iter()
				.map(|(x, y)| TileCoord::new(s.at.x + x, s.at.y + y))
				.find(|t| {
					!self.banned(GOAL, key(*t)) && !others.iter().any(|q| near(*q, *t, 14))
				});
			let Some(t) = post else { continue };
			// The first towns before the later ones.
			let score = gap(from, t) as i64 + if s.first || s.castle { 0 } else { 20 };
			if best.is_none_or(|b: (i64, TileCoord)| (score, t) < b) {
				best = Some((score, t));
			}
		}
		best
	}

	/// Somebody looks for the homes of our friends: the scout, or a soldier once the scout is dead.
	/// One pair of eyes does for ten houses but not for sixty, and whoever does not know where the
	/// Kings sleep has a great army standing idle. So a realm with an army sends up to six.
	pub fn call_on_friends(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
		let (now, w) = (v.now, v.w);
		let there = |id: EntityId| w.unit(id).filter(|u| u.alive() && u.mine);
		let mut old = std::mem::take(&mut self.guests.riders);
		let before = old.len();
		old.retain(|r| there(r.0).is_some());
		self.guests.riders_lost += (before - old.len()) as u32;
		let most = if now < 2100 { 1 } else { (1 + v.men.len() / 50).min(6) };
		let mut kept: Vec<(EntityId, TileCoord, u64)> = Vec::new();
		for (i, r) in old.iter().enumerate() {
			let Some(man) = there(r.0) else { continue };
			let others: Vec<TileCoord> =
				kept.iter().chain(&old[i + 1..]).map(|x| x.1).collect();
			// The later ones think in turns.
			let goal = if i > 0 && !man.idle() && (now / 2 + i as u64) % 3 != 0 {
				Some((r.1, r.2))
			} else {
				self.ride(v, o, &man, Some((r.1, r.2)), &others)
			};
			if let Some((t, since)) = goal {
				kept.push((r.0, t, since));
			}
		}
		if kept.len() < most && (kept.is_empty() || self.due("rider", now, 8)) {
			let others: Vec<TileCoord> = kept.iter().map(|x| x.1).collect();
			let first = kept.is_empty();
			let mut man = self.war.spy.and_then(there).filter(|_| first);
			let lost = u64::from(self.guests.riders_lost);
			if man.is_none()
				&& now >= 1080
				&& v.men.len() >= 10
				&& lost < 5 + now / if first { 1200 } else { 400 }
			{
				// The first one comes from home, every other from wherever a house is to be seen.
				let goal = if first {
					Some(v.home)
				} else {
					self.signpost(v, v.home, &others).map(|x| x.1)
				};
				man = goal.and_then(|goal| {
					v.men
						.iter()
						.filter(|u| {
							!self.of(u.kind()).siege
								&& u.health() > 0.7 && !self.war.engaged(u.id())
								&& kept.iter().all(|r| r.0 != u.id())
						})
						.min_by_key(|u| {
							(!self.of(u.kind()).rider, distance_squared(u.tile(), goal), u.id())
						})
						.copied()
				});
			}
			if let Some(man) = man
				&& let Some((t, since)) = self.ride(v, o, &man, None, &others)
			{
				kept.push((man.id(), t, since));
			}
		}
		v.men.retain(|u| kept.iter().all(|r| r.0 != u.id()));
		self.guests.riders = kept;
	}

	/// The next step of somebody's round; `None` once there is nothing left to look at.
	fn ride(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		man: &Unit,
		old: Option<(TileCoord, u64)>,
		others: &[TileCoord],
	) -> Option<(TileCoord, u64)> {
		let (id, from, now) = (man.id(), man.tile(), v.now);
		let Some((_, t)) = self.signpost(v, from, others) else {
			if old.is_some() {
				let order = Order::SetStance { units: vec![id], stance: CombatStance::Aggressive };
				self.send(o, order, "at ease", NONE, 0);
			}
			return None;
		};
		if old.is_none() {
			let order = Order::SetStance { units: vec![id], stance: CombatStance::NoAttack };
			self.send(o, order, "in peace", NONE, 0);
		}
		if let Some((goal, since)) = old {
			if goal == t && !man.idle() && now < since + 25 {
				return old;
			}
			// Men on foot see four tiles: who still walks has not looked yet.
			if goal == t && near(from, t, if man.idle() { 6 } else { 1 }) {
				// Arrived. What stands here is entered at once, and he does not come back for a while.
				self.houses(v);
				self.ban(GOAL, key(t), now + 120);
				return old;
			}
		}
		let to = self.standable(v, t);
		// Dark ground is never "reachable": to its edge, or straight at it from there.
		let to = if v.walk(from, to) {
			to
		} else if v.w.land_known(to) {
			self.ban(GOAL, key(t), now + 240);
			return old.or(Some((t, 0)));
		} else {
			match v.w.land_frontier(from, to) {
				Some(edge) if !near(edge, from, 3) => edge,
				_ => {
					self.ban(GOAL, key(t), now + 60);
					to
				}
			}
		};
		self.send(o, Order::Move { unit: id, to }, "call", GOAL, key(to));
		Some((t, now))
	}

	fn friend(&self, v: &View<'_>, who: PlayerId) -> bool {
		v.w.diplomacy().is_some_and(|d| d.stance(who) == Stance::Ally)
	}

	/// How likely the King sleeps in that house, read off where he was in 25 games of today. With
	/// nobody in any other seat he is in his first town. An inhabited Castle draws him. Where every
	/// town keeps a sentry nobody can tell.
	fn odds(&self, id: EntityId, s: &Seat) -> f64 {
		let (mut castles, mut towns, mut first) = (0_u32, 0_usize, false);
		for (i, c) in &self.guests.seats {
			if *i == id || c.who != s.who || !c.full {
				continue;
			}
			if c.castle {
				castles += 1;
			} else {
				towns += 1;
				first |= c.first;
			}
		}
		let among = towns as f64 + 1.0;
		if s.castle {
			let base = match towns {
				0 => 0.97,
				1 if first => 0.84,
				1 => 0.95,
				2 => 0.65,
				_ => 0.4,
			};
			return base / f64::from(1 + castles);
		}
		match (castles, s.first) {
			(0, true) => [0.99, 0.79, 0.49, 0.44][towns.min(3)],
			(0, false) if first => [0.19, 0.19, 0.24, 0.5 / (among - 1.0).max(1.0)][towns.min(3)],
			(0, false) => [0.92, 0.48, 0.3, 0.9 / among][towns.min(3)],
			(_, true) => [0.14, 0.06, 0.25, 0.19][towns.min(3)],
			_ => 0.3 / among,
		}
	}

	/// Whom to visit next, among those one can walk to.
	fn house(
		&self,
		v: &View<'_>,
		from: TileCoord,
		reach: f64,
		power: f64,
	) -> Option<(EntityId, Seat)> {
		self.wishes(v, from, reach, power, true).into_iter().take(8).find(|x| v.reach(from, x.1.at))
	}

	/// A friend's house across the water, and the shore where the ships land.
	fn isle(&self, v: &View<'_>, from: TileCoord, power: f64) -> Option<(EntityId, Seat, TileCoord)> {
		if !self.ferry.open() || v.count < 110 || super::town::closing(v.now, 18) {
			return None;
		}
		self.wishes(v, from, 330.0, power, true)
			.into_iter()
			.filter(|x| !v.reach(from, x.1.at))
			.take(5)
			.find_map(|x| self.shore(v, x.1.at, 34, false).map(|s| (x.0, x.1, s)))
	}

	/// The houses where a King sleeps, as far as we can tell, the nearest first. A Castle asks for a
	/// park of rams, and so for a grown realm. `power` is what the company is worth.
	fn wishes(
		&self,
		v: &View<'_>,
		from: TileCoord,
		reach: f64,
		power: f64,
		home: bool,
	) -> Vec<(EntityId, Seat)> {
		let Some(d) = v.w.diplomacy() else { return Vec::new() };
		let grown = v.now >= 2880 && v.count >= 170 && (!self.war.ramless || v.men.len() >= 120);
		// Whoever is much stronger than the others may knock at a wrong door now and then.
		let sure: f64 = if power > 1.6 * super::war::usual(v.now) { 0.27 } else { 0.42 };
		// Few wars at a time: nobody turns on a second friend before the first has fallen. And later on,
		// when they all have armies, only who has twice the usual one takes a friend for a victim.
		let open: BTreeSet<PlayerId> = self
			.guests
			.betrayed
			.iter()
			.map(|b| *b.0)
			.filter(|p| !self.conquered.contains(p))
			.chain(self.guests.visits.iter().filter(|q| q.quiet).map(|q| q.house.who))
			.collect();
		let force = self.worth(&v.men);
		let bold = v.now < 3600 || force * 0.5 > super::war::usual(v.now);
		// Whoever has nearly twice the usual army under arms has room for a second war, and so on.
		let wars = (1 + (force / (1.8 * super::war::usual(v.now))) as usize).min(4);
		let mut list: Vec<(f64, EntityId, Seat)> = Vec::new();
		for (id, s) in &self.guests.seats {
			if s.castle && !grown
				|| !s.full
				|| self.guests.skip.contains_key(id)
				|| self.conquered.contains(&s.who)
				|| d.truce_seconds(s.who) > 0
			{
				continue;
			}
			let foe = self.guests.betrayed.contains_key(&s.who);
			// A great realm walks through its own country to the town next to him.
			// A company that already stands abroad has its own feet to ask.
			let near_us = if home { gap(v.hold(s.at), s.at) + 40.0 } else { f64::MAX };
			let way = gap(from, s.at).min(near_us);
			if way > reach || !foe && d.stance(s.who) != Stance::Ally {
				continue;
			}
			if !foe && (!bold || open.len() >= wars && !open.contains(&s.who)) {
				continue;
			}
			// One party for each house, and one house at a time of each friend.
			if self.guests.visits.iter().any(|q| q.seat == *id || !foe && q.house.who == s.who) {
				continue;
			}
			// A blow at a house without the King only wakes his army.
			let odds = self.odds(*id, s);
			if odds < if foe { sure.min(0.3) } else { sure } {
				continue;
			}
			if self.guests.sized.get(id).is_some_and(|x| x.0 > power) {
				continue;
			}
			let score = way + 110.0 * (1.0 - odds)
				+ if self.under(s) { 45.0 } else { 0.0 }
				+ if s.castle { 45.0 } else { 0.0 }
				- if foe { 40.0 } else { 0.0 };
			list.push((score, *id, *s));
		}
		list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
		list.into_iter().map(|x| (x.1, x.2)).collect()
	}

	/// Whether another Castle of his shoots at whoever stands at that house.
	fn under(&self, s: &Seat) -> bool {
		self.guests
			.seats
			.values()
			.any(|c| c.castle && c.who == s.who && c.at != s.at && near(c.at, s.at, 14))
	}

	/// Says what the next visit needs, and sends the company off when it is complete.
	pub fn invite(&mut self, v: &View<'_>) {
		let now = v.now;
		if !VISITS || now < self.guests.next || !self.due("invite", now, 4) {
			return;
		}
		(self.guests.quota, self.guests.rams, self.guests.claim) = (0, 0, 0);
		// Before that every Villager is worth more than a sword: the land doubles in seven minutes. The
		// workshop and its rams take three of them, and are begun while the last swords are forged.
		if !v.castle() || now < 1980 || v.count < 90 || super::town::closing(now, 9) {
			return;
		}
		if self.guests.visits.len() >= (1 + v.count / 110 + v.men.len() / 150).min(6) {
			return;
		}
		// Those who live beyond the water make companies of their own.
		let abroad = v.split && (now / 4) % 2 == 1;
		let free: Vec<&Unit> = v
			.men
			.iter()
			.filter(|u| {
				!self.war.engaged(u.id())
					&& (!v.split || v.reach(u.tile(), v.home) != abroad)
					&& u.health() > 0.4
					&& !matches!(u.kind(), U::Scorpion | U::HeavyScorpion)
					&& v.towns.iter().any(|t| near(u.tile(), *t, 42))
			})
			.collect();
		let (mut engines, mut blades): (Vec<&Unit>, Vec<&Unit>) =
			free.iter().partition(|u| self.of(u.kind()).siege);
		let n = blades.len().max(1) as i32;
		let from = if abroad {
			let Some(at) = blades.first().map(|u| v.hold(u.tile())) else { return };
			blades.retain(|u| v.reach(u.tile(), at));
			at
		} else if blades.len() < 12 {
			v.home
		} else {
			let (x, y) = blades.iter().fold((0, 0), |s, u| (s.0 + u.tile().x, s.1 + u.tile().y));
			v.hold(TileCoord::new(x / n, y / n))
		};
		// Whoever has men enough for three companies looks farther round.
		let reach = if blades.len() >= 140 && blades.len() * 2 > v.men.len() { 330.0 } else { 170.0 };
		let power = self.worth(blades.iter().copied()) * 0.8;
		let near_by = self.house(v, from, reach, power).map(|h| (h.0, h.1, None));
		if near_by.is_some() {
			self.guests.lonely = 0;
		} else if self.guests.lonely == 0 {
			self.guests.lonely = now;
		}
		let target = near_by.or_else(|| self.isle(v, from, power).map(|h| (h.0, h.1, Some(h.2))));
		let Some((seat, house, sea)) = target else {
			if now > 2400 && self.due("nobody", now, 180) {
				let seats = self.guests.seats.values();
				let full = seats.filter(|s| s.full && !s.castle).count();
				let mut best: BTreeMap<u16, (usize, usize, f64, f64)> = BTreeMap::new();
				for (id, s) in &self.guests.seats {
					let e = best.entry(s.who.0 as u16).or_insert((0, 0, 0.0, 999.0));
					e.0 += 1;
					if s.full {
						e.1 += 1;
						e.2 = e.2.max(self.odds(*id, s));
						e.3 = e.3.min(gap(v.hold(s.at), s.at));
					}
				}
				let list: Vec<String> = best
					.iter()
					.map(|(p, e)| format!("{p}: {} of {} full, {:.2} at {:.0}", e.1, e.0, e.2, e.3))
					.collect();
				let broken: Vec<_> = self.guests.betrayed.iter().map(|b| b.0.0).collect();
				eprintln!(
					"{now}s nobody to visit: {full} full Town Centers, {} skipped, {} riders, betrayed {broken:?}, {} men, {}",
					self.guests.skip.len(),
					self.guests.riders.len(),
					blades.len(),
					list.join("; ")
				);
			}
			return;
		};
		let late = (now.saturating_sub(2400) / 60) as usize;
		// Whoever was there before knows how many it takes.
		let known = self.guests.sized.get(&seat).map_or(0, |x| (x.0 * 1.1) as usize);
		let swords = (36 + late * 2 / 3).min(80).max(known.min(200));
		let stay = if abroad { 4 } else { 6 + v.count / 40 };
		let rams = if self.war.ramless {
			0
		} else if house.castle {
			9
		} else {
			(3 + late / 8).min(8)
		};
		let gone = v.away.iter().filter(|k| self.of(**k).siege).count();
		self.guests.quota = swords + stay + rams + v.away.len();
		self.guests.rams = rams + gone;
		self.guests.claim = swords + stay;
		// A raid on one border does not keep a great army at home.
		let danger = self.war.danger();
		let pressed = danger > 3.0 && danger * 4.0 > power;
		if pressed || self.court.goal.is_some() || blades.len() < swords + stay {
			if now > 2700 && self.due("not yet", now, 180) {
				eprintln!(
					"{now}s no visit to {:?} yet: danger {:.0}, King moves {}, {} men of {}",
					house.who,
					self.war.danger(),
					self.court.goal.is_some(),
					blades.len(),
					swords + stay
				);
			}
			return;
		}
		// Rams bear the arrows of the house. They are worth waiting for, but not for long; without
		// them nobody knocks at a Castle.
		if engines.len() < least(&house, rams) {
			if self.guests.hurry == 0 {
				self.guests.hurry = now + 90;
			}
			if now < self.guests.hurry || house.castle && blades.len() < 80 + stay {
				return;
			}
		}
		(self.guests.hurry, self.guests.claim) = (0, 0);
		let order = |u: &&Unit| (distance_squared(u.tile(), house.at), u.id());
		engines.sort_by_key(order);
		blades.sort_by_key(order);
		engines.truncate(rams + 2);
		let most = swords.max((blades.len() * 3 / 4).min(120 + blades.len() / 5));
		blades.truncate((blades.len() - stay).min(most));
		let party: Vec<Unit> = engines.iter().chain(&blades).map(|u| **u).collect();
		let monks = self.brothers(v, from);
		eprintln!(
			"{now}s {} rams, {} men and {} Monks visit {:?} at {:?}, {:.0} tiles",
			engines.len(),
			blades.len(),
			monks.len(),
			house.who,
			house.at,
			gap(from, house.at)
		);
		let mut visit = Visit {
			party: party.iter().map(Unit::id).chain(monks).collect(),
			watch: BTreeMap::new(),
			posts: Vec::new(),
			page: 0,
			seat,
			house,
			step: Step::Walk,
			since: now,
			until: now,
			told: 0,
			gate: from,
			yard: from,
			quiet: self.friend(v, house.who),
			turns: 0,
			berth: 0,
			lurk: 0,
			force: self.worth(&party),
			trail: BTreeMap::new(),
			sea: None,
			brawl: (0, 0, 0),
		};
		self.usher(v, &mut visit, from);
		if sea.is_some() {
			(visit.step, visit.sea) = (Step::Cross, sea);
			visit.until = now + 480 + visit.party.len() as u64 * 3;
		}
		self.guests.visits.push(visit);
	}

	/// The company crosses the water. Whoever is over waits a few steps inland for the others.
	fn cross(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		party: &[Unit],
		monks: &[Unit],
	) -> bool {
		let now = v.now;
		let Some(shore) = q.sea else {
			q.step = Step::Walk;
			return true;
		};
		let (over, here): (Vec<&Unit>, Vec<&Unit>) =
			party.iter().chain(monks).partition(|u| v.w.land_reachable(shore, u.tile()));
		let afloat = q.party.iter().filter(|id| self.ferry.sails(v.w, **id)).count();
		let all = over.len() + here.len() + afloat;
		let betrayed = q.quiet && !self.friend(v, q.house.who);
		let late = now > q.until;
		if over.len() * 10 >= all * 9 && all >= 24 || (late || betrayed) && over.len() >= 34 {
			eprintln!(
				"{now}s {} of {all} are across at {shore:?} after {} s",
				over.len(),
				now - q.since
			);
			q.party = over.iter().map(|u| u.id()).collect();
			q.sea = None;
			self.usher(v, q, shore);
			return true;
		}
		if all < 24 || late || betrayed {
			eprintln!("{now}s the crossing to {:?} ends, {} of {all} over", q.house.at, over.len());
			self.guests.skip.insert(q.seat, now + 600);
			return false;
		}
		self.ferry.call(here.iter().map(|u| u.id()).collect(), shore);
		let camp = self.standable(v, toward(shore, q.house.at, 6));
		self.march(o, now, &over, camp, 6, false);
		true
	}

	/// Where the King of a realm at war with us most likely sits: a seat with somebody inside, his
	/// first town before all others. A Castle asks for rams.
	fn palace(
		&self,
		v: &View<'_>,
		who: PlayerId,
		from: TileCoord,
		rams: usize,
	) -> Option<(EntityId, Seat)> {
		let mut list: Vec<(f64, EntityId, Seat)> = self
			.guests
			.seats
			.iter()
			.filter(|(id, s)| {
				s.who == who
					&& s.full && (!s.castle || rams >= 6)
					&& !self.guests.skip.contains_key(*id)
					&& gap(from, s.at) < 130.0
			})
			.map(|(id, s)| {
				let more = if s.castle { 45.0 } else { 0.0 } - if s.first { 60.0 } else { 0.0 };
				(gap(from, s.at) + more, *id, *s)
			})
			.collect();
		list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
		list.into_iter().take(4).find(|x| v.reach(from, x.2.at)).map(|x| (x.1, x.2))
	}

	/// A host that is clearly stronger than what is left of its victim's army goes straight for the
	/// King's house. Returns the men who leave the host for it.
	pub fn royal_march(
		&mut self,
		v: &View<'_>,
		who: PlayerId,
		at: TileCoord,
		group: &[&Unit],
	) -> BTreeSet<EntityId> {
		let now = v.now;
		let none = BTreeSet::new();
		if !VISITS
			|| !v.castle()
			|| super::town::closing(now, 9)
			|| self.guests.visits.len() >= 6
			|| self.guests.visits.iter().any(|q| q.house.who == who)
			|| v.w.diplomacy().is_some_and(|d| d.truce_seconds(who) > 0)
		{
			return none;
		}
		let (mut engines, mut blades): (Vec<&Unit>, Vec<&Unit>) = group
			.iter()
			.filter(|u| u.health() > 0.3 && !matches!(u.kind(), U::Scorpion | U::HeavyScorpion))
			.partition(|u| self.of(u.kind()).siege);
		let late = (now.saturating_sub(2400) / 60) as usize;
		if blades.len() < (36 + late * 2 / 3).min(80) {
			return none;
		}
		let Some((seat, house)) = self.palace(v, who, at, engines.len()) else { return none };
		let order = |u: &&Unit| (distance_squared(u.tile(), house.at), u.id());
		engines.sort_by_key(order);
		blades.sort_by_key(order);
		engines.truncate(if house.castle { 14 } else { 8 });
		blades.truncate(150);
		let seen = self.war.strength(Some(who));
		let need = (1.6 * seen + 20.0).max(super::war::usual(now).min(130.0));
		if self.worth(blades.iter().copied()) < need {
			return none;
		}
		let party: Vec<Unit> = engines.iter().chain(&blades).map(|u| **u).collect();
		let monks = self.brothers(v, at);
		eprintln!(
			"{now}s royal march: {} rams and {} men at {who:?} in {:?}, {:.0} tiles, {seen:.0} seen",
			engines.len(),
			blades.len(),
			house.at,
			gap(at, house.at)
		);
		let mut visit = Visit {
			party: party.iter().map(Unit::id).chain(monks).collect(),
			watch: BTreeMap::new(),
			posts: Vec::new(),
			page: 0,
			seat,
			house,
			step: Step::Walk,
			since: now,
			until: now,
			told: 0,
			gate: at,
			yard: at,
			quiet: false,
			turns: 0,
			berth: 0,
			lurk: 0,
			force: self.worth(&party),
			trail: BTreeMap::new(),
			sea: None,
			brawl: (0, 0, 0),
		};
		self.usher(v, &mut visit, at);
		self.guests.betrayed.insert(who, now + 1200);
		let gone = visit.party.clone();
		self.guests.visits.push(visit);
		gone
	}

	/// The Monks who go along: most of those who are near the place where the company starts.
	fn brothers(&self, v: &View<'_>, from: TileCoord) -> Vec<EntityId> {
		let mut list: Vec<(i64, EntityId)> = v
			.monks
			.iter()
			.filter(|m| m.health() > 0.5 && near(m.tile(), from, 60))
			.map(|m| (distance_squared(m.tile(), from), m.id()))
			.collect();
		list.sort_unstable();
		let most = (list.len() * 3 / 4).clamp(4, 24);
		list.into_iter().take(most).map(|x| x.1).collect()
	}

	/// The road to the house the visit names.
	fn usher(&self, v: &View<'_>, q: &mut Visit, from: TileCoord) {
		let walk = gap(from, q.house.at);
		(q.step, q.since, q.page, q.told) = (Step::Walk, v.now, 0, 0);
		q.until = v.now + 150 + (walk * 2.6) as u64;
		q.gate = self.standable(v, toward(q.house.at, from, 4));
		q.yard = self.standable(v, toward(q.house.at, from, if q.quiet { 7 } else { 14 }));
		q.watch.clear();
		q.trail.clear();
		q.posts = if q.quiet { self.vistas(v, &q.house) } else { Vec::new() };
	}

	/// Where the King would run to from there: his next town, or a Castle not much farther.
	fn refuge_of(&self, house: &Seat) -> Option<EntityId> {
		self.guests
			.seats
			.iter()
			.filter(|(_, s)| s.who == house.who && !near(s.at, house.at, 14))
			.min_by_key(|(id, s)| {
				(gap(s.at, house.at) as i64 - if s.castle { 18 } else { 0 }, **id)
			})
			.map(|(id, _)| *id)
	}

	/// The next friend on the road, for a party that stands before the wrong door.
	fn turn(&mut self, v: &View<'_>, q: &mut Visit, party: &[Unit], why: &str) -> bool {
		let now = v.now;
		self.guests.skip.insert(q.seat, now + 240);
		let from = q.house.at;
		let men = party.iter().filter(|u| !self.of(u.kind()).siege).count();
		q.turns += 1;
		let danger = self.war.danger();
		if men < 28 || q.turns > 3 || danger > 3.0 && danger * 4.0 > self.worth(&v.men) {
			eprintln!("{now}s {why} at {from:?}, {men} men go home");
			return false;
		}
		let power = self.worth(party);
		let next = self.wishes(v, from, 125.0, power, false);
		let Some((seat, house)) = next.into_iter().take(8).find(|x| v.reach(from, x.1.at)) else {
			eprintln!("{now}s {why} at {from:?}, no other house");
			return false;
		};
		eprintln!("{now}s {why} at {from:?}, on to {:?} at {:?}", house.who, house.at);
		(q.seat, q.house, q.quiet) = (seat, house, self.friend(v, house.who));
		self.usher(v, q, from);
		true
	}

	/// Whoever has stood still on the road for a while goes round by another way.
	fn go_round(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		units: &[&Unit],
		goal: TileCoord,
		slack: i32,
	) {
		let now = v.now;
		let mut sent = 0;
		for u in units {
			let at = u.tile();
			let mark = q.trail.entry(u.id()).or_insert((at, now, 0));
			if !near(mark.0, at, 1) || near(at, goal, slack) {
				(mark.0, mark.1) = (at, now);
				continue;
			}
			if now < mark.1 + 14 || sent >= 5 {
				continue;
			}
			mark.1 = now;
			mark.2 += 1;
			sent += 1;
			let (dx, dy) = (goal.x - at.x, goal.y - at.y);
			let side = match (mark.2 + u.id().0) % 3 {
				0 => (-dy, dx),
				1 => (dy, -dx),
				_ => (-dx, -dy),
			};
			let far = 7 + 3 * mark.2.min(6) as i32;
			let to = toward(at, TileCoord::new(at.x + side.0, at.y + side.1), far);
			let to = self.standable(v, to);
			self.war.note(u.id(), goal, now);
			self.send(o, Order::Move { unit: u.id(), to }, "go round", GOAL, key(to));
		}
	}

	/// The soldiers of the house for half a minute's walk round it. The SDK lists no friends, so the
	/// numbers are read in pages; whoever leaves our sight is still counted for a minute.
	fn census(&mut self, v: &View<'_>, q: &mut Visit) {
		let last = v.men.iter().chain(&v.v).map(|u| u.id().0).max().unwrap_or(0);
		self.guests.top = self.guests.top.max(last);
		let (now, at) = (v.now, q.house.at);
		let from = q.page;
		let to = from + 12_000;
		for i in from..to.min(self.guests.top + 300) {
			// A Castle round the corner tells where the King went.
			if (i + now as u32 / 2) % 4 == 0
				&& let Some(b) = v.w.building(EntityId(i))
				&& b.owner() == q.house.who
				&& court::seat(&b)
			{
				self.guests.seats.insert(b.id(), seat_of(&b));
				self.grab.note(b.id(), b.center());
			}
			let Some(u) = v.w.unit(EntityId(i)) else { continue };
			if u.owner() == q.house.who
				&& u.alive()
				&& u.is_military()
				&& !matches!(u.kind(), U::Scout | U::King)
				&& near(u.tile(), at, RING)
			{
				self.introduce(v.w, &u);
				let (worth, monk) = (self.worth([&u]), u.kind() == U::Monk);
				q.watch.insert(u.id(), Guard { worth, monk, at: u.tile(), seen: now });
			}
		}
		q.page = if to > self.guests.top + 300 { 0 } else { to };
		q.watch.retain(|id, g| match v.w.unit(*id) {
			Some(u) => {
				(g.at, g.seen) = (u.tile(), now);
				u.alive() && !u.mine && near(g.at, at, RING + 3)
			}
			None => now < g.seen + 60,
		});
	}

	/// What has to be looked at round a house: his other seats there, then two rounds of posts.
	fn vistas(&self, v: &View<'_>, house: &Seat) -> Vec<TileCoord> {
		const POSTS: [(i32, i32); 20] = [
			(14, 0), (10, 10), (0, 14), (-10, 10), (-14, 0), (-10, -10), (0, -14), (10, -10),
			(25, 0), (22, 12), (12, 22), (0, 25), (-12, 22), (-22, 12),
			(-25, 0), (-22, -12), (-12, -22), (0, -25), (12, -22), (22, -12),
		];
		let (w, h) = v.w.map_size();
		let at = house.at;
		let mut list: Vec<TileCoord> = self
			.guests
			.seats
			.values()
			.filter(|s| s.who == house.who && s.at != at && near(s.at, at, 38))
			.map(|s| toward(s.at, at, 5))
			.collect();
		list.extend(POSTS.iter().map(|(x, y)| TileCoord::new(at.x + x, at.y + y)));
		list.retain(|t| {
			t.x > 3 && t.y > 3 && t.x < w - 4 && t.y < h - 4
				&& !v.w.known_water(*t)
				&& v.w.passable(*t) != Some(false)
		});
		list
	}

	/// Friends share no sight, and nobody tells us what stands round the next corner. So while the
	/// rams are still on the road some of the men look at every place about the house once. Returns
	/// the others.
	fn lookouts<'a>(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		men: &[&'a Unit],
	) -> Vec<&'a Unit> {
		q.posts.retain(|t| v.w.visibility(*t) != Visibility::Visible);
		let n = (men.len() / 4).clamp(3, 10).min(q.posts.len());
		if !q.quiet || n == 0 || men.len() < 16 {
			return men.to_vec();
		}
		// Those who hunt the King stand first in the list and keep their places.
		let (rest, out) = men.split_at(men.len() - n);
		let mut open = q.posts.clone();
		for u in out {
			let Some(i) =
				(0..open.len()).min_by_key(|i| (distance_squared(open[*i], u.tile()), *i))
			else {
				break;
			};
			let to = self.standable(v, open.swap_remove(i));
			self.march(o, v.now, &[*u], to, 1, false);
			if u.idle() && near(u.tile(), to, 1) {
				// From here it does not show: a wood or a wall is in the way.
				q.posts.retain(|t| !near(*t, to, 7));
			}
		}
		rest.to_vec()
	}

	/// Two men beside each of his Monks, so that they fall with the first blow. Returns the others.
	fn shadow<'a>(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &Visit,
		men: &[&'a Unit],
	) -> Vec<&'a Unit> {
		let (hunters, rest) = men.split_at(hunters(men.len()));
		let mut free: Vec<&Unit> = rest.to_vec();
		let due = self.due("shadow", v.now, 4);
		let clerks = q.watch.iter().filter(|g| g.1.monk && near(g.1.at, q.house.at, 16));
		for monk in clerks.filter_map(|g| v.w.unit(*g.0)).take(rest.len() / 4) {
			free.sort_by_key(|u| (distance_squared(u.tile(), monk.tile()), u.id()));
			for u in free.drain(..2.min(free.len())) {
				if due && !near(u.tile(), monk.tile(), 2) && o.sent < 70 {
					let to = self.standable(v, toward(monk.tile(), u.tile(), 1));
					self.war.note(u.id(), to, v.now);
					self.send(o, Order::Move { unit: u.id(), to }, "shadow", GOAL, key(to));
				}
			}
		}
		// The order of the list decides who hunts and who stands where: it must not change.
		let free: BTreeSet<EntityId> = free.iter().map(|u| u.id()).collect();
		let others = rest.iter().filter(|u| free.contains(&u.id()));
		hunters.iter().chain(others).copied().collect()
	}

	/// Each of our Monks a short way from another soldier of the house.
	fn choir(&mut self, v: &View<'_>, o: &mut Out<'_>, q: &Visit, monks: &[&Unit]) {
		if monks.is_empty() || !self.due("choir", v.now, 4) {
			return;
		}
		let mut free: Vec<&Unit> = monks.to_vec();
		let near_by = q.watch.iter().filter(|g| !g.1.monk && near(g.1.at, q.house.at, 18));
		let mut list: Vec<(f64, EntityId)> = near_by.map(|(id, g)| (g.worth, *id)).collect();
		list.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
		for foe in list.iter().filter_map(|x| v.w.unit(x.1)) {
			let near_by = (0..free.len())
				.min_by_key(|i| (distance_squared(free[*i].tile(), foe.tile()), free[*i].id()));
			let Some(i) = near_by else { return };
			let u = free.swap_remove(i);
			if !near(u.tile(), foe.tile(), 7) {
				let to = self.standable(v, toward(foe.tile(), u.tile(), 5));
				self.war.note(u.id(), to, v.now);
				self.send(o, Order::Move { unit: u.id(), to }, "choir", GOAL, key(to));
			}
		}
		let to = self.standable(v, toward(q.house.at, q.yard, 5));
		self.march(o, v.now, &free, to, 5, false);
	}

	/// The soldiers and Monks of the house, friends or not.
	fn guards(&self, v: &View<'_>, q: &Visit) -> Vec<Unit> {
		let at = q.house.at;
		let seen: BTreeSet<EntityId> = v
			.foes
			.iter()
			.filter(|e| self.armed(v, e) && e.kind() != U::King && near(e.tile(), at, 16))
			.map(Unit::id)
			.chain(q.watch.iter().map(|x| *x.0))
			.collect();
		seen.into_iter()
			.filter_map(|id| v.w.unit(id))
			.filter(|u| u.alive() && !u.mine && near(u.tile(), at, 19))
			.collect()
	}

	/// Leads the party. False when the visit is over, one way or the other.
	fn attend(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		party: &[Unit],
		monks: &[Unit],
	) -> bool {
		let now = v.now;
		if q.step == Step::Cross {
			let (men, clerks): (Vec<&Unit>, Vec<&Unit>) = (
				party.iter().filter(|u| !self.of(u.kind()).siege).collect(),
				monks.iter().collect(),
			);
			// Nobody swims home: whoever is over the water fights.
			if self.ambush(v, o, q, &men, &clerks).is_some() {
				return true;
			}
			return self.cross(v, o, q, party, monks);
		}
		let monks: Vec<&Unit> = monks.iter().collect();
		let (who, at) = (q.house.who, q.house.at);
		let (rams, men): (Vec<&Unit>, Vec<&Unit>) =
			party.iter().partition(|u| self.of(u.kind()).siege);
		let ours = v.b.iter().any(|b| court::seat(b) && near(b.center(), at, 3));
		if ours || self.conquered.contains(&who) {
			self.guests.won += 1;
			eprintln!("{now}s the house at {at:?} is ours, {} men left", men.len());
			// His King got away: after him before the realm has gathered itself.
			let next = self.refuge_of(&q.house);
			let next = next.filter(|id| v.w.building(*id).is_some_and(|b| b.owner() == who));
			let Some(seat) = next.and_then(|id| self.guests.seats.get_mut(&id)) else {
				// The kingdom is ours. The winners stand nearest to the next one.
				q.turns = 0;
				return self.conquered.contains(&who)
					&& men.len() >= 45
					&& self.turn(v, q, party, "kingdom taken");
			};
			seat.full = true;
			return ours && self.turn(v, q, party, "King gone");
		}
		let house = v.w.building(q.seat).filter(|b| b.owner() == who);
		let gone = house.is_none() && v.w.visibility(at) == Visibility::Visible;
		if gone {
			return self.turn(v, q, party, "house gone");
		}
		if men.len() < 8 || !q.quiet && self.worth(party) < q.force * 0.25 || now > q.until {
			eprintln!("{now}s the visit at {at:?} ends in {:?}, {} men left", q.step, men.len());
			self.guests.skip.insert(q.seat, now + 300);
			if now <= q.until && let Some(t) = self.guests.betrayed.get_mut(&who) {
				// Beaten. The sooner there is peace again, the better.
				*t = (*t).min(now + 120);
			}
			return false;
		}
		if q.step == Step::Walk
			&& let Some((raid, lack)) = self.war.short
			&& lack > 0.0
			&& men.first().is_some_and(|u| near(u.tile(), raid, 200) && gap(u.tile(), at) > 25.0)
		{
			eprintln!("{now}s {} men turn back for the raid at {raid:?}, {lack:.0} short", men.len());
			self.guests.next = now + 40;
			return false;
		}
		let friend = self.friend(v, who);
		if q.step != Step::Strike && q.quiet && !friend {
			// He turned on us first. Close to his door it makes no difference.
			q.quiet = false;
			q.force = self.worth(party);
			self.guests.betrayed.insert(who, now + 1200);
		}
		if q.step != Step::Strike
			&& let Some(stay) = self.ambush(v, o, q, &men, &monks)
		{
			return stay;
		}
		let close = |list: &[&Unit], reach: i32| {
			list.iter().filter(|u| near(u.tile(), at, reach)).count()
		};
		if q.step == Step::Walk {
			if self.banned(GOAL, key(q.gate)) {
				q.gate = self.standable(v, q.gate);
			}
			if self.banned(GOAL, key(q.yard)) {
				q.yard = self.standable(v, q.yard);
			}
			let (gate, yard) = (q.gate, q.yard);
			let rest = if q.told > 0 { self.lookouts(v, o, q, &men) } else { men.clone() };
			self.march(o, now, &rams, gate, 2, false);
			self.march(o, now, &rest, yard, 4, !q.quiet);
			self.march(o, now, &monks, yard, 5, false);
			self.go_round(v, o, q, &rams, gate, 5);
			self.go_round(v, o, q, &rest, yard, 8);
			if q.quiet && (q.told > 0 || men.iter().any(|u| near(u.tile(), at, 45))) {
				self.census(v, q);
			}
			let here = close(&men, if q.quiet { 14 } else { 20 });
			if q.told == 0 && (here * 10 >= men.len() * 8 || here >= 34 && now > q.since + 200) {
				q.told = now;
			}
			// The rams are half as fast as the men.
			let drawn = close(&rams, 13) >= least(&q.house, rams.len()).min(rams.len());
			let patience = if q.quiet { 50 } else { 14 } + if q.house.castle { 30 } else { 0 };
			if q.told > 0 && (drawn || now > q.told + patience) {
				q.step = Step::Stand;
				q.since = now;
				q.until = now + 230;
				q.page = 0;
			}
			return true;
		}
		let Some(b) = house else { return true };
		if q.step == Step::Stand {
			let near_by: Vec<Unit> =
				men.iter().filter(|u| near(u.tile(), at, 20)).map(|u| **u).collect();
			let strong = self.worth(&near_by);
			if !q.quiet {
				// In open war nothing is gained by standing about.
				let list: Vec<f64> = v
					.foes
					.iter()
					.filter(|e| self.armed(v, e) && near(e.tile(), at, 18))
					.map(|e| self.worth([e]))
					.collect();
				let won = won(&list, close(&monks, 22));
				let theirs = list.iter().sum::<f64>() - won;
				if strong + won > theirs * 1.4 + 14.0 {
					self.strike(v, o, q, &rams, &men, &monks);
				} else if now > q.since + 30 {
					return self.turn(v, q, party, "too strong");
				}
				return true;
			}
			self.census(v, q);
			let (here, late): (Vec<&Unit>, Vec<&Unit>) =
				rams.iter().partition(|u| near(u.tile(), at, 11));
			let placed = self.berth(v, o, q, &here, b.footprint());
			self.march(o, now, &late, q.gate, 3, false);
			let stand = self.lookouts(v, o, q, &men);
			let rest = self.shadow(v, o, q, &stand);
			self.surround(v, o, q, b.footprint(), &rest, hunters(stand.len()));
			self.choir(v, o, q, &monks);
			// Of the blows struck before with fewer than eight swords and one and a half for each
			// of his within half a minute's walk, not one brought a kingdom; with more, all did
			// where the King was at home. A Monk counts for more than a sword.
			let list: Vec<f64> = q.watch.values().filter(|g| !g.monk).map(|g| g.worth).collect();
			let clerks = q.watch.values().filter(|g| g.monk).count();
			let won = won(&list, close(&monks, 16));
			let theirs = list.iter().sum::<f64>() - won
				+ 1.6 * clerks as f64
				+ if self.under(&q.house) { 8.0 } else { 0.0 };
			let need = (8.0 + 1.5 * theirs).max(20.0);
			let strong = self.worth(men.iter().copied().filter(|u| near(u.tile(), at, 32)));
			let waited = now - q.since;
			self.guests.sized.insert(q.seat, (need, now));
			// Whoever hides in the house shows; an empty one has no King.
			if b.visible && !b.state.flags.occupied() && waited > 6 {
				return self.turn(v, q, party, "nobody in");
			}
			// What was seen on the way may tell that he sleeps elsewhere.
			let odds = self.odds(q.seat, &q.house);
			let looked = q.posts.is_empty() || waited > 60;
			if looked && odds < 0.35 {
				return self.turn(v, q, party, "he sleeps elsewhere");
			}
			// Sixty swords bring a Castle down within a minute without any help, as a count of fifteen
			// fallen ones showed; rams only make it sooner. Two companies of twice the strength they
			// needed have gone home because two of six rams stood in a queue.
			let enough = match waited {
				_ if !q.house.castle => rams.len().min(2),
				0..25 => 6,
				25..40 => 4,
				40..55 => 2,
				_ if men.len() >= 60 => 0,
				_ => 2,
			};
			let set = placed >= enough && waited >= 10 || waited > 50 && !q.house.castle;
			let back = close(&men, 15) * 10 >= men.len() * 7;
			if b.visible && set && looked && back && strong >= need {
				eprintln!(
					"{now}s {placed} of {} rams at the wall of {who:?}, {strong:.0} against {theirs:.0}, Monks {} against {clerks}, odds {odds:.2}",
					rams.len(),
					monks.len(),
				);
				self.strike(v, o, q, &rams, &men, &monks);
			} else if waited > 110 || looked && waited > 16 && need > strong * 1.2 {
				let why = format!(
					"no blow ({strong:.0} of {need:.0}, {clerks} Monks, {placed} rams of {enough}, {} posts left, back {back}, seen {})",
					q.posts.len(),
					b.visible
				);
				return self.turn(v, q, party, &why);
			}
			return true;
		}
		self.storm(v, o, q, &rams, &men, &monks);
		true
	}

	/// A company walks in peace past everybody, and men who are told to walk on are cut down from
	/// behind: a realm that had just left our pact killed 102 of them that way and lost 14. So the
	/// moment somebody hostile is close, everybody near turns round and fights as one until he is
	/// gone. Whoever is much weaker and not yet reached goes home: then the answer is `false`.
	fn ambush(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		men: &[&Unit],
		monks: &[&Unit],
	) -> Option<bool> {
		let now = v.now;
		let (since, last, told) = q.brawl;
		let on = last > 0 && now < last + 8;
		// Somebody behind a wall or on the other shore must not hold us for ever.
		if men.is_empty() || on && now > since + 150 {
			return None;
		}
		let reach = if on { 14 } else { 9 };
		let (mut low, mut high) = (men[0].tile(), men[0].tile());
		for t in men.iter().map(|u| u.tile()) {
			low = TileCoord::new(low.x.min(t.x), low.y.min(t.y));
			high = TileCoord::new(high.x.max(t.x), high.y.max(t.y));
		}
		let foes: Vec<Unit> = v
			.foes
			.iter()
			.filter(|e| {
				let t = e.tile();
				self.armed(v, e)
					&& e.kind() != U::King
					&& (low.x - reach..=high.x + reach).contains(&t.x)
					&& (low.y - reach..=high.y + reach).contains(&t.y)
					// The guards of a house we are at war with are met at the house.
					&& (q.quiet || !near(t, q.house.at, 22))
					&& men.iter().any(|u| near(u.tile(), t, reach))
			})
			.copied()
			.collect();
		if foes.len() < 3 {
			return None;
		}
		let n = foes.len() as i32;
		let (x, y) = foes.iter().fold((0, 0), |s, e| (s.0 + e.tile().x, s.1 + e.tile().y));
		let middle = TileCoord::new(x / n, y / n);
		let goal = foes
			.iter()
			.map(|e| e.tile())
			.min_by_key(|t| (distance_squared(*t, middle), *t))
			.unwrap_or(middle);
		let band: Vec<&Unit> = men.iter().filter(|u| near(u.tile(), goal, 34)).copied().collect();
		let (strong, theirs) = (self.worth(band.iter().copied()), self.worth(&foes));
		let contact = foes.iter().any(|e| band.iter().any(|u| near(u.tile(), e.tile(), 5)));
		if !on {
			q.brawl = (now, now, 0);
			eprintln!(
				"{now}s {} of {:?} in the way at {goal:?}, {strong:.0} against {theirs:.0}",
				foes.len(),
				foes[0].owner()
			);
			if !contact && strong < theirs * 0.6 {
				return Some(false);
			}
		}
		q.brawl.1 = now;
		q.until += 2;
		let units: Vec<EntityId> = band.iter().filter(|u| lurks(u)).map(|u| u.id()).collect();
		if !units.is_empty() {
			let order = Order::SetStance { units, stance: CombatStance::Aggressive };
			self.send(o, order, "at ease", NONE, 0);
		}
		self.preach(v, o, monks, &foes, 3);
		let sent = self.silence(o, &band, &foes, goal, 20);
		if now < told + 4 {
			return Some(true);
		}
		q.brawl.2 = now;
		let ids: BTreeSet<EntityId> = foes.iter().map(Unit::id).collect();
		let free: Vec<EntityId> = band
			.iter()
			.filter(|u| {
				!sent.contains(&u.id()) && u.state.attack_target.is_none_or(|t| !ids.contains(&t))
			})
			.map(|u| u.id())
			.collect();
		if !free.is_empty() {
			for id in &free {
				self.war.note(*id, goal, now);
			}
			let to = self.standable(v, goal);
			let order = Order::FormationMove {
				units: free,
				formation: Formation::Box,
				to,
				queued: false,
				attack_move: true,
			};
			self.send(o, order, "turn round", GOAL, key(to));
		}
		Some(true)
	}

	/// The men on all four sides of the house, so that everybody reaches the wall at once, and the
	/// hunters round the corner where the King will come out.
	fn surround(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		wall: TileRect,
		men: &[&Unit],
		hunters: usize,
	) {
		let at = q.house.at;
		let (hunters, rest) = men.split_at(hunters);
		if v.now >= q.lurk {
			q.lurk = v.now + 5;
			let mut posts = self.corner_men(v, wall);
			posts.truncate(hunters.len());
			let mut late = Vec::new();
			for u in hunters {
				match posts.iter().position(|t| *t == u.tile()) {
					Some(i) => {
						posts.remove(i);
					}
					None => late.push(*u),
				}
			}
			for to in posts {
				let next = (0..late.len())
					.min_by_key(|i| (distance_squared(late[*i].tile(), to), late[*i].id()));
				let Some(i) = next else { break };
				let unit = late.swap_remove(i).id();
				self.war.note(unit, to, v.now);
				self.send(o, Order::Move { unit, to }, "lurk", GOAL, key(to));
			}
		}
		for (i, side) in [(5, 0), (0, 5), (-5, 0), (0, -5)].into_iter().enumerate() {
			let group: Vec<&Unit> = rest.iter().skip(i).step_by(4).copied().collect();
			let post = self.standable(v, TileCoord::new(at.x + side.0, at.y + side.1));
			self.march(o, v.now, &group, post, 2, false);
		}
	}

	/// The tiles about the one where somebody who leaves the house steps out, the nearest first.
	/// The engine looks for a free one along the upper side from the left, then down both sides,
	/// then in the next round.
	fn corner_men(&self, v: &View<'_>, wall: TileRect) -> Vec<TileCoord> {
		let open = |t: TileCoord| !wall.contains(t) && v.w.passable(t) == Some(true);
		let mut door = None;
		for m in 1..=2 {
			for y in wall.min.y - m..wall.max.y + m {
				for x in wall.min.x - m..wall.max.x + m {
					let edge = y == wall.min.y - m || y + 1 == wall.max.y + m;
					let side = x == wall.min.x - m || x + 1 == wall.max.x + m;
					let t = TileCoord::new(x, y);
					if door.is_none() && (edge || side) && open(t) {
						door = Some(t);
					}
				}
			}
		}
		let Some(door) = door else { return Vec::new() };
		let mut posts = Vec::new();
		for dy in -2..=2_i32 {
			for dx in -2..=2_i32 {
				let t = TileCoord::new(door.x + dx, door.y + dy);
				let d = dx * dx + dy * dy;
				if d > 0 && d < 8 && open(t) && !self.banned(GOAL, key(t)) {
					posts.push((d, t));
				}
			}
		}
		posts.sort_unstable();
		posts.into_iter().map(|p| p.1).collect()
	}

	/// Each ram to a tile of its own beside the wall. Returns how many stand there.
	fn berth(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		rams: &[&Unit],
		wall: TileRect,
	) -> usize {
		let placed = rams.iter().filter(|u| touches(u, wall)).count();
		if placed == rams.len() || v.now < q.berth {
			return placed;
		}
		q.berth = v.now + 6;
		let mut open = Vec::new();
		for y in wall.min.y - 1..=wall.max.y {
			for x in wall.min.x - 1..=wall.max.x {
				let t = TileCoord::new(x, y);
				let corner = (x < wall.min.x || x == wall.max.x) && (y < wall.min.y || y == wall.max.y);
				if !wall.contains(t)
					&& !corner
					&& v.w.passable(t) == Some(true)
					&& !self.banned(GOAL, key(t))
					&& !rams.iter().any(|u| touches(u, wall) && near(u.tile(), t, 1))
				{
					open.push(t);
				}
			}
		}
		for u in rams.iter().filter(|u| !touches(u, wall)) {
			let Some(i) = (0..open.len()).min_by_key(|i| (distance_squared(open[*i], u.tile()), *i))
			else {
				break;
			};
			let to = open.swap_remove(i);
			open.retain(|t| !near(*t, to, 1));
			self.send(o, Order::Move { unit: u.id(), to }, "berth", GOAL, key(to));
		}
		placed
	}

	/// The pact ends.
	fn strike(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		rams: &[&Unit],
		men: &[&Unit],
		monks: &[&Unit],
	) {
		let now = v.now;
		if self.friend(v, q.house.who) {
			let order = Order::Diplomacy { player: q.house.who, stance: Stance::Enemy };
			self.send(o, order, "break", NONE, 0);
		}
		let (hunters, rest) = men.split_at(hunters(men.len()));
		let units: Vec<EntityId> = hunters.iter().map(|u| u.id()).collect();
		if !units.is_empty() {
			// They wait for one man and must not run after farmers.
			let order = Order::SetStance { units, stance: CombatStance::StandGround };
			self.send(o, order, "lie in wait", NONE, 0);
		}
		// Those who waited in vain at the last house strike at this one.
		let units: Vec<EntityId> = rest
			.iter()
			.filter(|u| lurks(u))
			.map(|u| u.id())
			.collect();
		if !units.is_empty() {
			let order = Order::SetStance { units, stance: CombatStance::Aggressive };
			self.send(o, order, "at ease", NONE, 0);
		}
		// All with the first blow: our Monks take his soldiers, two men each of his Monks, the others
		// go for the house.
		let guards = self.guards(v, q);
		self.preach(v, o, monks, &guards, 3);
		let gone = self.silence(o, rest, &guards, q.house.at, 19);
		let units: Vec<EntityId> =
			rams.iter().chain(rest).map(|u| u.id()).filter(|id| !gone.contains(id)).collect();
		self.send(o, Order::AttackSelection { units, target: q.seat }, "blow", NONE, 0);
		self.guests.betrayed.insert(q.house.who, now + 1200);
		self.guests.struck += 1;
		q.step = Step::Strike;
		q.quiet = false;
		q.since = now;
		q.told = now + 6;
		q.until = now + 170;
		q.force = self.worth(men.iter().chain(rams).copied());
	}

	fn storm(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		q: &mut Visit,
		rams: &[&Unit],
		men: &[&Unit],
		monks: &[&Unit],
	) {
		let now = v.now;
		let at = q.house.at;
		let lazy: Vec<EntityId> = rams
			.iter()
			.filter(|u| u.state.attack_target != Some(q.seat))
			.map(|u| u.id())
			.collect();
		if !lazy.is_empty() && now >= q.told {
			q.told = now + 6;
			self.send(o, Order::AttackSelection { units: lazy, target: q.seat }, "ram", NONE, 0);
		}
		let king = v
			.foes
			.iter()
			.filter(|u| u.kind() == U::King && u.owner() == q.house.who)
			.min_by_key(|u| distance_squared(u.tile(), at));
		let mut foes: Vec<&Unit> = v
			.foes
			.iter()
			.filter(|e| self.armed(v, e) && e.kind() != U::King && near(e.tile(), at, 14))
			.collect();
		// Whoever is about to change sides needs no blow, and the Monks get theirs first.
		let guards = self.guards(v, q);
		let idle = if guards.iter().any(|e| e.kind() != U::Monk) {
			self.preach(v, o, monks, &guards, 3)
		} else {
			let farmers: Vec<Unit> = v
				.foes
				.iter()
				.filter(|e| e.owner() == q.house.who && near(e.tile(), at, 16))
				.copied()
				.collect();
			self.preach(v, o, monks, &farmers, 3)
		};
		if self.due("flock", now, 4) {
			let post = toward(at, q.yard, 6);
			self.shepherd(v, o, idle, &guards, vec![(post, 99)]);
		}
		let gone = self.silence(o, men, &guards, at, 19);
		foes.retain(|e| e.kind() != U::Monk && !self.clergy.claims(e.id()));
		foes.sort_by_key(|e| (distance_squared(e.tile(), at), e.id()));
		// The trap stays shut until he is seen, or until an army comes.
		let mut free: Vec<&Unit> = men.iter().filter(|u| !gone.contains(&u.id())).copied().collect();
		if king.is_some() || foes.len() >= 10 {
			let units: Vec<EntityId> = men.iter().filter(|u| lurks(u)).map(|u| u.id()).collect();
			if !units.is_empty() {
				let order = Order::SetStance { units, stance: CombatStance::Aggressive };
				self.send(o, order, "at ease", NONE, 0);
			}
		} else {
			free.retain(|u| !lurks(u));
		}
		// The King first: with him falls the whole realm.
		if let Some(king) = king {
			// Once he is away nobody on foot catches him, and the house must not stand alone.
			let away = !near(king.tile(), at, 14);
			let (most, reach) = if away { (5, 4) } else { ((free.len() * 2).div_ceil(3).min(22), 15) };
			free.sort_by_key(|u| (distance_squared(u.tile(), king.tile()), u.id()));
			let n = free.iter().take(most).filter(|u| near(u.tile(), king.tile(), reach)).count();
			let units: Vec<EntityId> = free
				.drain(..n)
				.filter(|u| u.state.attack_target != Some(king.id()))
				.map(|u| u.id())
				.collect();
			if !units.is_empty() {
				let order = Order::AttackSelection { units, target: king.id() };
				self.send(o, order, "regicide", NONE, 0);
			}
		}
		// Then whoever carries arms near the house: a single one of them keeps us from it. Three of
		// us for each of them, everybody else at the wall.
		let mut load: BTreeMap<EntityId, usize> = foes.iter().map(|e| (e.id(), 0)).collect();
		let mut idle = Vec::new();
		for u in free {
			match u.state.attack_target.and_then(|t| load.get_mut(&t)) {
				Some(n) => *n += 1,
				None => idle.push(u),
			}
		}
		for e in foes.iter().take(20) {
			let lack = 3_usize.saturating_sub(load[&e.id()]);
			if lack == 0 || idle.is_empty() {
				continue;
			}
			idle.sort_by_key(|u| (distance_squared(u.tile(), e.tile()), u.id()));
			let units: Vec<EntityId> = idle.drain(..lack.min(idle.len())).map(|u| u.id()).collect();
			self.send(o, Order::AttackSelection { units, target: e.id() }, "ring", NONE, 0);
		}
		// The engine lets them hold their blows at a quarter of its health, and turns them on
		// defenders by itself; if it cannot be held for half a minute they pull it down.
		let units: Vec<EntityId> = idle
			.iter()
			.filter(|u| u.state.attack_target != Some(q.seat))
			.map(|u| u.id())
			.collect();
		if !units.is_empty() {
			self.send(o, Order::AttackSelection { units, target: q.seat }, "hew", NONE, 0);
		}
	}
}

/// So far from the house his soldiers count: half a minute's walk.
const RING: i32 = 32;

/// The rams without which nobody leaves, or strikes.
fn least(house: &Seat, rams: usize) -> usize {
	if house.castle { 6 } else { rams.min(2) }
}

/// How many of a company wait for the King.
fn hunters(men: usize) -> usize {
	(men / 3).min(12)
}

/// Whether he stands in the trap.
fn lurks(u: &Unit) -> bool {
	matches!(u.state.stance, CombatStance::StandGround | CombatStance::NoAttack)
}

/// What so many Monks of ours take away from him with the first blow: his best.
fn won(list: &[f64], monks: usize) -> f64 {
	let mut list = list.to_vec();
	list.sort_by(|a, b| b.total_cmp(a));
	0.9 * list.into_iter().take(monks).sum::<f64>()
}
