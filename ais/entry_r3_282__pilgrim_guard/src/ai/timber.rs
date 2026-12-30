//! Cut the next wood before the current one is exhausted. The limiting
//! factor is often the number of trees within carrying range of a camp.
//! Keep a stock estimate and scout for the next usable stand.
use super::{Ai, View, Out, NODE, GOAL, KIND, around, key, near, fort};
use aoe_sdk::{
    TileCoord, EntityId, ResourceKind as R, BuildingKind as B, Visibility,
    distance_squared, Order, UnitKind as U,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Timber {
    pub places: usize,
    pub stock: usize,
    pub empty: bool,
    destination: Option<TileCoord>,
    next: u64,
    pub last_seen: u64,
    remote_until: u64,
    guides: BTreeMap<EntityId, (TileCoord, u64)>,
    visited: BTreeMap<TileCoord, u64>,
}

#[derive(Default)]
struct Wood {
    value: i32,
    trees: i32,
    seen: i32,
    best: Option<(i32, TileCoord)>,
}

impl Ai {
    pub fn timber_supply(&mut self, v: &View<'_>) {
        if !self.due("timber count", v.now, if v.count < 70 { 10 } else { 22 }) {
            return;
        }
        let mut counted = BTreeSet::new();
        let mut stock = 0;
        let mut room = 0;
        for b in v.b.iter().filter(|b| matches!(b.kind(), B::TownCenter | B::LumberCamp))
        {
            let at = b.center();
            for node in v.w.resources_in(Some(R::Wood), around(at, 10)) {
                if !near(at, node.tile, 11) || self.banned(NODE, node.id)
                    || !counted.insert(node.id)
                {
                    continue;
                }
                let visible = v.w.visibility(node.tile) == Visibility::Visible;
                stock += node.remaining as usize / if visible { 1 } else { 2 };
                room += if visible && node.remaining >= 25 { 2 } else { 1 };
            }
        }
        let forest = &mut self.timber;
        forest.stock = stock;
        forest.places = room.min(stock / 36 + 2);
        if stock > 400 || v.eco.state.recent_deliveries[1] > 120 {
            forest.last_seen = v.now;
        }
    }

    pub fn lumber_short(&self, v: &View<'_>) -> bool {
        let n = v.count;
        let s = v.eco.stockpile();
        n >= 14 && s.wood < (200 + n.min(350)) as u32
            && (self.timber.stock < (n * 10).max(270) || self.timber.places < n / 6
                || (v.eco.state.recent_deliveries[1] as usize) < n * 2)
    }

    /// On steppe or desert the cost of each new farm is denominated
    /// in gold. Do not extrapolate growth from a large idle population.
    pub fn treeless(&self, v: &View<'_>) -> bool {
        let n = v.count;
        let rate = v.eco.state.recent_deliveries[1] as usize;
        v.castle() && v.done(B::Market) > 0 && n >= 23 && v.eco.stockpile().wood < 455
            && rate < n.max(45)
            && (self.timber.stock < (n * 5).max(230) || rate == 0 && self.timber.empty)
    }

    // Until the second town, a two-minute walk for ten loggers
    // can consume the whole food surplus needed for Castle Age.
    // Prefer a nearby mine plus exchange while wood is still cheap.
    // A town without a route to Market must still take the long walk.
    pub fn timber_limit(&self, v: &View<'_>) -> i32 {
        if v.count >= 72 || !v.can(B::Market) { return 200; }
        let r = v.eco.state.recent_deliveries;
        let s = v.eco.stockpile();
        let working = v.done(B::Market) > 0;
        let soon = v.total(B::Market) > 0 || v.done(B::Mill) > 0
            && (s.wood >= v.building_cost(B::Market).wood
                || s.wood >= 85 && (r[1] >= 55 || self.timber.stock > 170));
        if !soon || self.town.boxed && !working { return 200; }
        if working && v.eco.market_prices().wood > 170 { return 130; }
        let miners = r[2] >= 80 || self.mines.good >= 6 || s.gold >= 190;
        let ample = miners || !working && v.total(B::MiningCamp) > 0;
        if v.count < 34 && ample { 42 }
        else if v.count < 45 && ample { 58 }
        else if miners { 77 }
        else { 107 }
    }

    // One search near a few towns, rotating the start so the cost doesn't
    // scale as the square of a successful realm's radius. Score the actual
    // remaining wood only once, even if several towns can see it.
    fn timber_site(&mut self, v: &View<'_>, emergency: bool) -> Option<TileCoord> {
        let mut cells: BTreeMap<(i32, i32), Wood> = BTreeMap::new();
        let camps: Vec<_> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::LumberCamp)
            .map(|b| b.center())
            .collect();
        let mut towns = v.towns.clone();
        if towns.is_empty() {
            towns.push(v.home);
        }
        let start = (v.now / 10) as usize % towns.len();
        towns.rotate_left(start);
        towns.truncate(if emergency { 4 } else { 2 });
        let radius = if self.timber.empty && emergency {
            132
        } else if emergency {
            67
        } else {
            41
        };
        let limit = self.timber_limit(v);
        let radius = radius.min(limit);
        if radius > 110 {
            towns.truncate(2);
        }
        for (i, town) in towns.iter().enumerate() {
            for p in v.w.resources_in(Some(R::Wood), around(*town, radius)) {
                let t = p.tile;
                if towns[..i].iter().any(|a| around(*a, radius).contains(t))
                    || self.banned(NODE, p.id) || self.banned(GOAL, key(t))
                {
                    continue;
                }
                let dist = distance_squared(*town, t);
                if dist < 36 || dist > i64::from(limit) * i64::from(limit)
                    || dist > 42*42 && v.count < 90 && self.timber.remote_until > v.now
                    || camps.iter().any(|a| near(*a, t, if emergency { 6 } else { 8 }))
                {
                    continue;
                }
                let visible = v.w.visibility(t) == Visibility::Visible;
                let entry = cells.entry((t.x / 8, t.y / 8)).or_default();
                entry.trees += 1;
                entry.value += i32::from(p.remaining);
                entry.seen += i32::from(visible);
                let d = (dist as f64).sqrt() as i32;
                let candidate = (d + if visible { 0 } else { 6 }, t);
                if entry.best.is_none_or(|b| candidate < b) {
                    entry.best = Some(candidate);
                }
            }
        }
        let mut scores = Vec::new();
        for (&(x, y), c) in &cells {
            let Some((d, t)) = c.best else { continue };
            let mut stock = c.value;
            for k in [(x - 1, y), (x, y - 1), (x + 1, y), (x, y + 1)] {
                if let Some(q) = cells.get(&k) {
                    stock += q.value / 3;
                }
            }
            if stock < if emergency { 220 } else { 460 }
                || c.trees < if emergency { 2 } else { 4 }
            {
                continue;
            }
            let gain = stock.min(2600) / 32 + c.trees.min(13) * 2 + c.seen.min(5) * 4;
            scores.push((2 * d + (d - 32).max(0) - gain + self.detour(t) * 3, t));
        }
        scores.sort_unstable();
        scores
            .into_iter()
            .take(35)
            .map(|s| s.1)
            .find(|&t| {
                !self.cursed(t, 7) && !self.abroad(t, 7)
                    && !self
                        .known
                        .values()
                        .any(|k| near(k.at(), t, if fort(k.kind) { 17 } else { 8 }))
                    && !self.losses.iter().rev().take(15).any(|l| near(l.1, t, 12))
                    && !v
                        .foes
                        .iter()
                        .take(100)
                        .any(|e| self.armed(v, e) && near(e.tile(), t, 13))
                    && v.approach(t)
            })
    }

    pub fn lumber(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let n = v.count;
        let camp = B::LumberCamp;
        let have = v.done(camp);
        let building = v.total(camp) - have;
        let rate = v.eco.state.recent_deliveries[1] as usize;
        let s = v.eco.stockpile();
        let urgent = self.lumber_short(v);
        if n < 12 || building > n / 105 || self.banned(KIND, camp as u64) {
            return;
        }
        // Once the first remote loggers are in place, let them
        // finance a new town before founding a row of adjacent camps.
        if n <= 38 && have >= 2 && v.total(B::TownCenter) == 1
            && (v.castle() || v.studying(aoe_sdk::Tech::CastleAge))
            && self.timber.stock >= 390 && self.timber.places >= 7 && rate >= 50 {
            return;
        }
        if !urgent
            && (s.wood > if v.castle() { 1150 } else { 345 }
                || (!v.castle() && self.timber.stock > 580 && have >= 1)
                || (rate >= n * 7 && self.timber.stock > n * 15)
                || (self.timber.stock > n * 24 && have * 27 > n && rate > n * 3))
        {
            return;
        }
        if self.timber.next <= v.now {
            let spot = self.timber_site(v, urgent);
            self.timber.destination = spot;
            self.timber.empty = spot.is_none();
            self.timber.next = v.now
                + if spot.is_some() { 22 } else if urgent { 15 } else { 32 };
        }
        if let Some(t) = self.timber.destination {
            if !near(t, v.hold(t), self.timber_limit(v)) {
                self.timber.destination = None;
                return;
            }
            let remote = !near(t, v.hold(t), 42);
            if self.build(v, o, camp, t, 4, if urgent && !remote { 3 } else { 2 }) {
                // A new work site won't show up in deliveries while
                // the crew is still on the road. Give them one trip.
                if remote {
                    self.timber.remote_until = v.now + 85 + super::gap(t, v.hold(t)) as u64;
                }
                self.timber.destination = None;
                self.timber.next = v.now + if urgent { 8 } else { 18 };
            } else if self.land.no_site {
                self.ban(GOAL, key(t), v.now + 400);
                self.timber.destination = None;
                self.timber.next = v.now + 4;
            }
        }
    }

    // If even a remote camp is unavailable, uncover the fog around the
    // outskirts. Avoid ordering the same unreachable trip indefinitely.
    pub fn pioneer(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.now < 580 || self.timber_limit(v) <= 58 || !self.timber.empty || !self.lumber_short(v) || v.count < 19 {
            return;
        }
        self.timber
            .guides
            .retain(|&id, &mut (dest, until)| {
                if let Some(u) = v.w.unit(id) && u.mine && v.now < until
                    && !near(u.tile(), dest, 5) && !u.idle()
                {
                    o.busy.insert(id);
                    return true;
                }
                false
            });
        if !self.due("pioneer", v.now, 10) {
            return;
        }
        let idle = v.v.iter().filter(|u| u.idle()).take(55).count();
        let quota = 1 + idle / 11;
        if self.timber.guides.len() >= quota {
            return;
        }
        self.timber.visited.retain(|_, t| *t > v.now);
        let mut towns = v.towns.clone();
        if towns.is_empty() {
            towns.push(v.home);
        }
        let start = (v.now / 12) as usize % towns.len();
        towns.rotate_left(start);
        let (w, h) = v.w.map_size();
        let mut goals = Vec::new();
        for t in towns.iter().take(4) {
            for radius in [27., 45., 67., 91., 122., 151.] {
                for j in 0..24 {
                    let a = (j as f64 + 0.1) * std::f64::consts::TAU / 24.;
                    let dest = TileCoord::new(
                        t.x + (a.cos() * radius) as i32,
                        t.y + (a.sin() * radius) as i32,
                    );
                    if dest.x < 3 || dest.y < 3 || dest.x >= w - 3 || dest.y >= h - 3
                        || self.banned(GOAL, key(dest))
                        || v.w.visibility(dest) != Visibility::Unexplored
                        || self.timber.visited.keys().any(|p| near(dest, *p, 16))
                    {
                        continue;
                    }
                    let from = super::toward(*t, dest, radius as i32 - 10);
                    let edge = v.w.land_known(from);
                    goals.push((radius as i32 + if edge { 0 } else { 25 }, dest));
                }
            }
        }
        goals.sort_unstable();
        for (_, to) in goals.into_iter().take(24) {
            if self.covered(to, 22)
                || self.timber.visited.keys().any(|p| near(to, *p, 16))
            {
                continue;
            }
            let guide = v
                .v
                .iter()
                .filter(|u| u.idle() && !o.busy.contains(&u.id()))
                .min_by_key(|u| distance_squared(u.tile(), to))
                .copied()
                .or_else(|| {
                    v
                        .w
                        .my_units(Some(U::Steward))
                        .into_iter()
                        .find(|u| !o.busy.contains(&u.id()))
                });
            let Some(u) = guide else {
                break;
            };
            let unit = u.id();
            let from = u.tile();
            // The edge of the connected known terrain is usually a
            // better first destination than a blind trip over water.
            let goal = v
                .w
                .land_frontier(from, to)
                .filter(|at| !near(from, *at, 8) && !near(*at, to, 7))
                .map(|at| self.standable(v, at))
                .unwrap_or(to);
            if self.banned(GOAL, key(goal)) {
                continue;
            }
            o.busy.insert(unit);
            self.timber.visited.insert(to, v.now + 390);
            self.timber.guides.insert(unit, (goal, v.now + 135));
            self.send(o, Order::Move { unit, to: goal }, "seek forest", GOAL, key(goal));
            if self.timber.guides.len() >= quota {
                break;
            }
        }
    }
}
