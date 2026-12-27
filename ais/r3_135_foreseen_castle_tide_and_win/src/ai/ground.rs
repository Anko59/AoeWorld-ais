//! Ground that can really be built on, and work places for every hand.
//! Fords: the SDK offers them as sites because men can walk there, the engine refuses every dry
//! building on them. A realm with 2,000 planks (s0063-00) asked for one ford tile after another for
//! twenty minutes, 270 of 300 Houses were refused, and 200 Villagers stood at a full population.
//! Camps: another one kept a single Lumber Camp for 110 Villagers, half of them on the road, because
//! camps were counted by income. Here they are counted by the places their trees and veins offer.
use super::{Ai, Ask, Turn, around, gap, near};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord, Unit, UnitTask,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

type Busy = BTreeSet<EntityId>;

/// Fords are looked up in squares of this many tiles.
const CELL: i32 = 16;
/// Hands that find room at one tree, and the most that one camp serves without queues.
const AT_TREE: usize = 2;
const AT_CAMP: usize = 16;

#[derive(Default)]
pub struct Ground {
    /// The fords of each square, and until when that is believed (fog lifts).
    fords: BTreeMap<(i32, i32), (u64, Vec<TileCoord>)>,
    /// Which town gets the next House.
    turn: usize,
    /// Places for woodcutters at our camps, and how many of the camps still have trees.
    pub logs: usize,
    pub stands: usize,
    pub cleared: u32,
    pub rescued: u32,
}

impl Ai {
    /// Every origin near `at` on which a building of this kind would touch a ford.
    pub fn wet_origins(&mut self, turn: &Turn<'_>, kind: B, at: TileCoord, reach: i32) -> Vec<TileCoord> {
        if matches!(kind, B::Dock | B::Bridge | B::FishTrap) {
            return Vec::new();
        }
        let world = turn.world;
        let (w, h) = world.map_size();
        let (side, depth) = (kind.side(), kind.depth());
        let low = |v: i32| (v - reach).max(0).div_euclid(CELL);
        let high = |v: i32, size: i32, more: i32| (v + reach + more).min(size - 1).div_euclid(CELL);
        let mut wet = BTreeSet::new();
        for cy in low(at.y)..=high(at.y, h, depth) {
            for cx in low(at.x)..=high(at.x, w, side) {
                let old = self.ground.fords.get(&(cx, cy)).is_none_or(|(until, _)| *until <= turn.now);
                if old {
                    let mut tiles = Vec::new();
                    for y in cy * CELL..((cy + 1) * CELL).min(h) {
                        for x in cx * CELL..((cx + 1) * CELL).min(w) {
                            let t = TileCoord::new(x, y);
                            if world.passable(t) == Some(true) && world.known_water(t) {
                                tiles.push(t);
                            }
                        }
                    }
                    // Not all squares grow old in the same decision.
                    let spread = (cx * 7 + cy * 13).rem_euclid(40) as u64;
                    self.ground.fords.insert((cx, cy), (turn.now + (90 + spread) * turn.hz, tiles));
                }
                if let Some((_, tiles)) = self.ground.fords.get(&(cx, cy)) {
                    for t in tiles {
                        for y in t.y - depth + 1..=t.y {
                            for x in t.x - side + 1..=t.x {
                                wet.insert((y, x));
                            }
                        }
                    }
                }
            }
        }
        wet.into_iter().map(|(y, x)| TileCoord::new(x, y)).collect()
    }

