//! Where raiders come back, a tower rises, and a line of stone with a gate closes their way in.
//! Nothing is walled on suspicion: a place earns its wall with the second raid. The line starts at
//! a gate on the side the raiders came from, and its arms are worth their stone only if the way round them is long.
//! Geometry of the staggered arms after r3_159 (Town Relief), a gate lies east-west only.
use super::{key, near, toward, Ai, Out, View, SITE};
use aoe_sdk::{
	distance_squared, BuildingKind as B, EntityId, Order, TileCoord, TileRect, Unit, UnitTask,
	Visibility,
};
use std::collections::BTreeMap;

const ARM: i32 = 12;
/// Half the side of the map a line is tried on.
const HALF: i32 = 28;
const SIDE: i32 = 2 * HALF + 1;

#[derive(Clone, Copy)]
struct Line {
	gate: TileCoord,
	/// 0: the arms go on east and west. Otherwise one goes up and the other down.
	slope: i32,
	/// How far each arm runs before something else closes the way.
	arms: [i32; 2],
}

impl Line {
	fn at(self, i: i32) -> TileCoord {
		if self.slope == 0 {
			TileCoord::new(self.gate.x + i + if i > 0 { 3 } else { 0 }, self.gate.y)
		} else {
			let east = i * self.slope > 0;
			TileCoord::new(self.gate.x + if east { 3 } else { 0 }, self.gate.y + i)
		}
	}
}

struct Spot {
	at: TileCoord,
	/// Where the raiders were first seen, the mean of the waves.
	from: TileCoord,
	waves: u32,
	last: u64,
	rest: u64,
	line: Option<Line>,
}

#[derive(Default)]
pub struct Bulwark {
	spots: Vec<Spot>,
	pub tiles: usize,
	pub gates: usize,
	pub towers: usize,
}

impl Bulwark {
	pub fn describe(&self) -> String {
		let again = self.spots.iter().filter(|s| s.waves > 1).count();
		let lines = self.spots.iter().filter(|s| s.line.is_some()).count();
		format!(
			"spots {} again {again} lines {lines} gates {} tiles {} towers {}",
			self.spots.len(),
			self.gates,
			self.tiles,
			self.towers
		)
	}
}

fn shoots(kind: B) -> bool {
	matches!(kind, B::WatchTower | B::GuardTower | B::Keep | B::Castle)
}

impl Ai {
	/// Remember every place of ours that armed strangers come to, wave by wave.
	fn note_raids(&mut self, v: &View<'_>) {
		let posts: Vec<TileCoord> = v
			.b
			.iter()
			.filter(|b| {
				matches!(b.kind(), B::TownCenter | B::LumberCamp | B::MiningCamp | B::Mill | B::Castle)
			})
			.map(|b| b.center())
			.collect();
		let mut hit: BTreeMap<(i32, i32), (TileCoord, i64, i64, i64)> = BTreeMap::new();
		for e in v.foes.iter().filter(|e| e.is_military()).take(160) {
			let at = e.tile();
			let Some(post) = posts.iter().min_by_key(|p| (distance_squared(**p, at), **p)) else {
				return;
			};
			if near(*post, at, 15) {
				let h = hit.entry((post.x, post.y)).or_insert((*post, 0, 0, 0));
				h.1 += 1;
				h.2 += i64::from(at.x);
				h.3 += i64::from(at.y);
			}
		}
		for (post, n, x, y) in hit.into_values().filter(|h| h.1 >= 3) {
			let from = TileCoord::new((x / n) as i32, (y / n) as i32);
			if let Some(s) = self.bulwark.spots.iter_mut().find(|s| near(s.at, post, 11)) {
				if v.now > s.last + 80 {
					let w = s.waves.min(4) as i32;
					s.waves += 1;
					s.from = TileCoord::new(
						(s.from.x * w + from.x) / (w + 1),
						(s.from.y * w + from.y) / (w + 1),
					);
				}
				s.last = v.now;
			} else if self.bulwark.spots.len() < 24 {
				let spot = Spot { at: post, from, waves: 1, last: v.now, rest: 0, line: None };
				self.bulwark.spots.push(spot);
			}
		}
		let now = v.now;
		self.bulwark.spots.retain(|s| {
			posts.iter().any(|p| near(*p, s.at, 6)) && (s.waves > 1 || now < s.last + 900)
		});
	}

