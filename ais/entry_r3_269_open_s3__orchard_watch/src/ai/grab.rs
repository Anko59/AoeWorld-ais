//! The land grab. A chart of what lies in the ground grows with every town; crews of settlers walk
//! to the best places of it, the first of them while the Castle Age is still being learnt. Each town
//! then gets its kit: a Tower on the enemy's side and a Barracks of its own.
use super::{Ai, GOAL, NONE, Out, View, around, fort, gap, key, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, ResourceKind as R, Tech, TileCoord, Unit,
    UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

/// The side of a cell of the chart, in tiles.
const CELL: i32 = 12;
const CREW: usize = 6;
const MOST: usize = 16;

/// A crew on its way to found a town.
pub struct Trek {
    pub at: TileCoord,
    crew: BTreeSet<EntityId>,
    foundation: Option<TileCoord>,
    until: u64,
}

#[derive(Default)]
pub struct Grab {
    /// Wood, gold and stone of each cell, and a tile of the dearest of them.
    chart: BTreeMap<(i32, i32), ([u32; 3], TileCoord)>,
    looks: usize,
    pub treks: Vec<Trek>,
    walks: BTreeMap<EntityId, u64>,
    /// How many towns we want just now.
    pub want: usize,
    /// A crew or a plan waits for this much stone.
    pub short_stone: bool,
}

impl Ai {
    /// The Steward can order a camp between our decisions. Until
    /// the second town is paid for, prepay up to one town's worth
    /// of reseeds. A depleted farm may use one in the meantime.
    pub fn timber(v: &View<'_>) -> u32 {
        let lots: u32 = v.b.iter().filter(|b| b.kind() == B::Mill && b.complete())
            .map(|b| u32::from(b.state.farm_reseeds)).sum();
        lots * v.building_cost(B::Farm).wood
    }

    pub fn save_timber(&mut self, v: &View<'_>, o: &mut Out<'_>, target: u32, immediate: bool) -> u32 {
        let lot = v.building_cost(B::Farm).wood;
        if lot == 0 || !v.can(B::Farm) || v.done(B::Mill) == 0 { return 0; }
        let mut held = Self::timber(v);
        if v.castle() && (immediate || !self.grab.treks.is_empty()) && held + o.bank.wood >= target {
            for b in v.b.iter().filter(|b| b.kind() == B::Mill && b.complete()) {
                for _ in 0..b.state.farm_reseeds {
                    if o.bank.wood >= target || o.sent >= 87 { return 0; }
                    let order = Order::FarmReseed { building: b.id(), add: false };
                    self.send(o, order, "reallocate", NONE, 0);
                    o.bank.wood += lot;
                }
            }
            return 0;
        }
        if self.labor.direct {return held;}
        if let Some(b) = v.b.iter().find(|b| b.kind() == B::Mill && b.complete()) {
            let roof = if v.eco.free_population() < 3 { v.building_cost(B::House).wood } else { 0 };
            while held < target && o.bank.wood >= lot + roof && o.sent < 85 {
                let order = Order::FarmReseed { building: b.id(), add: true };
                self.send(o, order, "prepay", NONE, 0);
                o.bank.wood -= lot;
                held += lot;
            }
        }
        held
    }

    /// Reads the surroundings of one town at a time into the chart.
    fn chart(&mut self, v: &View<'_>) {
        if v.count < 16 || v.total(B::TownCenter) >= MOST || !self.due("chart", v.now, 10) {
            return;
        }
        let from =
            v.towns.get(self.grab.looks % v.towns.len().max(1)).copied().unwrap_or(v.home);
        self.grab.looks += 1;
        let area = around(from, 62);
        self.grab.chart.retain(|c, _| {
            let at = TileCoord::new(c.0 * CELL + CELL / 2, c.1 * CELL + CELL / 2);
            !area.contains(at)
        });
        for (slot, kind) in [R::Wood, R::Stone, R::Gold].into_iter().enumerate() {
            for n in v.w.resources_in(Some(kind), area) {
                let cell = (n.tile.x.div_euclid(CELL), n.tile.y.div_euclid(CELL));
                // Only accumulate cells cleared in this pass.
                if !area.contains(TileCoord::new(cell.0 * CELL + CELL / 2, cell.1 * CELL + CELL / 2)) {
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
                && !self.known.values().any(|k| fort(k.kind) && near(k.at(), at, 34))
                && !self.known.values().any(|k| near(k.at(), at, 20))
                && !self.banned(GOAL, key(at))
                && self.losses.iter().filter(|(_, l)| near(*l, at, 20)).count() < 2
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
            if !open(*at, if ours.len() < 4 { 17 } else { 22 }) {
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
                (sum[0] / 130).min(40) + (sum[1] / 90).min(16) + (sum[2] / 80).min(36);
            if worth < 14 {
                continue;
            }
            let walk = gap(v.hold(*at), *at) as i64;
            let foe =
                self.known.values().map(|k| gap(k.at(), *at) as i64).min().unwrap_or(90).min(90);
            spots.push((
                walk + (walk - 26).max(0) * 2
                    - if sum[0] >= 1800 && sum[2] >= 600 { 13 } else { 0 }
                    + gap(v.home, *at) as i64 / 3 - i64::from(worth) * 2 / 3 - foe / 3,
                *at,
            ));
        }
        spots.sort_unstable();
        // Check the leading sites for long walks round lakes before
        // committing six workers. A second choice on this bank can
        // start producing villagers a full minute sooner.
        let mut best=None;
        let mut checked=0;
        for (score,at) in spots.into_iter().take(14) {
            if best.is_some_and(|(leading,_)|leading<=score) {break;}
            if !v.approach(at) {continue;}
            let mut extra=0;
            if ours.len()<=5 {
                let from=v.hold(at);
                let end=self.standable(v,at);
                if v.w.land_known(from) {
                    let Some(route)=v.w.land_route(from,end) else {continue;};
                    let walk=route.windows(2).map(|w|gap(w[0],w[1])).sum::<f64>();
                    extra=((walk-gap(from,end)-5.).max(0.)*2.) as i64;
                }
            }
            if best.is_none_or(|old|(score+extra,at)<old) {best=Some((score+extra,at));}
            checked+=1;
            if checked>=4 {break;}
        }
        let best=best.map(|(_,at)|at);
        if best.is_some() || ours.len()>=6 {return best;}
        // When a forest is small or the scout went away very early the
        // survey may have no high-value cell left. The other benefit of
        // another town, a new queue, is already worth a short march.
        let mut fill=Vec::new();
        for (i,p) in v.towns.iter().enumerate() {
            if i>=4 {break;}
            for a in 0..16 {
                let t=a as f64 * std::f64::consts::FRAC_PI_8;
                let at=TileCoord::new(p.x+(20.*t.cos()) as i32,p.y+(20.*t.sin()) as i32);
                if !open(at,16) || v.w.passable(at)!=Some(true) {continue;}
                let dist = v.v.iter().map(|u|distance_squared(u.tile(),at)).min().unwrap_or(10000);
                let in_sight = v.w.visibility(at)!=aoe_sdk::Visibility::Unexplored;
                fill.push((!in_sight,dist,at));
            }
        }
        fill.sort_unstable();
        fill.into_iter().map(|x|x.2).find(|p| v.approach(*p))
    }

    /// Leads the crews, and sends the next one. The price of a town stands aside while a crew walks.
    pub fn settle(&mut self, v: &View<'_>, o: &mut Out<'_>, pressed: bool) {
        self.chart(v);
        let n = v.count;
        let men = v.men.len();
        let price = v.building_cost(B::TownCenter);
        let learning = v.studying(Tech::CastleAge);
        let castle = v.castle();
        self.grab.short_stone = false;
        if !castle && !learning {
            return;
        }
        let founded = v.total(B::TownCenter);
        let third = founded == 2 && n>=30 && v.towns.len()>=2 && (!pressed || men>=6)
            && (v.total(B::Farm)>=8 || v.eco.state.recent_deliveries[0]>=210 || o.bank.food>=400);
        let credit = if !self.labor.direct && ((founded == 1 && n>=18) || third) && o.bank.stone >= price.stone {
            self.save_timber(v, o, price.wood, false)
        } else { 0 };
        let mut reserve = price;
        reserve.wood = price.wood.saturating_sub(credit);
        let mut treks = std::mem::take(&mut self.grab.treks);
        treks.retain_mut(|trek| self.lead(v, o, trek, reserve));
        self.grab.treks = treks;

        let rising = founded - v.towns.len().min(founded);
        self.grab.want = match n {
            0..=29 => 2,
            30..=46 => 3,
            47..=67 => 4,
            68..=99 => 5,
            _ => 6 + (n - 100) / 28,
        }
        .min(MOST);
        let crews = match n {
            0..=69 => 1,
            70..=139 => 2,
            _ => 3,
        };
        // Few men are enough: a lost town costs less than one that was never founded.
        let guarded = men >= [0, 0, 0, 8, 15, 25][founded.min(5)] + founded.saturating_sub(5) * 8;
        if founded + self.grab.treks.len() >= self.grab.want
            || self.grab.treks.len() + rising >= crews
            || pressed && founded > 1
            || !guarded && founded > 1
        {
            return;
        }
        if o.bank.stone < price.stone {
            self.grab.short_stone = true;
            if castle && o.bank.gold >= 40 {
                o.bank.wood = o.bank.wood.saturating_sub(price.wood / 3);
            }
            return;
        }
        // The walk takes a minute or two: the crew leaves when most of the wood is there.
        let part = if learning && o.bank.wood+credit+90 >= price.wood || n >= 36 { 2 } else { 1 };
        let ready = (o.bank.wood + credit) * part >= price.wood;
        if self.banned(GOAL, key(v.home)) {return;}
        if !ready || !self.due("trek", v.now, 6) {
            o.save(reserve);
            return;
        }
        let Some(at) = self.homestead(v) else {
            self.ban(GOAL,key(v.home),v.now+28);
            return
        };
        o.save(reserve);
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
        let ground = self.standable(v,at);
        let crew: BTreeSet<EntityId> = hands
            .iter()
            .take(30)
            .map(|h| h.1)
            .filter(|id| v.w.unit(*id).is_some_and(|u| v.walk(u.tile(), ground)))
            .take(if n < 36 { CREW } else { CREW + 1 })
            .collect();
        if crew.len() < 3 {
            self.ban(GOAL, key(at), v.now + 300);
            return;
        }
        let far = hands.first().map_or(0, |h| h.0) as u64;
        eprintln!("{}s town {} to {at:?}, {far} tiles, {n} Villagers", v.now, founded + 1);
        o.busy.extend(crew.iter().copied());
        self.grab.treks.push(Trek { at, crew, foundation:None, until: v.now + 260 + far * 3 });
    }

    /// One crew. False when its work is done or hopeless.
    fn lead(&mut self, v: &View<'_>, o: &mut Out<'_>, trek: &mut Trek, reserve: aoe_sdk::Stockpile) -> bool {
        let crew: Vec<Unit> = v.v.iter().filter(|u| trek.crew.contains(&u.id())).copied().collect();
        trek.crew = crew.iter().map(Unit::id).collect();
        // The buildable tile may be well away from the planned one.
        // Match our own foundation before looking for a neighbouring town.
        let town = trek.foundation.and_then(|tile|v.b.iter().find(|b|
            b.kind()==B::TownCenter && b.footprint().min==tile)).or_else(||
            v.b.iter().find(|b| b.kind()==B::TownCenter && near(b.center(),trek.at,14)));
        if let Some(town) = town {
            if town.complete() || crew.is_empty() || v.now>trek.until {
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
                self.send(o, order, "raise town", NONE, 0);
            }
            return true;
        }
        let danger = v
            .foes
            .iter()
            .filter(|e| self.armed(v, e))
            .any(|e| crew.iter().any(|u| near(u.tile(), e.tile(), 9)));
        if crew.len() < 2 || v.now > trek.until || danger {
            eprintln!("{}s site {:?} given up", v.now, trek.at);
            self.ban(GOAL, key(trek.at), v.now + 500);
            return false;
        }
        o.busy.extend(trek.crew.iter().copied());
        let here = crew.iter().filter(|u| near(u.tile(), trek.at, 14)).count();
        // Build orders can send the crew straight to explored ground.
        // For later frontier towns let the crew screen the area first.
        if v.castle() && (v.towns.len() < 5 || here * 2 >= crew.len()) {
            let price = v.building_cost(B::TownCenter);
            if o.has(price) {
                trek.foundation=self.raise(v, o, B::TownCenter, trek.at, 13, &crew);
                if trek.foundation.is_none() {
                    self.ban(GOAL, key(trek.at), v.now + 3600);
                    return false;
                }
                return true;
            }
        }
        o.save(reserve);
        let to = self.standable(v, trek.at);
        for u in &crew {
            if !near(u.tile(), trek.at, 10)
                && self.grab.walks.get(&u.id()).is_none_or(|t| *t <= v.now)
            {
                self.grab.walks.insert(u.id(), v.now + if u.idle() { 6 } else { 25 });
                self.send(o, Order::Move { unit: u.id(), to }, "settlers", GOAL, key(to));
            }
        }
        true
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
        // The town nearest to an enemy first.
        let mut towns = v.towns.clone();
        towns.sort_by_key(|t| (foe(*t).map_or(i64::MAX, |f| distance_squared(f, *t)), *t));
        let bare = towns.iter().copied().find(|t| {
            !near_by(B::WatchTower, *t, 14)
                && !near_by(B::GuardTower, *t, 14)
                && !near_by(B::Keep, *t, 14)
                && !near_by(B::Castle, *t, 14)
        });
        let school = towns.iter().copied().find(|t| !near_by(B::Barracks, *t, 20));
        let tower_spot = bare.map(|t| foe(t).map_or(t, |f| toward(t, f, 7)));
        if let Some(at) = school
            && (!self.labor.direct || v.total(B::Barracks)<(v.count/21).max(1))
            && open(B::Barracks) < 2 + v.count / 80
        {
            self.build(v, o, B::Barracks, at, 14, 3);
        }
        self.keep(v,o);
        // A town comes before a Tower, unless stone for both is there.
        let price = v.building_cost(B::WatchTower);
        let kept = if self.grab.want > v.total(B::TownCenter) {
            v.building_cost(B::TownCenter).stone
        } else {
            0
        };
        if let Some(at) = tower_spot
            && (v.total(B::Castle) > 0 || !v.can(B::Castle)
                || v.total(B::WatchTower) == 0 || self.war.danger() > 5.0)
            && open(B::WatchTower) < 2
            && v.eco.stockpile().stone >= price.stone + kept
            && o.has(price)
        {
            self.build(v, o, B::WatchTower, at, 7, 3);
        }
    }
}
