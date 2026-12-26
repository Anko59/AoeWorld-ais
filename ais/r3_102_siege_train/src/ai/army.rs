//! The army. Soldiers at home defend it first. When the train is strong enough it leaves, and
//! each enemy building gets its own plan: a fort is broken by rams while the escort waits outside
//! its arrows; any other building is razed close up by the escort and rams together. The escort
//! fights whatever comes near, and the train turns back when the field is lost.
use super::{Ai, Ask, Turn, gap, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind as U,
    Visibility, World, distance_squared, rules,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Army {
    /// Soldiers of the train, by id; the rest are the reserve, which defends home.
    pub front: Vec<EntityId>,
    target: Option<EntityId>,
    /// Closest the train has got to the target, the target's hit points then, and when either moved.
    best: (f64, f64, u64),
    search: Option<(TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// Where each soldier was last sent, and when.
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    pub razed: u32,
    pub launches: u32,
    pub mood: &'static str,
}

impl Army {
    pub fn rams(&self, world: &World) -> usize {
        world
            .my_units(None)
            .iter()
            .filter(|u| rules::unit_profile(u.kind()).siege)
            .count()
    }
}

/// Buildings that cannot be the next target: walls, gates, fields, roads, bridges, docks, traps.
fn harmless(kind: B) -> bool {
    kind.is_wall()
        || kind.is_gate()
        || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap | B::Dock)
}

/// Buildings that shoot: the escort keeps out of their range and the rams go in alone.
fn fort(kind: B) -> bool {
    matches!(
        kind,
        B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep
    )
}

fn is_ram(u: &Unit) -> bool {
    rules::unit_profile(u.kind()).siege
}

/// Field value of soldiers: cost by health, the same scale for both sides.
fn worth(units: &[Unit]) -> f64 {
    units
        .iter()
        .filter(|u| !is_ram(u))
        .map(|u| {
            let c = rules::unit_cost(u.kind());
            f64::from(c.food + c.wood + c.gold) / 70.0 * (0.3 + 0.7 * f64::from(u.health()))
        })
        .sum()
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

impl Ai {
    pub(super) fn run_army(&mut self, turn: &mut Turn<'_>, home: TileCoord, castle: bool) {
        let world = turn.world;
        let now = turn.now;
        let hz = turn.hz;
        for scout in world.idle_units(Some(U::Scout)) {
            self.send(
                turn,
                Order::AutoScout {
                    unit: scout.id(),
                    enabled: true,
                },
                Ask::Other,
            );
        }

        let soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military() && !rules::unit_profile(u.kind()).naval)
            .collect();
        let ids: Vec<EntityId> = soldiers.iter().map(Unit::id).collect();
        self.army.front.retain(|id| ids.contains(id));
        self.army.sent.retain(|id, _| ids.contains(id));
        let (front, reserve): (Vec<Unit>, Vec<Unit>) = soldiers
            .iter()
            .copied()
            .partition(|u| self.army.front.contains(&u.id()));

        let enemies: Vec<Unit> = world
            .visible_enemies()
            .into_iter()
            .filter(|e| e.is_military() && !rules::unit_profile(e.kind()).naval)
            .collect();
        // Only what stands near home counts as home: a camp 70 tiles off is not worth the army.
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| near(b.center(), home, 30))
            .map(Building::center)
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 26) || holdings.iter().any(|t| near(e.tile(), *t, 8)))
            .copied()
            .collect();

        // Villagers shelter from raiders at the Town Center and go back to work when it is quiet.
        if let Some(tc) = world.town_center() {
            if !raiders.is_empty() && raiders.iter().any(|e| near(e.tile(), home, 14)) {
                if self.due("bell", now, 20 * hz) {
                    self.send(turn, Order::TownBell { building: tc.id() }, Ask::Other);
                }
            } else if raiders.is_empty() && self.due("back to work", now, 30 * hz) {
                self.send(turn, Order::BackToWork { building: tc.id() }, Ask::Other);
            }
        }

        // Home first. The train comes back only when the raid is more than the reserve can hold.
        if !raiders.is_empty() {
            let recall = !front.is_empty() && worth(&raiders) > 0.8 * worth(&reserve);
            if recall {
                self.army.front.clear();
                self.army.mood = "recalled home";
            } else {
                self.army.mood = "defending home";
            }
            let defenders: Vec<Unit> = if recall {
                front.iter().chain(reserve.iter()).copied().collect()
            } else {
                reserve.clone()
            };
            let at = raiders
                .iter()
                .min_by_key(|e| (distance_squared(e.tile(), home), e.id()))
                .map_or(home, Unit::tile);
            self.march(turn, &defenders, at, 3, true);
            if recall {
                return;
            }
        }

        let rams_r = reserve.iter().filter(|u| is_ram(u)).count();
        let foot_r = reserve.len() - rams_r;
        if self.army.front.is_empty() {
            // A train that leaves with 20 soldiers into a 50-soldier army dies (r3_102 check game):
            // it goes only with a real mass of soldiers.
            let ready = raiders.is_empty()
                && ((castle && rams_r >= 4 && foot_r >= 40) || foot_r >= 60);
            if ready {
                self.army.front = reserve.iter().map(Unit::id).collect();
                self.army.target = None;
                self.army.search = None;
                self.army.launches += 1;
                self.army.mood = "launched";
                eprintln!(
                    "{}s siege train leaves: {rams_r} rams, {foot_r} escort",
                    world.seconds()
                );
            } else if raiders.is_empty() {
                self.army.mood = "gathering";
            }
            return;
        }

        let rams: Vec<Unit> = front.iter().filter(|u| is_ram(u)).copied().collect();
        let foot: Vec<Unit> = front.iter().filter(|u| !is_ram(u)).copied().collect();
        if foot.len() < 6 {
            self.army.front.clear();
            self.army.mood = "disbanded";
            self.march(turn, &rams, home, 5, false);
            return;
        }
        let core: &[Unit] = if rams.is_empty() { &foot } else { &rams };
        let heart = mean(core);
        let foot_heart = mean(&foot);

        // Lost here: the train goes home and joins the reserve.
        let close: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), heart, 14))
            .copied()
            .collect();
        if worth(&close) > 6.0 && worth(&close) > 1.4 * worth(&foot) {
            self.army.front.clear();
            self.army.target = None;
            self.army.mood = "retreat";
            self.march(turn, &front, home, 5, false);
            eprintln!("{}s train retreats from {} enemies", world.seconds(), close.len());
            return;
        }

        // The next building: the nearest one that can be reached.
        let mut cands: Vec<(i64, EntityId, B, TileCoord)> = world
            .known_enemy_buildings()
            .iter()
            .filter(|b| !harmless(b.kind()) && !self.bad_target(b.id(), now))
            .map(|b| (distance_squared(b.center(), heart), b.id(), b.kind(), b.center()))
            .collect();
        cands.sort_by_key(|c| (c.0, c.1));
        let mut chosen = self
            .army
            .target
            .and_then(|t| cands.iter().find(|c| c.1 == t).copied());
        if chosen.is_none() {
            for c in cands.iter().take(6) {
                if world.land_reachable(heart, c.3) {
                    chosen = Some(*c);
                    break;
                }
                self.bad_targets.insert(c.1, now + 200 * hz);
            }
        }
        let Some((_, tid, tkind, tcenter)) = chosen else {
            self.army.target = None;
            self.search(turn, &front, heart, home);
            return;
        };
        if self.army.target != Some(tid) {
            self.army.target = Some(tid);
            let hp = world.building(tid).map_or(0.0, |b| f64::from(b.state.hp));
            self.army.best = (f64::MAX, hp, now);
            eprintln!("{}s train goes for {tkind:?} at {},{}", world.seconds(), tcenter.x, tcenter.y);
        }

        // Progress: the train must close in or the building must lose hit points, or it is left.
        let dist = gap(heart, tcenter);
        let hp = world.building(tid).map_or(0.0, |b| f64::from(b.state.hp));
        if dist + 3.0 < self.army.best.0 || hp < self.army.best.1 - 0.5 {
            self.army.best = (dist.min(self.army.best.0), hp.min(self.army.best.1), now);
        }
        if now > self.army.best.2 + 120 * hz {
            self.bad_targets.insert(tid, now + 300 * hz);
            self.army.target = None;
            self.army.mood = "giving up a building";
            return;
        }

        self.assault(turn, &rams, &foot, &enemies, heart, foot_heart, tid, tkind, tcenter);

        // Reserve soldiers and new rams join the train, or walk to it.
        if self.due("reinforce", now, 20 * hz) && raiders.is_empty() {
            let joined: Vec<EntityId> = reserve
                .iter()
                .filter(|u| near(u.tile(), heart, 20))
                .map(Unit::id)
                .collect();
            self.army.front.extend(joined);
            let spare: Vec<Unit> = reserve
                .iter()
                .filter(|u| !near(u.tile(), heart, 20))
                .copied()
                .collect();
            if spare.len() >= 6 {
                self.march(turn, &spare, heart, 8, true);
            }
        }
    }

    /// The plan for one building: rams strike it, the escort keeps off what shoots or fights
    /// whatever comes near, and the escort razes an unarmed building once it is there.
    #[allow(clippy::too_many_arguments)]
    fn assault(
        &mut self,
        turn: &mut Turn<'_>,
        rams: &[Unit],
        foot: &[Unit],
        enemies: &[Unit],
        heart: TileCoord,
        foot_heart: TileCoord,
        tid: EntityId,
        tkind: B,
        tcenter: TileCoord,
    ) {
        let world = turn.world;
        let now = turn.now;
        let hz = turn.hz;
        let fort = fort(tkind);
        let escort_at = self.standable(world, toward(tcenter, heart, if fort { 7 } else { 2 }));
        let ram_at = self.standable(world, toward(tcenter, heart, 2));
        let contact: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), heart, 10))
            .copied()
            .collect();
        let rams_heart = if rams.is_empty() { heart } else { mean(rams) };
        let escorted = rams.is_empty() || gap(foot_heart, rams_heart) < 14.0;

        if let Some(nearest) = contact
            .iter()
            .min_by_key(|e| (distance_squared(e.tile(), heart), e.id()))
        {
            self.army.mood = "fighting";
            let to = nearest.tile();
            self.march(turn, foot, to, 2, true);
        } else if fort {
            self.army.mood = "breaking a fort";
            self.march(turn, foot, escort_at, 3, true);
        } else {
            self.army.mood = "razing";
            let (strike, walk): (Vec<Unit>, Vec<Unit>) =
                foot.iter().copied().partition(|u| near(u.tile(), tcenter, 12));
            let mut hit = Vec::new();
            for u in &strike {
                if u.state.attack_target != Some(tid) && self.fresh(u.id(), tcenter, now, 5 * hz) {
                    hit.push(u.id());
                }
            }
            for part in hit.chunks(40) {
                self.send(
                    turn,
                    Order::AttackSelection {
                        units: part.to_vec(),
                        target: tid,
                    },
                    Ask::Target(tid),
                );
            }
            self.march(turn, &walk, escort_at, 3, true);
        }

        // Rams go in only when the escort is with them; alone they would be killed on the way.
        if escorted {
            let mut strike = Vec::new();
            let mut walk = Vec::new();
            for r in rams {
                if near(r.tile(), tcenter, 5) {
                    if r.state.attack_target != Some(tid) && self.fresh(r.id(), tcenter, now, 4 * hz) {
                        strike.push(r.id());
                    }
                } else {
                    walk.push(*r);
                }
            }
            for part in strike.chunks(40) {
                self.send(
                    turn,
                    Order::AttackSelection {
                        units: part.to_vec(),
                        target: tid,
                    },
                    Ask::Target(tid),
                );
            }
            self.march(turn, &walk, ram_at, 2, false);
        }
    }

    /// No known building is left to take: the train looks where the enemy most likely lives.
    fn search(&mut self, turn: &mut Turn<'_>, units: &[Unit], heart: TileCoord, home: TileCoord) {
        let world = turn.world;
        let now = turn.now;
        let hz = turn.hz;
        self.army.mood = "searching";
        if let Some((spot, until)) = self.army.search
            && (near(spot, heart, 10) || now > until)
        {
            self.army.swept.insert(spot, now + 300 * hz);
            self.army.search = None;
        }
        if self.army.search.is_none() {
            let (w, h) = world.map_size();
            let step = (w.max(h) / 8).max(12);
            // Maps are often mirrored: the enemy starts where our home would be reflected.
            let mirror = TileCoord::new(w - 1 - home.x, h - 1 - home.y);
            let mut best: Option<(i64, TileCoord)> = None;
            for y in (step / 2..h).step_by(step as usize) {
                for x in (step / 2..w).step_by(step as usize) {
                    let tile = TileCoord::new(x, y);
                    if world.passable(tile) == Some(false) {
                        continue;
                    }
                    if self.army.swept.get(&tile).is_some_and(|until| *until > now) {
                        continue;
                    }
                    let seen = match world.visibility(tile) {
                        Visibility::Unexplored => 0,
                        Visibility::Explored => 400,
                        Visibility::Visible => 1500,
                    };
                    let score = distance_squared(tile, mirror) / 4 + distance_squared(tile, heart) / 8 + seen;
                    if best.is_none_or(|(s, _)| score < s) {
                        best = Some((score, tile));
                    }
                }
            }
            self.army.search = best.map(|(_, tile)| (tile, now + 240 * hz));
        }
        if let Some((spot, _)) = self.army.search {
            self.march(turn, units, spot, 6, true);
        }
    }

    /// Group orders for the soldiers who are not there and not already on their way.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let now = turn.now;
        let hz = turn.hz;
        let mut parties: BTreeMap<(i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let same = self
                .army
                .sent
                .get(&u.id())
                .is_some_and(|(goal, at)| near(*goal, to, 4) && now < at + 12 * hz);
            if same {
                continue;
            }
            self.army.sent.insert(u.id(), (to, now));
            let cell = (u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
            parties.entry(cell).or_default().push(u.id());
        }
        for part in parties.into_values() {
            for chunk in part.chunks(60) {
                self.send(
                    turn,
                    Order::FormationMove {
                        units: chunk.to_vec(),
                        formation: Formation::Box,
                        to,
                        queued: false,
                        attack_move: fight,
                    },
                    Ask::Other,
                );
            }
        }
    }

    /// True when this soldier has no order to the same goal from the last `wait` ticks.
    fn fresh(&mut self, id: EntityId, to: TileCoord, now: u64, wait: u64) -> bool {
        if let Some((goal, at)) = self.army.sent.get(&id)
            && *goal == to
            && now < at + wait
        {
            return false;
        }
        self.army.sent.insert(id, (to, now));
        true
    }
}
