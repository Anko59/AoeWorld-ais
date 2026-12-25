//! The horde: how bows fight here, and the pack of horse archers.
//! `skirmish` leads every bowman by the clock of his own weapon. A shot leaves, the weapon needs two
//! seconds, and a horse archer needs only the last nine tenths of a second of them to draw. In the
//! time between he rides away from whoever comes with a blade, and turns when he can shoot again:
//! he loses no arrow by it, and infantry never reaches him.
//! The pack lives round one enemy town, outside every arrow, and shoots whoever comes out to work.
use super::war::{harmless, mean};
use super::{Ai, Ask, Turn, around, gap, near, toward};
use aoe_sdk::{BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

/// The weapon's clock in tenths of a second: reload, and the draw that needs a standing horse.
const RELOAD: u64 = 20;
const DRAW: u64 = 9;
/// Riders who leave first, and how many the pack grows to.
// A small pack is shot down one rider at a time: it rides out only as a real force.
const FIRST: usize = 24;
const FULL: usize = 40;

#[derive(Default)]
pub struct Horde {
    /// When each of our bowmen let his last arrow go.
    shots: BTreeMap<EntityId, u64>,
    /// Riding away from a blade until then; no other order may reach him.
    pub evading: BTreeMap<EntityId, u64>,
    pub pack: BTreeSet<EntityId>,
    /// The starved realm and the middle of its town.
    den: Option<(u64, TileCoord)>,
    rest_until: u64,
    flee_until: u64,
    launches: u32,
    side: u64,
    best: i64,
    since: u64,
    mood: &'static str,
    pub place: Option<TileCoord>,
    /// Where arrows flew lately: the view stays there, or nobody can be led.
    pub battle: Option<(TileCoord, u64)>,
    dodges: u32,
}

impl Horde {
    pub fn describe(&self) -> String {
        format!(
            "pack {} at {:?} launches {} {} dodges {} |",
            self.pack.len(),
            self.place,
            self.launches,
            self.mood,
            self.dodges
        )
    }
}

/// How far from its middle a building's arrows reach, with a tile to spare.
fn arrows(kind: B) -> i32 {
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
    pub fn horse_bow(&mut self, u: &Unit) -> bool {
        let p = self.profile(u.kind());
        p.ranged && !p.siege && !p.naval && p.rider
    }

    /// Whether enemy arrows from buildings reach this tile.
    pub fn covered(&self, at: TileCoord) -> bool {
        self.known.values().any(|k| {
            let reach = arrows(k.kind);
            reach > 0 && near(k.center(), at, reach)
        })
    }

    /// Shoot, ride, shoot. Runs with every decision.
    pub fn skirmish(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let now = turn.now;
        for p in world.projectiles() {
            if let Some(from) = p.attacker {
                let last = self.horde.shots.entry(from).or_insert(0);
                *last = (*last).max(p.launched.0);
            }
        }
        self.horde.shots.retain(|_, at| now < *at + 100);
        let enemies: Vec<Unit> = world.visible_enemies().into_iter().filter(Unit::alive).collect();
        if enemies.is_empty() {
            self.horde.evading.clear();
            return;
        }
        let mut blades: Vec<(f64, f64)> = Vec::new();
        for e in enemies.iter().filter(|e| e.is_military()) {
            let p = self.profile(e.kind());
            // From a lancer nobody rides away: he is as fast, and every step back is a lost arrow.
            if !p.ranged && !p.siege && !p.naval && !p.rider {
                blades.push(spot(e));
            }
        }
        let forts: Vec<(TileCoord, i32)> = self
            .known
            .values()
            .filter(|k| arrows(k.kind) > 0)
            .map(|k| (k.center(), arrows(k.kind)))
            .collect();
        // Those with a blade nearest to them come first: orders are limited.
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
            if let Some(until) = self.horde.evading.get(&u.id()).copied() {
                if now >= until {
                    self.horde.evading.remove(&u.id());
                    turned.push(u);
                }
                continue;
            }
            let Some(shot) = self.horde.shots.get(&u.id()).copied() else { continue };
            self.horde.battle = Some((u.tile(), now));
            let horse = self.horse_bow(&u);
            let reload = if p.line == UnitKind::Skirmisher { RELOAD + 10 } else { RELOAD };
            let free = reload - if horse { DRAW } else { 1 };
            // With less than half a second left the horse would only turn on the spot.
            if now + 4 > shot + free {
                continue;
            }
            let at = spot(&u);
            let close = blades.iter().map(|b| apart(*b, at)).fold(f64::MAX, f64::min);
            if close < if horse { 4.0 } else { 3.0 } {
                runners.push((close, u, horse, shot + free));
            }
        }
        let walls: Vec<aoe_sdk::TileRect> = if runners.is_empty() {
            Vec::new()
        } else {
            world
                .my_buildings(None)
                .iter()
                .map(|b| b.footprint())
                .chain(self.known.values().map(|k| k.area))
                .collect()
        };
        self.horde.evading.retain(|_, until| now < *until + 20);
        runners.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id().cmp(&b.1.id())));
        for (close, u, horse, until) in runners.into_iter().take(16) {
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
            if room < close + 0.4 {
                continue;
            }
            self.horde.evading.insert(u.id(), until);
            self.horde.dodges += 1;
            self.send(turn, Order::Move { unit: u.id(), to }, Ask::Other("dodge"));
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
        for (target, units) in volleys.into_iter().take(14) {
            self.send(turn, Order::AttackSelection { units, target }, Ask::Foe(target));
        }
    }

    fn pick_den(&mut self, home: TileCoord) {
        if let Some((owner, at)) = self.horde.den
            && self.known.values().any(|k| k.owner == owner && near(k.center(), at, 6))
        {
            return;
        }
        self.horde.den = self
            .known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .min_by_key(|(id, k)| {
                let town = i64::from(k.kind != B::TownCenter) * 60;
                (gap(k.center(), home) as i64 + town, **id)
            })
            .map(|(_, k)| (k.owner, k.center()));
        self.horde.best = i64::MAX;
        self.horde.since = 0;
    }

    /// Sends the pack out, or fresh riders after it. Light riders go along: they are as fast, and
    /// they ride down the bowmen whom the pack would otherwise have to run from.
    pub fn muster(&mut self, turn: &Turn<'_>, home: TileCoord, reserve: &[Unit], danger: f64) {
        if danger > 1.0 || turn.now < self.horde.rest_until {
            return;
        }
        let mut bows: Vec<EntityId> = Vec::new();
        let mut light: Vec<EntityId> = Vec::new();
        for u in reserve {
            if u.health() > 0.6 && near(u.tile(), home, 40) {
                let p = self.profile(u.kind());
                if self.horse_bow(u) {
                    bows.push(u.id());
                } else if p.rider && !p.siege && p.worth < 1.5 {
                    light.push(u.id());
                }
            }
        }
        // A realm without horse archers has only light riders to live round a town.
        let with_bows = bows.len() >= 4;
        bows.extend(light.into_iter().take(if with_bows { 10 } else { 16 }));
        if self.horde.pack.is_empty() {
            let need = FIRST + 3 * self.horde.launches.min(4) as usize;
            if bows.len() < need {
                return;
            }
            self.pick_den(home);
            let Some((den, _)) = self.horde.den else { return };
            // They run from what they cannot beat, so half of an army is enough to go and look.
            if self.foe_strength(Some(den)) > 1.3 * bows.len() as f64 {
                return;
            }
            self.horde.launches += 1;
            self.horde.best = i64::MAX;
            self.horde.since = 0;
            eprintln!("{}s pack of {} rides", turn.world.seconds(), bows.len());
            self.horde.pack.extend(bows.into_iter().take(FULL));
        } else if self.horde.pack.len() < FULL && bows.len() >= 8 {
            self.horde.pack.extend(bows.into_iter().take(6));
        }
    }

    pub fn disband(&mut self, turn: &Turn<'_>, why: &'static str, rest: u64) {
        if self.horde.pack.is_empty() {
            return;
        }
        eprintln!("{}s pack of {} comes home: {why}", turn.world.seconds(), self.horde.pack.len());
        for id in &self.horde.pack {
            self.war.forget(*id);
        }
        self.horde.pack.clear();
        self.horde.den = None;
        self.horde.place = None;
        self.horde.mood = why;
        self.horde.rest_until = turn.now + rest * turn.hz;
    }

    /// One decision of the pack.
    pub fn run_pack(&mut self, turn: &mut Turn<'_>, home: TileCoord, pack: &[Unit], enemies: &[Unit]) {
        if pack.is_empty() {
            self.horde.pack.clear();
            self.horde.place = None;
            return;
        }
        let world = turn.world;
        self.pick_den(home);
        let Some((owner, den)) = self.horde.den else {
            self.disband(turn, "nobody left to starve", 20);
            return;
        };
        if pack.len() < 5 {
            self.disband(turn, "too few", 45);
            return;
        }
        // The body: the rider with company who is nearest to the town, and all around him.
        let company = |u: &Unit| pack.iter().filter(|o| near(o.tile(), u.tile(), 10)).count();
        let lead = pack
            .iter()
            .min_by_key(|u| {
                (company(u) * 5 < pack.len() * 2, distance_squared(u.tile(), den), u.id())
            })
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            pack.iter().partition(|u| near(u.tile(), lead, 14));
        let center = mean(&group);
        self.horde.place = Some(center);

        if turn.now < self.horde.flee_until {
            let back = self.standable(world, toward(center, home, 24));
            let back = self.reach(turn, center, back, home);
            self.march(turn, pack, back, 4, false);
            self.horde.mood = "slipping away";
            return;
        }
        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, 17)).copied().collect();
        // What walks with a blade never gets here; bows and lances do.
        let mut theirs = 0.0;
        for e in close.iter().filter(|e| e.is_military()) {
            let p = self.profile(e.kind());
            let part = if p.ranged || p.rider { 1.0 } else { 0.4 };
            theirs += p.worth * part * (0.3 + 0.7 * f64::from(e.health()));
        }
        let ours = self.worth(&group);
        if theirs > 2.0 && ours < theirs * 1.05 {
            self.horde.flee_until = turn.now + 12 * turn.hz;
            self.horde.side += 3;
            return;
        }

        // Nobody stays under the arrows.
        let (hot, cool): (Vec<Unit>, Vec<Unit>) =
            group.iter().partition(|u| self.covered(u.tile()));
        if let Some(first) = hot.first()
            && let Some((f, reach)) = self
                .known
                .values()
                .filter(|k| arrows(k.kind) > 0)
                .map(|k| (k.center(), arrows(k.kind)))
                .min_by_key(|(f, _)| distance_squared(*f, first.tile()))
        {
            let side = if near(f, center, reach / 2) { home } else { center };
            let out = self.standable(world, toward(f, side, reach + 4));
            self.march(turn, &hot, out, 2, false);
        }
        let open: Vec<Unit> = close.iter().filter(|e| !self.covered(e.tile())).copied().collect();
        let engaged = self.fight(turn, &cool, &open, 13);
        let free: Vec<Unit> =
            cool.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 5, false);
        if !engaged.is_empty() {
            self.horde.mood = "shooting";
            self.horde.since = turn.now;
            return;
        }
        if late.len() * 2 > pack.len() {
            self.horde.mood = "gathering";
            return;
        }
        let game = self
            .war
            .prey
            .values()
            .filter(|(_, at)| turn.now < *at + 90 * turn.hz)
            .map(|(tile, _)| *tile)
            .filter(|t| near(*t, center, 42) && !self.covered(*t))
            .min_by_key(|t| (distance_squared(*t, center), *t));
        if let Some(tile) = game {
            self.horde.mood = "hunting";
            let to = self.standable(world, tile);
            let to = self.reach(turn, center, to, tile);
            self.march(turn, &free, to, 3, true);
            return;
        }
        let distance = gap(center, den) as i64;
        if distance > 26 {
            // No progress for two minutes: water or walls, leave it to the host.
            if distance + 4 < self.horde.best || self.horde.since == 0 {
                self.horde.best = distance;
                self.horde.since = turn.now;
            }
            if turn.now > self.horde.since + 120 * turn.hz {
                let ids: Vec<EntityId> = self
                    .known
                    .iter()
                    .filter(|(_, k)| k.owner == owner)
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    self.bad_targets.insert(id, turn.now + 90 * turn.hz);
                }
                self.disband(turn, "no way", 90);
                return;
            }
            self.horde.mood = "on the road";
            let stop =
                if distance > 45 { toward(center, den, 26) } else { toward(den, center, 15) };
            let to = self.standable(world, stop);
            let to = self.reach(turn, center, to, den);
            self.march(turn, &free, to, 3, true);
            return;
        }
        // Nobody outside: ride round the town, so that no wood line is ever safe.
        self.horde.mood = "circling";
        self.horde.since = turn.now;
        let step = turn.now / (18 * turn.hz) + self.horde.side;
        for skip in 0..8 {
            let angle = ((step + skip) % 8) as f64 * std::f64::consts::FRAC_PI_4;
            let at = TileCoord::new(
                den.x + (angle.cos() * 17.0).round() as i32,
                den.y + (angle.sin() * 17.0).round() as i32,
            );
            let at = self.standable(world, at);
            if !self.covered(at) && (!world.land_known(center) || world.land_reachable(center, at)) {
                self.march(turn, &free, at, 4, true);
                break;
            }
        }
    }
}
