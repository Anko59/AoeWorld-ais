//! The court. The King's death gives the whole realm away, a lost town only its own land: so he
//! lives in the seat farthest from the war and leaves before a siege closes round him. A seat below
//! half its health falls to a single blow unless a manager sits in it: masons mend every town and
//! Castle that was damaged or has just been taken.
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
    works: BTreeMap<EntityId, Works>,
    /// The place of the capital, as far as we know.
    pub seat: Option<TileCoord>,
    /// Masons wait for stone.
    pub short: bool,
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
        let foe = self
            .known
            .values()
            .filter(|k| fort(k.kind) || trains(k.kind))
            .map(|k| gap(k.at(), at))
            .fold(130.0, f64::min);
        let keep = if b.kind() == B::Castle { 30.0 } else { 0.0 };
        foe + 30.0 * part(b) + keep - 8.0 * self.threat(v, at, 26)
    }

    /// The steps of the way he would really walk, if nobody hostile stands beside it. A seat below a
    /// cliff looks 25 tiles away and is 200: he died on such a way before eight men who could not
    /// have taken the town quickly.
    fn open_road(&self, v: &View<'_>, from: TileCoord, to: TileCoord) -> Option<usize> {
        let start =
            if v.w.land_known(from) { from } else { super::land::doorstep(v, from) };
        let goal = super::land::doorstep(v, to);
        let clear = |at: TileCoord| {
            !self.known.values().any(|k| fort(k.kind) && near(k.at(), at, 13))
                && !v.foes.iter().any(|e| self.armed(v, e) && near(e.tile(), at, 12))
        };
        let way = v.w.land_route(start, goal)?;
        (way.iter().step_by(4).all(|at| clear(*at)) && clear(goal)).then_some(way.len())
    }

    pub fn run_court(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let crown = v.w.king();
        let capital = match crown {
            Some(CrownState::Seated { capital, .. }) => Some(capital),
            _ => None,
        };
        self.mend(v, o, capital);
        match crown {
            Some(CrownState::Away { king, .. }) => self.escort_home(v, o, king),
            Some(CrownState::Seated { king, capital }) => self.reign(v, o, king, capital),
            None => {}
        }
    }

    /// He is outside: the seat he set out for, or the nearest quiet one.
    fn escort_home(&mut self, v: &View<'_>, o: &mut Out<'_>, king: EntityId) {
        let Some(from) = v.w.unit(king).map(|u| u.tile()) else { return };
        let still = self
            .court
            .goal
            .and_then(|id| v.b.iter().find(|b| b.id() == id))
            .filter(|b| room(b) && self.threat(v, b.center(), 12) < 4.0)
            .map(Building::id);
        let goal = still.or_else(|| {
            v.b.iter()
                .filter(|b| room(b))
                .min_by_key(|b| {
                    // A detour is nothing against the arrows of a fort on the way.
                    let road = self.open_road(v, from, b.center()).map_or(300.0, |n| n as f64);
                    let fear = self.threat(v, b.center(), 14) * 20.0;
                    ((gap(from, b.center()) + road + fear) as i64, b.id())
                })
                .map(Building::id)
        });
        let turned = goal != self.court.goal;
        self.court.goal = goal;
        if let Some(building) = goal
            && (turned || self.due("reseat", v.now, 5))
        {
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
        let threat = self.threat(v, here, 26);
        let closed = v.foes.iter().any(|e| self.armed(v, e) && near(e.tile(), here, 8));
        // A town that falls takes him with it: out through the siege is the better chance.
        let doomed = self.court.falling && part(home) < 0.34;
        let hunted = threat > 8.0 && threat > self.escort(v, here, 24) * 1.1 + 5.0 && !closed;
        let flight = doomed || hunted;
        if flight {
            if !self.due("flight", v.now, 6) {
                return;
            }
        } else if threat > 0.0
            || !v.castle()
            || v.towns.len() < 2
            || !self.due("progress", v.now, 40)
        {
            return;
        }
        let next = v
            .b
            .iter()
            .filter(|b| b.id() != capital && room(b))
            .filter(|b| {
                let at = b.center();
                self.threat(v, at, 22) < 2.0
                    && v.approach(at)
                    && (!flight || !near(at, here, 22))
            })
            .filter_map(|b| {
                let way = match self.open_road(v, here, b.center()) {
                    Some(n) => n as f64,
                    None if doomed => gap(b.center(), here) + 100.0,
                    None => return None,
                };
                (!hunted || doomed || way < 100.0).then(|| {
                    (self.refuge(v, b) - way * if flight { 0.6 } else { 0.15 }, b.id(), way)
                })
            })
            .filter(|(_, _, way)| *way < 170.0)
            .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
        let Some((worth, building, way)) = next else { return };
        if !flight && worth < self.refuge(v, home) + 25.0 {
            return;
        }
        eprintln!(
            "{}s the King leaves {here:?} for {way:.0} tiles, flight {flight}, health {:.2}, threat {threat:.0}",
            v.now,
            part(home)
        );
        self.court.moves += 1;
        self.court.goal = Some(building);
        let order = Order::Ungarrison { building: capital, unit: Some(king) };
        self.send(o, order, "progress", NONE, 0);
    }

    /// Masons at every damaged seat, the capital first, then the weakest.
    fn mend(&mut self, v: &View<'_>, o: &mut Out<'_>, capital: Option<EntityId>) {
        let now = v.now;
        let mut works = std::mem::take(&mut self.court.works);
        works.retain(|id, w| {
            let hurt = v.b.iter().any(|b| b.id() == *id && b.state.hp < b.state.max_hp);
            w.crew.retain(|u| v.w.unit(*u).is_some_and(|u| u.alive()) && !o.busy.contains(u));
            hurt && now < w.until && !w.crew.is_empty()
        });
        for (id, w) in &mut works {
            o.busy.extend(w.crew.iter().copied());
            if now < w.told + 10 {
                continue;
            }
            w.told = now;
            let builders: Vec<EntityId> = w
                .crew
                .iter()
                .copied()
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
        let most = (1 + v.count / 60).min(5);
        for b in hurt {
            if works.len() >= most || s.wood < 25 || s.stone < 5 {
                break;
            }
            let at = b.center();
            let threat = self.threat(v, at, 14);
            if threat > 2.0 && threat > self.escort(v, at, 16) * 0.8 {
                continue;
            }
            let royal = Some(b.id()) == capital;
            let hands = if royal || part(b) <= 0.5 { 6 } else { 4 }.min(v.count / 7);
            let mut near_by: Vec<(i64, EntityId)> = v
                .v
                .iter()
                .filter(|u| {
                    !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding)
                        && u.state.hunt_target.is_none()
                        && !o.busy.contains(&u.id())
                        && near(u.tile(), at, 48)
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
                })
                .collect();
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
