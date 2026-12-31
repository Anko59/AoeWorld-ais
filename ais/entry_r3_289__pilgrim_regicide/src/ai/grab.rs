use super::{Ai, GOAL, NONE, Out, RAISE, View, around, fort, gap, key, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, CommandResult, EntityId, Order, ResourceKind as R, Tech,
    TileCoord, Unit, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const CELL: i32 = 12;
const CREW: usize = 6;
const MOST: usize = 40;
const PAGE: u32 = 650;

pub struct Trek {
    pub at: TileCoord,
    crew: BTreeSet<EntityId>,
    until: u64,
    tries: u32,
    before: BTreeSet<EntityId>,
    marker: Option<TileCoord>,
}

#[derive(Default)]
pub struct Grab {
    chart: BTreeMap<(i32, i32), ([u32; 3], TileCoord)>,
    looks: usize,
    pub treks: Vec<Trek>,
    walks: BTreeMap<EntityId, u64>,
    pub want: usize,
    pub short_stone: bool,
    foreign: BTreeMap<EntityId, TileCoord>,
    page: u32,
    last: u32,
    lost: Vec<(TileCoord, u64)>,
}

fn heart(cell: (i32, i32)) -> TileCoord {
    TileCoord::new(cell.0 * CELL + CELL / 2, cell.1 * CELL + CELL / 2)
}

impl Ai {
    fn register(&mut self, v: &View<'_>) {
        let top = v
            .b
            .iter()
            .map(|b| b.id().0)
            .chain(v.v.iter().map(|u| u.id().0))
            .chain(v.foes.iter().map(|u| u.id().0))
            .max()
            .unwrap_or(0);
        self.grab.last = self.grab.last.max(top as u32);
        let me = v.w.me();
        let from = self.grab.page;
        let to = from + PAGE;
        for number in from..to {
            let id = EntityId(number as _);
            match v.w.building(id) {
                Some(b) if Some(b.owner()) != me => {
                    self.grab.foreign.insert(id, b.center());
                }
                _ => {
                    self.grab.foreign.remove(&id);
                }
            }
        }
        self.grab.page = if to > self.grab.last { 0 } else { to };
    }

    fn chart(&mut self, v: &View<'_>) {
        if v.count < 16 || !self.due("chart", v.now, 10) {
            return;
        }
        let from =
            v.towns.get(self.grab.looks % v.towns.len().max(1)).copied().unwrap_or(v.home);
        self.grab.looks += 1;
        let area = around(from, 62);
        self.grab.chart.retain(|c, _| !area.contains(heart(*c)));
        for (slot, kind) in [R::Wood, R::Stone, R::Gold].into_iter().enumerate() {
            for n in v.w.resources_in(Some(kind), area) {
                let cell = (n.tile.x.div_euclid(CELL), n.tile.y.div_euclid(CELL));
                if self.banned(super::NODE,n.id) || !area.contains(heart(cell)) {
                    continue;
                }
                let entry = self.grab.chart.entry(cell).or_insert(([0; 3], n.tile));
                entry.0[slot] += u32::from(n.remaining);
                if slot > 0 && entry.0[slot] == u32::from(n.remaining) {
                    entry.1 = n.tile;
                }
            }
        }
    }

    fn homestead(&self, v: &View<'_>) -> Option<TileCoord> {
        let ours: Vec<TileCoord> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .chain(self.grab.treks.iter().map(|t| t.at))
            .collect();
        let open = |at: TileCoord, apart: i32| {
            !ours.iter().any(|t| near(*t, at, apart))
                && !self.grab.lost.iter().any(|(l, _)| near(*l, at, 14))
                && !self.known.values().any(|k| fort(k.kind) && near(k.at(), at, 34))
                && !self.known.values().any(|k| near(k.at(), at, 20))
                && !self.banned(GOAL, key(at))
                && self.losses.iter().filter(|(_, l)| near(*l, at, 20)).count() < 2
                && self.grab.foreign.values().filter(|f| near(**f, at, 15)).take(2).count() < 2
        };
        let taken = self
            .fallen_towns
            .iter()
            .map(|f| f.0)
            .filter(|at| open(*at, 24) && v.towns.iter().any(|t| near(*t, *at, 120)))
            .min_by_key(|at| (distance_squared(*at, v.hold(*at)), *at));
        if let Some(at) = taken.filter(|at| v.approach(*at)) {
            return Some(at);
        }
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        for (cell, (_, at)) in &self.grab.chart {
            if !open(*at, if ours.len() < 4 { 15 } else { 22 }) {
                continue;
            }
            let mut sum = [0_u32; 3];
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some((c, _)) = self.grab.chart.get(&(cell.0 + dx, cell.1 + dy)) {
                        for i in 0..3 {
                            sum[i] += c[i];
                        }
                    }
                }
            }
            let worth =
                (sum[0] / 90).min(60) + (sum[1] / 90).min(16) + (sum[2] / 80).min(36);
            if worth < if ours.len() < 6 { 14 } else { 8 } {
                continue;
            }
            let walk = gap(v.hold(*at), *at) as i64;
            let foe =
                self.known.values().map(|k| gap(k.at(), *at) as i64).min().unwrap_or(90).min(90);
            let mixed = if sum[0] >= 900 && self.land.wood<800 { 60 }
                else if sum[0]>=1800 && sum[2]>=600 {13} else {0};
            spots.push((
                walk + (walk - 26).max(0) * 2 - mixed + gap(v.home, *at) as i64 / 3
                    - i64::from(worth) * 2 / 3
                    - foe / 3,
                *at,
            ));
        }
        spots.sort_unstable();
        spots.into_iter().take(14).map(|s| s.1).find(|at| v.approach(*at))
    }

    fn infill(&self, v: &View<'_>) -> Option<TileCoord> {
        const RING: [(i32, i32); 8] =
            [(16, 0), (0, 16), (-16, 0), (0, -16), (12, 12), (-12, -12), (12, -12), (-12, 12)];
        let ours: Vec<TileCoord> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .chain(self.grab.treks.iter().map(|t| t.at))
            .collect();
        if !v.castle() || v.count < 15 * ours.len() {
            return None;
        }
        let (w, h) = v.w.map_size();
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        for town in &v.towns {
            for (x, y) in RING {
                let at = TileCoord::new(town.x + x, town.y + y);
                let inside = at.x > 4 && at.y > 4 && at.x < w - 5 && at.y < h - 5;
                if !inside
                    || v.w.passable(at) != Some(true)
                    || ours.iter().any(|t| near(*t, at, 13))
                    || self.grab.lost.iter().any(|(l, _)| near(*l, at, 6))
                    || self.banned(GOAL, key(at))
                    || self.abroad(at, 10)
                    || self.covered(at, 20)
                    || self.losses.iter().filter(|(_, l)| near(*l, at, 20)).count() >= 2
                {
                    continue;
                }
                let crowd = v
                    .b
                    .iter()
                    .filter(|b| b.kind() != B::Road && near(b.center(), at, 5))
                    .count() as i64;
                spots.push((crowd * 6 + gap(v.home, at) as i64 / 4, at));
            }
        }
        spots.sort_unstable();
        spots.into_iter().take(10).map(|s| s.1).find(|at| v.approach(*at))
    }

    pub fn settle(&mut self, v: &View<'_>, o: &mut Out<'_>, pressed: bool) {
        if v.towns.len() < MOST { self.chart(v); }
        let n = v.count;
        let men = v.men.len();
        let price = v.building_cost(B::TownCenter);
        let learning = v.studying(Tech::CastleAge);
        let castle = v.castle();
        self.grab.short_stone = false;
        if !castle && !learning {
            return;
        }
        if v.towns.len() < MOST { self.register(v); }
        self.grab.lost.retain(|(_, until)| *until > v.now);
        let mut treks = std::mem::take(&mut self.grab.treks);
        treks.retain_mut(|trek| self.lead(v, o, trek));
        self.grab.treks = treks;

        let founded = v.total(B::TownCenter);
        let rising = founded - v.towns.len().min(founded);
        self.grab.want = match n {
            0..=29 => 2,
            30..=45 => 3,
            46..=69 => 4,
            70..=102 => 5,
            _ => 6+(n-103)/27,
        }
        .min(MOST);
        let crews = match n {
            0..=69 => 1,
            70..=139 => 2,
            140..=219 => 3,
            220..=399 => 4,
            _ => 5,
        };
        let guarded=men>=[0,0,0,5,16,34][founded.min(5)]+founded.saturating_sub(5)*12;
        let hungry=v.eco.stockpile().food<170 && v.eco.state.recent_deliveries[0]<founded as u64*105;
        if founded >= 3 && hungry || founded >= 5 && self.lumber_short(v) { return; }
        if founded >= 2 && self.treeless(v) && o.bank.wood < price.wood { return; }
        if founded + self.grab.treks.len() >= self.grab.want
            || self.grab.treks.len() + rising >= crews
            || pressed && founded > 1
            || !guarded && founded > 1
        {
            return;
        }
        if o.bank.stone < price.stone {
            self.grab.short_stone = true;
            if castle && v.eco.state.recent_deliveries[3] > 0 {
                o.bank.wood = o.bank.wood.saturating_sub(price.wood / 3);
            }
            return;
        }
        let part = if learning || n >= 30 { 2 } else { 1 };
        let ready = o.bank.wood * part >= price.wood;
        if !self.due_soon("trek", v.now) {
            return;
        }
        o.save(price);
        if !ready || !self.due("trek", v.now, 8) {
            return;
        }
        let Some(at) = self.homestead(v).or_else(|| self.infill(v)) else {
            self.put_off("trek", v.now + 40);
            return;
        };
        let mut hands: Vec<(i64, EntityId)> = v
            .v
            .iter()
            .filter(|u| {
                !o.busy.contains(&u.id())
                    && !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding)
                    && u.state.hunt_target.is_none()
            })
            .map(|u| {
                let extra = if u.state.task == UnitTask::Farming { 40 } else { 0 };
                (gap(u.tile(), at) as i64 + extra, u.id())
            })
            .collect();
        hands.sort_unstable();
        let camp = self.standable(v, at);
        let crew: BTreeSet<EntityId> = hands
            .iter()
            .take(30)
            .map(|h| h.1)
            .filter(|id| v.w.unit(*id).is_some_and(|u| v.walk(u.tile(), camp)))
            .take(if n < 32 { CREW } else if n < 70 {7} else {8})
            .collect();
        if crew.len() < 3 {
            self.ban(GOAL, key(at), v.now + 300);
            return;
        }
        let far = hands.first().map_or(0, |h| h.0) as u64;
        eprintln!("{}s town {} to {at:?}, {far} tiles, {n} Villagers", v.now, founded + 1);
        o.busy.extend(crew.iter().copied());
        let before =
            v.b.iter().filter(|b| b.kind() == B::TownCenter).map(Building::id).collect();
        self.grab.treks.push(Trek { at, crew, until: v.now + 220 + far * 3, tries: 0, marker:None, before });
    }

    fn lead(&mut self, v: &View<'_>, o: &mut Out<'_>, trek: &mut Trek) -> bool {
        let crew: Vec<Unit> =
            v.v.iter().filter(|u| trek.crew.contains(&u.id())).copied().collect();
        trek.crew = crew.iter().map(Unit::id).collect();
        let town = v.b.iter().find(|b| {
            b.kind() == B::TownCenter
                && !trek.before.contains(&b.id())
                && trek.marker.is_some_and(|at|near(b.center(),at,2))
        });
        if let Some(town) = town {
            if town.complete() || crew.is_empty() {
                return false;
            }
            o.busy.extend(trek.crew.iter().copied());
            let idle: Vec<EntityId> = crew
                .iter()
                .filter(|u| u.state.task != UnitTask::Building)
                .filter(|u| self.grab.walks.get(&u.id()).is_none_or(|t| *t <= v.now))
                .map(Unit::id)
                .collect();
            if !idle.is_empty() {
                for id in &idle {
                    self.grab.walks.insert(*id, v.now + 12);
                }
                let order = Order::Construct { builders: idle, building: town.id() };
                self.send(o, order, "raise town", RAISE, u64::from(town.id().0));
            }
            return true;
        }
        let danger = v
            .foes
            .iter()
            .filter(|e| self.armed(v, e))
            .any(|e| crew.iter().any(|u| near(u.tile(), e.tile(), 9)));
        let settled =
            self.grab.foreign.values().filter(|f| near(**f, trek.at, 11)).take(3).count() >= 3;
        if crew.len() < 2 || v.now > trek.until || danger || settled || trek.tries >= 6 {
            eprintln!("{}s site {:?} given up after {} tries", v.now, trek.at, trek.tries);
            self.ban(GOAL, key(trek.at), v.now + 500);
            if settled || trek.tries >= 6 {
                self.grab.lost.push((trek.at, v.now + 900));
            }
            return false;
        }
        if v.castle() && !o.has(v.building_cost(B::TownCenter)) && self.treeless(v) {
            o.save(v.building_cost(B::TownCenter));
            return true;
        }
        o.busy.extend(trek.crew.iter().copied());
        let here = crew.iter().filter(|u| near(u.tile(), trek.at, 14)).count();
        if v.castle() && (here * 2 >= crew.len() || trek.tries<2) {
            let price = v.building_cost(B::TownCenter);
            if o.has(price) {
                trek.tries += 1;
                const STEP: [(i32, i32); 6] = [(0, 0), (0, 0), (6, 0), (-6, 0), (0, 6), (0, -6)];
                let step = STEP[(trek.tries as usize - 1) % 6];
                let at = TileCoord::new(trek.at.x + step.0, trek.at.y + step.1);
                trek.marker=self.found_town(v,o,at,&crew);
                if trek.marker.is_none() && trek.tries>=3 {
                    self.ban(GOAL, key(trek.at), v.now + 3600);
                    self.grab.lost.push((trek.at, v.now + 900));
                    return false;
                }
                return true;
            }
            o.save(price);
        } else {
            o.save(v.building_cost(B::TownCenter));
        }
        let to = self.standable(v, trek.at);
        for u in &crew {
            if !near(u.tile(), trek.at, 10) && (!v.castle() || trek.tries>1)
                && self.grab.walks.get(&u.id()).is_none_or(|t| *t <= v.now)
            {
                self.grab.walks.insert(u.id(), v.now + if u.idle() { 6 } else { 25 });
                self.send(o, Order::Move { unit: u.id(), to }, "settlers", GOAL, key(to));
            }
        }
        true
    }

    pub fn abroad(&self, at: TileCoord, reach: i32) -> bool {
        self.grab.foreign.values().filter(|f| near(**f, at, reach)).take(3).count() >= 3
    }

    pub fn hopeless(&mut self, building: u64, r: CommandResult) {
        if matches!(
            r,
            CommandResult::RejectedInvalidPlacement | CommandResult::RejectedUnreachable
        ) {
            *self.strikes.entry((NONE, building)).or_insert(0) += 3;
        }
    }

    pub fn kit(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !v.castle() || v.towns.len() < 2 || !self.due("kit", v.now, 4) {
            return;
        }
        let near_by = |kind: B, at: TileCoord, reach: i32| {
            v.b.iter().any(|b| b.kind() == kind && near(b.center(), at, reach))
        };
        let open = |kind: B| v.total(kind) - v.done(kind);
        let foe = |at: TileCoord| {
            self.known
                .values()
                .map(super::Known::at)
                .min_by_key(|k| (distance_squared(*k, at), *k))
        };
        let schools = v.total(B::Barracks) < v.count / if v.age == aoe_sdk::Age::Castle { 26 } else { 17 } + 1;
        if !schools && (o.bank.stone < 100 || o.bank.wood < 40) { return; }
        let mut towns = v.towns.clone();
        towns.sort_by_cached_key(|t| (foe(*t).map_or(i64::MAX, |f| distance_squared(f, *t)), *t));
        let bare = towns.iter().copied().find(|t| {
            ![B::WatchTower, B::GuardTower, B::Keep, B::Castle].iter().any(|k| near_by(*k, *t, 14))
        });
        let school = towns.iter().copied().find(|t| !near_by(B::Barracks, *t, 20));
        let tower_spot = bare.map(|t| foe(t).map_or(t, |f| toward(t, f, 7)));
        if let Some(at) = school
            && schools
            && open(B::Barracks) < 2 + v.count / 80
        {
            self.build(v, o, B::Barracks, at, 14, 3);
        }
        let price = v.building_cost(B::WatchTower);
        let kept = if self.grab.want > v.total(B::TownCenter) {
            v.building_cost(B::TownCenter).stone
        } else {
            0
        };
        let need_castle = v.can(B::Castle) && v.total(B::Castle)==0 && v.count>=45;
        if let Some(at) = tower_spot
            && (!need_castle || self.war.danger()>7.)
            && open(B::WatchTower) < 2 && (v.count>=100 || v.eco.stockpile().wood>310)
            && v.eco.stockpile().stone >= price.stone + kept
            && o.has(price)
        {
            self.build(v, o, B::WatchTower, at, 7, 3);
        }
    }
}
