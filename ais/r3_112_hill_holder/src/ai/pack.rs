//! The storm: ten to thirty Feudal Archers with a few spears who take the nearest realm's income
//! away. They go from one place where his people work to the next, always outside his arrows and,
//! where the ground allows it, above him. They leave when a bigger army comes, and come back at
//! another place. The host with the rams joins them. (After Arrow Storm, r3_076.)
use super::army::{fort, harmless, mean};
use super::volley::arrows;
use super::{Ai, Known, Turn, around, gap, near, toward};
use aoe_sdk::{BuildingKind as B, EntityId, ResourceKind, TileCoord, Unit, UnitKind, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

const FIRST: usize = 9;
const FULL: usize = 32;

/// An enemy soldier as he was last seen.
pub struct Foe {
    pub owner: u64,
    pub at: u64,
    pub worth: f64,
    pub kind: UnitKind,
    pub tile: TileCoord,
}

#[derive(Default)]
pub struct Pack {
    pub band: BTreeSet<EntityId>,
    /// The starved realm and the middle of its town.
    pub den: Option<(u64, TileCoord)>,
    /// Enemy Villagers seen lately: where, when and whose.
    pub prey: BTreeMap<EntityId, (TileCoord, u64, u64)>,
    /// Enemy soldiers seen lately.
    pub foes: BTreeMap<EntityId, Foe>,
    riders: BTreeMap<EntityId, (UnitKind, u64)>,
    pub rest_until: u64,
    flee_until: u64,
    launches: u32,
    /// Working places of the den, and when we last stood there.
    haunts: BTreeMap<TileCoord, u64>,
    haunt: Option<(TileCoord, u64)>,
    best: i64,
    since: u64,
    mood: &'static str,
}

impl Pack {
    pub fn describe(&self) -> String {
        format!(
            "storm {} launches {} haunts {} {}",
            self.band.len(),
            self.launches,
            self.haunts.len(),
            self.mood
        )
    }
}

impl Ai {
    /// One Scout is only looking. Two together, or one where a Villager of ours has just died, are
    /// raiders.
    pub fn sightseer(&self, turn: &Turn<'_>, e: &Unit) -> bool {
        e.kind() == UnitKind::Scout
            && !self.graves.iter().any(|(g, _)| near(*g, e.tile(), 20))
            && turn
                .enemies
                .iter()
                .filter(|o| o.kind() == UnitKind::Scout && near(o.tile(), e.tile(), 9))
                .count()
                < 2
    }

    pub fn watch_prey(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies.iter().filter(|e| e.kind() == UnitKind::Villager) {
            let owner = self.owner_index(e.owner());
            self.dead.remove(&owner);
            self.pack.prey.insert(e.id(), (e.tile(), turn.now, owner));
        }
        // Every soldier seen is counted for four minutes, so that nobody marches into an army
        // that was in sight a moment ago.
        for e in enemies.iter().filter(|e| e.is_military()) {
            if self.sightseer(turn, e) {
                continue;
            }
            let owner = self.owner_index(e.owner());
            let profile = self.profile(e.kind());
            let foe =
                Foe { owner, at: turn.now, worth: profile.worth, kind: e.kind(), tile: e.tile() };
            self.dead.remove(&owner);
            self.pack.foes.insert(e.id(), foe);
            if profile.rider {
                self.pack.riders.insert(e.id(), (e.kind(), turn.now));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.pack.foes.retain(|id, f| now < f.at + 240 * hz && !dead.contains(id));
        self.pack.riders.retain(|id, (_, at)| now < *at + 400 * hz && !dead.contains(id));
        self.pack.prey.retain(|id, (tile, at, _)| {
            now < *at + 240 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
        self.fallen.clear();
    }

    /// Enemy bowmen on foot seen in the last minutes.
    pub fn bows_seen(&mut self) -> usize {
        let kinds: Vec<UnitKind> = self.pack.foes.values().map(|f| f.kind).collect();
        kinds
            .into_iter()
            .filter(|k| {
                let p = self.profile(*k);
                p.ranged && !p.rider && !p.siege
            })
            .count()
    }

    /// Enemy riders seen in the last minutes, and one for each Stable we know of: Spearmen must
    /// stand before they come.
    pub fn riders_seen(&mut self) -> usize {
        let stables = match self.home {
            Some(home) => self
                .known
                .values()
                .filter(|k| k.kind == B::Stable && near(k.center(), home, 130))
                .count(),
            None => 0,
        };
        self.pack.riders.len().max((2 * stables).min(6))
    }

    /// The army of one realm, or of the strongest one, as far as it was seen lately.
    pub fn foe_strength(&self, owner: Option<u64>) -> f64 {
        let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
        for f in self.pack.foes.values() {
            *sums.entry(f.owner).or_default() += f.worth;
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
    }

    fn pick_den(&mut self, home: TileCoord) {
        if let Some((owner, at)) = self.pack.den
            && self.known.values().any(|k| k.owner == owner && near(k.center(), at, 6))
        {
            return;
        }
        // A Town Center is where the Villagers are; any other house is second best.
        self.pack.den = self
            .known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .min_by_key(|(id, k)| {
                let town = i64::from(k.kind != B::TownCenter) * 60;
                let feared = i64::from(self.war.fears(k.owner)) * 200;
                (gap(k.center(), home) as i64 + town + feared, **id)
            })
            .map(|(_, k)| (k.owner, k.center()));
        self.pack.best = i64::MAX;
        self.pack.since = 0;
        self.pack.haunts.clear();
        self.pack.haunt = None;
    }

    /// Sends the band out, or more Archers after it. `reserve` stands at home.
    pub fn muster(&mut self, turn: &Turn<'_>, home: TileCoord, reserve: &[Unit], danger: f64) {
        if danger > 1.0 || turn.now < self.pack.rest_until || !self.war.idle() {
            return;
        }
        let mut bows: Vec<EntityId> = Vec::new();
        let mut spears: Vec<EntityId> = Vec::new();
        for u in reserve.iter().filter(|u| u.health() > 0.6) {
            match self.profile(u.kind()).line {
                UnitKind::Archer => bows.push(u.id()),
                UnitKind::Spearman | UnitKind::Militia => spears.push(u.id()),
                _ => {}
            }
        }
        if self.pack.band.is_empty() {
            self.pick_den(home);
            let need = FIRST + 4 * self.pack.launches.min(4) as usize;
            let Some((owner, _)) = self.pack.den else { return };
            // Against a bigger army the Archers stay together at home and grow.
            let safe = self.foe_strength(Some(owner)) * 1.1 < bows.len().min(FULL) as f64
                && self.foe_strength(None) < 1.3 * reserve.len() as f64;
            if safe && bows.len() >= need {
                self.pack.launches += 1;
                self.pack.best = i64::MAX;
                self.pack.since = 0;
                eprintln!("{}s storm of {} leaves", turn.world.seconds(), bows.len());
                self.pack.band.extend(bows.into_iter().take(FULL));
                // The thin screen.
                let screen = if self.pack.riders.is_empty() { 4 } else { 10 };
                self.pack.band.extend(spears.into_iter().take(screen));
            }
        } else if self.pack.band.len() < FULL && bows.len() >= 9 {
            // Most of them go after the band in one body, some keep the gate.
            let go = bows.len() - 3;
            self.pack.band.extend(bows.into_iter().take(go.min(12)));
        }
    }

    fn disband(&mut self, turn: &Turn<'_>, why: &'static str, rest: u64) {
        eprintln!("{}s storm of {} comes home: {why}", turn.world.seconds(), self.pack.band.len());
        for id in &self.pack.band {
            self.war.forget(*id);
        }
        self.pack.band.clear();
        self.pack.den = None;
        self.pack.mood = why;
        self.pack.rest_until = turn.now + rest * turn.hz;
    }

    /// Where the den's people work: his camps, mines and Mills, and the woods and gold round his
    /// town, as far as no arrow covers them.
    fn chart(&mut self, turn: &Turn<'_>, owner: u64, den: TileCoord) {
        if !self.due("chart", turn.now, 15 * turn.hz) {
            return;
        }
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        for k in self.known.values().filter(|k| k.owner == owner && near(k.center(), den, 60)) {
            let rank = match k.kind {
                B::LumberCamp => 0,
                B::MiningCamp => 10,
                B::Mill => 20,
                B::Farm => 45,
                _ => continue,
            };
            spots.push((rank, k.center()));
        }
        for kind in [ResourceKind::Wood, ResourceKind::Gold] {
            let mut cells: BTreeMap<(i32, i32), (usize, TileCoord)> = BTreeMap::new();
            for n in turn.world.resources_in(Some(kind), around(den, 34)) {
                let cell = (n.tile.x.div_euclid(9), n.tile.y.div_euclid(9));
                let entry = cells.entry(cell).or_insert((0, n.tile));
                entry.0 += 1;
                if distance_squared(n.tile, den) < distance_squared(entry.1, den) {
                    entry.1 = n.tile;
                }
            }
            for (size, tile) in cells.into_values() {
                if size >= if kind == ResourceKind::Gold { 1 } else { 6 } {
                    spots.push((30 + gap(tile, den) as i64, tile));
                }
            }
        }
        spots.sort_unstable();
        let old = std::mem::take(&mut self.pack.haunts);
        for (_, tile) in spots {
            // The place where one stands to shoot at it, above it if there is one.
            let post = toward(tile, den, -4);
            let post = self.perch(turn, post, tile, 4).unwrap_or(post);
            if self.covered(post) || self.pack.haunts.keys().any(|h| near(*h, post, 9)) {
                continue;
            }
            let last = old.iter().filter(|(t, _)| near(**t, post, 9)).map(|(_, at)| *at).max();
            self.pack.haunts.insert(post, last.unwrap_or(0));
            if self.pack.haunts.len() >= 14 {
                break;
            }
        }
    }

    /// One decision of the band. Returns where it is.
    pub fn run_pack(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        band: &[Unit],
        enemies: &[Unit],
    ) -> Option<TileCoord> {
        if band.is_empty() {
            self.pack.band.clear();
            return None;
        }
        let world = turn.world;
        self.pick_den(home);
        let Some((owner, den)) = self.pack.den else {
            self.disband(turn, "nobody left to starve", 20);
            return None;
        };
        if self.foe_strength(Some(owner)) > 1.7 * band.len() as f64 {
            self.disband(turn, "their army is bigger", 60);
            return None;
        }
        if band.len() < 5 {
            self.disband(turn, "too few", 60);
            return None;
        }
        // The body: the Archer with company who is nearest to the town, and all around him.
        let company = |u: &Unit| band.iter().filter(|o| near(o.tile(), u.tile(), 10)).count();
        let lead = band
            .iter()
            .min_by_key(|u| {
                (company(u) * 5 < band.len() * 2, distance_squared(u.tile(), den), u.id())
            })
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            band.iter().partition(|u| near(u.tile(), lead, 14));
        let center = mean(&group);

        if turn.now < self.pack.flee_until {
            let back = self.standable(world, toward(center, home, 22));
            let back = self.reach(turn, center, back, home);
            self.march(turn, band, back, 4, false);
            self.pack.mood = "slipping away";
            return Some(center);
        }
        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, 17)).copied().collect();
        // Who steps back between two arrows hardly fears a man on foot with a blade.
        let mut theirs = 0.0;
        for e in close.iter().filter(|e| e.is_military()) {
            let p = self.profile(e.kind());
            let part = if p.ranged || p.rider || p.siege { 1.0 } else { 0.7 };
            theirs += p.worth * part * (0.3 + 0.7 * f64::from(e.health()));
        }
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let ours = self.worth(&group) * self.footing(turn, &group, &armed);
        // Nobody on foot runs away from a Knight: whoever turns his back dies without a shot.
        let mut hooves = 0;
        for e in armed.iter().filter(|e| near(e.tile(), center, 11)) {
            hooves += usize::from(self.profile(e.kind()).rider);
        }
        let caught = hooves * 2 > armed.len();
        if theirs > 1.5 && ours < theirs * 0.95 && !caught {
            self.pack.flee_until = turn.now + 14 * turn.hz;
            if let Some((at, _)) = self.pack.haunt.take() {
                self.pack.haunts.insert(at, turn.now);
            }
            return Some(center);
        }

        // Nobody stays under the arrows.
        let forts: Vec<Known> = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.center(), center, 40))
            .copied()
            .collect();
        let (hot, cool): (Vec<Unit>, Vec<Unit>) = group
            .iter()
            .partition(|u| forts.iter().any(|k| near(k.center(), u.tile(), arrows(k.kind) - 1)));
        if let Some(first) = hot.first()
            && let Some(k) = forts.iter().min_by_key(|k| distance_squared(k.center(), first.tile()))
        {
            let side = if near(k.center(), center, 4) { home } else { center };
            let out = self.standable(world, toward(k.center(), side, arrows(k.kind) + 4));
            self.march(turn, &hot, out, 2, false);
        }
        let open: Vec<Unit> = close.iter().filter(|e| !self.covered(e.tile())).copied().collect();
        let engaged = self.fight(turn, &cool, &open, 13);
        let free: Vec<Unit> =
            cool.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 5, true);
        if !engaged.is_empty() {
            self.pack.mood = "shooting";
            self.pack.since = turn.now;
            return Some(center);
        }
        if late.len() * 2 > band.len() {
            self.pack.mood = "gathering";
            return Some(center);
        }

        // Workers seen lately and out of the arrows' reach.
        let game = self
            .pack
            .prey
            .values()
            .filter(|(_, at, _)| turn.now < *at + 60 * turn.hz)
            .map(|(tile, _, _)| *tile)
            .filter(|t| near(*t, center, 40) && !self.covered(*t))
            .min_by_key(|t| (distance_squared(*t, center), *t));
        if let Some(tile) = game {
            self.pack.mood = "hunting";
            let to = self.standable(world, tile);
            let to = self.reach(turn, center, to, tile);
            let to = self.aside(world, center, to);
            self.march(turn, &free, to, 3, false);
            return Some(center);
        }
        let distance = gap(center, den) as i64;
        if distance > 44 {
            // On the road. No progress for two minutes: water or walls, leave it to the host.
            if distance + 4 < self.pack.best || self.pack.since == 0 {
                self.pack.best = distance;
                self.pack.since = turn.now;
            }
            if turn.now > self.pack.since + 120 * turn.hz {
                let ids: Vec<EntityId> = self
                    .known
                    .iter()
                    .filter(|(_, k)| k.owner == owner)
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    self.bad_targets.insert(id, turn.now + 90 * turn.hz);
                }
                self.disband(turn, "no way", 120);
                return None;
            }
            self.pack.mood = "on the road";
            let stop = self
                .waypoint(turn, center, self.standable(world, toward(den, center, 16)), 26)
                .unwrap_or_else(|| toward(center, den, 26));
            let to = self.standable(world, stop);
            let to = self.reach(turn, center, to, den);
            self.march(turn, &free, to, 3, true);
            return Some(center);
        }

        // From one working place to the next, the longest unvisited first.
        self.pack.since = turn.now;
        self.pack.mood = "haunting";
        self.chart(turn, owner, den);
        if let Some((at, until)) = self.pack.haunt
            && (near(at, center, 5) || turn.now > until || self.covered(at))
        {
            self.pack.haunts.insert(at, turn.now);
            self.pack.haunt = None;
        }
        if self.pack.haunt.is_none() {
            let mut order: Vec<(u64, TileCoord)> = self
                .pack
                .haunts
                .iter()
                .map(|(at, last)| (last / (20 * turn.hz) * 40 + gap(*at, center) as u64, *at))
                .collect();
            order.sort_unstable();
            let next = order.into_iter().take(6).map(|(_, at)| at).find(|at| {
                let to = self.standable(world, *at);
                !world.land_known(center) || world.land_reachable(center, to)
            });
            self.pack.haunt = next.map(|at| (at, turn.now + 35 * turn.hz));
        }
        let to = self.pack.haunt.map_or_else(|| toward(den, center, 16), |(at, _)| at);
        let to = self.standable(world, to);
        let to = self.aside(world, center, to);
        // Without attack-move: on it they stop under his arrows for whoever stands there.
        self.march(turn, &free, to, 3, false);
        Some(center)
    }

    /// The way round a town: when the straight line to `to` leads under arrows, a corner beside
    /// them comes first.
    fn aside(&self, world: &aoe_sdk::World, from: TileCoord, to: TileCoord) -> TileCoord {
        let length = gap(from, to) as i32;
        let hit = (1..length)
            .step_by(2)
            .map(|s| toward(from, to, s))
            .find_map(|at| {
                self.forts.iter().find(|(fort, reach)| near(*fort, at, *reach)).copied()
            });
        let Some((fort, reach)) = hit else { return to };
        if near(fort, to, reach) || near(fort, from, reach) {
            return to;
        }
        // Walk round it on the shorter side, an eighth of a turn at a time.
        let angle = |t: TileCoord| f64::from(t.y - fort.y).atan2(f64::from(t.x - fort.x));
        let mut turn_by = angle(to) - angle(from);
        while turn_by > std::f64::consts::PI {
            turn_by -= std::f64::consts::TAU;
        }
        while turn_by < -std::f64::consts::PI {
            turn_by += std::f64::consts::TAU;
        }
        let ring = f64::from(reach + 5);
        for way in [turn_by.signum(), -turn_by.signum()] {
            let next = angle(from) + way * turn_by.abs().min(0.9);
            let at = self.standable(
                world,
                TileCoord::new(
                    fort.x + (next.cos() * ring) as i32,
                    fort.y + (next.sin() * ring) as i32,
                ),
            );
            if !self.covered(at) && (!world.land_known(from) || world.land_reachable(from, at)) {
                return at;
            }
        }
        to
    }
}