	pub fn raise_bulwarks(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		if self.due("raids", v.now, 5) {
			self.note_raids(v);
		}
		// An army and its bread come first: early walls have lost games.
		if !v.castle() || v.count < 75 || v.men.len() < 18 || o.sent > 60
			|| !self.due("bulwark", v.now, 7)
		{
			return;
		}
		let mut order: Vec<usize> = (0..self.bulwark.spots.len())
			.filter(|i| {
				let s = &self.bulwark.spots[*i];
				s.waves >= 2 && s.rest < v.now && v.now > s.last + 12
			})
			.collect();
		order.sort_by_key(|i| (std::cmp::Reverse(self.bulwark.spots[*i].waves), *i));
		for i in order.into_iter().take(3) {
			let (at, from, line) = {
				let s = &self.bulwark.spots[i];
				(s.at, s.from, s.line)
			};
			if v.foes.iter().any(|e| e.is_military() && near(e.tile(), at, 20)) {
				continue;
			}
			// Something that shoots stands behind every wall.
			let covered = v.b.iter().any(|b| {
				(shoots(b.kind()) || b.kind() == B::TownCenter) && near(b.center(), at, 11)
			});
			if !covered && v.can(B::WatchTower) {
				if o.has(v.building_cost(B::WatchTower))
					&& self.build(v, o, B::WatchTower, toward(at, from, 5), 6, 3)
				{
					self.bulwark.towers += 1;
				} else {
					self.bulwark.spots[i].rest = v.now + 25;
				}
				return;
			}
			let Some(line) = line else {
				let found = self.plan_line(v, at, from);
				self.bulwark.spots[i].line = found;
				self.bulwark.spots[i].rest = v.now + if found.is_some() { 0 } else { 240 };
				if let Some(l) = found {
					eprintln!("{}s wall {:?} arms {:?} slope {} for {at:?}", v.now, l.gate, l.arms, l.slope);
				}
				return;
			};
			if self.lay(v, o, i, line) {
				return;
			}
		}
	}

	/// What closes a way (above 0), what is free ground (0) and what stays an open hole (below 0).
	fn ground(&self, v: &View<'_>, at: TileCoord, reach: i32) -> BTreeMap<TileCoord, i32> {
		let area = TileRect::new(
			TileCoord::new((at.x - reach).max(0), (at.y - reach).max(0)),
			TileCoord::new(at.x + reach + 1, at.y + reach + 1),
		);
		let mut taken = BTreeMap::new();
		for node in v.w.resources_in(None, area) {
			taken.insert(node.tile, 2);
		}
		for b in v.b.iter().filter(|b| near(b.center(), at, reach + 4)) {
			let cost = if matches!(b.kind(), B::Farm | B::Road | B::Bridge | B::TownCenter) { -4 } else { 3 };
			let r = b.footprint();
			for y in r.min.y..r.max.y {
				for x in r.min.x..r.max.x {
					taken.insert(TileCoord::new(x, y), cost);
				}
			}
		}
		taken
	}

	fn cell(v: &View<'_>, taken: &BTreeMap<TileCoord, i32>, p: TileCoord) -> i32 {
		if let Some(c) = taken.get(&p) {
			return *c;
		}
		if v.w.visibility(p) == Visibility::Unexplored {
			return -5;
		}
		if v.w.passable(p) == Some(true) && !v.w.known_water(p) { 0 } else { 4 }
	}

