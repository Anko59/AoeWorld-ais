//! The clock of the bow. A shot leaves and the next one needs two seconds; in between an Archer who
//! has a blade in front of him gains nothing by standing. He takes a step back and turns in time for
//! the next arrow. (After `skirmish` of Steppe Wind, r2_040, made for men on foot: they also step out
//! of the arrows of a Town Center, and those who are hurt step back earlier.)
use super::{Ai, Ask, Turn, around, gap, near};
use aoe_sdk::{BuildingKind as B, EntityId, Order, TileCoord, TileRect, Unit, UnitKind};
use std::collections::BTreeMap;

const RELOAD: u64 = 20;

#[derive(Default)]
pub struct Bows {
    /// When each of our bowmen let his last arrow go.
    shots: BTreeMap<EntityId, u64>,
    /// Stepping back until then; no other order may reach him.
    pub evading: BTreeMap<EntityId, u64>,
    pub steps: u32,
}

/// How far from its middle a building's arrows reach, with a tile to spare.
pub fn arrows(kind: B) -> i32 {
    match kind {
        B::Castle => 13,
        B::TownCenter => 11,
        B::WatchTower | B::GuardTower | B::Keep => 11,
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

    pub fn volleys(&mut self, turn: &mut Turn<'_>) {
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
        // Whom one can walk away from: men on foot. A rider catches everybody, so every step
        // back from him is a lost arrow.
        let mut blades: Vec<(f64, f64)> = Vec::new();
        for e in enemies.iter().filter(|e| e.is_military()) {
            let p = self.profile(e.kind());
            if !p.ranged && !p.siege && !p.naval && !p.rider {
                blades.push(spot(e));
            }
        }
        let mut runners: Vec<(f64, Unit, u64)> = Vec::new();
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
            let reload = if p.line == UnitKind::Skirmisher { RELOAD + 10 } else { RELOAD };
            let free = shot + reload - if p.rider { 9 } else { 2 };
            if now + 4 > free {
                continue;
            }
            let at = spot(&u);
            let close = blades.iter().map(|b| apart(*b, at)).fold(f64::MAX, f64::min);
            let fear = if p.rider {
                4.0
            } else if u.health() < 0.5 {
                4.2
            } else {
                3.2
            };
            if close < fear {
                runners.push((close, u, free));
            }
        }
        self.bows.evading.retain(|_, until| now < *until + 20);
        if !runners.is_empty() {
            self.step_back(turn, runners, &blades);
        }

        // Turn and shoot: whoever is nearest and weakest, many at one.
        let mut parties: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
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
                parties.entry(id).or_default().push(u.id());
            }
        }
        for (target, units) in parties.into_iter().take(12) {
            self.send(turn, Order::AttackSelection { units, target }, Ask::Foe(target));
        }
    }

    fn step_back(
        &mut self,
        turn: &mut Turn<'_>,
        mut runners: Vec<(f64, Unit, u64)>,
        blades: &[(f64, f64)],
    ) {
        let world = turn.world;
        let walls: Vec<TileRect> = world
            .my_buildings(None)
            .iter()
            .map(|b| b.footprint())
            .chain(self.known.values().map(|k| k.area))
            .collect();
        let home = self.home;
        // Those with a blade nearest to them come first: orders are limited.
        runners.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id().cmp(&b.1.id())));
        for (close, u, until) in runners.into_iter().take(18) {
            let at = spot(&u);
            let here = u.tile();
            let under = self.covered(here);
            let nodes = world.resources_in(None, around(here, 4));
            let mut best: Option<(f64, TileCoord)> = None;
            for turns in 0..8 {
                let angle = f64::from(turns) * std::f64::consts::FRAC_PI_4;
                let to = (at.0 + angle.cos() * 2.2, at.1 + angle.sin() * 2.2);
                let tile = TileCoord::new(to.0.floor() as i32, to.1.floor() as i32);
                if tile == here
                    || world.passable(tile) != Some(true)
                    || nodes.iter().any(|n| n.tile == tile)
                    || walls.iter().any(|w| w.contains(tile))
                    || (!under && self.covered(tile))
                {
                    continue;
                }
                let mut room = blades.iter().map(|b| apart(*b, to)).fold(f64::MAX, f64::min);
                // Between two equal ways the one toward home: help comes from there.
                if let Some(home) = home {
                    room -= gap(tile, home) * 0.02;
                }
                if best.is_none_or(|(r, _)| room > r) {
                    best = Some((room, tile));
                }
            }
            let Some((room, to)) = best else { continue };
            let bias = home.map_or(0.0, |h| gap(here, h) * 0.02);
            if room + bias < close + 0.4 {
                continue;
            }
            self.bows.evading.insert(u.id(), until);
            self.bows.steps += 1;
            self.send(turn, Order::Move { unit: u.id(), to }, Ask::Other("step back"));
        }
    }
}
