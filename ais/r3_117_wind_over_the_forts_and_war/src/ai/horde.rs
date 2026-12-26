//! The wind over the forts: how our bows fight, and how a roof fights.
//! `skirmish` leads every bowman by the clock of his own weapon (Steppe Wind, r2_040): a shot
//! leaves, the weapon needs two seconds, and in the time between he steps back behind the swords and
//! shoots again. `strongpoint` puts outnumbered men on foot under the roof that is attacked (Bastion
//! Ledger, r3_041, by way of Wind over the Forts, r3_057): an empty Town Center shoots nothing, a
//! full one eleven arrows, a full Castle twenty-one, and nobody inside can be hit.
use super::{Ai, Ask, Turn, around, gap, near};
use aoe_sdk::{
    BuildingKind as B, EntityId, Order, TileCoord, TileRect, Unit, UnitKind, World,
    distance_squared,
};
use std::collections::BTreeMap;

/// The weapon's clock in tenths of a second: reload, and the draw that needs a standing horse.
const RELOAD: u64 = 20;
const DRAW: u64 = 9;
/// Orders are limited, so only so many step aside in one decision.
const RUNNERS: usize = 12;

#[derive(Default)]
pub struct Bows {
    /// When each of our bowmen let his last arrow go.
    shots: BTreeMap<EntityId, u64>,
    /// Stepping away from a blade until then; no other order may reach him.
    pub evading: BTreeMap<EntityId, u64>,
    /// On the way under a roof until then.
    pub entering: BTreeMap<EntityId, u64>,
    /// Where arrows flew lately: the view stays there, or nobody can be led.
    pub battle: Option<(TileCoord, u64)>,
    pub dodges: u32,
    pub manned: u32,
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

    /// Shoot, step back, shoot. Runs with every decision while the realm has bows.
    pub fn skirmish(&mut self, turn: &mut Turn<'_>) {
        // Twenty bows among seven hundred swords decide nothing by dancing, and it costs time.
        if self.archers == 0 || (self.men.len() >= 300 && self.archers * 8 < self.men.len()) {
            self.bows.evading.clear();
            return;
        }
        let world = turn.world;
        let now = turn.now;
        let enemies: Vec<Unit> = world.visible_enemies().into_iter().filter(Unit::alive).collect();
        if enemies.is_empty() {
            self.bows.evading.clear();
            return;
        }
        for p in world.projectiles() {
            if let Some(from) = p.attacker {
                let last = self.bows.shots.entry(from).or_insert(0);
                *last = (*last).max(p.launched.0);
            }
        }
        self.bows.shots.retain(|_, at| now < *at + 100);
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
                let walls: Vec<TileRect> = self
                    .plots
                    .iter()
                    .copied()
                    .chain(self.known.values().map(|k| k.area))
                    .filter(|r| near(r.min, here, 9))
                    .collect();
                let mut best: Option<(f64, f64, TileCoord)> = None;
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
                    let room = blades.iter().map(|b| apart(*b, to)).fold(f64::MAX, f64::min);
                    // Between two equal ways the one toward home: help comes from there.
                    let rank = room - self.home.map_or(0.0, |h| gap(tile, h) * 0.02);
                    if best.is_none_or(|(r, _, _)| rank > r) {
                        best = Some((rank, room, tile));
                    }
                }
                let Some((_, room, to)) = best else { continue };
                if room < close + 0.4 {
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

    /// What the soldiers under our roofs are worth.
    pub fn hidden_guard(&mut self, world: &World) -> f64 {
        let mut kinds: Vec<UnitKind> = Vec::new();
        for kind in [B::Castle, B::TownCenter] {
            for b in world.my_complete_buildings(Some(kind)) {
                kinds.extend(b.garrison().iter().map(|g| g.kind));
            }
        }
        kinds
            .into_iter()
            .filter(|k| *k != UnitKind::Villager && *k != UnitKind::Steward)
            .map(|k| self.profile(k).worth)
            .sum()
    }

    /// Outnumbered men on foot go under the roof that is attacked, the wounded and the bows first,
    /// and come out when the enemy is weaker.
    pub fn strongpoint(
        &mut self,
        turn: &mut Turn<'_>,
        reserve: &[Unit],
        armed: &[Unit],
        guard: f64,
        danger: f64,
    ) {
        self.bows.entering.retain(|_, until| *until > turn.now);
        if !self.due("strongpoint", turn.now, 2 * turn.hz) {
            return;
        }
        for kind in [B::Castle, B::TownCenter] {
            for roof in turn.world.my_complete_buildings(Some(kind)) {
                let at = roof.center();
                let inside: Vec<EntityId> = roof
                    .garrison()
                    .iter()
                    .filter(|g| g.kind != UnitKind::Villager && g.kind != UnitKind::Steward)
                    .map(|g| g.id)
                    .collect();
                let foes = armed.iter().filter(|e| near(e.tile(), at, 18)).count();
                if danger <= 0.0 || guard > danger * 1.5 || foes == 0 {
                    for id in inside.into_iter().take(12) {
                        let order = Order::Ungarrison { building: roof.id(), unit: Some(id) };
                        self.send(turn, order, Ask::Other("sally"));
                    }
                    continue;
                }
                if foes < 3 || guard > danger * 1.15 {
                    continue;
                }
                // Eleven arrows are all a Town Center has; its other places are for Villagers.
                let most: usize = if kind == B::Castle { 20 } else { 10 };
                let room =
                    usize::from(roof.garrison_capacity()).saturating_sub(roof.garrison().len());
                let wanted = room.min(most.saturating_sub(inside.len()));
                let mut hands: Vec<(bool, bool, i64, EntityId)> = Vec::new();
                for u in reserve {
                    let p = self.profile(u.kind());
                    if !p.rider
                        && !p.siege
                        && !self.bows.entering.contains_key(&u.id())
                        && near(u.tile(), at, if p.ranged { 16 } else { 9 })
                    {
                        let far = distance_squared(u.tile(), at);
                        hands.push((!p.ranged, u.health() > 0.55, far, u.id()));
                    }
                }
                hands.sort_unstable();
                let units: Vec<EntityId> = hands.into_iter().take(wanted).map(|h| h.3).collect();
                if units.is_empty() {
                    continue;
                }
                self.bows.manned += units.len() as u32;
                for id in &units {
                    self.bows.entering.insert(*id, turn.now + 9 * turn.hz);
                    self.bows.evading.remove(id);
                }
                let order = Order::GarrisonSelection { units, building: roof.id() };
                self.send(turn, order, Ask::Other("under the roof"));
            }
        }
    }
}
