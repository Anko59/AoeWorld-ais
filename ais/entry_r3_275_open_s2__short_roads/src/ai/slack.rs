//! Hands without work. A realm on dry land once had 48 of 88 Villagers standing beside their Town
//! Centers for twenty minutes: the wood for a field went to schools, no mine was opened because the
//! first one was not full on paper, and nobody looked for another forest. As long as hands are idle
//! the first planks belong to whatever employs most of them: a mine first (a hundred wood for up to
//! forty places, and gold never runs out), then a forest, then fields.
use super::{Ai, GOAL, NODE, Out, View, around, gap, key, near, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord, UnitKind as U, Visibility,
    distance_squared,
};
use std::collections::BTreeMap;

/// Idle for this many seconds before it counts: whoever changes his work is idle for a moment.
const PATIENCE: u64 = 14;

#[derive(Default)]
pub struct Slack {
    since: u64,
    /// How many hands have had nothing to do for a while; zero when all is well.
    pub hands: usize,
    /// No forest is known where a camp could stand.
    pub barren: bool,
    guides: BTreeMap<EntityId, (TileCoord, u64)>,
    visited: BTreeMap<TileCoord, u64>,
}

impl Ai {
    pub fn count_slack(&mut self, v: &View<'_>) {
        let idle = v.v.iter().filter(|u| u.idle()).count();
        let slack = &mut self.slack;
        // It ends later than it begins, or every second order would go back to the old plan.
        let floor = if slack.hands > 0 { 3 + v.count / 40 } else { 5 + v.count / 16 };
        if v.count < 22 || idle < floor {
            slack.since = 0;
            slack.hands = 0;
            return;
        }
        if slack.since == 0 {
            slack.since = v.now;
        }
        slack.hands = if v.now >= slack.since + PATIENCE { idle } else { 0 };
    }

    /// Shifts the idle to ore. Every place at a mine is worth more than a hand in the yard, also
    /// when the plan has enough of it: the Market turns gold into fields.
    pub fn absorb(&self, v: &View<'_>, wood: usize, gold: usize, stone: usize) -> (usize, usize) {
        let hands = self.slack.hands;
        if hands == 0 || !v.castle() {
            return (gold, stone);
        }
        let n = v.v.len();
        let mines = self.land.gold_room.max(self.work.capacity[2]).max(5);
        let more = (gold + hands * 2 / 3).min(mines).min(n / 2).max(gold);
        let quarry = if v.eco.stockpile().stone < 1100 {
            (stone + hands / 4).min(self.land.stone_room).max(stone)
        } else {
            stone
        };
        let rest = n.saturating_sub(wood);
        (more.min(rest), quarry.min(rest.saturating_sub(more)))
    }

    /// The first planks: a mine, a forest, then fields for whoever still stands about. What a field
    /// lacks is put aside, so that no school takes it.
    pub fn occupy(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let hands = self.slack.hands;
        if hands == 0 || !v.castle() {
            return;
        }
        self.renew(v, o);
        let gold_places = self.land.gold_room.saturating_sub(self.work.census[2]);
        if gold_places < hands / 2 {
            self.camps(v, o, R::Gold);
        }
        self.camps(v, o, R::Wood);
        if !v.can(B::Farm) {
            return;
        }
        let most = v.count * 7 / 10;
        let price = v.building_cost(B::Farm);
        for _ in 0..(1 + hands / 10).min(4) {
            let laid = self.land.pending.iter().filter(|(k, _)| *k == B::Farm).count();
            if v.total(B::Farm) + laid >= most || !self.field(v, o) {
                break;
            }
        }
        if v.total(B::Farm) < most && v.total(B::Farm) - v.done(B::Farm) < 3 + v.count / 20 {
            let kept = price.wood * (hands as u32 / 8).clamp(1, 3);
            o.bank.wood = o.bank.wood.saturating_sub(kept);
        }
    }

