//! The land grab. A chart of what lies in the ground grows with every town; crews of settlers walk
//! to the best places of it, the first of them while the Castle Age is still being learnt. Each town
//! then gets its kit: a Tower on the enemy's side and a Barracks of its own.
//! (From Crown Road r3_246. New here: the register of foreign land, friends included, crews that
//! leave blocked ground at once, and a plan of towns without a ceiling.)
use super::{Ai, GOAL, NONE, Out, RAISE, View, around, fort, gap, key, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, CommandResult, EntityId, Order, ResourceKind as R, Tech,
    TileCoord, TileRect, Unit, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// The side of a cell of the chart, in tiles.
const CELL: i32 = 12;
const CREW: usize = 6;
const MOST: usize = 84;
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
    /// Beyond the neighbours: nothing is put aside before the crew is there.
    far: bool,
    /// Where a ship lands the crew, until most of it is there.
    sea: Option<TileCoord>,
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
    /// The same as the chart for all the country we ever saw, read sheet by sheet.
    atlas: BTreeMap<(i32, i32), ([u32; 3], TileCoord)>,
    sheet: i32,
    /// Crews sent beyond the neighbours, and towns they founded there.
    pub colonies: (u32, u32),
    /// Since when no open ground is left on our own land; zero while there is some.
    pub full: u64,
}

fn heart(cell: (i32, i32)) -> TileCoord {
    TileCoord::new(cell.0 * CELL + CELL / 2, cell.1 * CELL + CELL / 2)
}

/// What lies in the ground of an area, by cells.
fn read(v: &View<'_>, area: TileRect, chart: &mut BTreeMap<(i32, i32), ([u32; 3], TileCoord)>) {
    chart.retain(|c, _| !area.contains(heart(*c)));
    for (slot, kind) in [R::Wood, R::Stone, R::Gold].into_iter().enumerate() {
        for n in v.w.resources_in(Some(kind), area) {
            let cell = (n.tile.x.div_euclid(CELL), n.tile.y.div_euclid(CELL));
            // Only cells cleared in this pass, or their stock would be counted twice.
            if !area.contains(heart(cell)) {
                continue;
            }
            let entry = chart.entry(cell).or_insert(([0; 3], n.tile));
            entry.0[slot] += u32::from(n.remaining);
            // The town stands at the gold; stone and wood are the second choice.
            if slot > 0 && entry.0[slot] == u32::from(n.remaining) {
                entry.1 = n.tile;
            }
        }
    }
}

impl Grab {
    /// A foreign seat somebody of us has just seen.
    pub fn note(&mut self, id: EntityId, at: TileCoord) {
        self.foreign.insert(id, at);
    }

