//! How bows fight (from Steppe Wind, r2_040 and r3_073). Every bowman is led by the clock of his
//! own weapon: a shot leaves, the weapon needs two seconds, and in the time between he steps away
//! from whoever comes with a blade and turns when he can shoot again. He loses no arrow by it, and
//! infantry hardly ever reaches him. Here it serves the defence of the towns as much as the hosts.
use super::{Ai, Ask, Turn, around, gap, near};
use aoe_sdk::{BuildingKind as B, EntityId, Order, TileCoord, TileRect, Unit, UnitKind};
use std::collections::BTreeMap;

/// The weapon's clock in tenths of a second: reload, and the draw that needs a standing horse.
const RELOAD: u64 = 20;
const DRAW: u64 = 9;
/// Orders are limited, so only so many step aside in one decision.
const RUNNERS: usize = 10;

#[derive(Default)]
pub struct Bows {
    /// When each of our bowmen let his last arrow go.
    shots: BTreeMap<EntityId, u64>,
    /// Stepping away from a blade until then; no other order may reach him.
    pub evading: BTreeMap<EntityId, u64>,
    /// Where arrows flew lately: the view stays there, or nobody can be led.
    pub battle: Option<(TileCoord, u64)>,
    pub dodges: u32,
}

/// How far from its middle a building's arrows reach, with a tile to spare.
pub fn arrows(kind: B) -> i32 {
    match kind {
        B::Castle => 12,
        B::TownCenter => 9,
        B::WatchTower | B::GuardTower | B::Keep => 10,
        _ => 0,
    }
}

fn spot(u: &Unit) -> (f64, f64) {
    let p = u.position();
    (f64::from(p.x) / 1024.0, f64::from(p.y) / 1024.0)
}