    /// Without a forest on the chart a few idle hands walk out to where nobody has looked yet.
    /// (After Saw and Bolt r3_279.)
    pub fn pioneers(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let flow = v.eco.state.recent_deliveries[1] as usize;
        self.slack.barren = self.land.treeless && flow < v.count * 2;
        self.slack.guides.retain(|&id, &mut (to, until)| {
            let on = v
                .w
                .unit(id)
                .is_some_and(|u| u.mine && !u.idle() && !near(u.tile(), to, 5) && v.now < until);
            if on {
                o.busy.insert(id);
            }
            on
        });
        if v.now < 700 || !self.slack.barren || !self.due("pioneers", v.now, 10) {
            return;
        }
        let quota = (1 + self.slack.hands / 10).min(6);
        if self.slack.guides.len() >= quota {
            return;
        }
        self.slack.visited.retain(|_, t| *t > v.now);
        let count = v.towns.len();
        let (w, h) = v.w.map_size();
        let mut goals = Vec::new();
        for i in 0..count.min(3) {
            let town = v.towns[(v.now as usize / 10 + i) % count];
            for (ring, radius) in [30.0_f64, 48., 68., 92., 120.].into_iter().enumerate() {
                for j in 0..16 {
                    let a = (f64::from(j) + 0.5 * (ring % 2) as f64) * std::f64::consts::TAU / 16.;
                    let to = TileCoord::new(
                        town.x + (a.cos() * radius) as i32,
                        town.y + (a.sin() * radius) as i32,
                    );
                    if to.x < 3
                        || to.y < 3
                        || to.x >= w - 3
                        || to.y >= h - 3
                        || self.banned(GOAL, key(to))
                        || v.w.visibility(to) != Visibility::Unexplored
                        || self.slack.visited.keys().any(|p| near(to, *p, 15))
                    {
                        continue;
                    }
                    let edge = v.w.land_known(toward(town, to, radius as i32 - 10));
                    goals.push((radius as i32 + if edge { 0 } else { 25 }, to));
                }
            }
        }
        goals.sort_unstable();
        for (_, to) in goals.into_iter().take(20) {
            if self.slack.guides.len() >= quota {
                break;
            }
            if self.covered(to, 22) || self.slack.visited.keys().any(|p| near(to, *p, 15)) {
                continue;
            }
            let guide = v
                .v
                .iter()
                .filter(|u| u.idle() && !o.busy.contains(&u.id()))
                .min_by_key(|u| (distance_squared(u.tile(), to), u.id()))
                .copied()
                .or_else(|| {
                    let stewards = v.w.my_units(Some(U::Steward));
                    stewards.into_iter().find(|u| u.idle() && !o.busy.contains(&u.id()))
                });
            let Some(u) = guide else { break };
            let goal = v
                .w
                .land_frontier(u.tile(), to)
                .filter(|at| !near(u.tile(), *at, 8) && !near(*at, to, 7))
                .map_or(to, |at| self.standable(v, at));
            self.slack.visited.insert(to, v.now + 400);
            if self.banned(GOAL, key(goal)) {
                continue;
            }
            o.busy.insert(u.id());
            self.slack.guides.insert(u.id(), (goal, v.now + 130));
            self.send(o, Order::Move { unit: u.id(), to: goal }, "pioneer", GOAL, key(goal));
        }
    }

    /// Ore beyond the camps, for hands that have nothing better and only while no camp can be
    /// planned there: a long walk home with ten gold beats a day in the yard.
    pub fn far_ore(&self, v: &View<'_>) -> Vec<(u64, TileCoord, usize, i32)> {
        let mut found = Vec::new();
        if self.slack.hands < 8 || v.towns.is_empty() {
            return found;
        }
        let at = v.towns[(v.now / 18) as usize % v.towns.len()];
        for (kind, k) in [(R::Gold, 2), (R::Stone, 3)] {
            if k == 3 && v.eco.stockpile().stone > 700 {
                continue;
            }
            let mut nodes = v.w.resources_in(Some(kind), around(at, 58));
            nodes.retain(|p| {
                p.remaining > 0 && !self.banned(NODE, p.id) && !near(p.tile, v.hold(p.tile), 8)
            });
            nodes.sort_unstable_by_key(|p| (distance_squared(at, p.tile), p.id));
            for p in nodes.into_iter().take(10) {
                let hot = self.covered(p.tile, 15)
                    || self.abroad(p.tile, 8)
                    || self.losses.iter().rev().take(12).any(|l| near(l.1, p.tile, 14))
                    || v.foes.iter().take(60).any(|f| self.armed(v, f) && near(f.tile(), p.tile, 14));
                if !hot {
                    found.push((p.id, p.tile, k, gap(p.tile, at) as i32));
                }
            }
        }
        found
    }
}
