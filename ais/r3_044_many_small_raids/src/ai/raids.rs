//! The swarm: up to ten small bands over ONE rival's land at the same time. Units are only seen
//! inside the view (128 tiles), so all bands work under one view and each of them is really led.
//! Every band has its own place: Villagers seen lately, a camp, a Mill, a lone House, always
//! outside the arrows of Town Centers and Castles. When a stronger force comes near it rides off,
//! away from him, and strikes at another place. He either walks after us or starves.
use super::{Ai, Turn, gap, near, toward};
use aoe_sdk::{
    BuildingKind as B, EntityId, ResourceKind, TileCoord, Unit, UnitKind, Visibility,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

pub const BANDS: usize = 10;

#[derive(Default)]
struct Band {
    men: BTreeSet<EntityId>,
    /// Where it strikes, and until when it may take to get something done there.
    spot: Option<(TileCoord, u64)>,
    /// Riding away from a stronger enemy: whereto and until when.
    flight: Option<(TileCoord, u64)>,
    mounted: bool,
    place: Option<TileCoord>,
    mood: &'static str,
}

#[derive(Default)]
pub struct Raids {
    bands: Vec<Band>,
    /// The realm that is starved now, and when a band last had something to do there.
    pub victim: Option<u64>,
    since: u64,
    /// Places struck lately or found empty: until when another place is better.
    spent: BTreeMap<TileCoord, u64>,
    /// Realms that nobody could reach.
    shut: BTreeMap<u64, u64>,
    flights: u32,
    strikes: u32,
}

impl Raids {
    pub fn describe(&self) -> String {
        let bands: Vec<String> = self
            .bands
            .iter()
            .map(|b| format!("{}{}", b.men.len(), b.mood))
            .collect();
        format!(
            "raid on {:?} strikes {} flights {} [{}] |",
            self.victim,
            self.strikes,
            self.flights,
            bands.join(" ")
        )
    }

    pub fn holds(&self, id: EntityId) -> bool {
        self.bands.iter().any(|b| b.men.contains(&id))
    }

    /// Where the view belongs: the middle of the bands that are abroad.
    pub fn view(&self) -> Option<TileCoord> {
        let places: Vec<TileCoord> = self.bands.iter().filter_map(|b| b.place).collect();
        if places.is_empty() {
            return None;
        }
        let n = places.len() as i32;
        let middle = TileCoord::new(
            places.iter().map(|p| p.x).sum::<i32>() / n,
            places.iter().map(|p| p.y).sum::<i32>() / n,
        );
        // The band nearest to the middle of all: a lone straggler must not pull the view away.
        places.into_iter().min_by_key(|p| (distance_squared(*p, middle), *p))
    }

    pub fn men(&self) -> usize {
        self.bands.iter().map(|b| b.men.len()).sum()
    }

    pub fn recall(&mut self) {
        self.bands.clear();
    }
}

/// What shoots at a band on its own.
fn shoots(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

/// What feeds a realm, best first.
fn worth_burning(kind: B) -> Option<i64> {
    match kind {
        B::LumberCamp | B::MiningCamp => Some(-24),
        B::Mill => Some(-18),
        B::Farm => Some(-10),
        B::Market => Some(6),
        B::ArcheryRange | B::Stable | B::Barracks | B::SiegeWorkshop | B::Monastery => Some(10),
        B::House | B::Blacksmith | B::University => Some(18),
        _ => None,
    }
}

impl Ai {
    /// Leads all bands. `spare` are soldiers at home whom the guard can do without.
    pub fn raid(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        soldiers: &[Unit],
        spare: &[Unit],
        enemies: &[Unit],
    ) {
        let world = turn.world;
        let now = turn.now;
        self.raids.spent.retain(|_, until| *until > now);
        self.raids.shut.retain(|_, until| *until > now);
        for band in &mut self.raids.bands {
            band.men.retain(|id| soldiers.iter().any(|u| u.id() == *id));
        }
        // Three men are no band: they go home and ride with the next one.
        self.raids.bands.retain(|b| b.men.len() >= 3);
        self.pick_rival(turn, home);
        if self.raids.victim.is_none() {
            self.raids.recall();
            return;
        }
        self.muster(turn, soldiers.len(), spare);

        let forts: Vec<TileCoord> =
            self.known.values().filter(|k| shoots(k.kind)).map(|k| k.center()).collect();
        let armed: Vec<Unit> =
            enemies.iter().filter(|e| super::dangerous(world, e)).copied().collect();
        let mut bands = std::mem::take(&mut self.raids.bands);
        // The rests of two beaten bands make one that can fight again.
        let half = (soldiers.len() / 14).clamp(6, 20) / 2 + 1;
        for i in 0..bands.len() {
            let Some(at) = bands[i].place.filter(|_| bands[i].men.len() < half) else { continue };
            let other = (0..bands.len())
                .filter(|j| *j != i && !bands[*j].men.is_empty())
                .filter(|j| bands[*j].mounted == bands[i].mounted && bands[*j].men.len() < half * 2)
                .filter_map(|j| bands[j].place.map(|p| (distance_squared(p, at), j)))
                .filter(|(far, _)| *far < 50 * 50)
                .min();
            if let Some((_, j)) = other {
                let men = std::mem::take(&mut bands[i].men);
                bands[j].men.extend(men);
            }
        }
        bands.retain(|b| !b.men.is_empty());
        for i in 0..bands.len() {
            let taken: Vec<TileCoord> = bands
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .filter_map(|(_, b)| b.spot.map(|s| s.0))
                .collect();
            let mut band = std::mem::take(&mut bands[i]);
            self.lead(turn, home, &mut band, soldiers, enemies, &armed, &forts, &taken);
            bands[i] = band;
        }
        self.raids.bands = bands;
        // All stand and wait: this realm is shut to us, another one is not.
        if self.raids.bands.iter().any(|b| b.mood != "waits") {
            self.raids.since = now;
        } else if !self.raids.bands.is_empty()
            && now > self.raids.since + 100 * turn.hz
            && let Some(victim) = self.raids.victim.take()
        {
            self.raids.shut.insert(victim, now + 400 * turn.hz);
        }
    }

    /// One realm at a time, the nearest that still has something to lose; he keeps the swarm
    /// until nothing of his is left, or until nobody gets anything done there.
    fn pick_rival(&mut self, turn: &Turn<'_>, home: TileCoord) {
        let now = turn.now;
        let alive = |who: u64, ai: &Self| {
            ai.known.iter().any(|(id, k)| {
                k.owner == who
                    && !ai.bad_target(*id)
                    && (super::war::trains(k.kind) || worth_burning(k.kind).is_some())
            })
        };
        if let Some(victim) = self.raids.victim {
            if alive(victim, self) && !self.raids.shut.contains_key(&victim) {
                return;
            }
            self.raids.victim = None;
        }
        let mut best: BTreeMap<u64, f64> = BTreeMap::new();
        for (id, k) in &self.known {
            if self.bad_target(*id) || self.raids.shut.contains_key(&k.owner) {
                continue;
            }
            if super::war::trains(k.kind) || worth_burning(k.kind).is_some() {
                let far = gap(k.center(), home);
                let entry = best.entry(k.owner).or_insert(far);
                *entry = entry.min(far);
            }
        }
        let choice = best
            .into_iter()
            .map(|(who, far)| (far + self.foe_strength(Some(who)) * 0.5, who))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        if let Some((_, who)) = choice {
            eprintln!("{}s the swarm turns on {who}", turn.world.seconds());
            self.raids.victim = Some(who);
            self.raids.since = now;
            for band in &mut self.raids.bands {
                band.spot = None;
            }
        }
    }

    /// New bands of one pace from whoever the guard can spare; small ones are filled up only
    /// while they are still near home.
    fn muster(&mut self, turn: &Turn<'_>, army: usize, spare: &[Unit]) {
        // Bands grow with the realm but stay bands.
        let size = (army / 14).clamp(6, 20);
        let mut riders = Vec::new();
        let mut bows = Vec::new();
        for u in spare {
            let p = self.profile(u.kind());
            if p.siege || self.raids.holds(u.id()) {
                continue;
            }
            if p.rider {
                riders.push(*u);
            } else if p.ranged {
                bows.push(*u);
            }
        }
        for (mounted, men) in [(true, riders), (false, bows)] {
            for part in men.chunks(size) {
                if part.len() < size || self.raids.bands.len() >= BANDS {
                    break;
                }
                eprintln!(
                    "{}s band of {} {} rides out",
                    turn.world.seconds(),
                    part.len(),
                    if mounted { "riders" } else { "bows" }
                );
                self.raids.bands.push(Band {
                    men: part.iter().map(|u| u.id()).collect(),
                    mounted,
                    mood: "out",
                    ..Band::default()
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lead(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        band: &mut Band,
        soldiers: &[Unit],
        enemies: &[Unit],
        armed: &[Unit],
        forts: &[TileCoord],
        taken: &[TileCoord],
    ) {
        let world = turn.world;
        let men: Vec<Unit> =
            soldiers.iter().filter(|u| band.men.contains(&u.id())).copied().collect();
        let aim = band.spot.map_or(home, |s| s.0);
        // The band is where most of it is: the man with the most company, nearest to the aim.
        let Some(at) = men
            .iter()
            .max_by_key(|u| {
                let company = men.iter().filter(|o| near(o.tile(), u.tile(), 9)).count();
                (company, -distance_squared(u.tile(), aim), u.id())
            })
            .map(Unit::tile)
        else {
            return;
        };
        band.place = Some(at);
        let here: Vec<Unit> = men.iter().filter(|u| near(u.tile(), at, 12)).copied().collect();
        let ours = self.worth(&here);
        let close: Vec<Unit> = armed.iter().filter(|e| near(e.tile(), at, 14)).copied().collect();
        let theirs = self.worth(&close);
        // A heavy band rides under the few arrows of a Town Center; only Castles keep it out.
        let castles: Vec<TileCoord>;
        let forts = if ours > 22.0 {
            castles = self
                .known
                .values()
                .filter(|k| matches!(k.kind, B::Castle | B::Keep))
                .map(|k| k.center())
                .collect();
            &castles[..]
        } else {
            forts
        };

        // --- Away before he is here. Bows on foot are caught by riders: they leave earlier.
        let nerve = if band.mounted { 0.75 } else { 0.6 };
        let shot = forts.iter().any(|f| near(*f, at, 9));
        if theirs > ours * nerve && theirs > 1.0 && band.flight.is_none() {
            if let Some((spot, _)) = band.spot.take() {
                self.raids.spent.insert(spot, turn.now + 100 * turn.hz);
                self.raids.flights += 1;
            }
            let foe = super::war::mean(&close);
            let to = self.way_out(turn, home, at, foe, armed, forts);
            band.flight = Some((to, turn.now + 9 * turn.hz));
        }
        if let Some((to, until)) = band.flight {
            if turn.now < until && !near(at, to, 4) {
                band.mood = "flees";
                self.march(turn, &men, to, 3, false);
                return;
            }
            band.flight = None;
        }

        // --- A place to strike at.
        if band.spot.is_none_or(|(_, until)| turn.now > until) {
            if let Some((old, _)) = band.spot.take() {
                self.raids.spent.insert(old, turn.now + 180 * turn.hz);
            }
            let Some(spot) = self.next_spot(turn, at, ours, forts, taken) else {
                // Nothing outside his arrows: the wrecking parties have the word.
                band.mood = "waits";
                if shot {
                    let post = self.standable(world, toward(at, home, 12));
                    self.march(turn, &men, post, 4, false);
                }
                return;
            };
            let ride = gap(at, spot) as u64;
            band.spot = Some((spot, turn.now + (50 + ride * 5 / 4) * turn.hz));
        }
        let Some((spot, _)) = band.spot else { return };

        // --- Villagers first: whoever is in reach and not under his arrows.
        let prey: Vec<Unit> = enemies
            .iter()
            .filter(|e| {
                let reach = if e.kind() == UnitKind::Villager { 16 } else { 9 };
                near(e.tile(), at, reach)
                    && (e.kind() == UnitKind::Villager || super::dangerous(world, e))
                    && !forts.iter().any(|f| near(*f, e.tile(), 8))
            })
            .copied()
            .collect();
        if !prey.is_empty() {
            let engaged = self.fight(turn, &here, &prey, 16);
            if !engaged.is_empty() {
                band.mood = "kills";
                // As long as there is somebody to kill the band stays.
                if prey.iter().any(|e| e.kind() == UnitKind::Villager) {
                    band.spot = Some((spot, turn.now + 20 * turn.hz));
                }
                let late: Vec<Unit> =
                    men.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
                self.march(turn, &late, at, 6, true);
                return;
            }
        }
        if !near(at, spot, 9) {
            band.mood = "rides";
            let known = world.land_known(at);
            let to = self.standable(world, spot);
            if known && !world.land_reachable(at, to) {
                self.raids.spent.insert(spot, turn.now + 600 * turn.hz);
                band.spot = None;
                return;
            }
            // Straight through his town is no way: round it.
            let to = self.bypass(turn, at, to, forts);
            self.march(turn, &men, to, 3, false);
            return;
        }

        // --- Nobody there: burn what stands here, unless arrows reach us.
        let victim = self.raids.victim;
        let target = self
            .known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == victim
                    && !self.bad_target(**id)
                    && near(k.center(), at, 13)
                    && !forts.iter().any(|f| near(*f, k.center(), 9))
            })
            .filter_map(|(id, k)| {
                let s = worth_burning(k.kind)?;
                Some((s + gap(k.center(), at) as i64 * 2, *id))
            })
            .min();
        if let Some((_, id)) = target
            && !shot
        {
            band.mood = "burns";
            let mut hands = Vec::new();
            for u in &here {
                if u.state.attack_target != Some(id) && self.fresh(u, spot, turn.now, 5 * turn.hz) {
                    hands.push(u.id());
                }
            }
            if !hands.is_empty() {
                self.strike(turn, hands, id, true);
            }
            return;
        }
        // Empty, and the view is on it: elsewhere.
        if world.visibility(spot) == Visibility::Visible {
            self.raids.strikes += 1;
            self.raids.spent.insert(spot, turn.now + 90 * turn.hz);
            band.spot = None;
        }
        band.mood = "looks";
    }

    /// Where Villagers were seen, or what feeds him: outside arrows, away from his army, away
    /// from the places of the other bands.
    fn next_spot(
        &mut self,
        turn: &Turn<'_>,
        at: TileCoord,
        ours: f64,
        forts: &[TileCoord],
        taken: &[TileCoord],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let victim = self.raids.victim?;
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        for (owner, tile, seen) in self.war.prey.values() {
            let age = ((turn.now - seen) / turn.hz) as i64;
            // Somebody else's woodcutters on the way are as good.
            if *owner == victim || near(*tile, at, 30) {
                spots.push((-45 + age / 4, *tile));
            }
        }
        for (id, k) in &self.known {
            if k.owner == victim
                && !self.bad_target(*id)
                && let Some(s) = worth_burning(k.kind)
            {
                spots.push((s, k.center()));
            }
        }
        // Nobody seen: his people work at the trees and mines round his towns, outside his arrows.
        // A band that looks there finds camps and Villagers nobody knew of.
        let towns: Vec<TileCoord> = self
            .known
            .values()
            .filter(|k| k.owner == victim && super::war::trains(k.kind))
            .map(|k| k.center())
            .take(24)
            .collect();
        for (kind, bonus) in [(ResourceKind::Gold, 14), (ResourceKind::Wood, 20)] {
            let mut cells: BTreeMap<(i32, i32), (usize, TileCoord)> = BTreeMap::new();
            for town in &towns {
                for n in world.resources_in(Some(kind), super::around(*town, 34)) {
                    let cell = (n.tile.x.div_euclid(10), n.tile.y.div_euclid(10));
                    cells.entry(cell).or_insert((0, n.tile)).0 += 1;
                }
            }
            for (size, tile) in cells.into_values() {
                if size >= 3 || kind == ResourceKind::Gold {
                    spots.push((bonus, tile));
                }
            }
        }
        for town in &towns {
            for (x, y) in [(17, 0), (12, 12), (0, 17), (-12, 12), (-17, 0), (-12, -12), (0, -17), (12, -12)] {
                spots.push((32, TileCoord::new(town.x + x, town.y + y)));
            }
        }
        // Soldiers seen lately, where they stood: a place beside them is no place for a band.
        let guards: Vec<(TileCoord, f64)> = self
            .war
            .stood
            .values()
            .filter(|(_, _, seen)| turn.now < seen + 40 * turn.hz)
            .map(|(tile, worth, _)| (*tile, *worth))
            .collect();
        let mut ranked: Vec<(i64, TileCoord)> = spots
            .into_iter()
            .filter(|(_, t)| {
                !forts.iter().any(|f| near(*f, *t, 9))
                    && !taken.iter().any(|o| near(*o, *t, 11))
                    && !self.raids.spent.keys().any(|o| near(*o, *t, 7))
                    && guards.iter().filter(|(g, _)| near(*g, *t, 15)).map(|g| g.1).sum::<f64>()
                        < ours * 0.7
            })
            .map(|(s, t)| (s + gap(at, t) as i64, t))
            .collect();
        ranked.sort_unstable();
        ranked
            .into_iter()
            .take(6)
            .map(|(_, t)| t)
            .find(|t| !world.land_known(at) || world.land_reachable(at, self.standable(world, *t)))
    }

    /// Eight ways to ride: the one that leads away from him and past no fort.
    fn way_out(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        at: TileCoord,
        foe: TileCoord,
        armed: &[Unit],
        forts: &[TileCoord],
    ) -> TileCoord {
        const WAYS: [(i32, i32); 8] =
            [(20, 0), (14, 14), (0, 20), (-14, 14), (-20, 0), (-14, -14), (0, -20), (14, -14)];
        let world = turn.world;
        let (w, h) = world.map_size();
        let mut ways: Vec<(i64, TileCoord)> = WAYS
            .iter()
            .map(|d| TileCoord::new(at.x + d.0, at.y + d.1))
            .filter(|t| t.x > 2 && t.y > 2 && t.x < w - 3 && t.y < h - 3)
            .map(|t| {
                let mut score = -2 * gap(t, foe) as i64 + gap(t, home) as i64 / 6;
                score += 6 * armed.iter().filter(|e| near(e.tile(), t, 12)).count() as i64;
                score += 40 * forts.iter().filter(|f| near(**f, t, 10)).count() as i64;
                (score, t)
            })
            .collect();
        ways.sort_unstable();
        ways.into_iter()
            .map(|(_, t)| self.standable(world, t))
            .find(|t| !world.land_known(at) || world.land_reachable(at, *t))
            .unwrap_or(home)
    }

    /// A step aside when the straight way leads under a fort's arrows.
    fn bypass(
        &self,
        turn: &Turn<'_>,
        at: TileCoord,
        to: TileCoord,
        forts: &[TileCoord],
    ) -> TileCoord {
        let far = gap(at, to);
        if far < 14.0 {
            return to;
        }
        let (dx, dy) = (f64::from(to.x - at.x) / far, f64::from(to.y - at.y) / far);
        let block = forts
            .iter()
            .filter_map(|f| {
                let (fx, fy) = (f64::from(f.x - at.x), f64::from(f.y - at.y));
                let along = fx * dx + fy * dy;
                let side = fx * dy - fy * dx;
                (along > 2.0 && along < far.min(45.0) && side.abs() < 10.0)
                    .then_some((along, side, *f))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, side, fort)) = block else { return to };
        // Pass on the side of the fort where we already are.
        let turn_by = if side > 0.0 { -1.0 } else { 1.0 };
        let world = turn.world;
        for wide in [16.0, 22.0] {
            for sign in [turn_by, -turn_by] {
                let step = TileCoord::new(
                    fort.x + (dy * wide * sign) as i32,
                    fort.y - (dx * wide * sign) as i32,
                );
                let step = self.standable(world, step);
                if !forts.iter().any(|f| near(*f, step, 11))
                    && (!world.land_known(at) || world.land_reachable(at, step))
                {
                    return step;
                }
            }
        }
        to
    }
}
