//! The pack: ten to twenty Feudal Archers who live around one enemy town, always outside its
//! arrows. They shoot whoever comes out to work, leave when real soldiers come, and return from
//! another side. When the host arrives at the same town they join it.
use super::army::{fort, harmless, mean};
use super::{Ai, Known, Turn, gap, near, toward};
use aoe_sdk::{EntityId, TileCoord, Unit, UnitKind, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

/// Tiles from the middle of a Town Center that its arrows cover.
const ARROWS: i32 = 9;
const FIRST: usize = 9;
const FULL: usize = 20;

/// An enemy soldier as he was last seen.
pub struct Foe {
    pub owner: u64,
    pub at: u64,
    pub worth: f64,
    pub kind: UnitKind,
    pub tile: TileCoord,
}

#[derive(Default)]
pub struct Raid {
    pub pack: BTreeSet<EntityId>,
    /// The starved realm and the middle of its town.
    pub den: Option<(u64, TileCoord)>,
    /// Enemy Villagers seen lately: where, when and whose.
    pub prey: BTreeMap<EntityId, (TileCoord, u64, u64)>,
    /// Enemy soldiers seen lately.
    pub foes: BTreeMap<EntityId, Foe>,
    riders: BTreeMap<EntityId, (UnitKind, u64)>,
    pub rest_until: u64,
    flee_until: u64,
    pub launches: u32,
    /// Quarter turns around the town, changed after every flight.
    side: u64,
    best: i64,
    since: u64,
    mood: &'static str,
}

impl Raid {
    pub fn describe(&self) -> String {
        format!("pack {} launches {} {}", self.pack.len(), self.launches, self.mood)
    }
}

impl Ai {
    pub fn watch_prey(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies.iter().filter(|e| e.kind() == UnitKind::Villager) {
            let owner = self.owner_index(e.owner());
            self.dead.remove(&owner);
            self.raid.prey.insert(e.id(), (e.tile(), turn.now, owner));
        }
        // Every soldier seen is counted for four minutes, so that nobody marches into an army
        // that was in sight a moment ago.
        for e in enemies.iter().filter(|e| e.is_military() && e.kind() != UnitKind::Scout) {
            let owner = self.owner_index(e.owner());
            let profile = self.profile(e.kind());
            let foe =
                Foe { owner, at: turn.now, worth: profile.worth, kind: e.kind(), tile: e.tile() };
            self.dead.remove(&owner);
            self.raid.foes.insert(e.id(), foe);
            if profile.rider {
                self.raid.riders.insert(e.id(), (e.kind(), turn.now));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.raid.foes.retain(|id, f| now < f.at + 240 * hz && !dead.contains(id));
        self.raid.riders.retain(|id, (_, at)| now < *at + 400 * hz && !dead.contains(id));
        self.raid.prey.retain(|id, (tile, at, _)| {
            now < *at + 240 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
        self.fallen.clear();
    }

    /// Enemy riders, bowmen and blades on foot seen in the last minutes.
    pub fn foes_seen(&mut self) -> (usize, usize, usize) {
        let kinds: Vec<UnitKind> = self.raid.foes.values().map(|f| f.kind).collect();
        let (mut riders, mut bows, mut blades) = (0, 0, 0);
        for kind in kinds {
            let p = self.profile(kind);
            if p.rider {
                riders += 1;
            } else if p.ranged && !p.siege {
                bows += 1;
            } else if !p.siege {
                blades += 1;
            }
        }
        (riders, bows, blades)
    }

    /// Enemy bowmen on foot seen in the last minutes.
    pub fn bows_seen(&mut self) -> usize {
        let kinds: Vec<UnitKind> = self.raid.foes.values().map(|f| f.kind).collect();
        kinds
            .into_iter()
            .filter(|k| {
                let p = self.profile(*k);
                p.ranged && !p.rider && !p.siege
            })
            .count()
    }

    /// Enemy riders seen in the last minutes: Spearmen must stand before they come back.
    pub fn riders_seen(&mut self) -> usize {
        let kinds: Vec<UnitKind> = self.raid.riders.values().map(|(kind, _)| *kind).collect();
        kinds.into_iter().filter(|k| self.profile(*k).rider).count()
    }

    /// The army of one realm, or of the strongest one, as far as it was seen lately.
    pub fn foe_strength(&self, owner: Option<u64>) -> f64 {
        let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
        for f in self.raid.foes.values() {
            *sums.entry(f.owner).or_default() += f.worth;
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
    }

    fn pick_den(&mut self, home: TileCoord) {
        if let Some((owner, at)) = self.raid.den
            && self.known.values().any(|k| k.owner == owner && near(k.center(), at, 6))
        {
            return;
        }
        // A Town Center is where the Villagers are; any other house is second best.
        self.raid.den = self
            .known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .min_by_key(|(id, k)| {
                let town = i64::from(k.kind != aoe_sdk::BuildingKind::TownCenter) * 60;
                (gap(k.center(), home) as i64 + town, **id)
            })
            .map(|(_, k)| (k.owner, k.center()));
        self.raid.best = i64::MAX;
        self.raid.since = 0;
    }

    /// Sends the pack out, or more Archers after it. `reserve` stands at home.
    pub fn muster(&mut self, turn: &Turn<'_>, home: TileCoord, reserve: &[Unit], danger: f64) {
        if danger > 1.0 || turn.now < self.raid.rest_until || !self.war.idle() {
            return;
        }
        let mut bows: Vec<EntityId> = Vec::new();
        for u in reserve {
            if self.profile(u.kind()).line == UnitKind::Archer && u.health() > 0.6 {
                bows.push(u.id());
            }
        }
        if self.raid.pack.is_empty() {
            self.pick_den(home);
            let need = FIRST + 3 * self.raid.launches.min(3) as usize;
            let den = self.raid.den.map(|(owner, _)| owner);
            // Against a bigger army the Archers stay together at home and grow.
            let safe = self.foe_strength(den) * 1.1 < bows.len().min(FULL) as f64
                && self.foe_strength(None) < 1.2 * reserve.len() as f64;
            if den.is_some() && safe && bows.len() >= need {
                self.raid.launches += 1;
                self.raid.best = i64::MAX;
                self.raid.since = 0;
                eprintln!("{}s pack of {} leaves", turn.world.seconds(), bows.len());
                self.raid.pack.extend(bows.into_iter().take(FULL));
            }
        } else if self.raid.pack.len() < FULL && bows.len() >= 10 {
            // Half goes after the pack in one body, half keeps the gate.
            self.raid.pack.extend(bows.into_iter().take(6));
        }
    }

    fn disband(&mut self, turn: &Turn<'_>, why: &'static str, rest: u64) {
        eprintln!("{}s pack of {} comes home: {why}", turn.world.seconds(), self.raid.pack.len());
        for id in &self.raid.pack {
            self.war.forget(*id);
        }
        self.raid.pack.clear();
        self.raid.den = None;
        self.raid.mood = why;
        self.raid.rest_until = turn.now + rest * turn.hz;
    }

    /// One decision of the pack. Returns where it is.
    pub fn run_raid(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        pack: &[Unit],
        enemies: &[Unit],
    ) -> Option<TileCoord> {
        if pack.is_empty() {
            self.raid.pack.clear();
            return None;
        }
        let world = turn.world;
        self.pick_den(home);
        let Some((owner, den)) = self.raid.den else {
            self.disband(turn, "nobody left to starve", 20);
            return None;
        };
        if self.foe_strength(Some(owner)) > 1.6 * pack.len() as f64 {
            self.disband(turn, "their army is bigger", 60);
            return None;
        }
        if pack.len() < 5 {
            self.disband(turn, "too few", 60);
            return None;
        }
        // The body: the Archer with company who is nearest to the town, and all around him.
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

        if turn.now < self.raid.flee_until {
            let back = self.standable(world, toward(center, home, 22));
            self.march(turn, pack, back, 4, false);
            self.raid.mood = "slipping away";
            return Some(center);
        }
        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, 17)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = self.worth(&armed);
        let ours = self.worth(&group);
        if theirs > 1.5 && ours < theirs * 0.95 {
            self.raid.flee_until = turn.now + 14 * turn.hz;
            self.raid.side += 3;
            return Some(center);
        }

        // Nobody stays under the arrows.
        let forts: Vec<Known> = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.center(), center, 40))
            .copied()
            .collect();
        let covered = |at: TileCoord, reach: i32| forts.iter().any(|k| near(k.center(), at, reach));
        let (hot, cool): (Vec<Unit>, Vec<Unit>) =
            group.iter().partition(|u| covered(u.tile(), ARROWS - 1));
        if let Some(first) = hot.first()
            && let Some(k) = forts.iter().min_by_key(|k| distance_squared(k.center(), first.tile()))
        {
            let out = self.standable(world, toward(k.center(), center, ARROWS + 4));
            self.march(turn, &hot, out, 2, false);
        }
        let open: Vec<Unit> =
            close.iter().filter(|e| !covered(e.tile(), ARROWS + 1)).copied().collect();
        let engaged = self.fight(turn, &cool, &open, 13);
        let free: Vec<Unit> =
            cool.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 5, true);
        if !engaged.is_empty() {
            self.raid.mood = "shooting";
            self.raid.since = turn.now;
            return Some(center);
        }
        if late.len() * 2 > pack.len() {
            self.raid.mood = "gathering";
            return Some(center);
        }

        // Workers seen lately and out of the arrows' reach.
        let game = self
            .raid
            .prey
            .values()
            .filter(|(_, at, _)| turn.now < *at + 90 * turn.hz)
            .map(|(tile, _, _)| *tile)
            .filter(|t| near(*t, center, 40) && !covered(*t, ARROWS + 1))
            .min_by_key(|t| (distance_squared(*t, center), *t));
        if let Some(tile) = game {
            self.raid.mood = "hunting";
            let to = self.standable(world, tile);
            let to = self.reach(turn, center, to, tile);
            self.march(turn, &free, to, 3, true);
            return Some(center);
        }
        let distance = gap(center, den) as i64;
        if distance > ARROWS as i64 + 14 {
            // On the road. No progress for two minutes: water or walls, leave it to the host.
            if distance + 4 < self.raid.best || self.raid.since == 0 {
                self.raid.best = distance;
                self.raid.since = turn.now;
            }
            if turn.now > self.raid.since + 120 * turn.hz {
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
            self.raid.mood = "on the road";
            let stop = if distance > 45 {
                toward(center, den, 26)
            } else {
                toward(den, center, ARROWS + 5)
            };
            let to = self.standable(world, stop);
            let to = self.reach(turn, center, to, den);
            self.march(turn, &free, to, 3, true);
            return Some(center);
        }
        // Nobody outside: walk around the town, so that no wood line is ever safe.
        self.raid.mood = "circling";
        self.raid.since = turn.now;
        let step = turn.now / (28 * turn.hz) + self.raid.side;
        for skip in 0..8 {
            let angle = ((step + skip) % 8) as f64 * std::f64::consts::FRAC_PI_4;
            let reach = f64::from(ARROWS + 6);
            let at = TileCoord::new(
                den.x + (angle.cos() * reach).round() as i32,
                den.y + (angle.sin() * reach).round() as i32,
            );
            let at = self.standable(world, at);
            if !world.land_known(center) || world.land_reachable(center, at) {
                self.march(turn, &free, at, 4, true);
                break;
            }
        }
        Some(center)
    }
}