	/// The line that costs the raiders the longest way round. Every candidate is tried on a small
	/// map of the ground: how far is it from their side to ours with the line, and without it?
	fn plan_line(&self, v: &View<'_>, at: TileCoord, from: TileCoord) -> Option<Line> {
		let taken = self.ground(v, at, HALF);
		let cells: Vec<i8> = (0..SIDE * SIDE)
			.map(|i| {
				let p = TileCoord::new(at.x - HALF + i % SIDE, at.y - HALF + i / SIDE);
				Self::cell(v, &taken, p) as i8
			})
			.collect();
		let index = |p: TileCoord| {
			let (x, y) = (p.x - at.x + HALF, p.y - at.y + HALF);
			((0..SIDE).contains(&x) && (0..SIDE).contains(&y)).then(|| (y * SIDE + x) as usize)
		};
		let value = |p: TileCoord| index(p).map_or(-5, |i| i32::from(cells[i]));
		// Raiders come from the edge of this map, on the side where they were seen.
		let far = toward(at, from, HALF - 4);
		let start = (0..9)
			.flat_map(|r| [(r, 0), (-r, 0), (0, r), (0, -r), (r, r), (-r, -r), (r, -r), (-r, r)])
			.map(|(x, y)| TileCoord::new(far.x + x, far.y + y))
			.find(|p| (-4..=0).contains(&value(*p)))
			.and_then(index)?;
		let mut wall = vec![false; cells.len()];
		let mut seen = vec![0u32; cells.len()];
		let mut round = 0;
		let mut way = |wall: &[bool]| -> i32 {
			round += 1;
			let mut ring = vec![start];
			seen[start] = round;
			let mut steps = 0;
			while !ring.is_empty() {
				let mut next = Vec::new();
				for c in ring {
					let (x, y) = (c as i32 % SIDE, c as i32 / SIDE);
					if (x - HALF).abs() <= 4 && (y - HALF).abs() <= 4 {
						return steps;
					}
					for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
						let (x, y) = (x + dx, y + dy);
						if !(0..SIDE).contains(&x) || !(0..SIDE).contains(&y) {
							continue;
						}
						let q = (y * SIDE + x) as usize;
						if seen[q] != round && cells[q] <= 0 && !wall[q] {
							seen[q] = round;
							next.push(q);
						}
					}
				}
				ring = next;
				steps += 1;
			}
			// No way round on this map.
			SIDE * 2
		};
		let open = way(&wall);
		if open >= SIDE * 2 {
			return None;
		}
		let (dx, dy) = (from.x - at.x, from.y - at.y);
		let mut best: Option<(i32, Line)> = None;
		for x in (at.x - 13..=at.x + 10).step_by(3) {
			for y in (at.y - 12..=at.y + 12).step_by(3) {
				let gate = TileCoord::new(x, y);
				let mid = TileCoord::new(x + 2, y);
				if !(30..=170).contains(&distance_squared(mid, at))
					|| (mid.x - at.x) * dx + (mid.y - at.y) * dy <= 0
					|| self.banned(SITE, key(gate))
					|| !(0..4).all(|j| value(TileCoord::new(x + j, y)) == 0)
					|| ![-1, 1].iter().all(|off| (1..=2).any(|j| value(TileCoord::new(x + j, y + off)) == 0))
				{
					continue;
				}
				let slopes: &[i32] = if dy.abs() >= dx.abs() { &[0] } else { &[-1, 1] };
				for &slope in slopes {
					for reach in [ARM / 2, ARM] {
						let line = Line { gate, slope, arms: [reach; 2] };
						let mut mine: Vec<usize> = (0..4).filter_map(|j| index(TileCoord::new(x + j, y))).collect();
						let mut tiles = 0;
						for j in (1..=reach).flat_map(|j| [-j, j]) {
							let p = line.at(j);
							if value(p) == 0
								&& let Some(q) = index(p)
							{
								mine.push(q);
								tiles += 1;
							}
						}
						for q in &mine {
							wall[*q] = true;
						}
						let detour = (way(&wall) - open).min(45);
						for q in &mine {
							wall[*q] = false;
						}
						let score = detour * 2 - tiles;
						if detour >= 9 && best.is_none_or(|(b, _)| score > b) {
							best = Some((score, line));
						}
					}
				}
			}
		}
		if let Some((score, _)) = best {
			eprintln!("{}s wall worth {score}, way {open}", v.now);
		}
		best.map(|(_, line)| line)
	}

	/// The next piece of a line: first the gate, then the arms from the gate outwards.
	fn lay(&mut self, v: &View<'_>, o: &mut Out<'_>, i: usize, line: Line) -> bool {
		let door = v.b.iter().find(|b| b.kind().is_gate() && b.footprint().min == line.gate);
		let mut hands: Vec<&Unit> = v
			.v
			.iter()
			.filter(|u| {
				near(u.tile(), line.gate, 26) && !o.busy.contains(&u.id())
					&& !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding)
			})
			.collect();
		hands.sort_by_key(|u| (u.state.task == UnitTask::Farming, distance_squared(u.tile(), line.gate), u.id()));
		let crew: Vec<EntityId> = hands.iter().take(3).map(|u| u.id()).collect();
		if crew.is_empty() {
			self.bulwark.spots[i].rest = v.now + 40;
			return false;
		}
		let Some(door) = door else {
			if self.banned(SITE, key(line.gate)) {
				// Refused: look for another place.
				self.bulwark.spots[i].line = None;
				self.bulwark.spots[i].rest = v.now + 60;
				return false;
			}
			let kind = [B::StoneGate, B::PalisadeGate].into_iter().find(|k| v.can(*k) && o.has(v.building_cost(*k)));
			let Some(kind) = kind else { return false };
			o.save(v.building_cost(kind));
			o.busy.extend(crew.iter().copied());
			self.ban(SITE, key(line.gate), v.now + 20);
			self.bulwark.gates += 1;
			self.send(o, Order::Build { builders: crew, kind, origin: line.gate }, "gate", SITE, key(line.gate));
			return true;
		};
		if !door.complete() {
			if v.now % 21 < 7 {
				let order = Order::Construct { builders: crew, building: door.id() };
				self.send(o, order, "gate", SITE, key(line.gate));
			}
			return false;
		}
		let open: Vec<_> = v
			.b
			.iter()
			.filter(|b| b.kind().is_wall() && !b.complete() && near(b.center(), line.gate, ARM + 6))
			.map(|b| b.id())
			.collect();
		if self.due("wall report", v.now, 60) {
			eprintln!("{}s line {:?} arms {:?} raw {} stone {} wood {}", v.now, line.gate, line.arms, open.len(), o.bank.stone, o.bank.wood);
		}
		if open.len() > 6 {
			let order = Order::Construct { builders: crew, building: open[0] };
			self.send(o, order, "wall", SITE, key(line.gate));
			return false;
		}
		let taken = self.ground(v, line.gate, ARM + 5);
		// Stone for the keep and the next town stays where it is.
		let stone = o.bank.stone.saturating_sub(if v.total(B::Castle) == 0 { 90 } else { 30 });
		let each = v.building_cost(B::StoneWall).stone.max(1);
		let (kind, most) = if v.can(B::StoneWall) && stone >= each * 3 {
			(B::StoneWall, (stone / each).min(8) as i32)
		} else if v.can(B::PalisadeWall) && o.bank.wood >= 170 {
			(B::PalisadeWall, 6)
		} else {
			return false;
		};
		for (side, sign) in [-1, 1].into_iter().enumerate() {
			let free = |j: i32| {
				let p = line.at(sign * j);
				Self::cell(v, &taken, p) == 0 && !self.banned(SITE, key(p))
			};
			let Some(first) = (1..=line.arms[side]).find(|j| free(*j)) else { continue };
			let mut last = first;
			while last < line.arms[side] && last - first + 1 < most && free(last + 1) {
				last += 1;
			}
			let (from, to) = (line.at(sign * first), line.at(sign * last));
			o.bank.stone = o.bank.stone.saturating_sub(if kind == B::StoneWall { each * (last - first + 1) as u32 } else { 0 });
			o.busy.extend(crew.iter().copied());
			// A line refused for one tile is tried again from the next one.
			self.ban(SITE, key(from), v.now + 45);
			self.bulwark.tiles += (last - first + 1) as usize;
			self.send(o, Order::BuildWall { builders: crew, kind, from, to }, "wall", SITE, key(from));
			return true;
		}
		self.bulwark.spots[i].rest = v.now + 45;
		false
	}
}
