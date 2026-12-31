//! The land grab. A chart of what lies in the ground grows with every town; crews of settlers walk
//! to the best places of it, the first of them while the Castle Age is still being learnt. Each town
//! then gets its kit: a Tower on the enemy's side and a Barracks of its own.
//! (From Crown Road r3_246. New here: the register of foreign land, friends included, crews that
//! leave blocked ground at once, and a plan of towns without a ceiling.)
use super::{Ai, GOAL, NONE, Out, RAISE, View, around, fort, gap, key, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, CommandResult, EntityId, Order, ResourceKind as R, Tech,
    TileCoord, Unit, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// The side of a cell of the chart, in tiles.
const CELL: i32 = 12;
const CREW: usize = 6;
const MOST: usize = 40;
/// How many entity numbers one decision looks up for the register of foreign land.
const PAGE: u32 = 650;

/// A crew on its way to found a town.
pub struct Trek {
    pub at: TileCoord,
    crew: BTreeSet<EntityId>,
    until: u64,
    /// Foundations asked for here so far.
    tries: u32,
    /// The Town Centers that stood when the crew left: none of them is the one it founds.
    before: BTreeSet<EntityId>,
    marker: Option<TileCoord>,
}

#[derive(Default)]
pub struct Grab {
    /// Wood, stone and gold of each cell, and a tile of the dearest of them.
    chart: BTreeMap<(i32, i32), ([u32; 3], TileCoord)>,
    looks: usize,
    pub treks: Vec<Trek>,
    walks: BTreeMap<EntityId, u64>,
    /// How many towns we want just now.
    pub want: usize,
    /// A crew or a plan waits for this much stone.
    pub short_stone: bool,
    /// Every building of somebody else we ever saw, friends too: nobody settles there.
    foreign: BTreeMap<EntityId, TileCoord>,
    page: u32,
    last: u32,
    /// Ground where a crew found no place, and until when it is left alone.
    lost: Vec<(TileCoord, u64)>,
}

fn heart(cell: (i32, i32)) -> TileCoord {
    TileCoord::new(cell.0 * CELL + CELL / 2, cell.1 * CELL + CELL / 2)
}

impl Ai {
    /// Reads a page of the numbers of all buildings. The SDK lists only hostile ones, so the
    /// towns of friends would look like free land.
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

    /// Reads the surroundings of one town at a time into the chart.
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
                // Only cells cleared in this pass, or their stock would be counted twice.
                if self.banned(super::NODE,n.id) || !area.contains(heart(cell)) {
                    continue;
                }
                let entry = self.grab.chart.entry(cell).or_insert(([0; 3], n.tile));
                entry.0[slot] += u32::from(n.remaining);
                // The town stands at the gold; stone and wood are the second choice.
                if slot > 0 && entry.0[slot] == u32::from(n.remaining) {
                    entry.1 = n.tile;
                }
            }
        }
    }

    /// The best place for a town that nobody holds, not too far from one of ours.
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
        // Conquered ground first: fields and forests are there, and the war is next door.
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
            // A grown realm needs yards and fields more than another forest.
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

    /// No open country is left: one more yard between our own towns. It trains people and saves
    /// walks, even where nothing new lies in the ground.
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

    /// Leads the crews, and sends the next one. The price of a town stands aside while a crew walks.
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
        // Few men are enough: a lost town costs less than one that was never founded.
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
        // The first Castle keeps what was gathered for it: the fifth town can wait for that.
        if founded >= 4 && self.first_castle(v) && v.eco.stockpile().stone >= 250 {
            return;
        }
        if o.bank.stone < price.stone {
            self.grab.short_stone = true;
            if castle && v.eco.state.recent_deliveries[3] > 0 {
                o.bank.wood = o.bank.wood.saturating_sub(price.wood / 3);
            }
            return;
        }
        // The walk takes a minute or two: the crew leaves when most of the wood is there.
        let part = if learning || n >= 30 { 2 } else { 1 };
        let ready = o.bank.wood * part >= price.wood;
        if !self.due_soon("trek", v.now) {
            // No site was found a moment ago: the wood is not held back for nothing.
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

    /// One crew. False when its work is done or hopeless.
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
        // Somebody built there while the crew walked, or the ground refuses every foundation.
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
            // Do not pay seven people to wait for a distant wood delivery.
            o.save(v.building_cost(B::TownCenter));
            return true;
        }
        o.busy.extend(trek.crew.iter().copied());
        let here = crew.iter().filter(|u| near(u.tile(), trek.at, 14)).count();
        if v.castle() && (here * 2 >= crew.len() || trek.tries<2) {
            let price = v.building_cost(B::TownCenter);
            if o.has(price) {
                trek.tries += 1;
                // Each refusal looks a little further round the place, not one tile beside it.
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

    /// Whether many foreign buildings stand round a place.
    pub fn abroad(&self, at: TileCoord, reach: i32) -> bool {
        self.grab.foreign.values().filter(|f| near(**f, at, reach)).take(3).count() >= 3
    }

    /// A foundation that cannot be worked on counts as hopeless much sooner.
    pub fn hopeless(&mut self, building: u64, r: CommandResult) {
        if matches!(
            r,
            CommandResult::RejectedInvalidPlacement | CommandResult::RejectedUnreachable
        ) {
            *self.strikes.entry((NONE, building)).or_insert(0) += 3;
        }
    }

    /// The kit of each town: a Tower on the enemy's side, and a Barracks of its own.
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
        // The town nearest to an enemy first.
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
        // A town comes before a Tower, unless stone for both is there.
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