    /// The nearest place that somebody can walk up to, looked for on the ground people walk on: the
    /// SDK's search offers the nearest free place, and on a shelf the first sixty of those lie
    /// behind a cliff.
    pub fn walked_site(
        &self,
        turn: &Turn<'_>,
        kind: B,
        at: TileCoord,
        reach: i32,
        walker: TileCoord,
        avoid: &[TileCoord],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let banned: BTreeSet<(i32, i32)> = avoid.iter().map(|t| (t.x, t.y)).collect();
        let mut asked = 0;
        let mut tight = None;
        for ring in 0..=reach {
            for dy in -ring..=ring {
                let step = if dy.abs() == ring { 1 } else { (2 * ring).max(1) };
                let mut dx = -ring;
                while dx <= ring {
                    let t = TileCoord::new(at.x + dx, at.y + dy);
                    dx += step;
                    if banned.contains(&(t.x, t.y))
                        || world.passable(t) != Some(true)
                        || !super::land::beside(kind, t).iter().any(|s| world.land_reachable(walker, *s))
                    {
                        continue;
                    }
                    asked += 1;
                    if asked > 700 {
                        return tight;
                    }
                    if world.find_build_site(kind, t, 0, 1, &[]).is_some() {
                        return Some(t);
                    }
                    if tight.is_none() && world.find_build_site(kind, t, 0, 0, &[]).is_some() {
                        tight = Some(t);
                    }
                }
            }
            // A place without a lane is taken when no better one lies a few steps farther.
            if tight.is_some_and(|t| ring > 5 + (t.x - at.x).abs().max((t.y - at.y).abs())) {
                return tight;
            }
        }
        tight
    }

    /// No room for a House anywhere: the Villagers fell what stands on the place that is cleared
    /// the soonest. A shelf with three Villagers waited ten minutes for a tree to fall by chance.
    pub fn clear_ground(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut Busy,
    ) {
        if villagers.is_empty() || villagers.len() >= 40 || !self.due("clear", turn.now, 6 * turn.hz) {
            return;
        }
        let world = turn.world;
        let from = villagers[villagers.len() / 2].tile();
        let trees: BTreeMap<(i32, i32), (u64, u32)> = world
            .resources_in(Some(R::Wood), around(home, 18))
            .into_iter()
            .filter(|n| !world.known_water(n.tile))
            .map(|n| ((n.tile.x, n.tile.y), (n.id, u32::from(n.remaining))))
            .collect();
        let shut = |t: TileCoord| {
            self.plots.iter().any(|r| r.contains(t)) || world.known_water(t)
        };
        let open = |t: TileCoord| world.passable(t) == Some(true) && world.land_reachable(from, t);
        let near_by = |t: TileCoord| {
            [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|d| open(TileCoord::new(t.x + d.0, t.y + d.1)))
        };
        let (side, depth) = (B::House.side(), B::House.depth());
        let mut best: Option<(u32, i64, TileCoord)> = None;
        for (x0, y0) in trees.keys() {
            for oy in 0..depth {
                for ox in 0..side {
                    let site = TileCoord::new(x0 - ox, y0 - oy);
                    let (mut work, mut whole, mut met) = (0, true, false);
                    for y in site.y..site.y + depth {
                        for x in site.x..site.x + side {
                            let t = TileCoord::new(x, y);
                            met |= near_by(t);
                            if let Some((_, left)) = trees.get(&(x, y)) {
                                work += left;
                            } else if shut(t) || world.passable(t) != Some(true) {
                                whole = false;
                            }
                        }
                    }
                    let rank = (work, distance_squared(site, home), site);
                    if whole && met && best.is_none_or(|b| rank < b) {
                        best = Some(rank);
                    }
                }
            }
        }
        let Some((_, _, site)) = best else { return };
        let mut goals = Vec::new();
        for y in site.y..site.y + depth {
            for x in site.x..site.x + side {
                if let Some((id, left)) = trees.get(&(x, y))
                    && near_by(TileCoord::new(x, y))
                {
                    goals.push((*left, *id, TileCoord::new(x, y)));
                }
            }
        }
        goals.sort_unstable();
        for (_, id, tile) in goals.into_iter().take(2) {
            let there = villagers
                .iter()
                .filter(|v| v.state.gathering == Some(R::Wood) && near(v.tile(), tile, 1))
                .count();
            let mut hands: Vec<&Unit> = villagers
                .iter()
                .filter(|v| !busy.contains(&v.id()) && !near(v.tile(), tile, 1))
                .filter(|v| v.state.task != UnitTask::Building)
                .collect();
            hands.sort_by_key(|v| (distance_squared(v.tile(), tile), v.id()));
            for v in hands.into_iter().take(3_usize.saturating_sub(there)) {
                busy.insert(v.id());
                self.ground.cleared += 1;
                let order = Order::Gather { unit: v.id(), resource: id };
                self.send(turn, order, Ask::Other("clear"));
            }
        }
    }