fn apart(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

impl Ai {
    /// Whether enemy arrows from buildings reach this tile.
    pub fn covered(&self, at: TileCoord) -> bool {
        self.known.values().any(|k| {
            let reach = arrows(k.kind);
            reach > 0 && near(k.center(), at, reach)
        })
    }

    /// Under the arrows of an enemy fort and far from every roof of ours: there we build nothing,
    /// guard nothing and mourn nothing. In game 2 the Steward founded a Mining Camp beside a
    /// neighbour's tower, 60 tiles from home; it counted as home, and for twenty minutes the
    /// guard went there to die under that tower, some fifty men, the price of the Castle Age.
    pub fn exposed(&self, world: &aoe_sdk::World, at: TileCoord) -> bool {
        self.covered(at)
            && !self.home.is_some_and(|h| near(h, at, 28))
            && ![B::TownCenter, B::Castle].iter().any(|kind| {
                world.my_buildings(Some(*kind)).iter().any(|b| b.complete() && near(b.center(), at, 22))
            })
    }

    /// Camps the Steward put under enemy arrows are torn down, and their men come home.
    pub fn leave_exposed(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit]) {
        if !self.due("exposed", turn.now, 6 * turn.hz) {
            return;
        }
        let world = turn.world;
        let gone: Vec<EntityId> = world
            .my_buildings(None)
            .iter()
            .filter(|b| matches!(b.kind(), B::MiningCamp | B::LumberCamp | B::Mill))
            .filter(|b| self.exposed(world, b.center()))
            .map(|b| b.id())
            .collect();
        if !gone.is_empty() {
            eprintln!("{}s leaves {} camps under enemy arrows", world.seconds(), gone.len());
            self.send(turn, Order::Delete { entities: gone }, Ask::Other("exposed"));
        }
        let away: Vec<EntityId> = villagers
            .iter()
            .filter(|v| self.exposed(world, v.tile()))
            .map(Unit::id)
            .take(8)
            .collect();
        let to = self.standable(world, home);
        for unit in away {
            self.send(turn, Order::Move { unit, to }, Ask::Other("exposed"));
        }
    }

    /// Shoot, step back, shoot. Runs with every decision.
    pub fn skirmish(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let now = turn.now;
        for p in world.projectiles() {
            if let Some(from) = p.attacker {
                let last = self.bows.shots.entry(from).or_insert(0);
                *last = (*last).max(p.launched.0);
            }
        }
        self.bows.shots.retain(|_, at| now < *at + 100);
        let enemies: Vec<Unit> = world.visible_enemies().into_iter().filter(Unit::alive).collect();
        if enemies.is_empty() {
            self.bows.evading.clear();
            return;
        }
        let mut blades: Vec<(f64, f64)> = Vec::new();
        for e in enemies.iter().filter(|e| e.is_military()) {
            let p = self.profile(e.kind());
            // From a lancer nobody runs away: he is faster, and every step back is a lost arrow.
            if !p.ranged && !p.siege && !p.naval && !p.rider {
                blades.push(spot(e));
            }
        }
        // Those with a blade nearest to them come first.
        let mut runners: Vec<(f64, Unit, bool, u64)> = Vec::new();
        let mut turned: Vec<Unit> = Vec::new();
        for u in world.my_units(None) {
            if !u.alive() || !u.is_military() {
                continue;
            }
            let p = self.profile(u.kind());
            if !p.ranged || p.siege || p.naval {
                continue;
            }
            if let Some(until) = self.bows.evading.get(&u.id()).copied() {
                if now >= until {
                    self.bows.evading.remove(&u.id());
                    turned.push(u);
                }
                continue;
            }
            let Some(shot) = self.bows.shots.get(&u.id()).copied() else { continue };
            self.bows.battle = Some((u.tile(), now));
            let reload = if p.line == UnitKind::Skirmisher { RELOAD + 10 } else { RELOAD };
            let free = reload - if p.rider { DRAW } else { 1 };
            // With less than half a second left he would only turn on the spot.
            if now + 4 > shot + free || blades.is_empty() {
                continue;
            }
            let at = spot(&u);
            let close = blades.iter().map(|b| apart(*b, at)).fold(f64::MAX, f64::min);
            if close < if p.rider { 4.0 } else { 3.0 } {
                runners.push((close, u, p.rider, shot + free));
            }
        }
        self.bows.evading.retain(|_, until| now < *until + 20);
        if !runners.is_empty() {
            let walls: Vec<TileRect> = world
                .my_buildings(None)
                .iter()
                .map(|b| b.footprint())
                .chain(self.known.values().map(|k| k.area))
                .collect();
            let forts: Vec<(TileCoord, i32)> = self
                .known
                .values()
                .filter(|k| arrows(k.kind) > 0)
                .map(|k| (k.center(), arrows(k.kind)))
                .collect();
            runners.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id().cmp(&b.1.id())));
            for (close, u, horse, until) in runners.into_iter().take(RUNNERS) {
                let at = spot(&u);
                let here = u.tile();
                let trees = world.resources_in(None, around(here, 4));
                let mut best: Option<(f64, TileCoord)> = None;
                for turns in 0..8 {
                    let angle = f64::from(turns) * std::f64::consts::FRAC_PI_4;
                    let reach = if horse { 2.6 } else { 2.0 };
                    let to = (at.0 + angle.cos() * reach, at.1 + angle.sin() * reach);
                    let tile = TileCoord::new(to.0.floor() as i32, to.1.floor() as i32);
                    if tile == here
                        || world.passable(tile) != Some(true)
                        || trees.iter().any(|n| n.tile == tile)
                        || walls.iter().any(|w| w.contains(tile))
                        || forts.iter().any(|(f, r)| near(*f, tile, *r) && !near(*f, here, *r))
                    {
                        continue;
                    }
                    let mut room = blades.iter().map(|b| apart(*b, to)).fold(f64::MAX, f64::min);
                    // Between two equal ways the one toward home: help comes from there.
                    if let Some(home) = self.home {
                        room -= gap(tile, home) * 0.02;
                    }
                    if best.is_none_or(|(r, _)| room > r) {
                        best = Some((room, tile));
                    }
                }
                let Some((room, to)) = best else { continue };
                if room < close + 0.4 - self.home.map_or(0.0, |h| gap(to, h) * 0.02) {
                    continue;
                }
                self.bows.evading.insert(u.id(), until);
                self.bows.dodges += 1;
                self.send(turn, Order::Move { unit: u.id(), to }, Ask::Other("dodge"));
            }
        }
        // Turn and shoot: whoever is nearest and weakest, many at one.
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in turned {
            let at = spot(&u);
            let best = enemies
                .iter()
                .filter(|e| !self.bad_target(e.id()))
                .map(|e| {
                    let far = apart(spot(e), at);
                    let crowd = load.get(&e.id()).copied().unwrap_or(0);
                    let mut score = far + 3.0 * f64::from(e.health());
                    if !e.is_military() {
                        score += 5.0;
                    }
                    if crowd * 4 > u32::from(e.state.hp) {
                        score += 4.0;
                    }
                    (score, far, e.id())
                })
                .filter(|(_, far, _)| *far < 9.0)
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)));
            if let Some((_, _, id)) = best {
                *load.entry(id).or_insert(0) += 1;
                volleys.entry(id).or_default().push(u.id());
            }
        }
        for (target, units) in volleys.into_iter().take(8) {
            self.send(turn, Order::AttackSelection { units, target }, Ask::Foe(target));
        }
    }
}