    pub fn foreign(&self) -> impl Iterator<Item = EntityId> {
        self.foreign.iter().map(|f| *f.0)
    }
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
        read(v, around(from, 62), &mut self.grab.chart);
    }

    /// A sheet of the wide country, far from our towns too.
    fn survey_abroad(&mut self, v: &View<'_>) {
        const SHEET: i32 = 96;
        if v.count < 80 || !v.castle() || !self.due("atlas", v.now, 6) {
            return;
        }
        let (w, h) = v.w.map_size();
        let (across, down) = ((w + SHEET - 1) / SHEET, (h + SHEET - 1) / SHEET);
        let i = self.grab.sheet % (across * down);
        self.grab.sheet = i + 1;
        let at = TileCoord::new((i % across) * SHEET + SHEET / 2, (i / across) * SHEET + SHEET / 2);
        read(v, around(at, SHEET / 2), &mut self.grab.atlas);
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
        // Thousands of foreign roofs are known late in the game: they are looked up by squares.
        let mut roofs: BTreeMap<(i32, i32), Vec<TileCoord>> = BTreeMap::new();
        for f in self.grab.foreign.values() {
            roofs.entry((f.x.div_euclid(16), f.y.div_euclid(16))).or_default().push(*f);
        }
        let strangers = |at: TileCoord| -> usize {
            let (x, y) = (at.x.div_euclid(16), at.y.div_euclid(16));
            (y - 1..=y + 1)
                .flat_map(|b| (x - 1..=x + 1).map(move |a| (a, b)))
                .filter_map(|c| roofs.get(&c))
                .map(|l| l.iter().filter(|f| near(**f, at, 15)).count())
                .sum()
        };
        let open = |at: TileCoord, apart: i32| {
            !ours.iter().any(|t| near(*t, at, apart))
                && !self.grab.lost.iter().any(|(l, _)| near(*l, at, 14))
                && !self.known.values().any(|k| fort(k.kind) && near(k.at(), at, 34))
                && !self.known.values().any(|k| near(k.at(), at, 20))
                && !self.banned(GOAL, key(at))
                && self.losses.iter().filter(|(_, l)| near(*l, at, 20)).count() < 2
                && strangers(at) < 2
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
        // A wide country is searched in parts, one at each attempt.
        let parts = 1 + self.grab.chart.len() / 900;
        let turn = (v.now / 8) as usize % parts;
        for (cell, (_, at)) in self.grab.chart.iter().skip(turn).step_by(parts) {
            if !open(*at, if ours.len() < 5 { 18 } else { 22 }) {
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

    /// Good ground beyond the neighbours, for a realm that has no free country at its own doors. A
    /// claim needs no road to the others, and once the first town stands there, the next ones find
    /// their places round it by themselves.
    fn faraway(&self, v: &View<'_>) -> Option<TileCoord> {
        if self.grab.atlas.is_empty()
            || super::town::closing(v.now, 25)
            || self.grab.treks.iter().filter(|t| t.far).count() > v.count / 250
        {
            return None;
        }
        let ours: Vec<TileCoord> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .chain(self.grab.treks.iter().map(|t| t.at))
            .collect();
        let mut roofs: BTreeMap<(i32, i32), u32> = BTreeMap::new();
        let foreign = self.grab.foreign.values().copied();
        for f in foreign.chain(self.known.values().map(|k| k.at())) {
            *roofs.entry((f.x.div_euclid(16), f.y.div_euclid(16))).or_default() += 1;
        }
        let strangers = |at: TileCoord, r: i32| -> u32 {
            let (x, y) = (at.x.div_euclid(16), at.y.div_euclid(16));
            (y - r..=y + r)
                .flat_map(|b| (x - r..=x + r).map(move |a| (a, b)))
                .filter_map(|c| roofs.get(&c))
                .sum()
        };
        let parts = 1 + self.grab.atlas.len() / 900;
        let turn = (v.now / 8) as usize % parts;
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        for (cell, (_, at)) in self.grab.atlas.iter().skip(turn).step_by(parts) {
            let walk = gap(v.hold(*at), *at) as i64;
            if !(45..=300).contains(&walk)
                || ours.iter().any(|t| near(*t, *at, 24))
                || self.grab.lost.iter().any(|(l, _)| near(*l, *at, 14))
                || self.banned(GOAL, key(*at))
                || strangers(*at, 1) > 0
            {
                continue;
            }
            let stock = |r: i32| {
                let mut sum = [0_u32; 3];
                for dy in -r..=r {
                    for dx in -r..=r {
                        if let Some((c, _)) = self.grab.atlas.get(&(cell.0 + dx, cell.1 + dy)) {
                            for i in 0..3 {
                                sum[i] += c[i];
                            }
                        }
                    }
                }
                sum
            };
            // What the first town finds, and what is left for the next ones.
            let sum = stock(1);
            let worth = (sum[0] / 90).min(40) + (sum[1] / 90).min(12) + (sum[2] / 60).min(48);
            if worth < 24 {
                continue;
            }
            let wide = stock(3);
            let more = (wide[0] / 500).min(40) + (wide[2] / 200).min(40);
            let crowd = i64::from(strangers(*at, 3).min(30));
            spots.push((walk / 2 + crowd * 2 - i64::from(worth + more), *at));
        }
        spots.sort_unstable();
        spots.into_iter().take(12).map(|s| s.1).find(|at| v.approach(*at))
    }

    /// Good ground across the water that nobody holds, and the shore where a ship lands.
    fn overseas(&self, v: &View<'_>) -> Option<(TileCoord, TileCoord)> {
        if !self.ferry.open()
            || self.grab.atlas.is_empty()
            || v.count < 90
            || super::town::closing(v.now, 25)
            || self.grab.treks.iter().any(|t| t.sea.is_some())
        {
            return None;
        }
        let ours: Vec<TileCoord> =
            v.b.iter().filter(|b| b.kind() == B::TownCenter).map(Building::center).collect();
        let mut roofs: BTreeMap<(i32, i32), u32> = BTreeMap::new();
        let foreign = self.grab.foreign.values().copied();
        for f in foreign.chain(self.known.values().map(|k| k.at())) {
            *roofs.entry((f.x.div_euclid(16), f.y.div_euclid(16))).or_default() += 1;
        }
        let strangers = |at: TileCoord| -> u32 {
            let (x, y) = (at.x.div_euclid(16), at.y.div_euclid(16));
            (y - 1..=y + 1)
                .flat_map(|b| (x - 1..=x + 1).map(move |a| (a, b)))
                .filter_map(|c| roofs.get(&c))
                .sum()
        };
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        for (cell, (_, at)) in &self.grab.atlas {
            if ours.iter().any(|t| near(*t, *at, 22))
                || self.grab.lost.iter().any(|(l, _)| near(*l, *at, 14))
                || self.banned(GOAL, key(*at))
                || strangers(*at) > 0
            {
                continue;
            }
            let mut sum = [0_u32; 3];
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some((c, _)) = self.grab.atlas.get(&(cell.0 + dx, cell.1 + dy)) {
                        for i in 0..3 {
                            sum[i] += c[i];
                        }
                    }
                }
            }
            let worth = (sum[0] / 90).min(40) + (sum[1] / 90).min(12) + (sum[2] / 60).min(48);
            if worth >= 16 {
                spots.push((gap(v.hold(*at), *at) as i64 / 3 - i64::from(worth), *at));
            }
        }
        spots.sort_unstable();
        spots
            .into_iter()
            .map(|s| s.1)
            .filter(|at| !v.approach(*at))
            .take(8)
            .find_map(|at| self.shore(v, at, 24, false).map(|s| (at, s)))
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
        if !v.castle() || v.count < 24 * ours.len() {
            return None;
        }
        let (w, h) = v.w.map_size();
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        // A great realm looks at a third of its towns each time.
        let part = if v.towns.len() > 40 { 3 } else { 1 };
        for town in v.towns.iter().skip((v.now / 40) as usize % part).step_by(part) {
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
        if v.towns.len() < MOST {
            self.chart(v);
            self.survey_abroad(v);
        }
        let n = v.count;
        let men = v.men.len() + v.away.len();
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
            0..=31 => 2,
            32..=50 => 3,
            51..=70 => 4,
            71..=94 => 5,
            _ => 6 + (n - 95) / 24,
        }
        .min(MOST);
        let crews = match n {
            0..=69 => 1,
            70..=139 => 2,
            140..=219 => 3,
            220..=399 => 4,
            400..=799 => 5,
            _ => 7,
        };
        // Few men are enough: a lost town costs less than one that was never founded.
        let guarded = men >= [0, 0, 0, 8, 18, 30][founded.min(5)] + founded.saturating_sub(5) * 8;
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
        // The walk takes a minute or two: the crew leaves when most of the wood is there.
        let part = if learning || n >= 48 { 2 } else { 1 };
        let ready = o.bank.wood * part >= price.wood;
        if !self.due_soon("trek", v.now) {
            // No site was found a moment ago: the wood is not held back for nothing.
            return;
        }
        o.save(price);
        if !ready || !self.due("trek", v.now, 8) {
            return;
        }
        let door = self.homestead(v);
        let colony = if door.is_none() { self.faraway(v) } else { None };
        if door.or(colony).is_some() {
            self.grab.full = 0;
        } else if self.grab.full == 0 {
            self.grab.full = v.now;
        }
        let isle = if door.or(colony).is_none() { self.overseas(v) } else { None };
        let sea = isle.map(|i| i.1);
        let colony = colony.or(isle.map(|i| i.0));
        let far_away = colony.is_some();
        let Some(at) = door.or(colony).or_else(|| self.infill(v)) else {
            self.put_off("trek", v.now + if v.towns.len() > 40 { 70 } else { 40 });
            return;
        };
        // Whoever crosses the water starts at the quay.
        let quay = self.ferry.quay().filter(|_| sea.is_some());
        let start = quay.unwrap_or(at);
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
                (gap(u.tile(), start) as i64 + extra, u.id())
            })
            .collect();
        hands.sort_unstable();
        let camp = quay.unwrap_or_else(|| self.standable(v, at));
        let crew: BTreeSet<EntityId> = hands
            .iter()
            .take(30)
            .map(|h| h.1)
            .filter(|id| v.w.unit(*id).is_some_and(|u| v.walk(u.tile(), camp)))
            .take(if sea.is_some() { 12 } else if n < 45 { CREW - 1 } else { CREW })
            .collect();
        if crew.len() < 3 {
            self.ban(GOAL, key(at), v.now + 300);
            return;
        }
        let far = hands.first().map_or(0, |h| h.0) as u64;
        if n < 260 || far_away {
            let what = if sea.is_some() { "colony by sea" } else if far_away { "colony" } else if door.is_some() { "town" } else { "yard" };
            eprintln!("{}s {what} {} to {at:?}, {far} tiles, {n} Villagers", v.now, founded + 1);
        }
        o.busy.extend(crew.iter().copied());
        let before =
            v.b.iter().filter(|b| b.kind() == B::TownCenter).map(Building::id).collect();
        self.grab.colonies.0 += u32::from(far_away);
        let until = v.now + if sea.is_some() { 560 } else { 220 + far * 3 };
        self.grab.treks.push(Trek { at, crew, until, tries: 0, before, far: far_away, sea });
    }

    /// One crew. False when its work is done or hopeless.
    fn lead(&mut self, v: &View<'_>, o: &mut Out<'_>, trek: &mut Trek) -> bool {
        let mut crew: Vec<Unit> =
            v.v.iter().filter(|u| trek.crew.contains(&u.id())).copied().collect();
        if let Some(shore) = trek.sea {
            let afloat: Vec<EntityId> =
                trek.crew.iter().filter(|id| self.ferry.sails(v.w, **id)).copied().collect();
            trek.crew = crew.iter().map(Unit::id).chain(afloat).collect();
            o.busy.extend(trek.crew.iter().copied());
            let (over, here): (Vec<Unit>, Vec<Unit>) =
                crew.iter().partition(|u| v.w.land_reachable(shore, u.tile()));
            if over.len() * 10 >= trek.crew.len() * 7 && over.len() >= 3 {
                trek.sea = None;
                trek.until = v.now + 200 + gap(shore, trek.at) as u64 * 3;
                crew = over;
            } else {
                if trek.crew.len() >= 3 && v.now <= trek.until {
                    self.ferry.call(here.iter().map(Unit::id).collect(), shore);
                    return true;
                }
                eprintln!("{}s nobody crossed to {:?}", v.now, trek.at);
                self.ban(GOAL, key(trek.at), v.now + 600);
                self.grab.lost.push((trek.at, v.now + 900));
                return false;
            }
        }
        trek.crew = crew.iter().map(Unit::id).collect();
        let town = v.b.iter().find(|b| {
            b.kind() == B::TownCenter
                && !trek.before.contains(&b.id())
                && near(b.center(), trek.at, if b.complete() { 16 } else { 20 })
        });
        if let Some(town) = town {
            if town.complete() || crew.is_empty() {
                self.grab.colonies.1 += u32::from(trek.far && town.complete());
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
        o.busy.extend(trek.crew.iter().copied());
        let here = crew.iter().filter(|u| near(u.tile(), trek.at, 14)).count();
        if v.castle() && (here * 2 >= crew.len() || trek.tries < 2 && !trek.far) {
            let price = v.building_cost(B::TownCenter);
            if o.has(price) {
                trek.tries += 1;
                // Each refusal looks a little further round the place, not one tile beside it.
                const STEP: [(i32, i32); 6] = [(0, 0), (0, 0), (6, 0), (-6, 0), (0, 6), (0, -6)];
                let step = STEP[(trek.tries as usize - 1) % 6];
                let at = TileCoord::new(trek.at.x + step.0, trek.at.y + step.1);
                self.raise(v, o, B::TownCenter, at, 11, &crew);
                if self.land.no_site {
                    self.ban(GOAL, key(trek.at), v.now + 3600);
                    self.grab.lost.push((trek.at, v.now + 900));
                    return false;
                }
                return true;
            }
            o.save(price);
        } else if !trek.far || here > 0 {
            o.save(v.building_cost(B::TownCenter));
        }
        let to = self.standable(v, trek.at);
        for u in &crew {
            if !near(u.tile(), trek.at, 10) && (!v.castle() || trek.tries > 1 || trek.far)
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
        let schools = v.total(B::Barracks)<v.count/17+1;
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
        if let Some(at) = tower_spot
            && open(B::WatchTower) < 2 && (v.count>=100 || v.eco.stockpile().wood>310)
            && v.eco.stockpile().stone >= price.stone + kept
            && o.has(price)
        {
            self.build(v, o, B::WatchTower, at, 7, 3);
        }
    }
}
