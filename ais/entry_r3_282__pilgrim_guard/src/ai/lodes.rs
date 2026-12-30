//! Gold has five jobs per tile and never runs out. The constraint
//! is how many of those jobs have a SHORT round trip, particularly
//! once the town must import its wood. Stone instead is exhaustible.
use super::{Ai, View, Out, near, fort, around, key, gap, NODE, GOAL, KIND};
use aoe_sdk::{TileCoord, EntityId, ResourceKind as R, BuildingKind as B, Visibility, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Mines {
    gold: BTreeMap < u64, TileCoord>,
    // A tile with a full complement may refuse a gather order. The
    // opening isn't a new place to found a second camp in that case.
    reserved: BTreeMap<EntityId, (u64, u64)>,
    pub good: usize,
    pub next: u64,
    pub stone: u64,
    pub seats: usize,
    pub promise: Option<(R, TileCoord, u64)>,
    pub short: u64,
}

impl Mines {
    pub fn booked(&self, unit: EntityId) -> bool { self.reserved.contains_key(&unit) }

    pub fn promise_job(&mut self, unit: EntityId, node: u64, now: u64) {
        self.reserved.insert(unit, (node, now));
    }
    pub fn cancel(&mut self, unit: EntityId) {
        self.reserved.remove(&unit);
    }

    /// The client omits the resource id from the worker record. Keep
    /// accepted hires, but reconcile them with visible workers at the
    /// mine, since the engine can fill an adjacent vein instead.
    pub fn occupied(&mut self, v: &View<'_>) -> BTreeMap < u64, i32> {
        let mut used = BTreeMap::new();
        self.reserved.retain(|id, (_, t)| {
            v.w.unit(*id).is_some_and(|u| u.mine && u.alive() &&
                (v.now< * t + 5 || u.state.gathering == Some(R::Gold)))
        });
        for u in v.v.iter().filter(|u| u.state.gathering == Some(R::Gold)) {
            let unit = u.id();
            let held = self.reserved.get(&unit).copied();
            let at = u.tile();
            if held.is_some_and(|(node, t)|v.now < t + 18 ||
                self.gold.get(&node).is_some_and(|p| near(*p, at, 4)) && v.now < t + 100) { continue; }
            if !u.state.moving && !u.state.planning {
                let found = self.gold.iter().filter(|(_, p)|near(at, **p, 3))
                    .min_by_key(|(id, p)|(distance_squared(at, **p), **id));
                if let Some((&node, _)) = found { self.promise_job(unit, node, v.now); }
            }
        }
        for &(node, _) in self.reserved.values() { *used.entry(node).or_default() += 1; }
        used
    }
}

impl Ai {
    pub fn measure_mines(&mut self, v: &View<'_>) {
        let mut best = BTreeMap::<u64, (usize, TileCoord)>::new();
        let mut stone = BTreeSet::new();
        for b in v.b.iter().filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::MiningCamp)) {
            let at = b.center();
            for node in v.w.resources_in(Some(R::Gold), around(at, 9)) {
                let d = gap(node.tile, at) as i32 - b.kind().side() / 2;
                let slots = if d <= 2 { 5 } else if d <= 4 { 4 } else if d <= 6 { 3 } else { 1 };
                let slots = if v.w.visibility(node.tile) == Visibility::Visible { slots } else { slots.min(2) };
                let x = best.entry(node.id).or_insert((0, node.tile));
                x.0 = x.0.max(slots);
            }
            for node in v.w.resources_in(Some(R::Stone), around(at, 7)) {
                if node.remaining > 12 && !self.banned(NODE, node.id) { stone.insert(node.id); }
            }
        }
        self.mines.good = best.values().map(|p| p.0).sum();
        self.mines.seats = best.len() * 5;
        self.mines.gold = best.into_iter().map(|(id, (_, at))|(id, at)).collect();
        self.land.gold_room = self.mines.seats;
        self.land.stone_room = stone.len() * 5;
        let rate = v.eco.state.recent_deliveries[2] as usize;
        let n = v.count;
        let fail = v.castle() && n >= 30 && v.eco.stockpile().gold < 460
            && rate < n * 3 && (self.work.census[2] * 6 < n || rate < self.work.census[2] * 13);
        if !fail { self.mines.short = v.now; }
    }

    fn prospect(&self, v: &View<'_>, kind: R, reach: i32) -> Option<TileCoord> {
        let mut centers = v.towns.clone();
        if centers.is_empty() { centers.push(v.home); }
        let start = (v.now / 10) as usize % centers.len();
        centers.rotate_left(start);
        let existing: Vec<_> = v.b.iter().filter(|b| matches!(b.kind(), B::TownCenter | B::MiningCamp))
            .map(|b| b.center()).collect();
        let mut seen = BTreeSet::new();
        let mut sites = BTreeMap::<(i32, i32), (i32, i32, Option<(i32, TileCoord)>)>::new();
        // Keep only the best approach to each six-tile area. Inspect a
        // small rotating subset of the realm for the next new site.
        for center in centers.iter().take(4) {
            for node in v.w.resources_in(Some(kind), around(*center, reach)) {
                let t = node.tile;
                if !seen.insert(node.id) || self.banned(GOAL, key(t)) ||
                    kind == R::Stone && (node.remaining < 50 || self.banned(NODE, node.id))
                    || existing.iter().any(|p| near(*p, t, 6)) { continue; }
                let visible = v.w.visibility(t) == Visibility::Visible;
                let entry = sites.entry((t.x / 6, t.y / 6)).or_default();
                entry.0 += if kind == R::Gold { 1 } else { i32::from(node.remaining.min(600)) / 100 };
                entry.1 += i32::from(visible);
                let d = gap(t, v.hold(t)) as i32;
                let priority = d + 3 * self.detour(t) + if visible { 0 } else { 7 };
                let item = (priority, t);
                if entry.2.is_none_or(|old| item < old) { entry.2 = Some(item); }
            }
        }
        let mut queue = Vec::new();
        for (&(x, y), &(mut stock, light, point)) in &sites {
            let Some((cost, t)) = point else { continue };
            stock *= 3;
            for k in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                stock += sites.get(&k).map_or(0, |p| p.0);
            }
            let bonus = if kind == R::Gold { stock.min(15) * 3 } else { stock.min(25) };
            queue.push((cost + (cost - 36).max(0) - bonus - light.min(3) * 2, t));
        }
        queue.sort_unstable();
        queue.into_iter().take(25).map(|p| p.1).find(|&at| {
            !self.cursed(at, 10) && !self.abroad(at, 7)
            && !self.known.values().any(|k| near(k.at(), at, if fort(k.kind) { 18 } else { 8 }))
            && !self.losses.iter().rev().take(20).any(|l| near(at, l.1, 13))
            && !v.foes.iter().take(120).any(|e| self.armed(v, e) && near(e.tile(), at, 12))
            && v.reach(v.hold(at), at)
        })
    }

    pub fn camps(&mut self, v: &View<'_>, o: &mut Out<'_>, kind: R) {
        let n = v.count;
        let s = v.eco.stockpile();
        let camp = B::MiningCamp;
        let gold = kind == R::Gold;
        let hard = self.treeless(v);
        let rate = v.eco.state.recent_deliveries[2] as usize;
        let open = v.total(camp) - v.done(camp);
        if self.banned(KIND, camp as u64) || open > n / 135 || n < 25 { return; }
        let idle = v.v.iter().filter(|u| u.idle()).take(30).count();
        let bad = v.now > self.mines.short + 74 && rate < n * 3 && s.gold < 500;
        if gold {
            let demand = if hard { n * 9 / 20 } else if n < 40 { n / 5 } else { n * 28 / 100 };
            let full = self.mines.good >= demand + 3;
            let reliable = rate > n * (if hard { 8 } else { 6 });
            if s.gold > 1450 || reliable || full && !bad ||
                self.mines.seats >= demand + 10 && !bad && !hard && idle < 7 { return; }
        } else if n < 36 && s.stone >= 100 || s.stone > 825 ||
            self.land.stone_room >= 2 + n / 15 || hard && s.stone > 185 && s.wood < 215 { return; }
        let at = if let Some((ore, t, _)) = self.mines.promise.filter(|p| p.2 > v.now) {
            if ore != kind { return; }
            if self.covered(t, 15) { self.mines.promise = None; return; }
            t
        } else {
            if v.now<(if gold { self.mines.next } else { self.mines.stone }) { return; }
            let reach = if gold && (hard || bad || idle >= 12) { 116 } else if n >= 98 { 78 } else { 47 };
            if gold { self.mines.next = v.now + 21; } else { self.mines.stone = v.now + 31; }
            let Some(t) = self.prospect(v, kind, reach) else { return };
            self.mines.promise = Some((kind, t, v.now + 30));
            t
        };
        let cost = v.building_cost(camp);
        if !o.has(cost) {
            if gold && (bad || self.mines.good < n / 6 || hard && idle >= 5) || !gold && s.stone < 100 {
                o.save(cost);
            }
            return;
        }
        let anchor = TileCoord::new(at.x - camp.side() / 2, at.y - camp.depth() / 2);
        let crew = if gold && (idle >= 6 || bad) { 4 } else { 2 };
        if self.build(v, o, camp, anchor, 4, crew) {
            self.mines.promise = None;
            if gold { self.mines.next = v.now + 27; }
        } else if self.land.no_site {
            self.ban(GOAL, key(at), v.now + 250);
            self.mines.promise = None;
        }
    }
}
