//! Seat the King away from war, repair seats after capture or battle.
use super::{Ai, NONE, Out, View, fort, gap, near, trains};
use aoe_sdk::{
    Building, BuildingKind as B, CrownState, EntityId, Order, TileCoord, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

struct Works {
    crew: BTreeSet<EntityId>,
    told: u64,
    until: u64,
}

#[derive(Default)]
pub struct Court {
    /// Where the King is walking to.
    goal: Option<EntityId>,
    step: Option<(TileCoord,u64)>,
    blocked: BTreeMap<EntityId,u64>,
    works: BTreeMap<EntityId, Works>,
    /// The place of the capital, as far as we know.
    pub seat: Option<TileCoord>,
    /// Masons wait for stone.
    pub short: bool,
    /// Seats below a safe margin for occupation.
    pub critical: usize,
    /// The capital lost health since the last decision, or a few seconds ago.
    pub falling: bool,
    health: f64,
    hit: u64,
    pub moves: u32,
    pub mended: u32,
}

pub fn seat(b: &Building) -> bool {
    b.complete() && matches!(b.kind(), B::TownCenter | B::Castle)
}

fn part(b: &Building) -> f64 {
    f64::from(b.state.hp) / f64::from(b.state.max_hp.max(1))
}

fn room(b: &Building) -> bool {
    seat(b) && b.garrison().len() < usize::from(b.garrison_capacity())
}

impl Ai {
    /// The strength of the enemies in sight round a place.
    fn threat(&self, v: &View<'_>, at: TileCoord, reach: i32) -> f64 {
        self.worth(v.foes.iter().filter(|e| near(e.tile(), at, reach) && self.armed(v, e)))
    }

    fn escort(&self, v: &View<'_>, at: TileCoord, reach: i32) -> f64 {
        self.worth(v.men.iter().filter(|u| near(u.tile(), at, reach)))
    }

    /// How well the King would live there: far from every enemy school and fort.
    fn refuge(&self, v: &View<'_>, b: &Building) -> f64 {
        let at = b.center();
        let foe = self.known.values().filter(|k| fort(k.kind) || trains(k.kind))
            .map(|k| gap(k.at(), at)).fold(130.0, f64::min);
        let keep = if b.kind() == B::Castle { 30.0 } else { 0.0 };
        foe + 30.0 * part(b) + keep - 8.0 * self.threat(v, at, 26)
    }

    fn crossing(&self, v: &View<'_>, from: TileCoord, p: TileCoord) -> bool {
        v.w.passable(p) == Some(true)
            && !self.banned(super::GOAL, super::key(p))
            && !v.b.iter().any(|b| b.footprint().contains(p))
            && v.w.land_reachable(from, p)
    }

    pub fn run_court(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let crown = v.w.king();
        let capital = match crown {
            Some(CrownState::Seated { capital, .. }) => Some(capital),
            _ => None,
        };
        self.mend(v, o, capital);
        self.retreat.travelling = matches!(crown, Some(CrownState::Away { .. }));
        if v.castle() || self.retreat.travelling {
            self.remember_raids(v);
        }
        match crown {
            Some(CrownState::Away { king, exile_at }) => {
                self.escort_home(v, o, king, (exile_at / 10).saturating_sub(v.now));
            }
            Some(CrownState::Seated { king, capital }) => {
                self.court.step=None;
                self.retreat.via = None;
                self.reign(v, o, king, capital);
            }
            None => {}
        }
    }

    /// Maintain the garrison order once the way ahead is clear. If
    /// something cuts across his path, the King can change direction
    /// without waiting to reach the next town.
    fn escort_home(&mut self, v: &View<'_>, o: &mut Out<'_>, king: EntityId, left: u64) {
        let Some(unit) = v.w.unit(king) else { return };
        let from = unit.tile();
        self.court.seat = Some(from);
        self.court.blocked.retain(|_,t|v.now<*t);
        if self.court.step.is_none_or(|(p,_)|!near(from,p,3)) {
            self.court.step=Some((from,v.now));
        } else if self.court.step.is_some_and(|(_,t)|v.now>=t+14) {
            if let Some(id)=self.court.goal.take() {
                self.court.blocked.insert(id,v.now+90);
            }
            self.retreat.via=None;
            self.court.step=Some((from,v.now));
        }
        let still = self.court.goal.and_then(|id| v.b.iter().find(|b| b.id() == id))
            .filter(|b| room(b) && self.threat(v, b.center(), 18) < 4.0);
        let goal = still.or_else(|| {
            v.b.iter().filter(|b| room(b))
                .min_by_key(|b| {
                    let fear = self.threat(v, b.center(), 14) * 20.0;
                    (
                        !v.reach(from,b.center()),
                        self.court.blocked.contains_key(&b.id()),
                        (gap(from, b.center()) + fear) as i64, b.id()
                    )
                })
        });
        let Some(goal) = goal else { return };
        let building = goal.id();
        let to = goal.center();
        let mut turned = Some(building) != self.court.goal;
        self.court.goal = Some(building);
        if let Some((p, start)) = self.retreat.via {
            let cut_off = v.now > start + 5 && self.due("detour check", v.now, 6)
                && self.roads(v, from).risk(from, p) > 8.;
            if turned || near(from, p, 4) || self.banned(super::GOAL, super::key(p))
                || cut_off || left < 25 || (unit.idle() && v.now > start + 8)
            {
                self.retreat.via = None;
                turned = true;
            } else if start + 3 >= v.now || unit.idle() {
                self.send(o, Order::Move { unit: king, to: p }, "detour", super::GOAL, super::key(p));
                return;
            } else {
                return;
            }
        }
        if left > 30 && !near(from, to, 18) && self.due("way ahead", v.now, 6) {
            let roads = self.roads(v, from);
            let direct = roads.risk(from, to);
            if direct > 3. {
                let route = roads.ride(from, to, (left - 8) as f64, |p| self.crossing(v, from, p));
                if let Some(p) = route.via && direct > route.risk + 2. {
                    self.retreat.via = Some((p, v.now));
                    self.send(o, Order::Move { unit: king, to: p }, "detour", super::GOAL, super::key(p));
                    return;
                }
            }
        }
        if turned || unit.idle() || self.due("reseat", v.now, 14) {
            self.send(o, Order::Garrison { unit: king, building }, "reseat", NONE, 0);
        }
    }

    fn reign(&mut self, v: &View<'_>, o: &mut Out<'_>, king: EntityId, capital: EntityId) {
        let Some(home) = v.b.iter().find(|b| b.id() == capital) else { return };
        let here = home.center();
        self.court.seat = Some(here);
        self.court.goal = None;
        if part(home) < self.court.health - 0.001 {
            self.court.hit = v.now;
        }
        self.court.health = part(home);
        self.court.falling = self.court.hit > 0 && v.now < self.court.hit + 14;
        let threat = self.threat(v, here, 36);
        let closed = v.foes.iter().any(|e| self.armed(v, e) && near(e.tile(), here, 8));
        let defended=home.garrison().iter().any(|g|super::war::soldier(g.kind));
        let doomed = self.court.falling && part(home)<0.48 && (!defended || !closed);
        let hunted = threat > 10.0 && threat > self.escort(v, here, 25) * 0.8 + 5.0 && !closed;
        let flight = doomed || hunted || !closed && self.court.falling && threat>5.;
        if flight {
            if !self.due("flight", v.now, 6) {
                return;
            }
        } else if threat > 0.0
            || !v.castle()
            || v.towns.len() < 2
            || !self.due("progress", v.now, if v.count > 350 { 100 } else { 40 })
        {
            return;
        }

        let roads = self.roads(v, here);
        let mut options = Vec::new();
        for b in v.b.iter().filter(|b| b.id() != capital && room(b)) {
            let at = b.center();
            if !near(here, at, 135) || (flight && near(here, at, 13)) || self.court.blocked.get(&b.id()).is_some_and(|t|*t>v.now)
                || self.threat(v, at, 31) >= 2.0 || !v.reach(here, at)
            {
                continue;
            }
            if part(b)<0.69 {continue;}
            let worth = self.refuge(v, b);
            let way = gap(here, at);
            let direct = worth - way * if flight { 1.1 } else { 0.27 };
            options.push((direct, b.id(), at));
        }
        options.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut best = None;
        for (value, building, at) in options.into_iter().take(12) {
            if v.w.land_route(here,at).is_some_and(|r|
                r.len()>22+gap(here,at) as usize || r.len()>135) {continue;}
            let route = roads.ride(here, at, if flight { 165. } else { 0. }, |p| {
                self.crossing(v, here, p)
            });
            if route.risk > if doomed { 22. } else if flight { 5. } else { 0. } {
                continue;
            }
            let worth = value - (route.distance - gap(here, at)) - route.risk * 15.;
            if best.is_none_or(|(w, _, _)| worth > w) {
                best = Some((worth, building, route));
            }
        }
        let Some((worth, building, route)) = best else { return };
        if !flight && worth < self.refuge(v, home) + 25.0 {
            return;
        }
        eprintln!(
            "{}s the King leaves {here:?} for {:.0} tiles via {:?}, flight {flight}, health {:.2}, threat {threat:.0}",
            v.now, route.distance, route.via, part(home)
        );
        self.court.moves += 1;
        self.court.goal = Some(building);
        self.retreat.via = route.via.map(|p| (p, v.now));
        let order = Order::Ungarrison { building: capital, unit: Some(king) };
        self.send(o, order, "progress", NONE, 0);
    }

    /// Masons at every damaged seat, the capital first, then the weakest.
    fn mend(&mut self, v: &View<'_>, o: &mut Out<'_>, capital: Option<EntityId>) {
        let now = v.now;
        self.court.critical = v.b.iter().filter(|b|seat(b) && part(b)<0.56).count();
        let mut works = std::mem::take(&mut self.court.works);
        works.retain(|id, w| {
            let hurt = v.b.iter().any(|b| b.id() == *id && b.state.hp < b.state.max_hp);
            w.crew.retain(|u| v.w.unit(*u).is_some_and(|u| u.mine && u.alive()) && !o.busy.contains(u));
            hurt && now < w.until && !w.crew.is_empty()
        });
        for (id, w) in &mut works {
            o.busy.extend(w.crew.iter().copied());
            if now < w.told + 10 {
                continue;
            }
            w.told = now;
            let builders: Vec<EntityId> = w.crew.iter().copied()
                .filter(|u| v.w.unit(*u).is_some_and(|u| u.state.task != UnitTask::Building))
                .collect();
            if !builders.is_empty() {
                self.send(o, Order::Construct { builders, building: *id }, "mend", NONE, 0);
            }
        }
        if !self.due("mend", now, 4) {
            self.court.works = works;
            return;
        }
        let mut hurt: Vec<&Building> =
            v.b.iter().filter(|b| seat(b) && part(b) < 0.86 && !works.contains_key(&b.id())).collect();
        hurt.sort_by_key(|b| (Some(b.id()) != capital, (part(b) * 100.0) as i64, b.id()));
        let s = v.eco.stockpile();
        self.court.short = !(hurt.is_empty() && works.is_empty()) && s.stone < 40;
        let most = (1 + v.count / 60 + self.court.critical.min(2)).min(7);
        for b in hurt {
            if works.len() >= most {break;}
            let frail=part(b)<0.56;
            if (s.wood<if frail {6} else {25} && b.kind()==B::TownCenter) || s.stone<3 {continue;}
            if !frail && self.court.critical>0 && s.stone<55 && Some(b.id())!=capital {
                continue;
            }
            let at = b.center();
            let threat = self.threat(v, at, 14);
            if threat > 2.0 && threat > self.escort(v, at, 16) * if frail {1.5} else {0.8} {
                continue;
            }
            let royal = Some(b.id()) == capital;
            let hands = if frail { 10 } else if royal { 7 } else { 4 }.min(v.count / 7);
            let radius = if frail { 33 } else { 48 };
            let mut near_by: Vec<(i64, EntityId)> = v.v.iter()
                .filter(|u| {
                    !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding)
                        && u.state.hunt_target.is_none()
                        && !o.busy.contains(&u.id())
                        && near(u.tile(), at, radius)
                })
                .map(|u| {
                    let extra = if u.idle() {
                        -60
                    } else if u.state.task == UnitTask::Farming {
                        150
                    } else {
                        0
                    };
                    (distance_squared(u.tile(), at) + extra, u.id())
                }).collect();
            near_by.sort_unstable();
            let crew: BTreeSet<EntityId> = near_by.into_iter().take(hands).map(|x| x.1).collect();
            if crew.is_empty() {
                continue;
            }
            self.court.mended += 1;
            o.busy.extend(crew.iter().copied());
            let builders = crew.iter().copied().collect();
            self.send(o, Order::Construct { builders, building: b.id() }, "mend", NONE, 0);
            works.insert(b.id(), Works { crew, told: now, until: now + 240 });
        }
        self.court.works = works;
    }
}
