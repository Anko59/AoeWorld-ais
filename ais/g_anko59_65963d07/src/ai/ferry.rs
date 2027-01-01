//! The ferry. Ground across the water belongs to whoever comes first, and a friend beyond the sea
//! is as much a friend as a neighbour. One Transport Ship looks at the coasts by itself; the others
//! carry settlers to ground nobody holds, heralds to friends whose homes nobody has seen, and whole
//! companies to their houses, in as many trips as it takes: in peace nobody stops a ship.
//!
//! The engine does the seamanship. `Load` brings a ship and its people together at the nearest
//! shore, `Unload` sails any distance and is refused where nobody can land. So here is only the
//! timetable: who waits at the quay, who is aboard, and where each ship goes next.
use super::{Ai, NONE, Out, SHIP, View, gap, near, toward};
use aoe_sdk::{
	BuildingKind as B, CommandResult, DiplomaticStance as Stance, EntityId, Order, PlayerId, TileCoord,
	Unit, UnitKind as U, Visibility, World, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The side of a square of the sea chart, in tiles.
const SQUARE: i32 = 4;
/// Water of fewer squares is a pond or a river: whoever wants to cross it takes the bridge.
const BROAD: usize = 260;
const FLEET: usize = 7;

/// The water our harbour lies at, as far as anybody of us has seen it.
#[derive(Default)]
struct Chart {
	wide: i32,
	high: i32,
	wet: Vec<bool>,
	next: Vec<bool>,
	open: VecDeque<(i32, i32)>,
	count: usize,
	/// Squares of the last complete chart, and when it was finished.
	size: usize,
	done: u64,
}

impl Chart {
	fn slot(&self, x: i32, y: i32) -> Option<usize> {
		(x >= 0 && y >= 0 && x < self.wide && y < self.high).then(|| (y * self.wide + x) as usize)
	}

	fn holds(&self, t: TileCoord) -> bool {
		self.slot(t.x.div_euclid(SQUARE), t.y.div_euclid(SQUARE))
			.is_some_and(|i| self.wet.get(i).copied().unwrap_or(false))
	}

	/// Begins a new chart at the water round a tile.
	fn begin(&mut self, w: &World, from: TileCoord) {
		let (x, y) = w.map_size();
		(self.wide, self.high) = (x / SQUARE, y / SQUARE);
		self.next = vec![false; (self.wide * self.high) as usize];
		self.open.clear();
		self.count = 0;
		let (cx, cy) = (from.x.div_euclid(SQUARE), from.y.div_euclid(SQUARE));
		for r in 0..=2_i32 {
			for dy in -r..=r {
				for dx in -r..=r {
					if dx.abs().max(dy.abs()) == r {
						self.enter(w, cx + dx, cy + dy);
					}
				}
			}
			if !self.open.is_empty() {
				break;
			}
		}
	}

	fn enter(&mut self, w: &World, x: i32, y: i32) {
		let Some(i) = self.slot(x, y) else { return };
		if self.next[i] {
			return;
		}
		let middle = TileCoord::new(x * SQUARE + SQUARE / 2, y * SQUARE + SQUARE / 2);
		if w.known_water(middle) {
			self.next[i] = true;
			self.count += 1;
			self.open.push_back((x, y));
		}
	}

	/// Follows the water a little further. True when the chart is complete.
	fn flood(&mut self, w: &World, steps: usize) -> bool {
		for _ in 0..steps {
			let Some((x, y)) = self.open.pop_front() else {
				self.wet = std::mem::take(&mut self.next);
				self.size = self.count;
				return true;
			};
			for (dx, dy) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
				self.enter(w, x + dx, y + dy);
			}
		}
		false
	}
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Task {
	Idle,
	Scout,
	Load,
	Sail,
	Home,
}

struct Ship {
	task: Task,
	since: u64,
	/// When it was last told what it does now.
	told: u64,
	tries: u32,
	/// Where it rests between two trips.
	berth: TileCoord,
	crew: BTreeSet<EntityId>,
	to: TileCoord,
	/// How many were aboard, and when that changed.
	cargo: usize,
	grown: u64,
}

impl Ship {
	fn turn(&mut self, task: Task, now: u64) {
		(self.task, self.since, self.told, self.tries) = (task, now, now, 0);
	}
}

/// People who want to be taken across, asked for again with every decision.
struct Call {
	folk: Vec<EntityId>,
	to: TileCoord,
}

/// Two men on their way to a friend nobody has visited.
struct Heralds {
	men: BTreeSet<EntityId>,
	shore: TileCoord,
	goal: TileCoord,
	until: u64,
	told: u64,
}

#[derive(Default)]
pub struct Ferry {
	chart: Chart,
	/// The Dock at the broadest water, and where it stands.
	port: Option<(EntityId, TileCoord)>,
	/// Docks at ponds, and until when that is believed.
	ponds: BTreeMap<EntityId, u64>,
	trial: Option<EntityId>,
	/// Dry ground beside the harbour where the people wait.
	quay: Option<TileCoord>,
	ships: BTreeMap<EntityId, Ship>,
	calls: Vec<Call>,
	/// Since when they have been waiting at the quay for a full ship.
	waiting: u64,
	/// Shores where no ship may land.
	bad: Vec<(TileCoord, u64)>,
	/// Seconds a ship has looked round.
	scouted: u64,
	/// Some of our people live beyond the water.
	pub split: bool,
	heralds: Option<Heralds>,
	called: BTreeMap<PlayerId, u64>,
	/// When each Villager was last sent to the quay.
	walks: BTreeMap<EntityId, u64>,
	/// Ships we want.
	want: usize,
	pub trips: u32,
	pub carried: u32,
}

impl Ferry {
	/// Whether there is a harbour at a sea, and a chart of it.
	pub fn open(&self) -> bool {
		self.port.is_some() && self.chart.size >= BROAD && self.quay.is_some()
	}

	/// Whether there is anything to tell.
	pub fn known(&self) -> bool {
		self.port.is_some()
	}

	pub fn quay(&self) -> Option<TileCoord> {
		self.quay
	}

	pub fn aboard(&self, id: EntityId) -> bool {
		self.ships
			.values()
			.any(|s| matches!(s.task, Task::Load | Task::Sail) && s.crew.contains(&id))
	}

	/// Booked and out of sight: whoever still walks to the ship is on our lists.
	pub fn sails(&self, w: &World, id: EntityId) -> bool {
		self.aboard(id) && w.unit(id).is_none()
	}

	/// Takes these people to that shore, as soon as there are ships. Has to be asked again with every
	/// decision; whoever is aboard already is carried anyway.
	pub fn call(&mut self, folk: Vec<EntityId>, to: TileCoord) {
		if !folk.is_empty() {
			self.calls.push(Call { folk, to });
		}
	}

	pub fn refused(&mut self, ship: u64, name: &str, r: CommandResult, now: u64) {
		let found = self.ships.iter_mut().find(|s| u64::from(s.0.0) == ship);
		let Some((_, s)) = found else { return };
		s.tries += 1;
		if name == "land" {
			eprintln!("{now}s nobody lands at {:?}: {r:?}", s.to);
			self.bad.push((s.to, now + 900));
		}
	}

	pub fn describe(&self) -> String {
		let now: Vec<String> =
			self.ships.values().map(|s| format!("{:?} {}", s.task, s.crew.len())).collect();
		format!(
			"sea {} port {:?} quay {:?} trips {} carried {} split {} {now:?}",
			self.chart.size,
			self.port.map(|p| p.1),
			self.quay,
			self.trips,
			self.carried,
			self.split
		)
	}
}

impl Ai {
	/// A dry tile by our sea from where one can walk to that place, the nearest first. With `blind`
	/// the ground between them may be unknown.
	pub fn shore(&self, v: &View<'_>, at: TileCoord, reach: i32, blind: bool) -> Option<TileCoord> {
		const SIDES: [(i32, i32); 8] =
			[(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (-1, -1), (1, -1)];
		let chart = &self.ferry.chart;
		let mut list: Vec<(i64, TileCoord)> = Vec::new();
		for y in at.y - reach..=at.y + reach {
			for x in at.x - reach..=at.x + reach {
				let t = TileCoord::new(x, y);
				if !chart.holds(t) || !v.w.known_water(t) {
					continue;
				}
				let round = SIDES.map(|(dx, dy)| TileCoord::new(x + dx, y + dy));
				// A ship needs water about it, not a ditch.
				if round.iter().filter(|n| v.w.known_water(**n)).count() < 4 {
					continue;
				}
				for n in round {
					if v.w.passable(n) == Some(true) && !v.w.known_water(n) {
						list.push((distance_squared(n, at), n));
					}
				}
			}
		}
		list.sort_unstable();
		list.dedup();
		let mut tried: Vec<TileCoord> = Vec::new();
		for (_, t) in list {
			if tried.iter().any(|q| near(*q, t, 4))
				|| self.ferry.bad.iter().any(|(b, _)| near(*b, t, 2))
			{
				continue;
			}
			if v.reach(t, at) || blind && !v.w.land_known(at) {
				return Some(t);
			}
			tried.push(t);
			if tried.len() >= 12 {
				break;
			}
		}
		None
	}

	/// The Dock at the broadest water, a chart of that water, and the quay.
	fn harbour(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let now = v.now;
		let docks: Vec<(EntityId, TileCoord)> = v
			.b
			.iter()
			.filter(|b| b.kind() == B::Dock && b.complete())
			.map(|b| (b.id(), b.center()))
			.collect();
		let f = &mut self.ferry;
		f.ponds.retain(|_, until| *until > now);
		f.bad.retain(|(_, until)| *until > now);
		if f.port.is_some_and(|p| !docks.iter().any(|d| d.0 == p.0)) {
			(f.port, f.quay, f.trial) = (None, None, None);
		}
		if f.trial.is_none() {
			let next = match f.port {
				// The same water again: more of it has been seen since.
				Some(p) if now > f.chart.done + 50 => Some(p),
				Some(_) => None,
				None => docks.iter().find(|d| !f.ponds.contains_key(&d.0)).copied(),
			};
			if let Some((id, at)) = next {
				f.trial = Some(id);
				f.chart.begin(v.w, at);
			}
		}
		if let Some(id) = f.trial
			&& f.chart.flood(v.w, 700)
		{
			f.trial = None;
			f.chart.done = now;
			let at = docks.iter().find(|d| d.0 == id).map(|d| d.1);
			if f.chart.size < BROAD {
				f.ponds.insert(id, now + 400);
				f.port = f.port.filter(|p| p.0 != id);
			} else if let Some(at) = at {
				f.port = Some((id, at));
			}
		}
		let ponds = docks.iter().all(|d| f.ponds.contains_key(&d.0));
		if let Some((_, at)) = self.ferry.port {
			if self.ferry.quay.is_none() || self.due("quay", now, 90) {
				let quay = self.shore(v, at, 14, false).filter(|t| v.reach(v.home, *t));
				self.ferry.quay = quay.or(self.ferry.quay);
			}
		} else if ponds
			// A coast without a Dock: one is built for the sake of the crossing.
			&& v.total(B::Dock) == v.done(B::Dock)
			&& v.can(B::Dock)
			&& v.count >= 90
			&& self.crowded(now)
			&& self.due("new harbour", now, 60)
			&& let Some(at) = self.coastline(v)
		{
			eprintln!("{now}s a harbour at {at:?}");
			self.build(v, o, B::Dock, at, 9, 3);
		}
	}

	/// Whether we have run out of open ground, or of friends to visit on foot.
	fn crowded(&self, now: u64) -> bool {
		self.grab.full > 0 && now > self.grab.full + 45
			|| self.guests.lonely > 0 && now > self.guests.lonely + 90
	}

	/// The nearest broad water beside one of our towns.
	fn coastline(&self, v: &View<'_>) -> Option<TileCoord> {
		let mut best: Option<(i64, TileCoord)> = None;
		for town in v.towns.iter().take(24) {
			for y in -9..=9 {
				for x in -9..=9 {
					let t = TileCoord::new(town.x + x * 4, town.y + y * 4);
					let d = distance_squared(t, *town);
					// Rivers are narrow: here there is water a good way out on one side.
					let sea = |(dx, dy): (i32, i32)| {
						(1..=6).all(|i| {
							v.w.known_water(TileCoord::new(t.x + dx * i * 3, t.y + dy * i * 3))
						})
					};
					if best.is_none_or(|b| d < b.0)
						&& v.w.known_water(t)
						&& [(1, 0), (0, 1), (-1, 0), (0, -1)].into_iter().any(sea)
						&& !v.b.iter().any(|b| b.kind() == B::Dock && near(b.center(), t, 20))
						&& !self.covered(t, 18)
					{
						best = Some((d, t));
					}
				}
			}
		}
		best.map(|b| b.1)
	}

	/// The next ship is paid for before the town spends its wood.
	pub fn shipyard(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let Some((dock, _)) = self.ferry.port else { return };
		if self.ferry.ships.len() < self.ferry.want
			&& self.ferry.quay.is_some()
			&& let Some(b) = v.b.iter().find(|b| b.id() == dock)
			&& b.idle()
			&& v.options(B::Dock).contains(&U::TransportShip)
			&& v.eco.free_population() > 1
			&& o.pay(v.unit_cost(U::TransportShip))
		{
			let order = Order::Train { building: dock, kind: U::TransportShip };
			self.send(o, order, "ship", NONE, 0);
		}
	}

	/// Leads the ships. Everybody who asked for a crossing has done so before.
	pub fn run_ferry(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		let now = v.now;
		let calls = std::mem::take(&mut self.ferry.calls);
		if !v.castle() || v.count < 60 {
			return;
		}
		self.harbour(v, o);
		let fleet = v.w.my_units(Some(U::TransportShip));
		let here: BTreeSet<EntityId> = fleet.iter().map(Unit::id).collect();
		self.ferry.ships.retain(|id, _| here.contains(id));
		self.ferry.walks.retain(|_, at| now < *at + 30);
		if self.due("split", now, 20) {
			self.ferry.split = self.ferry.trips > 0
				&& (v.towns.iter().any(|t| !v.reach(v.home, *t))
					|| v.men.iter().chain(&v.v).any(|u| !v.reach(u.tile(), v.home)));
		}
		let (Some(_), Some(quay)) = (self.ferry.port, self.ferry.quay) else { return };
		for s in &fleet {
			self.ferry.ships.entry(s.id()).or_insert(Ship {
				task: Task::Idle,
				since: now,
				told: 0,
				tries: 0,
				berth: s.tile(),
				crew: BTreeSet::new(),
				to: quay,
				cargo: 0,
				grown: now,
			});
		}
		let booked: BTreeSet<EntityId> =
			self.ferry.ships.values().flat_map(|s| s.crew.iter().copied()).collect();
		// Who still waits, call by call.
		let mut queues: Vec<(TileCoord, Vec<Unit>)> = calls
			.iter()
			.map(|c| {
				let folk = c.folk.iter().filter(|id| !booked.contains(id));
				(c.to, folk.filter_map(|id| v.w.unit(*id)).filter(Unit::alive).collect())
			})
			.collect();
		let waiting: usize = queues.iter().map(|q| q.1.len()).sum();
		let seats = fleet.first().map_or(20, |s| usize::from(s.transport_capacity())).max(5);

		// --- To the quay.
		let place = self.standable(v, toward(quay, v.hold(quay), 4));
		let folk: Vec<Unit> = queues.iter().flat_map(|q| q.1.iter().copied()).collect();
		let (hands, men): (Vec<&Unit>, Vec<&Unit>) =
			folk.iter().partition(|u| u.kind() == U::Villager);
		self.march(o, now, &men, place, 7, false);
		for u in hands {
			let told = self.ferry.walks.get(&u.id()).is_some_and(|t| now < t + 14);
			if !near(u.tile(), place, 7) && !told {
				self.ferry.walks.insert(u.id(), now);
				self.send(o, Order::Move { unit: u.id(), to: place }, "to the quay", NONE, 0);
			}
		}

		let scouting = self.ferry.scouted < 700 && v.count >= 70;
		self.ferry.want =
			waiting.div_ceil(seats).min(FLEET).max(usize::from(scouting || waiting > 0));

		// --- The timetable.
		let mut ships = std::mem::take(&mut self.ferry.ships);
		for s in &fleet {
			let id = s.id();
			let Some(mut ship) = ships.remove(&id) else { continue };
			let explorer = ships.values().any(|o| o.task == Task::Scout);
			self.steer(v, o, s, &mut ship, &mut queues, (quay, place, seats), scouting && !explorer);
			ships.insert(id, ship);
		}
		self.ferry.ships = ships;
		if waiting == 0 {
			self.ferry.waiting = 0;
		} else if self.ferry.waiting == 0 {
			self.ferry.waiting = now;
		}
		// Nobody else gives orders to those who are being fetched.
		o.busy.extend(calls.iter().flat_map(|c| c.folk.iter().copied()));
	}

	/// The next step of one ship.
	#[allow(clippy::too_many_arguments)]
	fn steer(
		&mut self,
		v: &View<'_>,
		o: &mut Out<'_>,
		s: &Unit,
		ship: &mut Ship,
		queues: &mut [(TileCoord, Vec<Unit>)],
		(quay, place, seats): (TileCoord, TileCoord, usize),
		explore: bool,
	) {
		let now = v.now;
		let (id, at, cargo) = (s.id(), s.tile(), usize::from(s.cargo_count()));
		let number = u64::from(id.0);
		if cargo != ship.cargo {
			(ship.cargo, ship.grown) = (cargo, now);
		}
		let waiting = queues.iter().any(|q| !q.1.is_empty());
		let berth = Order::Move { unit: id, to: ship.berth };
		match ship.task {
			Task::Idle if cargo > 0 => {
				ship.to = quay;
				ship.turn(Task::Sail, now);
				self.send(o, Order::Unload { transport: id, to: quay }, "land", SHIP, number);
			}
			Task::Idle => {
				let late = self.ferry.waiting > 0 && now > self.ferry.waiting + 60;
				let next = queues.iter_mut().find(|q| {
					let ready = q.1.iter().filter(|u| near(u.tile(), place, 11)).count();
					ready > 0 && (ready >= seats.min(q.1.len()) || late)
				});
				if let Some((to, folk)) = next {
					// Whoever is still far away takes the next one.
					folk.sort_by_key(|u| (distance_squared(u.tile(), place), u.id()));
					let ready = folk.iter().filter(|u| near(u.tile(), place, 11)).count();
					let units: Vec<EntityId> =
						folk.drain(..ready.min(seats)).map(|u| u.id()).collect();
					ship.crew = units.iter().copied().collect();
					ship.to = *to;
					ship.turn(Task::Load, now);
					(ship.cargo, ship.grown) = (0, now);
					self.ferry.waiting = now;
					self.send(o, Order::Load { units, transport: id }, "load", SHIP, number);
				} else if explore && !waiting {
					ship.turn(Task::Scout, now);
					let order = Order::AutoScout { unit: id, enabled: true };
					self.send(o, order, "sea scout", NONE, 0);
				} else if !near(at, ship.berth, 6) && s.idle() && now > ship.told + 15 {
					ship.told = now;
					self.send(o, berth, "berth", NONE, 0);
				}
			}
			Task::Scout => {
				self.ferry.scouted += 2;
				let lost = now > ship.since + 20 && !s.state.auto_scout;
				if waiting || lost || self.ferry.scouted >= 700 {
					if lost {
						self.ferry.scouted += 200;
					}
					ship.turn(Task::Home, now);
					self.send(o, berth, "berth", NONE, 0);
				}
			}
			Task::Load => {
				let left: Vec<EntityId> = ship
					.crew
					.iter()
					.filter(|c| v.w.unit(**c).is_some_and(|u| u.alive()))
					.copied()
					.collect();
				let stuck = now > ship.grown + if cargo > 0 { 16 } else { 40 };
				if cargo > 0 && (left.is_empty() || cargo >= seats || stuck) {
					for c in &left {
						ship.crew.remove(c);
					}
					ship.turn(Task::Sail, now);
					let order = Order::Unload { transport: id, to: ship.to };
					self.send(o, order, "land", SHIP, number);
				} else if left.is_empty() {
					ship.crew.clear();
					ship.turn(Task::Idle, now);
				} else if stuck || ship.tries > 0 && now > ship.told + 6 {
					if ship.tries >= 4 {
						eprintln!("{now}s nobody boards the ship at {at:?}");
						ship.crew.clear();
						ship.turn(Task::Home, now);
						self.send(o, berth, "berth", NONE, 0);
					} else {
						(ship.told, ship.grown) = (now, now);
						ship.tries += 1;
						let order = Order::Load { units: left, transport: id };
						self.send(o, order, "load", SHIP, number);
					}
				}
			}
			Task::Sail => {
				let refused = self.ferry.bad.iter().any(|(b, _)| *b == ship.to);
				if cargo == 0 {
					if self.ferry.trips < 40 {
						eprintln!("{now}s {} landed at {:?}", ship.crew.len(), ship.to);
					}
					self.ferry.trips += 1;
					self.ferry.carried += ship.crew.len() as u32;
					ship.crew.clear();
					ship.turn(Task::Home, now);
					self.send(o, berth, "berth", NONE, 0);
				} else if refused || now > ship.since + 420 && ship.to != quay {
					// Another place on the same coast, or home with everybody.
					let next = self.shore(v, ship.to, 16, false).filter(|_| ship.tries < 6);
					ship.to = next.filter(|_| refused).unwrap_or(quay);
					(ship.told, ship.since) = (now, now);
					let order = Order::Unload { transport: id, to: ship.to };
					self.send(o, order, "land", SHIP, number);
				} else if s.idle() && now > ship.told + 8 {
					ship.told = now;
					ship.tries += 1;
					if ship.tries > 5 {
						self.ferry.bad.push((ship.to, now + 900));
					}
					let order = Order::Unload { transport: id, to: ship.to };
					self.send(o, order, "land", SHIP, number);
				}
			}
			Task::Home => {
				if near(at, ship.berth, 6) || s.idle() && now > ship.since + 60 {
					ship.turn(Task::Idle, now);
				} else if s.idle() && now > ship.told + 8 {
					ship.told = now;
					self.send(o, berth, "berth", NONE, 0);
				}
			}
		}
	}

	/// Two men cross the sea to a friend whose home nobody has seen: his Markets are on our trade map,
	/// and nearly all of them stand a dozen tiles from his first town.
	pub fn send_heralds(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
		let now = v.now;
		if let Some(mut h) = self.ferry.heralds.take() {
			let men: Vec<Unit> =
				h.men.iter().filter_map(|id| v.w.unit(*id)).filter(Unit::alive).collect();
			let afloat = h.men.iter().filter(|id| self.ferry.aboard(**id)).count();
			v.men.retain(|u| !h.men.contains(&u.id()));
			let (over, here): (Vec<&Unit>, Vec<&Unit>) =
				men.iter().partition(|u| v.w.land_reachable(h.shore, u.tile()));
			let seen = v.w.visibility(h.goal) != Visibility::Unexplored
				&& over.iter().any(|u| near(u.tile(), h.goal, 5));
			if men.len() + afloat == 0 || now > h.until || seen {
				eprintln!(
					"{now}s heralds at {:?}: {} left, seen {seen}, {} houses known",
					h.goal,
					men.len() + afloat,
					self.guests.homes()
				);
				return;
			}
			self.ferry.call(here.iter().map(|u| u.id()).collect(), h.shore);
			if !over.is_empty() && now >= h.told + 8 {
				h.told = now;
				for u in &over {
					let to = self.standable(v, h.goal);
					let to = if v.w.land_reachable(u.tile(), to) {
						to
					} else {
						v.w.land_frontier(u.tile(), h.goal).unwrap_or(to)
					};
					self.send(o, Order::Move { unit: u.id(), to }, "herald", NONE, 0);
				}
			}
			self.ferry.heralds = Some(h);
			return;
		}
		if !self.ferry.open() || now < 2100 || v.men.len() < 24 || !self.due("heralds", now, 20) {
			return;
		}
		let Some(d) = v.w.diplomacy() else { return };
		self.ferry.called.retain(|_, until| *until > now);
		let mut list: Vec<(i64, PlayerId, TileCoord)> = d
			.markets
			.iter()
			.filter(|m| {
				d.stance(m.player) == Stance::Ally
					&& !self.ferry.called.contains_key(&m.player)
					&& !self.conquered.contains(&m.player)
					&& !self.guests.knows(m.player)
					&& !v.w.known_water(m.tile)
					&& !v.reach(v.home, m.tile)
			})
			.map(|m| (gap(v.home, m.tile) as i64, m.player, m.tile))
			.collect();
		list.sort_unstable_by_key(|x| (x.0, x.1.0, x.2));
		for (_, who, goal) in list.into_iter().take(3) {
			let Some(shore) = self.shore(v, goal, 46, true) else {
				self.ferry.called.insert(who, now + 120);
				continue;
			};
			let quay = self.ferry.quay.unwrap_or(v.home);
			let mut men: Vec<&Unit> = v
				.men
				.iter()
				.filter(|u| {
					!self.of(u.kind()).siege
						&& !self.war.engaged(u.id())
						&& v.reach(v.home, u.tile())
				})
				.collect();
			men.sort_by_key(|u| {
				(!self.of(u.kind()).rider, distance_squared(u.tile(), quay), u.id())
			});
			let men: BTreeSet<EntityId> = men.into_iter().take(2).map(Unit::id).collect();
			if men.is_empty() {
				return;
			}
			eprintln!("{now}s heralds to {who:?} at {goal:?} by way of {shore:?}");
			self.ferry.called.insert(who, now + 900);
			v.men.retain(|u| !men.contains(&u.id()));
			self.ferry.heralds = Some(Heralds { men, shore, goal, until: now + 480, told: 0 });
			return;
		}
	}
}
