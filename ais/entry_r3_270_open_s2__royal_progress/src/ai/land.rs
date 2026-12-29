//! Work on the land: sites, fields, camps, crews, the hunt, and a roof over whoever is raided.
//! The offices in the Town Centers do most of it; this is only what they leave undone.
use super::{Ai, FOE, GOAL, KIND, NODE, NONE, Out, SITE, View, around, fort, gap, key, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord,
    Unit, UnitKind as U, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Land {
    /// What was placed in this decision.
    pub pending: Vec<(B, TileCoord)>,
    /// The next forest, mine and quarry that want a camp.
    spots: [Option<TileCoord>; 3],
    /// Miners who find a place at our camps.
    pub gold_room: usize,
    pub stone_room: usize,
    /// Wood within 24 tiles of home when it was last counted.
    pub wood: u32,
    /// Wild food in reach of home.
    pub wild: u32,
    /// Fish in reach of home: the Steward wants a Dock for them.
    pub shoal: bool,
    idle: BTreeMap<EntityId, u64>,
    chases: BTreeMap<EntityId, u32>,
    called: BTreeMap<EntityId, u64>,
    /// Crews on their way to a foundation, by its corner, and when they should have arrived.
    away: BTreeMap<u64, (Vec<EntityId>, u64, u64)>,
    /// Roofs we sent people under lately.
    filled: BTreeMap<EntityId, u64>,
    sheltering: BTreeMap<EntityId, u64>,
    progress: BTreeMap<EntityId, u16>,
    spans: usize,
    pub no_site: bool,
    /// The last look, a hundred tiles round every town, found no forest.
    pub treeless: bool,
}

fn working(v: &Unit) -> bool {
    matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
}

fn light(v: &Unit, load: u16) -> bool {
    v.state.carried.is_none_or(|c| c.amount as u16 <= load)
}

impl Ai {
    /// Places a building near a tile with the nearest hands, or puts its price aside.
    pub fn build(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        kind: B,
        at: TileCoord,
        reach: i32,
        hands: usize,
    ) -> bool {
        self.land.no_site = false;
        if self.banned(KIND, kind as u64) || !v.can(kind) {
            return false;
        }
        let cost = v.building_cost(kind);
        if !o.has(cost) {
            o.save(cost);
            return false;
        }
        let Some(origin) = self.site(v, kind, at, reach) else {
            *self.refusals.entry(format!("no site {kind:?}")).or_insert(0) += 1;
            self.ban(KIND, kind as u64, v.now + 10);
            self.land.no_site = true;
            return false;
        };
        let sides = beside(kind, origin);
        let mut crew: Vec<(i64, EntityId)> = v
            .v
            .iter()
            .filter(|u| !working(u) && !o.busy.contains(&u.id()))
            .map(|u| {
                let extra = if u.idle() {
                    0
                } else if u.state.task == UnitTask::Farming {
                    900
                } else {
                    100
                };
                (distance_squared(u.tile(), origin) + extra, u.id())
            })
            .collect();
        crew.sort_unstable();
        let builders: Vec<EntityId> = crew
            .into_iter()
            .take(40)
            .map(|c| c.1)
            .filter(|id| {
                v.w.unit(*id).is_some_and(|u| sides.iter().any(|t| v.walk(u.tile(), *t)))
            })
            .take(if v.count < 120 { hands + 8 } else { hands })
            .collect();
        // Among the nearest those with the shortest way, not the shortest line.
        let mut ways: Vec<(u32, EntityId)> = Vec::new();
        for (i, id) in builders.into_iter().enumerate() {
            let Some(u) = v.w.unit(id) else { continue };
            let side = sides.iter().copied().find(|t| v.walk(u.tile(), *t));
            let n = match side {
                Some(t) if v.count < 120 => self.steps(v, u.tile(), t) + 2 * i as u32,
                _ => i as u32,
            };
            ways.push((n, id));
        }
        ways.sort_unstable();
        ways.truncate(hands);
        let builders: Vec<EntityId> = ways.iter().map(|w| w.1).collect();
        if builders.is_empty() {
            return false;
        }
        let far = ways.last().map_or(0, |w| w.0);
        if v.count < 120 && far > 40 {
            // Nobody else is sent, and the foundation stands, until they have had their time.
            let until = v.now + 40 + u64::from(far.min(500)) * 3 / 2;
            self.land.away.insert(key(origin), (builders.clone(), until, v.now));
        }
        o.save(cost);
        self.land.pending.push((kind, origin));
        o.busy.extend(builders.iter().copied());
        // The foundation shows with the next decision; until then nobody asks again.
        self.ban(KIND, kind as u64, v.now + 1);
        self.send(o, Order::Build { builders, kind, origin }, "site", SITE, key(origin));
        true
    }

    /// The same with a crew that is already there.
    pub fn raise(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        kind: B,
        at: TileCoord,
        reach: i32,
        crew: &[Unit],
    ) {
        self.land.no_site = false;
        let Some(origin) = self.site(v, kind, at, reach) else {
            self.land.no_site = true;
            return;
        };
        if o.pay(v.building_cost(kind)) {
            let builders = crew.iter().map(Unit::id).collect();
            self.send(o, Order::Build { builders, kind, origin }, "site", SITE, key(origin));
        }
    }

    fn refused_sites(&self) -> Vec<TileCoord> {
        self.bans
            .keys()
            .filter(|(what, _)| *what == SITE)
            .map(|(_, k)| TileCoord::new((k >> 32) as i32, *k as u32 as i32))
            .collect()
    }

    /// The nearest free site a Villager can walk to. A ford can be walked but not built on.
    fn site(&mut self, v: &View<'_>, kind: B, at: TileCoord, r: i32) -> Option<TileCoord> {
        let layers = match kind {
            B::LumberCamp | B::MiningCamp => [(r, 0), (r + 2, 0), (r + 5, 0)],
            B::Farm => [(r, 0), (r + 1, 0), (r + 4, 0)],
            B::Dock => [(r, 0), (r + 8, 0), (r + 16, 0)],
            B::WatchTower => [(r, 1), (r + 4, 0), (r + 8, 0)],
            B::Castle => [(r, 1), (r + 10, 0), (r + 22, 0)],
            B::TownCenter => [(r, 1), (r + 6, 0), (r + 10, 0)],
            _ => [(r, 1), (r + 12, 0), (60, 0)],
        };
        let nearest =
            v.v.iter().min_by_key(|u| (distance_squared(u.tile(), at), u.id())).map(Unit::tile)?;
        // The way counts from the door of the town, not from whoever happens to be out there: a
        // single miner below the cliff made every place below it look close.
        let town = v.hold(at);
        let settled = kind != B::TownCenter && v.count < 120 && near(town, at, 45);
        let walker = if settled { doorstep(v, town) } else { nearest };
        let wet = |s: TileCoord| {
            kind != B::Dock
                && (0..kind.depth()).any(|y| {
                    (0..kind.side()).any(|x| v.w.known_water(TileCoord::new(s.x + x, s.y + y)))
                })
        };
        // Shelters keep a lane, or their own town walls them in.
        let roofs: Vec<TileCoord> = if matches!(kind, B::House | B::Barracks | B::Stable) {
            v.towns.iter().copied().filter(|t| near(*t, at, r + 16)).collect()
        } else {
            Vec::new()
        };
        let mut avoid = self.refused_sites();
        let any_way = !settled || kind == B::Dock;
        // The best place at the end of a long way, for what a town cannot do without.
        let mut remote: Option<(u32, TileCoord)> = None;
        // On a closed shelf the first places offered lie behind a cliff.
        let tries = if v.count < 14 || self.town.boxed { 24 } else { 10 };
        for (reach, space) in layers {
            for _ in 0..tries {
                let Some(site) = v.w.find_build_site(kind, at, reach, space, &avoid) else { break };
                let mid = TileCoord::new(site.x + kind.side() / 2, site.y + kind.depth() / 2);
                let tight = v.count > 24
                    && space > 0
                    && roofs.iter().any(|t| {
                        (t.x - mid.x).abs().max((t.y - mid.y).abs()) < 4 + kind.side() / 2
                    });
                if self.land.pending.iter().any(|(b, t)| {
                    site.x < t.x + b.side()
                        && t.x < site.x + kind.side()
                        && site.y < t.y + b.depth()
                        && t.y < site.y + kind.depth()
                }) {
                    avoid.push(site);
                    continue;
                }
                let door = beside(kind, site).into_iter().find(|t| v.walk(walker, *t));
                if !tight
                    && !wet(site)
                    && let Some(door) = door
                {
                    if any_way || self.straight(v, walker, door) {
                        return Some(site);
                    }
                    let n = self.steps(v, walker, door);
                    if n < 400 && remote.is_none_or(|b| n < b.0) {
                        remote = Some((n, site));
                    }
                    // The whole neighbourhood lies behind the same cliff.
                    for y in -4..=4 {
                        for x in -4..=4 {
                            avoid.push(TileCoord::new(site.x + x, site.y + y));
                        }
                    }
                    continue;
                }
                avoid.push(site);
                if !tight {
                    self.ban(SITE, key(site), v.now + 120);
                }
            }
        }
        // Fields and Mills far from home feed nobody; the rest is worth one long walk.
        remote.filter(|_| !matches!(kind, B::Farm | B::Mill | B::WatchTower)).map(|r| r.1)
    }

    /// One more field beside a Mill or Town Center with room, or a Mill when all are full.
    pub fn field(&mut self, v: &View<'_>, o: &mut Out<'_>) -> bool {
        let open = v.total(B::Farm) - v.done(B::Farm);
        if open >= 3 + v.count / 40 || v.done(B::Mill) == 0 {
            return false;
        }
        let plots: Vec<TileCoord> =
            v.b.iter().filter(|b| b.kind() == B::Farm).map(Building::center).collect();
        let grown = v.count >= 32;
        let mut drops: Vec<(usize, i64, TileCoord)> = v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .filter(|d| !self.banned(GOAL, key(*d)))
            .map(|d| {
                let hers = plots.iter().filter(|p| near(**p, d, 8)).count();
                let far = if !grown {
                    distance_squared(d, v.home)
                } else {
                    let hand = v
                        .v
                        .iter()
                        .filter(|u| !working(u) && !o.busy.contains(&u.id()))
                        .map(|u| {
                            let extra = if u.idle() {
                                0
                            } else if u.state.task == UnitTask::Farming {
                                400
                            } else {
                                64
                            };
                            distance_squared(d, u.tile()) + extra
                        })
                        .min();
                    hand.unwrap_or(10_000) + 10 * hers as i64
                };
                (if v.towns.len() > 1 { hers } else { usize::from(hers >= 8) * 8 }, far, d)
            })
            .filter(|(hers, _, _)| *hers < 8)
            .collect();
        drops.sort_unstable_by_key(|&(hers, far, d)| (if grown { 0 } else { hers }, far, d));
        if let Some((_, _, at)) = drops.first().copied() {
            let ok = self.build(v, o, B::Farm, at, 7, 1);
            if self.land.no_site {
                // No room here for a while: the next one beside another roof.
                self.ban(GOAL, key(at), v.now + 120);
                self.bans.remove(&(KIND, B::Farm as u64));
            }
            return ok;
        }
        let mills = v.total(B::Mill);
        // On broken ground every place near home is refused at first. A second Mill then costs the
        // wood of four Villagers' Houses: it waits until there are hands for its fields.
        if v.count < 20 && v.eco.stockpile().wood < 260 {
            return false;
        }
        if mills == v.done(B::Mill) && mills < (3 + plots.len() / 4).min(6 + 4 * v.towns.len()) {
            const RING: [(i32, i32); 8] =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let n = (v.now / 6) as usize;
            let d = RING[n / v.towns.len().max(1) % 8];
            let town = v.towns.get(n % v.towns.len().max(1)).copied().unwrap_or(v.home);
            self.build(v, o, B::Mill, TileCoord::new(town.x + d.0, town.y + d.1), 8, 1);
        }
        false
    }

    /// Counts what the land still gives. Seldom: it reads every node round the towns.
    pub fn survey(&mut self, v: &View<'_>) {
        if !self.due("survey", v.now, 16) {
            return;
        }
        let sum = |kind: R, reach: i32| -> u32 {
            let nodes = v.w.resources_in(Some(kind), around(v.home, reach));
            nodes
                .iter()
                .filter(|n| kind == R::Wood || !v.w.known_water(n.tile))
                .map(|n| u32::from(n.remaining))
                .sum()
        };
        self.land.shoal = !v.castle()
            && v.w
                .resources_in(Some(R::Food), around(v.home, 60))
                .iter()
                .any(|n| v.w.known_water(n.tile));
        self.land.wood = sum(R::Wood, 24);
        self.land.wild = if v.castle() { 0 } else { sum(R::Food, 16) };
        let mut mines = [BTreeSet::new(), BTreeSet::new()];
        for b in v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::MiningCamp | B::TownCenter))
        {
            for (i, kind) in [R::Gold, R::Stone].into_iter().enumerate() {
                let nodes = v.w.resources_in(Some(kind), around(b.center(), 8));
                let far = v.count < 120
                    && nodes.first().is_some_and(|n| {
                        let door = doorstep(v, b.center());
                        !self.direct(v, door, n.tile)
                    });
                if !far {
                    mines[i].extend(nodes.iter().map(|n| n.id));
                }
            }
        }
        self.land.gold_room = 5 * mines[0].len();
        self.land.stone_room = 5 * mines[1].len();
    }

    /// The best forest or mine without a camp, seen from any of our towns.
    fn patch(&mut self, v: &View<'_>, kind: R, reach: i32) -> Option<TileCoord> {
        let camp = if kind == R::Wood { B::LumberCamp } else { B::MiningCamp };
        let camps: Vec<TileCoord> =
            v.b.iter().filter(|b| b.kind() == camp).map(Building::center).collect();
        let (few, apart, plenty) = if kind == R::Wood { (4, 8, 3000) } else { (1, 8, 1600) };
        let mut cells: BTreeMap<(i32, i32), (u32, u32, i64, TileCoord)> = BTreeMap::new();
        let mut towns = v.towns.clone();
        if towns.is_empty() {
            towns.push(v.home);
        }
        // Five towns a time; a large realm looks from other ones each time.
        let turn = (v.now / 16) as usize % towns.len();
        towns.rotate_left(turn);
        for town in towns.iter().take(5) {
            for n in v.w.resources_in(Some(kind), around(*town, reach)) {
                if self.strikes.get(&(NODE, n.id)).is_some_and(|s| *s >= 3) {
                    continue;
                }
                let away = distance_squared(*town, n.tile);
                let cell = cells
                    .entry((n.tile.x.div_euclid(7), n.tile.y.div_euclid(7)))
                    .or_insert((0, 0, away, n.tile));
                cell.0 += 1;
                cell.1 += u32::from(n.remaining);
                if (away, n.tile) < (cell.2, cell.3) {
                    (cell.2, cell.3) = (away, n.tile);
                }
            }
        }
        let mut spots: Vec<(i64, TileCoord)> = cells
            .into_values()
            .filter(|(n, _, _, at)| {
                *n >= few
                    && !camps.iter().any(|c| near(*c, *at, apart))
                    && !self.known.values().any(|k| near(k.at(), *at, 22))
                    && !self.banned(GOAL, key(*at))
                    && self.losses.iter().filter(|(_, l)| near(*l, *at, 14)).count() < 3
            })
            .map(|(_, left, away, at)| (away - i64::from(left.min(plenty)) / 10, at))
            .collect();
        spots.sort_unstable();
        // The nearest one whose way is as short as it looks, or else the shortest way of all.
        let mut best: Option<(u32, TileCoord)> = None;
        for (_, at) in spots.into_iter().filter(|s| v.approach(s.1)).take(6) {
            let town = v.hold(at);
            let door = doorstep(v, town);
            if v.count >= 120 || self.direct(v, door, at) {
                return Some(at);
            }
            let there = self.standable(v, at);
            let n = self.steps(v, door, there);
            if best.is_none_or(|b| n < b.0) {
                best = Some((n, at));
            }
        }
        best.filter(|b| b.0 < 130).map(|b| b.1)
    }

    /// Camps follow the hands and the income: the next one is paid before Houses when little
    /// comes in.
    pub fn camps(&mut self, v: &View<'_>, o: &mut Out<'_>, kind: R) {
        let wood = kind == R::Wood;
        let (camp, name, slot, far) = match kind {
            R::Wood => (B::LumberCamp, "grove", 0, "far wood"),
            R::Stone => (B::MiningCamp, "quarry", 2, "far stone"),
            _ => (B::MiningCamp, "lode", 1, "far gold"),
        };
        let n = v.count;
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let (total, open) = (v.total(camp), v.total(camp) - v.done(camp));
        let grown = n >= 100;
        let enough = match kind {
            R::Wood => {
                n < 13
                    || s.wood > if grown { 1200 } else { 350 }
                    || r[1] as usize >= n * if grown { 7 } else { 5 }
                    || total * 12 > n + 12
            }
            R::Stone => self.land.stone_room >= 5 + n / 9 || s.stone > 1200,
            _ => {
                n < 34
                    || s.gold > 1200
                    || r[2] as usize > n * 6
                    || self.land.gold_room > 10 + n / 3
                    || total >= (n / 13).clamp(3, 24)
            }
        };
        if enough || open > n / 60 {
            return;
        }
        let have = match kind {
            R::Wood => s.wood,
            R::Stone => 0,
            _ => s.gold,
        };
        if self.due(name, v.now, if n < 40 { 6 } else { 14 }) {
            let mut at = self.patch(v, kind, if wood && self.land.wood < 700 { 60 } else { 46 });
            if at.is_none() && have < 200 && self.due(far, v.now, 60) {
                at = self.patch(v, kind, if kind == R::Stone { 70 } else { 100 });
                if wood {
                    self.land.treeless = at.is_none();
                }
            }
            if wood {
                self.land.treeless &= at.is_none();
            }
            self.land.spots[slot] = at;
        }
        if let Some(at) = self.land.spots[slot] {
            let ok = self.build(v, o, camp, at, 5, 4);
            if self.land.no_site {
                self.ban(GOAL, key(at), v.now + 300);
            }
            if ok || self.land.no_site {
                self.land.spots[slot] = None;
            }
        }
    }

    /// Crews on a long way have no other work until their building stands.
    pub fn on_the_road(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        self.land.away.retain(|corner, (_, until, since)| {
            *until > v.now
                && (v.now < *since + 6
                    || v.b.iter().any(|b| !b.complete() && key(b.footprint().min) == *corner))
        });
        o.busy.extend(self.land.away.values().flat_map(|a| a.0.iter().copied()));
    }

    /// Somebody goes back to every foundation that made no progress for a while. One that nobody
    /// moves for long is given back.
    pub fn finish(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("finish", v.now, 12) {
            return;
        }
        let old = std::mem::take(&mut self.land.progress);
        for b in v.b.iter().filter(|b| !b.complete() && b.kind() != B::FishTrap) {
            let at = b.state.progress_permille;
            self.land.progress.insert(b.id(), at);
            if old.get(&b.id()) != Some(&at) {
                continue;
            }
            // Its crew is still on the road. Whoever stands about on the way is sent on.
            if let Some((crew, _, _)) = self.land.away.get(&key(b.footprint().min)) {
                let alive: Vec<Unit> =
                    v.v.iter().filter(|u| crew.contains(&u.id())).copied().collect();
                if !alive.is_empty() {
                    let builders: Vec<EntityId> = alive
                        .iter()
                        .filter(|u| u.idle() || u.state.gathering.is_some())
                        .map(Unit::id)
                        .collect();
                    o.busy.extend(alive.iter().map(Unit::id));
                    if !builders.is_empty() {
                        let order = Order::Construct { builders, building: b.id() };
                        self.send(o, order, "walk on", NONE, 0);
                    }
                    continue;
                }
            }
            let strikes = self.strikes.entry((NONE, u64::from(b.id().0))).or_insert(0);
            *strikes += 1;
            let great = matches!(b.kind(), B::TownCenter | B::Castle);
            if *strikes > if great { 16 } else { 7 } {
                self.ban(SITE, key(b.footprint().min), v.now + 900);
                self.send(o, Order::Delete { entities: vec![b.id()] }, "give back", NONE, 0);
                continue;
            }
            let hands = if great { 5 } else { 1 };
            let mut near_by: Vec<(i64, EntityId)> = v
                .v
                .iter()
                .filter(|u| !working(u) && !o.busy.contains(&u.id()))
                .map(|u| {
                    let farmer = if u.state.task == UnitTask::Farming { 900 } else { 0 };
                    (distance_squared(u.tile(), b.center()) + farmer, u.id())
                })
                .collect();
            near_by.sort_unstable();
            let builders: Vec<EntityId> = near_by.iter().take(hands).map(|x| x.1).collect();
            if !builders.is_empty() {
                o.busy.extend(builders.iter().copied());
                let order = Order::Construct { builders, building: b.id() };
                self.send(o, order, "construct", NONE, 0);
            }
        }
    }

    /// Whoever has a blade or an arrow close by runs under the nearest roof, and comes out when it
    /// is quiet. Every roof with a Villager under it shoots.
    pub fn shelter(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let foes: Vec<(TileCoord, i32)> = v
            .foes
            .iter()
            // Two scouts together are raiders too.
            .filter(|e| self.armed(v, e) || (e.kind() == U::Scout && self.losses.len() >= 2))
            .map(|e| (e.tile(), if self.of(e.kind()).ranged { 9 } else { 7 }))
            .filter(|(f, _)| v.b.iter().any(|b| near(b.center(), *f, 12)))
            .take(80)
            .collect();
        self.land.sheltering.retain(|_, until| *until > v.now);
        o.busy.extend(self.land.sheltering.keys().copied());
        let roofs: Vec<&Building> = v
            .b
            .iter()
            .filter(|b| b.complete() && fort(b.kind()) && b.garrison_capacity() > 0)
            .collect();
        if !foes.is_empty() {
            let mut room: Vec<usize> = roofs
                .iter()
                .map(|b| usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len()))
                .collect();
            let mut groups: BTreeMap<usize, Vec<EntityId>> = BTreeMap::new();
            for u in &v.v {
                let at = u.tile();
                if self.land.sheltering.contains_key(&u.id()) || o.busy.contains(&u.id()) {
                    continue;
                }
                let threats = foes.iter().filter(|(f, reach)| near(*f, at, *reach)).count();
                if threats == 0 {
                    continue;
                }
                let friends = v.men.iter().filter(|m| near(m.tile(), at, 9)).count();
                if friends > threats {
                    continue;
                }
                let roof = (0..roofs.len())
                    .filter(|i| {
                        room[*i] > 0
                            && near(roofs[*i].center(), at, 22)
                            && !self.banned(FOE, u64::from(roofs[*i].id().0))
                    })
                    .min_by_key(|i| (distance_squared(roofs[*i].center(), at), *i));
                self.land.sheltering.insert(u.id(), v.now + 8);
                o.busy.insert(u.id());
                if let Some(i) = roof {
                    room[i] -= 1;
                    groups.entry(i).or_default().push(u.id());
                } else {
                    let town = v.hold(at);
                    if !near(at, town, 9) {
                        let to = self.standable(v, toward(at, town, 12));
                        self.send(o, Order::Move { unit: u.id(), to }, "flee", GOAL, key(to));
                    }
                }
            }
            for (i, units) in groups {
                let building = roofs[i].id();
                let order = Order::GarrisonSelection { units, building };
                self.land.filled.insert(building, v.now + 90);
                self.send(o, order, "shelter", FOE, u64::from(building.0));
            }
        }
        // The Steward shelters people by his own reading of danger and lets them out himself.
        // Calling them out against him keeps everybody walking and nobody working.
        self.land.filled.retain(|_, until| *until > v.now);
        if self.due("come out", v.now, 4) {
            let all = self.due("come out all", v.now, 90);
            let ours: Vec<&Building> = roofs
                .into_iter()
                .filter(|b| all || self.land.filled.contains_key(&b.id()))
                .collect();
            for b in ours {
                if b.garrison().iter().any(|g| g.kind == U::Villager)
                    && !foes.iter().any(|(f, _)| near(*f, b.center(), 13))
                {
                    self.send(o, Order::BackToWork { building: b.id() }, "work", NONE, 0);
                }
            }
        }
    }

    /// Sheep and deer in the first quarter hour, and a volley at wolves.
    pub fn hunt(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.now > 2400 || self.town.boxed {
            return;
        }
        let animals = v.w.animals();
        let me = v.w.me();
        // --- Wolves and angry boars: whoever is near shoots together.
        let danger = animals.iter().find(|a| {
            a.hp > 0
                && matches!(a.kind, AnimalKind::Wolf | AnimalKind::Boar)
                && !self.banned(FOE, u64::from(a.id.0))
                && (a.target.is_some_and(|id| v.v.iter().any(|u| u.id() == id))
                    || (a.kind == AnimalKind::Wolf
                        && v.v.iter().any(|u| near(u.tile(), a.position.tile_floor(), 7))))
        });
        if let Some(a) = danger {
            let at = a.position.tile_floor();
            let mut party: Vec<(i64, EntityId, bool)> = v
                .v
                .iter()
                .filter(|u| near(u.tile(), at, 14) && !o.busy.contains(&u.id()))
                .map(|u| {
                    (distance_squared(u.tile(), at), u.id(), u.state.hunt_target == Some(a.id))
                })
                .collect();
            party.sort_unstable();
            party.truncate(8);
            o.busy.extend(party.iter().map(|p| p.1));
            let units: Vec<EntityId> = party.iter().filter(|p| !p.2).map(|p| p.1).collect();
            if !units.is_empty() {
                let order = Order::Hunt { units, animal: a.id };
                self.send(o, order, "volley", FOE, u64::from(a.id.0));
            }
        }
        // --- Our own sheep walk home by themselves.
        if v.age == Age::Dark && self.due("herd", v.now, 8) {
            for a in &animals {
                let at = a.position.tile_floor();
                if a.kind == AnimalKind::Sheep
                    && a.hp > 0
                    && a.owner == me
                    && !near(at, v.home, 6)
                    && !self.banned(FOE, u64::from(a.id.0))
                    && v.approach(at)
                {
                    let to = self.standable(v, toward(v.home, at, 3));
                    let order = Order::Move { unit: a.id, to };
                    self.send(o, order, "herd", FOE, u64::from(a.id.0));
                }
            }
        }
        // --- Shepherds and hunters.
        let hunters = v.v.iter().filter(|u| u.state.hunt_target.is_some()).count();
        self.land.called.retain(|_, until| *until > v.now);
        let called: BTreeSet<EntityId> = self.land.called.keys().copied().collect();
        let free = |u: &&Unit, busy: &BTreeSet<EntityId>| {
            u.state.hunt_target.is_none()
                && !busy.contains(&u.id())
                && !called.contains(&u.id())
                && light(u, 3)
                && !working(u)
                && u.state.task != UnitTask::Farming
                && near(u.tile(), v.home, 22)
        };
        let herd: Vec<_> = animals
            .iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                let mine = a.owner.is_none() || a.owner == me;
                a.food_remaining > 0
                    && ((a.kind == AnimalKind::Sheep && mine && near(at, v.home, 14))
                        || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, v.home, 18)))
                    && !self.banned(FOE, u64::from(a.id.0))
                    && v.approach(at)
            })
            .collect();
        let wanted = if v.count < 5 { 3 } else { 6 }.min(herd.len() * 5);
        if hunters < wanted {
            let mut hands: Vec<&Unit> = v
                .v
                .iter()
                .filter(|u| free(u, &o.busy) && u.state.gathering != Some(R::Wood))
                .collect();
            hands.sort_by_key(|u| (!u.idle(), distance_squared(u.tile(), v.home), u.id()));
            for u in hands.into_iter().take(wanted - hunters) {
                let best = herd.iter().min_by_key(|a| {
                    let alive = i64::from(a.hp > 0) * 60;
                    (distance_squared(a.position.tile_floor(), u.tile()) + alive, a.id)
                });
                let Some(a) = best else { break };
                o.busy.insert(u.id());
                // An animal nobody ever gets is accepted for ever: one call in six seconds for
                // each hand, and thirty for each animal.
                let n = self.land.chases.entry(a.id).or_insert(0);
                *n += 1;
                if *n > 30 {
                    self.ban(FOE, u64::from(a.id.0), v.now + 900);
                    continue;
                }
                self.land.called.insert(u.id(), v.now + 6);
                let order = Order::Hunt { units: vec![u.id()], animal: a.id };
                self.send(o, order, "hunt", FOE, u64::from(a.id.0));
            }
            return;
        }
        let quiet = self.home_hit == 0 || v.now > self.home_hit + 30;
        if v.count < 9 || hunters >= 6 || v.now > 1500 || !quiet || !self.due("deer", v.now, 5) {
            return;
        }
        let game = animals
            .iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                a.hp > 0
                    && a.food_remaining > 0
                    && (a.kind == AnimalKind::Deer || a.kind == AnimalKind::Boar && v.count >= 13)
                    && !self.banned(FOE, u64::from(a.id.0))
                    && near(at, v.home, 20)
                    && v.approach(at)
            })
            .min_by_key(|a| (distance_squared(a.position.tile_floor(), v.home), a.id));
        let Some(a) = game else { return };
        let boar = a.kind == AnimalKind::Boar;
        let size = if boar { 8 } else { 4 };
        let at = a.position.tile_floor();
        let mut party: Vec<(i64, EntityId)> = v
            .v
            .iter()
            .filter(|u| free(u, &o.busy) && u.state.hp >= 20)
            .map(|u| (gap(u.tile(), at) as i64, u.id()))
            .collect();
        party.sort_unstable();
        // A boar kills those who come one by one: only hands whose ways are alike.
        let group = if boar {
            party
                .windows(size)
                .min_by_key(|w| w[size - 1].0 - w[0].0)
                .filter(|w| w[size - 1].0 - w[0].0 <= 4)
        } else {
            party.get(..size)
        };
        if let Some(group) = group {
            let units: Vec<EntityId> = group.iter().map(|p| p.1).collect();
            o.busy.extend(units.iter().copied());
            self.send(o, Order::Hunt { units, animal: a.id }, "game", FOE, u64::from(a.id.0));
        }
    }

    /// The offices move busy hands only in need: a few unloaded ones go from a full crew to the
    /// short one, idle fields get a farmer, and whoever stands about long gets any work.
    pub fn crews(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let n = v.v.len();
        if n < 7 || !self.due("crews", v.now, 6) {
            return;
        }
        let s = v.eco.stockpile();
        let jobs = |r| v.v.iter().filter(|u| u.state.gathering == Some(r)).count();
        let (wood, gold, stone) = (jobs(R::Wood), jobs(R::Gold), jobs(R::Stone));
        // --- Fields without a farmer: 60 wood thrown away.
        if s.food < 600 {
            let farmers: Vec<TileCoord> = v
                .v
                .iter()
                .filter(|u| {
                    u.state.task == UnitTask::Farming
                        || (u.state.gathering == Some(R::Food)
                            && u.state.hunt_target.is_none()
                            && u.state.task != UnitTask::Gathering)
                })
                .map(Unit::tile)
                .collect();
            let fields = v.b.iter().filter(|b| b.kind() == B::Farm && b.complete());
            let empty = fields.clone().count().saturating_sub(farmers.len());
            let mut spare = wood.saturating_sub(if self.glut() { n / 20 } else { n / 4 });
            let lonely: Vec<(EntityId, TileCoord)> = fields
                .filter(|b| !self.banned(FOE, u64::from(b.id().0)))
                .map(|b| (b.id(), b.center()))
                .filter(|(_, at)| !farmers.iter().any(|f| near(*f, *at, 4)))
                .take(empty.min(if self.glut() { 12 } else { 4 }))
                .collect();
            for (farm, at) in lonely {
                let hand = v
                    .v
                    .iter()
                    .filter(|u| {
                        !o.busy.contains(&u.id())
                            && (u.idle() || spare > 0 && u.state.gathering == Some(R::Wood))
                            && light(u, 3)
                            && near(u.tile(), at, 30)
                    })
                    .min_by_key(|u| (!u.idle(), distance_squared(u.tile(), at), u.id()));
                let Some(u) = hand else { continue };
                spare = spare.saturating_sub(usize::from(!u.idle()));
                o.busy.insert(u.id());
                self.ban(FOE, u64::from(farm.0), v.now + 20);
                self.send(o, Order::Farm { unit: u.id(), farm }, "farm", FOE, u64::from(farm.0));
            }
        }
        // --- Wood, gold and stone by quota.
        let dark = v.age == Age::Dark;
        let room = self.land.gold_room.max(5);
        let timber = if self.glut() {
            n / 20
        } else if s.wood > 800 {
            n / 7
        } else if dark {
            n / 3
        } else if s.wood < 230 {
            n * 40 / 100
        } else {
            n * 30 / 100
        };
        let ore = if dark || s.gold > 1000 || v.done(B::MiningCamp) == 0 {
            0
        } else if s.gold > 500 {
            n / 10
        } else if v.castle() {
            (n * 23 / 100).min(room)
        } else {
            (n / 6).min(room)
        };
        let rock = self.masons_share(v) * n / 100;
        let (kind, short, camp, crowd) = if wood < timber && (s.wood < 200 || gold >= ore) {
            (R::Wood, timber - wood, B::LumberCamp, 2)
        } else if stone < rock.min(self.land.stone_room) && s.wood >= 60 {
            (R::Stone, rock - stone, B::MiningCamp, 5)
        } else if gold < ore {
            (R::Gold, ore - gold, B::MiningCamp, 5)
        } else {
            (R::Wood, 0, B::LumberCamp, 2)
        };
        if short > 0 {
            let crew: Vec<TileCoord> =
                v.v.iter().filter(|u| u.state.gathering == Some(kind)).map(Unit::tile).collect();
            let mut spots: Vec<(u64, TileCoord, i64)> = Vec::new();
            let posts: Vec<TileCoord> = v
                .b
                .iter()
                .filter(|b| b.complete() && (b.kind() == camp || b.kind() == B::TownCenter))
                .map(Building::center)
                .collect();
            for at in posts.iter().rev().take(14) {
                let mut nodes = v.w.resources_in(Some(kind), around(*at, 8));
                nodes.retain(|r| !self.banned(NODE, r.id));
                nodes.sort_by_key(|r| (distance_squared(*at, r.tile), r.id));
                let free = nodes.iter().take(20).filter(|r| {
                    crew.iter().filter(|c| near(**c, r.tile, 2)).count() < crowd
                        && v.approach(r.tile)
                });
                spots.extend(free.take(3).map(|r| (r.id, r.tile, distance_squared(*at, r.tile))));
            }
            for _ in 0..short.min(5) {
                let best = v
                    .v
                    .iter()
                    .filter(|u| {
                        !o.busy.contains(&u.id())
                            && u.state.hunt_target.is_none()
                            && light(u, 3)
                            && !working(u)
                            && u.state.task != UnitTask::Farming
                            && (u.idle()
                                || match u.state.gathering {
                                    Some(R::Gold) => kind != R::Gold && gold > ore + 1,
                                    Some(R::Wood) => kind != R::Wood && wood > timber + 1,
                                    Some(R::Food) => s.food > 350,
                                    Some(R::Stone) => kind != R::Stone && stone > rock + 1,
                                    _ => false,
                                })
                    })
                    .flat_map(|u| {
                        spots.iter().map(move |(id, at, d)| {
                            let idle = if u.idle() { 0 } else { 100 };
                            (distance_squared(u.tile(), *at) + 3 * d + idle, u.id(), *id)
                        })
                    })
                    .min();
                let Some((score, unit, resource)) = best else { break };
                // Idle hands may walk far: a distant camp beats standing at home.
                let idle = v.v.iter().any(|u| u.id() == unit && u.idle());
                if score > if idle { 20_000 } else { 2500 } {
                    break;
                }
                o.busy.insert(unit);
                spots.retain(|x| x.0 != resource || kind != R::Wood);
                self.send(o, Order::Gather { unit, resource }, "crew", NODE, resource);
            }
        }
        // --- Whoever stands about for long.
        let patience = if v.now < 120 { 0 } else { 8 };
        let mut waiting = Vec::new();
        for u in &v.v {
            if u.idle() {
                let since = *self.land.idle.entry(u.id()).or_insert(v.now);
                if v.now >= since + patience && !o.busy.contains(&u.id()) {
                    waiting.push(u);
                }
            } else {
                self.land.idle.remove(&u.id());
            }
        }
        let hands = if waiting.len() > 40 { 20 } else { 10 };
        if waiting.len() > hands {
            let shift = (v.now as usize / 2 * 11) % waiting.len();
            waiting.rotate_left(shift);
        }
        for (i, u) in waiting.into_iter().take(hands).enumerate() {
            let first = match i % 4 {
                0 if s.gold < 600 && !dark => R::Gold,
                1 if self.land.wild > 200 => R::Food,
                2 if self.land.stone_room > 0 && s.stone < 1300 => R::Stone,
                // No more foresters while the pile is high.
                _ if self.glut() && s.gold < 3000 && !dark => R::Gold,
                _ => R::Wood,
            };
            let from = u.tile();
            let node = [first, R::Wood, R::Gold].into_iter().find_map(|kind| {
                let mut nodes = v.w.resources_in(Some(kind), around(from, 24));
                if nodes.is_empty() {
                    nodes = v.w.resources_in(Some(kind), around(from, 60));
                }
                nodes.retain(|n| !self.banned(NODE, n.id) && !v.w.known_water(n.tile));
                if nodes.is_empty() {
                    // Nothing near: go where the camps stand.
                    for camp in v.b.iter().filter(|b| b.complete() && b.kind() == B::LumberCamp) {
                        nodes.extend(v.w.resources_in(Some(R::Wood), around(camp.center(), 8)));
                    }
                    nodes.retain(|n| !self.banned(NODE, n.id));
                }
                if nodes.len() > 24 {
                    nodes.select_nth_unstable_by_key(24, |n| (distance_squared(n.tile, from), n.id));
                    nodes.truncate(24);
                }
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes.into_iter().filter(|n| v.approach(n.tile)).nth(i / 4)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: u.id(), resource: node.id };
                self.send(o, order, "idle", NODE, node.id);
            }
        }
    }

    /// A town on a shelf or an islet lays the shortest bridge to ground nobody can walk to.
    pub fn bridge_out(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("bridge out", v.now, 14)
            || v.total(B::Bridge) >= 4
            || v.total(B::Bridge) > v.done(B::Bridge)
        {
            return;
        }
        let (w, h) = v.w.map_size();
        let from = v.v.first().map_or(v.home, Unit::tile);
        let mut spans: Vec<(i32, TileCoord, TileCoord)> = Vec::new();
        for i in 0..16 {
            let a = f64::from(i) * std::f64::consts::FRAC_PI_8;
            for dist in [24.0, 50.0, 80.0] {
                let goal = TileCoord::new(
                    (from.x + (a.cos() * dist) as i32).clamp(1, w - 2),
                    (from.y + (a.sin() * dist) as i32).clamp(1, h - 2),
                );
                if v.w.land_known(from) && v.w.land_reachable(from, goal) {
                    continue;
                }
                let Some(bank) = v.w.land_frontier(from, goal) else { continue };
                if let Some((p, q)) = v.w.find_bridge_site(bank, goal)
                    && !v.w.land_reachable(from, q)
                    && !self.banned(SITE, key(p))
                {
                    spans.push(((p.x - q.x).abs() + (p.y - q.y).abs(), p, q));
                }
            }
        }
        spans.sort_unstable();
        spans.dedup();
        eprintln!("{}s boxed in with {} Villagers, {} spans", v.now, v.count, spans.len());
        if spans.is_empty() {
            return;
        }
        let (_, p, q) = spans[self.land.spans % spans.len().min(8)];
        self.land.spans += 1;
        self.lay_bridge(v, o, p, q);
    }

    pub fn lay_bridge(&mut self, v: &View<'_>, o: &mut Out<'_>, from: TileCoord, to: TileCoord) {
        let mut hands: Vec<(i64, EntityId)> = v
            .v
            .iter()
            .filter(|u| !working(u) && !o.busy.contains(&u.id()) && v.walk(u.tile(), from))
            .map(|u| (distance_squared(u.tile(), from), u.id()))
            .collect();
        hands.sort_unstable();
        let builders: Vec<EntityId> = hands.iter().take(5).map(|x| x.1).collect();
        if !builders.is_empty() {
            o.busy.extend(builders.iter().copied());
            let order = Order::BuildBridge { builders, from, to };
            self.send(o, order, "bridge", SITE, key(from));
        }
    }
}

/// A tile beside a Town Center where somebody can stand.
pub fn doorstep(v: &View<'_>, town: TileCoord) -> TileCoord {
    for d in 3..=5 {
        for (x, y) in [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)] {
            let at = TileCoord::new(town.x + x * d, town.y + y * d);
            if v.w.land_known(at) {
                return at;
            }
        }
    }
    town
}

/// One tile on each side of a building: somebody must be able to stand there.
fn beside(kind: B, site: TileCoord) -> [TileCoord; 4] {
    [
        TileCoord::new(site.x - 1, site.y),
        TileCoord::new(site.x + kind.side(), site.y),
        TileCoord::new(site.x, site.y - 1),
        TileCoord::new(site.x, site.y + kind.depth()),
    ]
}
