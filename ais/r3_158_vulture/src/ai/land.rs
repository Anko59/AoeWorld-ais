//! Work on the land: sites, fields, camps, the hunt, idle hands and a roof for the raided.
//! (Shortened from r3_122.)
use super::{Ai, FOE, GOAL, KIND, NODE, NONE, Out, SITE, View, around, fort, key, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord,
    Unit, UnitKind as U, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Land {
    /// Wood within 24 tiles of home when it was last counted.
    pub wood: u32,
    /// Wild food in reach of home.
    pub wild: u32,
    gold_room: usize,
    grove: Option<TileCoord>,
    lode: Option<TileCoord>,
    idle: BTreeMap<EntityId, u64>,
    chases: BTreeMap<EntityId, u32>,
    sheltering: BTreeMap<EntityId, u64>,
    progress: BTreeMap<EntityId, u16>,
    no_site: bool,
}

fn working(v: &Unit) -> bool {
    matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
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

impl Ai {
    /// Places a building near a tile, or puts its price aside.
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
        if !o.pay(cost) {
            o.save(cost);
            return false;
        }
        let Some(origin) = self.site(v, kind, at, reach) else {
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
            .take(30)
            .map(|c| c.1)
            .filter(|id| {
                v.w.unit(*id).is_some_and(|u| sides.iter().any(|t| v.walk(u.tile(), *t)))
            })
            .take(hands)
            .collect();
        if builders.is_empty() {
            return false;
        }
        o.busy.extend(builders.iter().copied());
        self.ban(KIND, kind as u64, v.now + 2);
        self.send(o, Order::Build { builders, kind, origin }, SITE, key(origin));
        true
    }

    /// The nearest free site a Villager can walk to.
    fn site(&mut self, v: &View<'_>, kind: B, at: TileCoord, r: i32) -> Option<TileCoord> {
        let layers = match kind {
            B::LumberCamp | B::MiningCamp => [(r, 0), (r + 2, 0), (r + 5, 0)],
            B::Farm => [(r, 0), (r + 1, 0), (r + 3, 0)],
            _ => [(r, 1), (r + 10, 0), (48, 0)],
        };
        let walker =
            v.v.iter().min_by_key(|u| (distance_squared(u.tile(), at), u.id())).map(Unit::tile)?;
        let mut avoid: Vec<TileCoord> = self
            .bans
            .keys()
            .filter(|(what, _)| *what == SITE)
            .map(|(_, k)| TileCoord::new((k >> 32) as i32, *k as u32 as i32))
            .collect();
        let tries = if v.count < 14 { 16 } else { 4 };
        for (reach, space) in layers {
            for _ in 0..tries {
                let Some(site) = v.w.find_build_site(kind, at, reach, space, &avoid) else { break };
                // Shallows are offered and then refused.
                let wet = (0..kind.side()).any(|x| {
                    (0..kind.depth())
                        .any(|y| v.w.known_water(TileCoord::new(site.x + x, site.y + y)))
                });
                if !wet && beside(kind, site).iter().any(|t| v.walk(walker, *t)) {
                    return Some(site);
                }
                avoid.push(site);
                self.ban(SITE, key(site), v.now + 120);
            }
        }
        None
    }

    /// One more field beside a Mill or Town Center with room, or a Mill when all are full.
    pub fn field(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let open = v.total(B::Farm) - v.done(B::Farm);
        if open >= 3 + v.count / 45 || v.done(B::Mill) == 0 {
            return;
        }
        let plots: Vec<TileCoord> =
            v.b.iter().filter(|b| b.kind() == B::Farm).map(Building::center).collect();
        let at = v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .filter(|d| {
                !self.banned(GOAL, key(*d)) && plots.iter().filter(|p| near(**p, *d, 8)).count() < 8
            })
            .min_by_key(|d| (distance_squared(*d, v.home), *d));
        if let Some(at) = at {
            self.build(v, o, B::Farm, at, 7, 1);
            if self.land.no_site {
                self.ban(GOAL, key(at), v.now + 120);
                self.bans.remove(&(KIND, B::Farm as u64));
            }
            return;
        }
        let mills = v.total(B::Mill);
        if mills == v.done(B::Mill) && mills < 3 + plots.len() / 4 {
            const RING: [(i32, i32); 8] =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let n = (v.now / 6) as usize;
            let d = RING[n % 8];
            let town = v.towns.get(n / 8 % v.towns.len().max(1)).copied().unwrap_or(v.home);
            self.build(v, o, B::Mill, TileCoord::new(town.x + d.0, town.y + d.1), 8, 1);
        }
    }

    /// Counts what the land still gives. Seldom: it reads every node round home.
    pub fn survey(&mut self, v: &View<'_>) {
        if !self.due("survey", v.now, 16) {
            return;
        }
        let sum = |kind: R, reach: i32| -> u32 {
            v.w.resources_in(Some(kind), around(v.home, reach))
                .iter()
                .filter(|n| kind == R::Wood || !v.w.known_water(n.tile))
                .map(|n| u32::from(n.remaining))
                .sum()
        };
        self.land.wood = sum(R::Wood, 24);
        self.land.wild = if v.castle() { 0 } else { sum(R::Food, 16) };
        let mut mines = BTreeSet::new();
        for b in v.b.iter().filter(|b| b.complete() && b.kind() == B::MiningCamp) {
            let nodes = v.w.resources_in(Some(R::Gold), around(b.center(), 8));
            mines.extend(nodes.iter().map(|n| n.id));
        }
        self.land.gold_room = 5 * mines.len();
    }

    /// The best forest or mine without a camp, seen from any of our towns.
    fn patch(&self, v: &View<'_>, kind: R, reach: i32) -> Option<TileCoord> {
        let camp = if kind == R::Wood { B::LumberCamp } else { B::MiningCamp };
        let camps: Vec<TileCoord> =
            v.b.iter().filter(|b| b.kind() == camp).map(Building::center).collect();
        let (few, plenty) = if kind == R::Wood { (4, 3000) } else { (1, 1600) };
        let mut cells: BTreeMap<(i32, i32), (u32, u32, i64, TileCoord)> = BTreeMap::new();
        let mut towns = v.towns.clone();
        if towns.is_empty() {
            towns.push(v.home);
        }
        let turn = (v.now / 16) as usize % towns.len();
        towns.rotate_left(turn);
        for town in towns.iter().take(4) {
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
                    && !camps.iter().any(|c| near(*c, *at, 8))
                    && !self.war.fort_near(*at, 20)
                    && !self.banned(GOAL, key(*at))
                    && self.losses.iter().filter(|(_, l)| near(*l, *at, 14)).count() < 3
            })
            .map(|(_, left, away, at)| (away - i64::from(left.min(plenty)) / 10, at))
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(20).map(|s| s.1).find(|at| v.approach(*at))
    }

    /// Camps follow the income.
    pub fn camps(&mut self, v: &View<'_>, o: &mut Out<'_>, wood: bool) {
        let (kind, camp, name, slot) = if wood {
            (R::Wood, B::LumberCamp, "grove", 1)
        } else {
            (R::Gold, B::MiningCamp, "lode", 2)
        };
        let n = v.count;
        let s = v.eco.stockpile();
        let have = if wood { s.wood } else { s.gold };
        let income = v.eco.state.recent_deliveries[slot] as usize;
        let (total, open) = (v.total(camp), v.total(camp) - v.done(camp));
        let enough = if wood {
            n < 13 || have > 500 || income >= n * 4 || total * 13 > n + 13
        } else {
            n < 34 || have > 900 || income > n * 6 || total >= (n / 16).clamp(2, 12)
        };
        if enough || open > n / 60 {
            return;
        }
        if self.due(name, v.now, if n < 40 { 8 } else { 18 }) {
            let mut at = self.patch(v, kind, 46);
            if at.is_none() && have < 200 {
                at = self.patch(v, kind, 90);
            }
            if wood {
                self.land.grove = at;
            } else {
                self.land.lode = at;
            }
        }
        let spot = if wood { self.land.grove } else { self.land.lode };
        if let Some(at) = spot {
            let ok = self.build(v, o, camp, at, 5, 4);
            if self.land.no_site {
                self.ban(GOAL, key(at), v.now + 300);
            }
            if ok || self.land.no_site {
                if wood {
                    self.land.grove = None;
                } else {
                    self.land.lode = None;
                }
            }
        }
    }

    /// Somebody goes back to every foundation that made no progress for a while.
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
            let strikes = self.strikes.entry((NONE, u64::from(b.id().0))).or_insert(0);
            *strikes += 1;
            if *strikes > 7 {
                self.ban(SITE, key(b.footprint().min), v.now + 900);
                self.send(o, Order::Delete { entities: vec![b.id()] }, NONE, 0);
                continue;
            }
            let hands = if matches!(b.kind(), B::TownCenter | B::Castle) { 4 } else { 1 };
            let mut close: Vec<(i64, EntityId)> = v
                .v
                .iter()
                .filter(|u| !working(u) && !o.busy.contains(&u.id()))
                .map(|u| {
                    let farmer = if u.state.task == UnitTask::Farming { 900 } else { 0 };
                    (distance_squared(u.tile(), b.center()) + farmer, u.id())
                })
                .collect();
            close.sort_unstable();
            let builders: Vec<EntityId> = close.iter().take(hands).map(|x| x.1).collect();
            if !builders.is_empty() {
                o.busy.extend(builders.iter().copied());
                self.send(o, Order::Construct { builders, building: b.id() }, NONE, 0);
            }
        }
    }

    /// Whoever has a blade or an arrow close by runs under the nearest roof, and comes out when it
    /// is quiet.
    pub fn shelter(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let foes: Vec<(TileCoord, i32)> = v
            .foes
            .iter()
            .filter(|e| e.is_military() && !(e.state.can_auto_scout && v.now < 900))
            .map(|e| (e.tile(), 7))
            .take(100)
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
                if threats == 0 || v.men.iter().filter(|m| near(m.tile(), at, 8)).count() > threats {
                    continue;
                }
                let roof = (0..roofs.len())
                    .filter(|i| room[*i] > 0 && near(roofs[*i].center(), at, 20))
                    .min_by_key(|i| (distance_squared(roofs[*i].center(), at), *i));
                self.land.sheltering.insert(u.id(), v.now + 12);
                o.busy.insert(u.id());
                if let Some(i) = roof {
                    room[i] -= 1;
                    groups.entry(i).or_default().push(u.id());
                } else if !near(at, v.home, 9) {
                    let to = self.standable(v, toward(at, v.home, 12));
                    self.send(o, Order::Move { unit: u.id(), to }, GOAL, key(to));
                }
            }
            for (i, units) in groups {
                let order = Order::GarrisonSelection { units, building: roofs[i].id() };
                self.send(o, order, NONE, 0);
            }
        }
        if self.due("come out", v.now, 5) {
            for b in roofs {
                if b.garrison().iter().any(|g| g.kind == U::Villager)
                    && !foes.iter().any(|(f, _)| near(*f, b.center(), 12))
                {
                    self.send(o, Order::BackToWork { building: b.id() }, NONE, 0);
                }
            }
        }
    }

    /// Sheep and deer in the first quarter hour.
    pub fn hunt(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.now > 1300 || !self.due("hunt", v.now, 4) {
            return;
        }
        let animals = v.w.animals();
        let me = v.w.me();
        if v.age == Age::Dark {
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
                    self.send(o, Order::Move { unit: a.id, to }, FOE, u64::from(a.id.0));
                }
            }
        }
        let hunters = v.v.iter().filter(|u| u.state.hunt_target.is_some()).count();
        let herd: Vec<_> = animals
            .iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                let mine = a.owner.is_none() || a.owner == me;
                a.food_remaining > 0
                    && ((a.kind == AnimalKind::Sheep && mine && near(at, v.home, 14))
                        || (a.kind == AnimalKind::Deer && near(at, v.home, 18))
                        || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, v.home, 18)))
                    && !self.banned(FOE, u64::from(a.id.0))
                    && v.approach(at)
            })
            .collect();
        let wanted = 6.min(herd.len() * 4).min(v.count);
        if hunters >= wanted {
            return;
        }
        let mut hands: Vec<&Unit> = v
            .v
            .iter()
            .filter(|u| {
                u.state.hunt_target.is_none()
                    && !o.busy.contains(&u.id())
                    && !working(u)
                    && u.state.task != UnitTask::Farming
                    && u.state.gathering != Some(R::Wood)
                    && u.state.carried.is_none_or(|c| (c.amount as u16) <= 3)
                    && near(u.tile(), v.home, 22)
            })
            .collect();
        hands.sort_by_key(|u| (!u.idle(), distance_squared(u.tile(), v.home), u.id()));
        for u in hands.into_iter().take(wanted - hunters) {
            let best = herd.iter().min_by_key(|a| {
                let alive = i64::from(a.hp > 0) * 60;
                (distance_squared(a.position.tile_floor(), u.tile()) + alive, a.id)
            });
            let Some(a) = best else { break };
            o.busy.insert(u.id());
            let n = self.land.chases.entry(a.id).or_insert(0);
            *n += 1;
            if *n > 60 {
                self.ban(FOE, u64::from(a.id.0), v.now + 900);
                continue;
            }
            let order = Order::Hunt { units: vec![u.id()], animal: a.id };
            self.send(o, order, FOE, u64::from(a.id.0));
        }
    }

    /// Fields without a farmer get one, and whoever stands about long gets any work.
    pub fn crews(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("crews", v.now, 6) {
            return;
        }
        let s = v.eco.stockpile();
        let dark = v.age == Age::Dark;
        let patience = if v.now < 120 { 0 } else { 18 };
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
        // Hungry: idle hands first take the empty fields.
        let mut fields: Vec<(EntityId, TileCoord)> = if s.food < 500 && !waiting.is_empty() {
            let farmers: Vec<TileCoord> =
                v.v.iter().filter(|u| u.state.task == UnitTask::Farming).map(Unit::tile).collect();
            v.b.iter()
                .filter(|b| {
                    b.kind() == B::Farm
                        && b.complete()
                        && !self.banned(FOE, u64::from(b.id().0))
                        && !farmers.iter().any(|f| near(*f, b.center(), 1))
                })
                .map(|b| (b.id(), b.center()))
                .collect()
        } else {
            Vec::new()
        };
        for (i, u) in waiting.into_iter().take(10).enumerate() {
            let from = u.tile();
            if i % 2 == 0
                && let Some(k) = (0..fields.len())
                    .filter(|k| near(fields[*k].1, from, 30))
                    .min_by_key(|k| (distance_squared(fields[*k].1, from), *k))
            {
                let (farm, _) = fields.swap_remove(k);
                self.ban(FOE, u64::from(farm.0), v.now + 20);
                self.send(o, Order::Farm { unit: u.id(), farm }, FOE, u64::from(farm.0));
                continue;
            }
            let room = self.land.gold_room.max(5);
            let miners = v.v.iter().filter(|u| u.state.gathering == Some(R::Gold)).count();
            let first = match i % 3 {
                0 if s.gold < 600 && !dark && miners < room => R::Gold,
                1 if self.land.wild > 200 => R::Food,
                _ => R::Wood,
            };
            let node = [first, R::Wood, R::Gold].into_iter().find_map(|kind| {
                let mut nodes = v.w.resources_in(Some(kind), around(from, 20));
                if nodes.is_empty() {
                    nodes = v.w.resources_in(Some(kind), around(from, 55));
                }
                nodes.retain(|n| !self.banned(NODE, n.id) && !v.w.known_water(n.tile));
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes.into_iter().take(24).filter(|n| v.approach(n.tile)).nth(i / 3)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: u.id(), resource: node.id };
                self.send(o, order, NODE, node.id);
            }
        }
    }
}
