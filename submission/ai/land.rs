//! Buildings, hunts, shelter and clearing land.
use super::{
    Ai, FOE, GOAL, KIND, NODE, NONE, Out, RAISE, SITE, View, around, fort, gap, key, near, toward,
};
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
    chases: BTreeMap<EntityId, u32>,
    called: BTreeMap<EntityId, u64>,
    sheltering: BTreeMap<EntityId, u64>,
    progress: BTreeMap<EntityId, u16>,
    /// Where a foundation was given back, and until when nobody tries there again.
    cursed: Vec<(TileCoord, u64)>,
    /// Who fells which tree to make room for a House, and since when.
    felling: BTreeMap<EntityId, (u64, u64)>,
    /// Where each hand stood last, since when, and how often it went through the hall.
    stuck: BTreeMap<EntityId, (TileCoord, u64, u8)>,
    spans: usize,
    routes: Vec<u8>,
    centre: Option<TileCoord>,
    pub no_site: bool,
    /// The last look, a hundred tiles round every town, found no forest.
    pub treeless: bool,
    /// Wood that still stood round each town at the last count.
    stands: BTreeMap<u64, u32>,
    count: usize,
    /// Forest and store together do not sow the fields until the end.
    pub lean: bool,
    /// They would do so three times over.
    pub lush: bool,
}

fn working(v: &Unit) -> bool {
    matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
        || ((v.state.moving || v.state.planning) && v.state.gathering.is_none()
            && v.state.hunt_target.is_none())
}

fn light(v: &Unit, load: u16) -> bool {
    v.state.carried.is_none_or(|c| c.amount as u16 <= load)
}

