//! Road estimates for the current war. Ask the SDK for one route at a
//! time. An estimated march is available even before exploration joins
//! two regions or the next terrain chunk arrives.
use super::{Ai, Turn, near, gap, toward};
use aoe_sdk::{TileCoord as Point, distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Routes {
    records: BTreeMap<Point, Journey>,
}

struct Journey {
    goal: Point,
    cost: i32,
    start: Point,
    post: Option<Point>,
    end: Point,
    measured: u64,
}

impl Routes {
    fn record(&self, town: Point, goal: Point) -> Option<&Journey> {
        self.records.get(&town).filter(|r| r.goal == goal)
    }

    pub fn from(&self, town: Point, goal: Point) -> i32 {
        self.record(town, goal).map_or_else(
            || (gap(town, goal) * 1.24) as i32, |r| r.cost)
    }

    pub fn stage(&self, town: Point, goal: Point) -> Point {
        self.record(town, goal).map_or_else(|| {
            let d = (gap(town, goal) as i32 - 24).clamp(0, 15);
            toward(town, goal, d)
        }, |r| r.start)
    }

    pub fn approach(&self, town: Point, goal: Point) -> Point {
        self.record(town, goal).map_or_else(|| toward(goal, town, 16), |r| r.end)
    }

    pub fn post(&self, town: Point, goal: Point) -> Option<Point> {
        self.record(town, goal).and_then(|r| r.post)
    }
}

impl Ai {
    pub fn measure(&mut self, t: &Turn<'_>) {
        let Some(goal) = self.war.goal else { return };
        let towns = &self.road.towns;
        self.routes.records.retain(|p,_| towns.contains(p));
        if self.war.target.is_none() { return; }
        let Some(&town) = towns.iter().filter(|p| {
            self.routes.record(**p, goal).is_none_or(|r| t.now > r.measured + 180 * t.hz)
        }).min_by_key(|p| distance_squared(**p, goal)) else { return };
        let w = t.world;
        let mut r = Journey {
            goal, measured: t.now, cost: (gap(town, goal)*1.45) as i32,
            start: self.routes.stage(town, goal), post: None,
            end: toward(goal, town, 16)
        };
        if let Some(path) = w.land_route(town, goal).filter(|p| p.len() > 2) {
            let mut cost = 0;
            let mut last = town;
            for step in path {
                cost += (gap(last, step)*10.0) as i32;
                last = step;
                if !near(step, goal, 22) && cost < 170 { r.start = step; }
                if !near(step, goal, 15) { r.end = step; }
                if cost < 610 && !near(step, goal, 31) && !near(step, town, 28) {
                    r.post = Some(step);
                }
            }
            r.cost = cost / 10;
        }
        self.routes.records.insert(town, r);
    }
}
