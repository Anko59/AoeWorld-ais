//! Work on the land: sites, fields, camps, crews, the hunt, and a roof over whoever is raided.
//! The offices in the Town Centers do most of it; this is only what they leave undone.
//! (Learnt from Standing Orders r3_122; fields, camps and Houses are spread over all towns here.)
use super::{Ai, FOE, GOAL, KIND, NODE, NONE, Out, SITE, View, around, fort, gap, key, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord,
    Unit, UnitKind as U, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Land {
    /// The next forest, mine and quarry that want a camp.
    pub pending: Vec<(B, TileCoord)>,
    spots: [Option<TileCoord>; 3],
    /// Miners who find a place at our camps.
    pub gold_room: usize,
    pub stone_room: usize,
    /// Wood within 24 tiles of home when it was last counted.
    pub wood: u32,
    /// Wild food in reach of home.
    pub wild: u32,
    idle: BTreeMap<EntityId, u64>,
    chases: BTreeMap<EntityId, u32>,
    called: BTreeMap<EntityId, u64>,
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
        self.assign_site(v,o,kind,origin,hands)
    }

    fn assign_site(&mut self, v:&View<'_>, o:&mut Out<'_>, kind:B, origin:TileCoord, hands:usize) -> bool {
        let cost=v.building_cost(kind);
        let sides = beside(kind, origin);
        let mut crew: Vec<(i64, EntityId)> = v
            .v
            .iter()
            .filter(|u| !working(u) && !o.busy.contains(&u.id()))
            .map(|u| {
                let load = i64::from(u.state.carried.map_or(0,|c|c.amount));
                let extra = if u.idle() {
                    0
                } else if u.state.task == UnitTask::Farming {
                    900
                } else {
                    100
                };
                (distance_squared(u.tile(), origin) + extra + 12*load, u.id())
            })
            .collect();
        if crew.len()>40 { crew.select_nth_unstable(40); crew.truncate(40); }
        crew.sort_unstable();
        let builders: Vec<EntityId> = crew
            .into_iter()
            .take(40)
            .map(|c| c.1)
            .filter(|id| {
                v.w.unit(*id).is_some_and(|u| sides.iter().any(|t| v.walk(u.tile(), *t)))
            })
            .take(hands)
            .collect();
        if builders.is_empty() {
            return false;
        }
        o.save(cost);
        self.land.pending.push((kind, origin));
        // Preserve the work crew while in transit. Otherwise a walker
        // assigned to a distant foundation can be poached over and over.
        if v.count<=150 {
            for id in &builders {
                if let Some(u)=v.w.unit(*id) {
                    let travel=gap(u.tile(),origin) as u64;
                    self.labor.protect.insert(*id,v.now+(travel*2+10).min(68));
                    self.labor.sites.insert(*id,origin);
                }
            }
        }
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
    ) -> Option<TileCoord> {
        let origin = self.site(v, kind, at, reach)?;
        if !o.pay(v.building_cost(kind)) {return None;}
        self.land.pending.push((kind,origin));
        let builders = crew.iter().map(Unit::id).collect();
        self.send(o, Order::Build { builders, kind, origin }, "site", SITE, key(origin));
        Some(origin)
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
        let walker =
            v.v.iter().min_by_key(|u| (distance_squared(u.tile(), at), u.id())).map(Unit::tile)?;
        let wet = |s: TileCoord| {
            kind != B::Dock
                && (0..kind.depth())
                    .any(|y| (0..kind.side()).any(|x| v.w.known_water(TileCoord::new(s.x + x, s.y + y))))
        };
        // Shelters keep a lane, or their own town walls them in (r3_145).
        let roofs: Vec<TileCoord> = if matches!(kind, B::House | B::Barracks | B::Stable) {
            v.towns.iter().copied().filter(|t| near(*t, at, r + 16)).collect()
        } else {
            Vec::new()
        };
        let mut avoid = self.refused_sites();
        // On a closed shelf the first places offered lie behind a cliff.
        let tries = if v.count < 14 || self.town.boxed { 24 } else { 8 };
        let mut fallback = None;
        let mut tested = 0;
        for (reach, space) in layers {
            if tested>=4 {break;}
            for _ in 0..tries {
                let Some(site) = v.w.find_build_site(kind, at, reach, space, &avoid) else { break };
                let mid =
                    TileCoord::new(site.x + kind.side() / 2, site.y + kind.depth() / 2);
                let tight = v.count > 24
                    && space > 0
                    && roofs.iter().any(|t| {
                        (t.x - mid.x).abs().max((t.y - mid.y).abs()) < 4 + kind.side() / 2
                    });
                if self.land.pending.iter().any(|(b, t)| {
                    site.x < t.x + b.side() && t.x < site.x + kind.side()
                        && site.y < t.y + b.depth() && t.y < site.y + kind.depth()
                }) {
                    avoid.push(site);
                    continue;
                }
                if !tight
                    && !wet(site)
                    && beside(kind, site).iter().any(|t| v.walk(walker, *t))
                {
                    // A short trip on the map can run all the way
                    // around a lake. Check at most four alternatives
                    // while the first town still supplies every crew.
                    if v.towns.len()==1 && v.count < 42 && kind!=B::TownCenter &&
                         !near(mid,v.home,6) && v.w.land_known(v.home) {
                        let distance = gap(v.home,mid) as usize;
                        let route = v.w.land_route(v.home,mid).map_or(500,|p|p.len());
                        if route > 12 + distance*2 {
                            tested+=1;
                            if fallback.is_none_or(|old|(route,site)<old) {fallback=Some((route,site));}
                            if tested>=4 {break;}
                            avoid.push(site);
                            continue;
                        }
                    }
                    return Some(site);
                }
                avoid.push(site);
                if !tight {
                    self.ban(SITE, key(site), v.now + 120);
                }
            }
        }
        fallback.map(|(_,site)|site)
    }

    /// Find a field that will keep its farmer close to the granary.
    /// Compare real plots at up to three drop sites. On crowded ground
    /// the first opening around a nearby mill can be a very long haul.
    pub fn field(&mut self, v: &View<'_>, o: &mut Out<'_>) -> bool {
        let open = v.total(B::Farm) - v.done(B::Farm);
        if open >= 3 + v.count / 40 || v.done(B::Mill) == 0
            || self.banned(KIND,B::Farm as u64) || !v.can(B::Farm) {
            return false;
        }
        let cost=v.building_cost(B::Farm);
        if !o.has(cost) {
            o.save(cost);
            return false;
        }
        let plots:Vec<_>=v.b.iter().filter(|b|b.kind()==B::Farm).map(Building::center).collect();
        let hands:Vec<_>=v.v.iter().filter(|u|!working(u) && !o.busy.contains(&u.id()))
            .map(|u| (u.tile(),if u.idle(){0} else if u.state.task==UnitTask::Farming {650} else {85}))
            .collect();
        if hands.is_empty() {return false;}
        let travel=|at| hands.iter().map(|(p,load)|distance_squared(*p,at)+load).min().unwrap_or(10000);
        let mut drops=Vec::new();
        for b in v.b.iter().filter(|b|b.complete() && matches!(b.kind(),B::TownCenter|B::Mill)) {
            let at=b.center();
            if self.banned(super::PLOTS,key(at)) {continue;}
            let used=plots.iter().filter(|p|near(**p,at,8)).count();
            if used>=9 {continue;}
            let raid=self.losses.iter().any(|(_,p)|near(*p,at,13));
            let penalty=if raid {850} else {0};
            drops.push((travel(at)+penalty+16*used as i64, at, penalty, b.footprint()));
        }
        drops.sort_unstable_by_key(|x|(x.0,x.1));
        let offset=TileCoord::new(B::Farm.side()/2,B::Farm.depth()/2);
        let mut best=None;
        for (_,at,risk,r) in drops.into_iter().take(if v.count>180 {2} else {3}) {
            // find_build_site searches by top left corner, not centre.
            let aim=TileCoord::new(at.x-offset.x,at.y-offset.y);
            let Some(site)=self.site(v,B::Farm,aim,6) else {
                self.ban(super::PLOTS,key(at),v.now+90);
                continue;
            };
            let mid=TileCoord::new(site.x+offset.x,site.y+offset.y);
            let edge=TileCoord::new(mid.x.clamp(r.min.x-1,r.max.x),mid.y.clamp(r.min.y-1,r.max.y));
            let haul=distance_squared(mid,edge);
            let score=travel(mid)+risk+12*haul+if haul>36 {400} else {0};
            if best.is_none_or(|old|(score,site)<old) {best=Some((score,site));}
            if score<110 {break;}
        }
        if let Some((_,site))=best {
            return self.assign_site(v,o,B::Farm,site,1);
        }
        let mills = v.total(B::Mill);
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
        if !self.due("survey", v.now, if v.count>350 {32} else {16}) {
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
                mines[i].extend(nodes.iter().map(|n| n.id));
            }
        }
        self.land.gold_room = 5 * mines[0].len();
        self.land.stone_room = 5 * mines[1].len();
    }

    /// The best forest or mine without a camp, seen from any of our towns.
    fn patch(&self, v: &View<'_>, kind: R, reach: i32) -> Option<TileCoord> {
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
        spots.into_iter().take(20).map(|s| s.1).find(|at| v.approach(*at))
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
                    || (total * 12 > n + 12 && !(grown && s.wood < 210 && r[1] < n as u64 * 3))
            }
            R::Stone => self.land.stone_room >= 5 + n / 9 || s.stone > 1200,
            _ => {
                n < 34
                    || s.gold > 1200
                    || r[2] as usize > n * 6
                    || self.land.gold_room > 10 + n / 3
                    || (total >= (n / 13).clamp(3, 24) && (self.land.gold_room >= n/8 || s.gold > 200))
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
                self.strikes.remove(&(NONE, u64::from(b.id().0)));
                continue;
            }
            let strikes = self.strikes.entry((NONE, u64::from(b.id().0))).or_insert(0);
            *strikes += 1;
            let great = matches!(b.kind(), B::TownCenter | B::Castle);
            if *strikes > if great { 16 } else { 7 } {
                self.ban(SITE, key(b.footprint().min), v.now + 900);
                self.send(o, Order::Delete { entities: vec![b.id()] }, "give back", NONE, 0);
                continue;
            }
            if self.labor.sites.iter().any(|(id,p)| *p==b.footprint().min &&
                v.w.unit(*id).is_some_and(|u|u.state.moving && u.state.gathering.is_none())) {continue;}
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
            if near_by.len() > hands { near_by.select_nth_unstable(hands); near_by.truncate(hands); }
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
                if self.land.sheltering.contains_key(&u.id()) {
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
                self.send(o, order, "shelter", FOE, u64::from(building.0));
            }
        }
        if self.due("come out", v.now, if foes.is_empty() {12} else {6}) {
            for b in roofs {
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
        let wanted = if v.count < 5 { 3 } else if v.count < 18 {6} else {4}.min(herd.len() * 5);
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
                // An animal nobody ever gets is accepted for ever (r3_108): one call in six
                // seconds for each hand, and thirty for each animal.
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
        if v.count < 8 || hunters >= 4 || v.now > 1300 || (v.count>=19 && !v.castle() && !v.studying(aoe_sdk::Tech::CastleAge)) || !quiet || !self.due("deer", v.now, 5) {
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
                    && near(at, v.home, 17)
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
            if !boar { self.ban(FOE,u64::from(a.id.0),v.now+12); }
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
        self.harvest(v,o);
        // --- Wood, gold and stone by quota.
        let dark = v.age == Age::Dark;
        let room = self.land.gold_room.max(5);
        let timber = if s.wood>1500 { n/24 } else if s.wood > 800 {
            n / 7
        } else if dark {
            n / 3
        } else if s.wood < 230 {
            n * 34 / 100
        } else {
            n * 26 / 100
        };
        let ore = if dark || s.gold > 1000 || v.done(B::MiningCamp) == 0 {
            0
        } else if s.gold > 500 {
            n / 10
        } else if v.castle() {
            (n * if s.gold<170 {28} else {22} / 100).min(room)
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
                            && !self.labor.resting(u.id(),v.now)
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
                if score > 2500 && (score > 15000 || !v.w.unit(unit).is_some_and(|u|u.idle())) {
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
            if self.labor.resting(u.id(),v.now) {continue;}
            if u.idle() {
                let since = *self.land.idle.entry(u.id()).or_insert(v.now);
                if v.now >= since + patience && !o.busy.contains(&u.id()) {
                    waiting.push(u);
                }
            } else {
                self.land.idle.remove(&u.id());
            }
        }
        if waiting.len() > 10 {
            let shift = (v.now as usize / 2 * 11) % waiting.len();
            waiting.rotate_left(shift);
        }
        // Find jobs at distant camps for whole groups of displaced
        // workers. The last close tree may already be gone, while a
        // recently acquired province has staffed drop sites and timber.
        if waiting.len()>=4 && v.count>=55 {
            self.relocate(v,o,&waiting);
            waiting.retain(|u|!o.busy.contains(&u.id()));
        }
        for (i, u) in waiting.into_iter().take(if n>440 {5} else {10}).enumerate() {
            if n>180 { self.land.idle.insert(u.id(),v.now + 12); }
            let first = match i % 4 {
                0 if s.gold < 600 && !dark => R::Gold,
                1 if self.land.wild > 200 => R::Food,
                2 if self.land.stone_room > 0 && s.stone < 1300 => R::Stone,
                _ => R::Wood,
            };
            let from = u.tile();
            let node = [first, R::Wood, R::Gold].into_iter().find_map(|kind| {
                let mut nodes = v.w.resources_in(Some(kind), around(from, 24));
                if nodes.is_empty() {
                    nodes = v.w.resources_in(Some(kind), around(from, 60));
                }
                nodes.retain(|n| !self.banned(NODE, n.id) && !v.w.known_water(n.tile));
                if nodes.len() > 24 {
                    nodes.select_nth_unstable_by_key(24, |n| (distance_squared(n.tile, from), n.id));
                    nodes.truncate(24);
                }
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes.into_iter().take(24).filter(|n| v.approach(n.tile)).nth(i / 4)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: u.id(), resource: node.id };
                self.send(o, order, "idle", NODE, node.id);
            }
        }
    }

    fn relocate(&mut self,v:&View<'_>,o:&mut Out<'_>,idle:&[&Unit]) {
        if o.sent>51 {return;}
        let s=v.eco.stockpile();
        let turn=v.now as usize / 6;
        let mut jobs=Vec::new();
        let mut seen=BTreeSet::new();
        for (kind,camp) in [(R::Wood,B::LumberCamp),(R::Gold,B::MiningCamp),(R::Stone,B::MiningCamp)] {
            if kind==R::Stone && (s.stone>460 || s.wood<80) {continue;}
            if kind==R::Gold && s.gold>1500 {continue;}
            let camps:Vec<_>=v.b.iter().rev().filter(|b|b.complete() && b.kind()==camp).collect();
            let start=turn*7 % camps.len().max(1);
            for b in camps.iter().cycle().skip(start).take(camps.len().min(15)) {
                let p=b.center();
                if self.losses.iter().any(|(_,t)|near(*t,p,12)) {continue;}
                let mut nodes=v.w.resources_in(Some(kind),around(p,13));
                nodes.sort_unstable_by_key(|r|(distance_squared(r.tile,p),r.id));
                for r in nodes.into_iter().filter(|r|!self.banned(NODE,r.id)).take(5) {
                    if seen.insert(r.id) && v.approach(r.tile) {
                        let load=if kind==R::Wood {2} else {4};
                        jobs.push((kind,r.id,r.tile,8*distance_squared(p,r.tile),load));
                    }
                }
            }
        }
        let wood=if s.wood<135 {5} else if s.wood>=800 {1} else {3};
        for (i,u) in idle.iter().take(26).enumerate() {
            if o.sent>=68 || jobs.is_empty() {break;}
            let wanted=if i%7<wood {R::Wood} else if s.stone<210 && i%7==6 {R::Stone} else {R::Gold};
            let from=u.tile();
            let Some((cost,index))=jobs.iter().enumerate().map(|(index,(kind,_,p,haul,_))|{
                let penalty=if wanted==*kind {0} else {1700};
                (distance_squared(from,*p)+haul+penalty,index)
            }).min() else {break};
            if cost>32000 {continue;}
            let (_,resource,_,ref mut price,ref mut slots)=jobs[index];
            self.send(o,Order::Gather{unit:u.id(),resource},"migrate",NODE,resource);
            *price+=160;
            *slots-=1;
            if *slots==0 {jobs.swap_remove(index);}
            o.busy.insert(u.id());
            self.land.idle.insert(u.id(),v.now+18);
        }
    }

    /// A town on a shelf or an islet lays the shortest bridge to ground nobody can walk to.
    pub fn bridge_out(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        // Dark Age bridges are refused. Do not mark the only crossing
        // unusable for the following hour because of a missing age.
        if v.age==Age::Dark || !self.due("bridge out", v.now, 14)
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

/// One tile on each side of a building: somebody must be able to stand there.
fn beside(kind: B, site: TileCoord) -> [TileCoord; 4] {
    [
        TileCoord::new(site.x - 1, site.y),
        TileCoord::new(site.x + kind.side(), site.y),
        TileCoord::new(site.x, site.y - 1),
        TileCoord::new(site.x, site.y + kind.depth()),
    ]
}