impl Ai {
    /// Distance from the first town on explored ground. Two sites can
    /// be six tiles apart on opposite banks of a winding river.
    pub fn lanes(&mut self, v: &View<'_>) {
        if v.count >= 52 || v.towns.len() > 1 {
            self.land.centre = None;
            return;
        }
        if !self.due("lanes", v.now, 16) && self.land.centre == Some(v.home) {
            return;
        }
        self.land.centre = Some(v.home);
        let routes = &mut self.land.routes;
        routes.resize(65 * 65, 255);
        routes.fill(255);
        routes[32 * 65 + 32] = 0;
        let mut queue = vec![(32_i32, 32_i32)];
        let mut first = 0;
        while first < queue.len() {
            let (x, y) = queue[first];
            first += 1;
            let steps = routes[(y * 65 + x) as usize];
            if steps >= 31 { continue; }
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let i = ((y + dy) * 65 + x + dx) as usize;
                    if routes[i] != 255 { continue; }
                    let to = TileCoord::new(v.home.x + x + dx - 32, v.home.y + y + dy - 32);
                    if v.w.land_known(to) {
                        routes[i] = steps + 1;
                        queue.push((x + dx, y + dy));
                    } else {
                        routes[i] = 254;
                    }
                }
            }
        }
    }

    /// Excess over straight-line steps. Only reject local sites, since
    /// long treks may be necessary to find a replacement resource.
    pub fn detour(&self, to: TileCoord) -> i32 {
        let Some(home) = self.land.centre else { return 0 };
        let (x, y) = (to.x - home.x, to.y - home.y);
        let direct = x.abs().max(y.abs());
        if direct > 25 { return 0; }
        let mut walk = 48;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let i = ((32 + y + dy) * 65 + 32 + x + dx) as usize;
                walk = walk.min(i32::from(self.land.routes[i]) + 1);
            }
        }
        (walk - direct).max(0)
    }

    pub fn cursed(&self, at: TileCoord, reach: i32) -> bool {
        self.land.cursed.iter().any(|(c, _)| near(*c, at, reach))
    }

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
        let at = if matches!(kind,B::House | B::Market | B::Blacksmith | B::University | B::Stable) {
            // Reserve open ground by the central drops for food production.
            const RING:[(i32,i32);8]=[(9,3),(-7,6),(0,-9),(6,-7),(-10,1),(3,9),(-6,-7),(-1,10)];
            let (x,y)=RING[(v.total(kind)+kind as usize+(v.now/36) as usize)%8];
            TileCoord::new(at.x+x,at.y+y)
        } else {at};
        let Some(origin) = self.site(v, kind, at, reach) else {
            *self.refusals.entry(format!("no site {kind:?}")).or_insert(0) += 1;
            self.ban(KIND, kind as u64, v.now + 10);
            self.land.no_site = true;
            return false;
        };
        self.break_ground(v,o,kind,origin,hands)
    }

    pub fn break_ground(&mut self, v:&View<'_>,o:&mut Out<'_>,kind:B,origin:TileCoord,hands:usize) -> bool {
        let cost=v.building_cost(kind);
        if !o.has(cost) {return false;}
        let sides=beside(kind,origin);
        let mut crew:Vec<_>=v.v.iter()
            .filter(|u| !working(u) && !o.busy.contains(&u.id()))
            .map(|u| {
                // Starting a job on the road does not set Building until arrival.
                // Keep builders en route and loaded farmers at their current work.
                let extra=if u.idle() {0} else if u.state.gathering==Some(R::Food) {
                    if u.state.hunt_target.is_some() {165} else if u.state.task==UnitTask::Gathering {115} else {750}
                } else if u.state.gathering.is_some() {60}
                    else {1250};
                let load=u.state.carried.map_or(0, |c|i64::from(c.amount));
                let protect=if kind==B::Farm && u.state.gathering==Some(R::Gold)
                    && self.work.census[2]<=self.work.target[2] {180} else {0};
                let d=distance_squared(u.tile(),origin);
                let d=d+(d-100).max(0)*2;
                (d+extra+load*20+protect, u.id())
            }).collect();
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
        let at = if matches!(kind,B::House | B::Market | B::Blacksmith | B::University | B::Stable) {
            // Reserve open ground by the central drops for food production.
            const RING:[(i32,i32);8]=[(9,3),(-7,6),(0,-9),(6,-7),(-10,1),(3,9),(-6,-7),(-1,10)];
            let (x,y)=RING[(v.total(kind)+kind as usize+(v.now/36) as usize)%8];
            TileCoord::new(at.x+x,at.y+y)
        } else {at};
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
        let walker =
            v.v.iter().min_by_key(|u| (distance_squared(u.tile(), at), u.id())).map(Unit::tile)?;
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
        // On a closed shelf the first places offered lie behind a cliff.
        let tries = if v.count < 14 || self.town.boxed { 24 } else { 8 };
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
                let across = self.detour(mid) > 10 && !self.town.boxed && v.now < 1250
                    && !matches!(kind, B::Bridge | B::Dock | B::MiningCamp | B::LumberCamp);
                if !tight && !across
                    && !wet(site)
                    && beside(kind, site).iter().any(|t| v.walk(walker, *t))
                {
                    return Some(site);
                }
                avoid.push(site);
                if !tight {
                    self.ban(SITE, key(site), v.now + 120);
                }
            }
        }
        None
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
                    && !self.known.values().any(|k| near(k.at(), *at, if fort(k.kind){18}else{10}))
                    && !self.banned(GOAL, key(*at))
                    && !self.cursed(*at, 9)
                    && !self.abroad(*at, 9)
                    && self.losses.iter().filter(|(_, l)| near(*l, *at, 14)).count() < 3
            })
            .map(|(_, left, away, at)| (away - i64::from(left.min(plenty)) / 10, at))
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(20).map(|s| s.1).find(|at| v.approach(*at))
    }

    /// Every sowing takes sixty wood and lasts seventeen minutes. Whoever counts the trees knows in
    /// time whether they last to the end. One town at a time.
    pub fn woods(&mut self, v: &View<'_>) {
        if !v.castle() || v.count < 100 || v.towns.is_empty() || !self.due("woods", v.now, 4) {
            return;
        }
        let turn = self.land.count % v.towns.len();
        self.land.count = turn + 1;
        let at = v.towns[turn];
        let wood = v.w.resources_in(Some(R::Wood), around(at, 14));
        let left: u32 = wood.iter().map(|n| u32::from(n.remaining)).sum();
        self.land.stands.insert(key(at), left);
        if turn == 0 {
            self.land.stands.retain(|k, _| v.towns.iter().any(|t| key(*t) == *k));
        }
        let rotation = v.eco.has_researched(aoe_sdk::Tech::CropRotation);
        let span = (super::town::LAST.saturating_sub(v.now) / 60).saturating_sub(17).min(80);
        let tenths: u64 = if rotation { 24 } else { 35 };
        let need = v.done(B::Farm) as u64 * span * tenths / 10;
        let forest: u32 = self.land.stands.values().sum();
        let have = u64::from(forest) + u64::from(v.eco.stockpile().wood);
        if self.land.stands.len() * 3 >= v.towns.len() * 2 {
            // Growth takes its share too: rationing begins early and ends late.
            let share: u64 = if self.land.lean { 16 } else { 13 };
            self.land.lean = have * 10 < need * share;
            self.land.lush = have > need * 3 && !self.land.lean;
        }
        if self.due("forest", v.now, 300) {
            eprintln!("{}s forest {forest} store {} need {need} lean {}", v.now, v.eco.stockpile().wood, self.land.lean);
        }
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
        let urgent=wood && (r[1]<50 || self.work.census[1]<n/9)
            && self.land.wood<850 && s.wood<260;
        let seed = v.castle() && n >= 200 && !super::town::closing(v.now, 40);
        let enough = match kind {
            R::Wood if seed => {
                let idle = v.v.iter().filter(|u| u.idle()).count();
                r[1] as usize >= n * 14 || total * 14 > n && idle * 30 < n
            }
            R::Wood => {
                n < 13 || !urgent && (
                    !v.castle() && total >= 1 && (self.land.wood > 700 || total>1)
                    || s.wood > if grown { 1200 } else { 350 }
                    || r[1] as usize >= n * if grown { 7 } else { 6 }
                    || (total * 20 > n+4 && r[1]>=n as u64*3))
            }
            R::Stone => self.land.stone_room >= 2 + n / 20 || s.stone > 800 || (n < 42 && s.stone >= 100),
            _ => {
                n < if v.castle() { 42 } else { 45 }
                    || s.gold > 1200
                    || r[2] as usize > n * 6
                    || self.land.gold_room >= 4 + n / 4
                    || total >= (n / 13).clamp(3, 70)
            }
        };
        // One foundation that nobody can reach does not hold up the next mine.
        if enough || open > n / 60 + usize::from(!wood && r[2] < 40) {
            return;
        }
        let have = match kind {
            R::Wood => s.wood,
            R::Stone => 0,
            _ => s.gold,
        };
        if self.due(name, v.now, if n < 40 { 6 } else { 14 }) {
            let mut at = self.patch(v, kind, if wood && self.land.wood < 700 { 60 } else { 46 });
            if at.is_none() && (have < 200 || wood && seed) && self.due(far, v.now, 60) {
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
            let ok = self.build(v, o, camp, at, 5, if urgent || wood && total==1 {4} else {2});
            if self.land.no_site {
                self.ban(GOAL, key(at), v.now + 300);
            }
            if ok || self.land.no_site {
                self.land.spots[slot] = None;
            }
        }
    }

    /// Somebody goes back to every foundation that made no progress for a while. One that nobody
    /// moves for long is given back, and its ground is left alone.
    pub fn finish(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("finish", v.now, 12) {
            return;
        }
        self.land.cursed.retain(|(_, until)| *until > v.now);
        let old = std::mem::take(&mut self.land.progress);
        for b in v.b.iter().filter(|b| !b.complete() && b.kind() != B::FishTrap) {
            let at = b.state.progress_permille;
            self.land.progress.insert(b.id(), at);
            if old.get(&b.id()) != Some(&at) {
                // It grows: one settler who cannot reach it does not condemn it.
                self.strikes.remove(&(NONE, u64::from(b.id().0)));
                continue;
            }
            let strikes = self.strikes.entry((NONE, u64::from(b.id().0))).or_insert(0);
            *strikes += 1;
            let great = matches!(b.kind(), B::TownCenter | B::Castle);
            if *strikes > if great { 16 } else if b.kind()==B::LumberCamp {11} else {7} {
                self.ban(SITE, key(b.footprint().min), v.now + 900);
                if matches!(b.kind(), B::MiningCamp | B::LumberCamp | B::TownCenter) {
                    self.land.cursed.push((b.center(), v.now + 600));
                }
                self.send(o, Order::Delete { entities: vec![b.id()] }, "give back", NONE, 0);
                continue;
            }
            // The first worker is often still en route. Another crew
            // every twelve seconds can empty a town behind a river.
            let repeat = match b.kind() {
                B::Farm => *strikes == 3,
                B::TownCenter | B::Castle => *strikes % 4 == 2,
                B::House if v.eco.free_population() == 0 => *strikes % 2 == 0,
                _ => *strikes == 2 || *strikes == 5,
            };
            if !repeat || o.sent >= 30 { continue; }
            let hands = if great { 3 } else { 1 };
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
                self.send(o, order, "construct", RAISE, u64::from(b.id().0));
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
        if self.due("come out", v.now, 4) {
            for b in roofs {
                if b.garrison().iter().any(|g| g.kind == U::Villager)
                    && !foes.iter().any(|(f, _)| near(*f, b.center(), 13))
                {
                    self.send(o, Order::BackToWork { building: b.id() }, "work", NONE, 0);
                }
            }
        }
    }

    /// A Town Center across a narrow shelf lets its recruits out on the closed side, where every order
    /// is accepted or refused in vain. Who enters it again leaves by the first open corner.
    pub fn through_the_hall(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.count > 40 {
            self.land.stuck.clear();
            return;
        }
        let hall = v.b.iter().find(|b| {
            b.kind() == B::TownCenter && b.complete() && near(b.center(), v.home, 6)
        });
        let Some(hall) = hall else { return };
        let mut units = Vec::new();
        for u in &v.v {
            // Shepherds and butchers stand still too: only idle hands count.
            let busy = u.state.task != UnitTask::Idle;
            let entry = self.land.stuck.entry(u.id()).or_insert((u.tile(), v.now, 0));
            if busy || entry.0 != u.tile() {
                *entry = (u.tile(), v.now, entry.2);
            } else if v.now >= entry.1 + 16
                && entry.2 < 3
                && near(u.tile(), hall.center(), 5)
                && !o.busy.contains(&u.id())
            {
                *entry = (u.tile(), v.now, entry.2 + 1);
                units.push(u.id());
            }
        }
        if !units.is_empty() {
            eprintln!("{}s {} hands go through the hall", v.now, units.len());
            for id in &units {
                self.land.sheltering.insert(*id, v.now + 6);
            }
            o.busy.extend(units.iter().copied());
            let order = Order::GarrisonSelection { units, building: hall.id() };
            self.send(o, order, "through", NONE, 0);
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
                    && self.detour(at)<10 && v.approach(at)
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
                let ours = herd.iter().filter(|a| v.reach(u.tile(), a.position.tile_floor()));
                let best = ours.min_by_key(|a| {
                    let alive = i64::from(a.hp > 0) * 60;
                    (distance_squared(a.position.tile_floor(), u.tile()) + alive, a.id)
                });
                let Some(a) = best else { continue };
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
        if v.count < 10 || hunters >= 4 || v.now > 1500 || !quiet || !self.due("deer", v.now, 5) {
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
                    && near(at, v.home, 16)
                    && self.detour(at)<10 && v.approach(at)
            })
            .min_by_key(|a| (distance_squared(a.position.tile_floor(), v.home), a.id));
        let Some(a) = game else { return };
        let boar = a.kind == AnimalKind::Boar;
        let size = if boar { 8 } else { 4 };
        let at = a.position.tile_floor();
        let mut party: Vec<(i64, EntityId)> = v
            .v
            .iter()
            .filter(|u| free(u, &o.busy) && u.state.hp >= 20 && u.state.gathering!=Some(R::Wood))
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

    /// No House fits because trees and bushes fill the shelf: fell those on the cheapest plot.
    pub fn clear_plot(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("clear plot", v.now, 6) {
            return;
        }
        let from = v.v.first().map_or(v.home, Unit::tile);
        let (side, depth) = (B::House.side(), B::House.depth());
        let nodes = v.w.resources_in(None, around(v.home, 16));
        // A House keeps a street of one tile to every other building.
        let shut: Vec<aoe_sdk::TileRect> = v
            .b
            .iter()
            .filter(|b| b.kind() != B::Road)
            .map(|b| {
                let f = b.footprint();
                aoe_sdk::TileRect::new(
                    TileCoord::new(f.min.x - 1, f.min.y - 1),
                    TileCoord::new(f.max.x + 1, f.max.y + 1),
                )
            })
            .collect();
        let mut plots: Vec<(i64, TileCoord, Vec<u64>)> = Vec::new();
        for dy in -14..=14 {
            for dx in -14..=14 {
                let site = TileCoord::new(v.home.x + dx, v.home.y + dy);
                let plot = aoe_sdk::TileRect::new(
                    site,
                    TileCoord::new(site.x + side, site.y + depth),
                );
                let good = (0..depth).all(|y| {
                    (0..side).all(|x| {
                        let t = TileCoord::new(site.x + x, site.y + y);
                        v.w.passable(t) == Some(true)
                            && !v.w.known_water(t)
                            && !shut.iter().any(|r| r.contains(t))
                    })
                });
                if !good || !beside(B::House, site).iter().any(|t| v.walk(from, *t)) {
                    continue;
                }
                let on: Vec<_> = nodes.iter().filter(|n| plot.contains(n.tile)).collect();
                // Only wood is worth felling: gold and stone take too long, bushes feed us.
                if on.is_empty() || on.iter().any(|n| matches!(n.kind, R::Gold | R::Stone)) {
                    continue;
                }
                let left: i64 = on.iter().map(|n| i64::from(n.remaining)).sum();
                let price = left + 9 * gap(v.home, site) as i64;
                plots.push((price, site, on.iter().map(|n| n.id).collect()));
            }
        }
        plots.sort_unstable();
        // Few axes fit round one tree: up to three plots are cleared at once, by pairs or threes.
        let most = if v.v.len() < 5 { 1 } else { 3 };
        let mut chosen: Vec<TileCoord> = Vec::new();
        let mut ids: Vec<u64> = Vec::new();
        for (_, site, on) in plots {
            if chosen.len() >= most {
                break;
            }
            let apart =
                chosen.iter().all(|c| (c.x - site.x).abs().max((c.y - site.y).abs()) > side);
            if apart && !on.iter().any(|id| ids.contains(id)) {
                chosen.push(site);
                ids.extend(on);
            }
        }
        if ids.is_empty() {
            return;
        }
        if self.due("clear report", v.now, 60) {
            eprintln!("{}s clears {chosen:?}, {} nodes", v.now, ids.len());
        }
        let hands: Vec<EntityId> = v
            .v
            .iter()
            .filter(|u| !working(u) && !o.busy.contains(&u.id()))
            .map(Unit::id)
            .take(9)
            .collect();
        for (i, unit) in hands.into_iter().enumerate() {
            let resource = ids[i % ids.len()];
            o.busy.insert(unit);
            // A new order for the same tree would only interrupt the axe.
            if self.land.felling.get(&unit).is_some_and(|(id, at)| {
                *id == resource
                    && v.now < at + 60
                    && v.w.unit(unit).is_some_and(|u| !u.idle())
            }) {
                continue;
            }
            self.land.felling.insert(unit, (resource, v.now));
            self.send(o, Order::Gather { unit, resource }, "clear", NODE, resource);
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

/// One tile on each side of a building: somebody must be able to stand there.
pub fn beside(kind: B, site: TileCoord) -> [TileCoord; 4] {
    [
        TileCoord::new(site.x - 1, site.y),
        TileCoord::new(site.x + kind.side(), site.y),
        TileCoord::new(site.x, site.y - 1),
        TileCoord::new(site.x, site.y + kind.depth()),
    ]
}