    /// Houses for what the schools will train in the next minute, beside one town after another.
    pub fn houses(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        wanted: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let mut towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .filter(|t| villagers.iter().filter(|v| near(v.tile(), *t, 30)).count() >= 6)
            .collect();
        if towns.is_empty() {
            towns.push(home);
        }
        for _ in 0..wanted {
            self.ground.turn += 1;
            let at = towns[self.ground.turn % towns.len()];
            let before = self.no_site.get(&B::House).copied().unwrap_or(0);
            if before > turn.now + 3 * turn.hz {
                return;
            }
            self.no_site.remove(&B::House);
            if !self.build(turn, B::House, at, 20, 1, villagers, busy) {
                return;
            }
        }
    }

    /// How many woodcutters find a place at the trees round our camps and towns.
    pub fn count_places(&mut self, turn: &Turn<'_>, buildings: &[Building]) {
        if !self.due("places", turn.now, 6 * turn.hz) {
            return;
        }
        let (mut places, mut stands) = (0, 0);
        for b in buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::LumberCamp | B::TownCenter))
        {
            let camp = b.kind() == B::LumberCamp;
            let at = b.center();
            let trees = turn
                .world
                .resources_in(Some(R::Wood), around(at, 7))
                .iter()
                .filter(|t| self.stumps.get(&t.id).is_none_or(|n| *n < 3))
                .count();
            // In the middle of a forest most trees are behind others.
            let room = (trees * AT_TREE).min(if camp { AT_CAMP } else { 6 });
            places += room;
            stands += usize::from(camp && room >= AT_CAMP / 2);
        }
        self.ground.logs = places;
        self.ground.stands = stands;
    }

    /// Camps before Houses and fields: whoever has no place at a tree or a vein walks, and a camp
    /// for a hundred planks gives work to sixteen. Returns whether one was founded or is owed.
    #[allow(clippy::too_many_arguments)]
    pub fn camps(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        count: usize,
        [wood, gold]: [f64; 2],
        [logs, ore]: [usize; 2],
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        self.count_places(turn, buildings);
        let open = |kind: B| buildings.iter().filter(|b| b.kind() == kind && !b.complete()).count();
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let most = 1 + count / 60;
        let hewers = (count as f64 * wood) as usize;
        let short = self.ground.logs < hewers + 4;
        if short
            && open(B::LumberCamp) < most
            && turn.bank.wood < 1500
            && self.ground.stands * 10 < count + 14
        {
            if self.grove.is_none() && self.due("wood place", turn.now, 6 * turn.hz) {
                self.grove = self.wood_place(turn, home, count, buildings);
            }
            if let Some(at) = self.grove {
                // The harvest of a minute and a camp are the same hundred planks: with the first
                // one lacking nothing else is bought.
                if self.build(turn, B::LumberCamp, at, 5, 3, villagers, busy) {
                    self.grove = None;
                } else if self.no_site.get(&B::LumberCamp).is_some_and(|t| *t > turn.now + 5 * turn.hz)
                {
                    // Nobody can build there: another wood next time.
                    self.bad_sites.push((at, turn.now + 240 * turn.hz));
                    self.no_site.remove(&B::LumberCamp);
                    self.grove = None;
                }
            }
        }
        // A sword needs gold too, and one vein feeds five hands a tile.
        let miners = (count as f64 * gold) as usize;
        let poor = turn.bank.gold < 700 && ore < miners * 14;
        if count >= 34
            && self.gold_room < miners + 6
            && poor
            && logs >= count
            && open(B::MiningCamp) < 1 + count / 110
            && total(B::MiningCamp) < 2 + count / 22
        {
            self.vein_place(turn, home, buildings);
            if let Some(at) = self.lode {
                if self.build(turn, B::MiningCamp, at, 4, 4, villagers, busy) {
                    self.lode = None;
                } else if self.no_site.get(&B::MiningCamp).is_some_and(|t| *t > turn.now + 5 * turn.hz)
                {
                    self.bad_sites.push((at, turn.now + 240 * turn.hz));
                    self.no_site.remove(&B::MiningCamp);
                    self.lode = None;
                }
            }
        }
    }

    /// The wood that is nearest to any of our towns, a big one some tiles farther away as well.
    fn wood_place(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        buildings: &[Building],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let mut towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if towns.is_empty() {
            towns.push(home);
        }
        let camps: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::LumberCamp).map(Building::center).collect();
        let shy = if count < 60 { 34 } else { 24 };
        for reach in [42, 80] {
            if reach > 42 && count < 40 {
                break;
            }
            let mut cells: BTreeMap<(i32, i32), (u32, usize, f64, TileCoord)> = BTreeMap::new();
            let mut met: BTreeSet<u64> = BTreeSet::new();
            for town in towns.iter().take(8) {
                for n in world.resources_in(Some(R::Wood), around(*town, reach)) {
                    if !met.insert(n.id)
                        || self.stumps.get(&n.id).is_some_and(|s| *s >= 3)
                        || camps.iter().any(|c| near(*c, n.tile, 7))
                    {
                        continue;
                    }
                    let away = towns.iter().map(|t| gap(*t, n.tile)).fold(f64::MAX, f64::min);
                    let key = (n.tile.x.div_euclid(7), n.tile.y.div_euclid(7));
                    let cell = cells.entry(key).or_insert((0, 0, away, n.tile));
                    cell.0 += u32::from(n.remaining);
                    cell.1 += 1;
                    if away < cell.2 {
                        (cell.2, cell.3) = (away, n.tile);
                    }
                }
            }
            let mut spots: Vec<(f64, TileCoord)> = cells
                .into_values()
                .filter(|(_, trees, away, at)| {
                    *trees >= 6
                        && *away > 7.0
                        && !camps.iter().any(|c| near(*c, *at, 8))
                        && !self.is_deadly(*at)
                        && !self.bad_sites.iter().any(|(b, _)| near(*b, *at, 3))
                        && !self.known.values().any(|k| near(k.center(), *at, shy))
                })
                .map(|(left, _, away, at)| (away - f64::from(left.min(2400)) / 200.0, at))
                .collect();
            spots.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let found = spots
                .into_iter()
                .take(24)
                .map(|(_, at)| at)
                .find(|at| super::land::approach(turn, home, *at));
            if found.is_some() {
                return found;
            }
        }
        None
    }

    fn vein_place(&mut self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) {
        if self.lode.is_some() || !self.due("vein place", turn.now, 8 * turn.hz) {
            return;
        }
        let world = turn.world;
        let mut towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if towns.is_empty() {
            towns.push(home);
        }
        let camps: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::MiningCamp).map(Building::center).collect();
        let mut spots: Vec<(i64, u64, TileCoord)> = Vec::new();
        for town in towns.iter().take(10) {
            let reach = if near(*town, home, 10) { 85 } else { 50 };
            for n in world.resources_in(Some(R::Gold), around(*town, reach)) {
                if !camps.iter().any(|c| near(*c, n.tile, 8)) {
                    spots.push((distance_squared(*town, n.tile), n.id, n.tile));
                }
            }
        }
        spots.sort_unstable();
        self.lode = spots.into_iter().map(|s| s.2).take(160).step_by(2).find(|at| {
            !self.known.values().any(|k| near(k.center(), *at, 22))
                && !self.is_deadly(*at)
                && !self.bad_sites.iter().any(|(t, _)| near(*t, *at, 3))
                && super::land::approach(turn, home, *at)
        });
    }
}
