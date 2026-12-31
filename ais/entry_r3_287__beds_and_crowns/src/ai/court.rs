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
    pub goal: Option<EntityId>,
    evacuated: Option<(EntityId,u64)>,
    works: BTreeMap<EntityId, Works>,
    /// The place of the capital, as far as we know.
    pub seat: Option<TileCoord>,
    /// Masons wait for stone.
    pub short: bool,
    /// The capital lost health since the last decision, or a few seconds ago.
    pub falling: bool,
    health: f64,
    hit: u64,
    /// The last force seen before the seat, and when: people show only while the camera is there.
    omen: (f64, u64),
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
        // Twice the walls of a Town Center, and arrows that hurt.
        let keep = if b.kind() == B::Castle { 52.0 } else { 0.0 };
        foe + 30.0 * part(b) + keep - 8.0 * self.threat(v, at, 26)
    }

    /// Nobody hostile stands on the straight way.
    fn open_road(&self, v: &View<'_>, from: TileCoord, to: TileCoord) -> bool {
        (0..=6).all(|i| {
            let at = TileCoord::new(
                from.x + (to.x - from.x) * i / 6,
                from.y + (to.y - from.y) * i / 6,
            );
            !self.known.values().any(|k| fort(k.kind) && near(k.at(), at, 13))
                && !v.foes.iter().any(|e| self.armed(v, e) && near(e.tile(), at, 12))
        })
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

    /// Avoid crossing a column to get to a quiet seat on its far side.
    /// Use the explored route when the terrain forces a detour. Count the
    /// nearest contact on each segment only once, irrespective of path length.
    fn exposure(&self,v:&View<'_>,from:TileCoord,to:TileCoord)->i32 {
        if near(from,to,6) {return 0;}
        let path=v.w.land_route(from,to);
        let mut danger=0;
        let mut cost=0;
        let mut test=|at:TileCoord|{
            if near(at,from,4) {return;}
            if self.covered(at,11) {danger=danger.max(120);}
            let opponents=v.foes.iter().filter(|e| near(at,e.tile(),10) && self.armed(v,e)).take(8).count();
            if opponents>0 {danger=danger.max(50+opponents as i32*19);}
        };
        if let Some(path)=path {
            cost=(path.len() as i32-gap(from,to) as i32).max(0);
            for &at in path.iter().step_by(5) { test(at); }
        } else {
            for i in 1..=12 {
                test(TileCoord::new(from.x+(to.x-from.x)*i/12,from.y+(to.y-from.y)*i/12));
            }
        }
        danger+cost
    }

    fn escort_home(&mut self, v: &View<'_>, o: &mut Out<'_>, king: EntityId) {
        let Some(unit)=v.w.unit(king) else {return;};
        let from=unit.tile();
        self.court.seat=Some(from);
        let old=self.court.goal;
        let current=old.and_then(|id|v.b.iter().find(|b|b.id()==id)).filter(|b|room(b));
        // A threat near the destination does not justify turning back
        // through a larger army. Take cover when the gate is close.
        let stay=current.filter(|b|near(from,b.center(),14) ||
            self.threat(v,b.center(),18)<4.0 && self.open_road(v,from,b.center()));
        let goal=stay.map(Building::id).or_else(|| {
            let mut candidates:Vec<_>=v.b.iter().filter(|b|room(b)
                && self.court.evacuated.is_none_or(|(id,end)|b.id()!=id || end<=v.now || v.towns.len()<2))
                .map(|b|{
                    let d=gap(from,b.center()) as i32;
                    let nearby=self.threat(v,b.center(),16).min(16.) as i32;
                    let risk=if d<13 {nearby} else {nearby*5};
                    let value=d+risk-if Some(b.id())==old {25} else {0}
                        - if b.kind()==B::Castle {12} else {0};
                    (value,b.id(),b.center())
                }).collect();
            candidates.sort_unstable();
            candidates.into_iter().take(6)
                .map(|(price,id,to)|(price+self.exposure(v,from,to),id))
                .min().map(|p|p.1)
        });
        self.court.goal=goal;
        if let Some(building)=goal
            && (old!=goal || self.due("reseat",v.now,if unit.idle() {2} else {7})) {
            self.send(o,Order::Garrison{unit:king,building},"reseat",NONE,0);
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
        let seen = self.threat(v, here, 36);
        if seen >= self.court.omen.0 || v.now > self.court.omen.1 + 12 {
            self.court.omen = (seen, v.now);
        }
        let threat = self.court.omen.0;
        let closed = v.foes.iter().any(|e| self.armed(v, e) && near(e.tile(), here, 8));
        // A town that falls takes him with it: out through the siege is the better chance.
        let doomed = self.court.falling && part(home) < 0.34;
        let hunted = threat > 8.0 && threat > self.escort(v, here, 25) * 0.8 + 3.5 && !closed;
        let flight = doomed || hunted;
        if flight {
            if !self.due("flight", v.now, 6) {
                return;
            }
        } else if threat > 0.0
            || !v.castle()
            || v.towns.len() < 2
            || !self.due("progress", v.now, if v.count>350 {100} else {40})
        {
            return;
        }
        // A straight line may be safe while the mountain pass is held.
        // Compare several routes before deciding to stay in a siege.
        let mut refuges:Vec<_>=v.b.iter().filter(|b|b.id()!=capital && room(b))
            .filter_map(|b|{
                let at=b.center();
                let way=gap(at,here);
                if way>if doomed {205.} else {149.} || !v.reach(here,at) {return None;}
                if flight && !doomed && way<14. {return None;}
                let nearby=self.threat(v,at,if doomed {12} else {28});
                if nearby>if doomed {threat.min(9.)} else {1.8} {return None;}
                if !flight && !self.open_road(v,here,at) {return None;}
                let price=if doomed {1.65} else if flight {0.91} else {0.27};
                Some((self.refuge(v,b)-way*price, b.id(),way,at))
            }).collect();
        refuges.sort_by(|a,b|b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let enough=if flight {f64::NEG_INFINITY} else {self.refuge(v,home)+26.0};
        let next=refuges.into_iter().take(if flight {4} else {2})
            .filter(|r|r.0>=enough)
            .filter_map(|(worth,id,way,at)|{
                let risk=self.exposure(v,here,at);
                if !doomed && risk>54 {return None;}
                Some((worth-f64::from(risk),id,way))
            }).max_by(|a,b|a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
        let Some((worth,building,way))=next else {return;};
        if worth<enough {return;}
        eprintln!(
            "{}s the King leaves {here:?} for {way:.0} tiles, flight {flight}, health {:.2}, threat {threat:.0}",
            v.now,
            part(home)
        );
        if flight {self.court.evacuated=Some((capital,v.now+32));}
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
