//! What the ground gives: forests and gold seen from every town of ours, fields and who tends them,
//! beasts, roofs for hunted Villagers, and sites. Wood decides: the next Lumber Camp is paid before
//! anything else, and nothing here gives up for good.
//! (Groves and lodes after Harvest Ledger, r2_024; hunts after Famine and Flood, r1_013.)
use super::volley::arrows;
use super::{Ai, Ask, Turn, around, gap, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R,
    Stockpile, TileCoord, TileRect, Unit, UnitKind as U, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Land {
    pub grove: Option<TileCoord>,
    lode: Option<TileCoord>,
    /// Wood within 24 tiles of home.
    pub timber: u32,
    /// Since when the town saves for an age, and until when it must not.
    saving_since: u64,
    saving_off: u64,
    /// Since when no House finds a place.
    pub boxed: u64,
    /// What grows wild near home, and until when that answer holds.
    wild: (u32, u32, u64),
}

impl Land {
    /// An age is saved for only when its price is close at the present income: a Town Center that
    /// stands still for ten minutes costs twenty Villagers.
    pub fn save_for(&mut self, price: Stockpile, eco: &Economy, reach: f64, now: u64, hz: u64) -> bool {
        let s = eco.stockpile();
        let r = eco.state.recent_deliveries;
        let wait = |need: u32, have: u32, income: f64| {
            f64::from(need.saturating_sub(have)) / income.max(1.0)
        };
        let far = wait(price.food, s.food, r[0] as f64).max(wait(price.gold, s.gold, r[2] as f64));
        if now < self.saving_off || far > reach {
            self.saving_since = 0;
            return false;
        }
        if self.saving_since == 0 {
            self.saving_since = now;
        }
        if now > self.saving_since + 170 * hz {
            self.saving_since = 0;
            self.saving_off = now + 60 * hz;
            return false;
        }
        true
    }
}

const BESIDE: [(i32, i32); 8] =
    [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)];

/// Whether somebody from home can stand somewhere near this tile; one tile says little in a forest.
fn approach(turn: &Turn<'_>, home: TileCoord, at: TileCoord) -> bool {
    let world = turn.world;
    !world.land_known(home)
        || (1..=3).any(|r| {
            BESIDE
                .iter()
                .any(|d| world.land_reachable(home, TileCoord::new(at.x + d.0 * r, at.y + d.1 * r)))
        })
}

/// The ground round a site as people walk on it. `land_reachable` knows rivers and cliffs only, not
/// Houses and trees: two of our towns closed themselves in with their own Houses at a forest and
/// stood still for an hour.
struct Yard {
    min: TileCoord,
    free: Vec<bool>,
}

const YARD: i32 = 26;
const SIDE: i32 = 2 * YARD + 1;

impl Yard {
    fn new(world: &aoe_sdk::World, middle: TileCoord, buildings: &[TileRect]) -> Self {
        let area = around(middle, YARD);
        let min = area.min;
        let mut free = vec![false; (SIDE * SIDE) as usize];
        for y in 0..SIDE {
            for x in 0..SIDE {
                let at = TileCoord::new(min.x + x, min.y + y);
                free[(y * SIDE + x) as usize] = world.passable(at) == Some(true);
            }
        }
        let mut yard = Self { min, free };
        for n in world.resources_in(None, area) {
            yard.close(around(n.tile, 0));
        }
        for b in buildings {
            yard.close(*b);
        }
        yard
    }

    fn index(&self, at: TileCoord) -> Option<usize> {
        let (x, y) = (at.x - self.min.x, at.y - self.min.y);
        ((0..SIDE).contains(&x) && (0..SIDE).contains(&y)).then_some((y * SIDE + x) as usize)
    }

    fn close(&mut self, area: TileRect) {
        for y in area.min.y.max(self.min.y)..area.max.y.min(self.min.y + SIDE) {
            for x in area.min.x.max(self.min.x)..area.max.x.min(self.min.x + SIDE) {
                if let Some(i) = self.index(TileCoord::new(x, y)) {
                    self.free[i] = false;
                }
            }
        }
    }

    /// Every tile one can walk to from here, and how many they are.
    fn flood(&self, from: TileCoord) -> (Vec<bool>, usize) {
        let mut seen = vec![false; self.free.len()];
        let mut open = Vec::new();
        if let Some(i) = self.index(from).filter(|i| self.free[*i]) {
            seen[i] = true;
            open.push(i as i32);
        }
        let mut count = 0;
        while let Some(i) = open.pop() {
            count += 1;
            let (x, y) = (i % SIDE, i / SIDE);
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (x + dx, y + dy);
                if (0..SIDE).contains(&nx) && (0..SIDE).contains(&ny) {
                    let n = (ny * SIDE + nx) as usize;
                    if self.free[n] && !seen[n] {
                        seen[n] = true;
                        open.push(n as i32);
                    }
                }
            }
        }
        (seen, count)
    }

    /// The walker gets to the site, and the building closes nobody in.
    fn allows(&mut self, area: TileRect, walker: TileCoord, solid: bool) -> bool {
        let rim = |r: TileRect| {
            let xs = (r.min.x..r.max.x).flat_map(move |x| {
                [TileCoord::new(x, r.min.y - 1), TileCoord::new(x, r.max.y)]
            });
            let ys = (r.min.y..r.max.y).flat_map(move |y| {
                [TileCoord::new(r.min.x - 1, y), TileCoord::new(r.max.x, y)]
            });
            xs.chain(ys).collect::<Vec<_>>()
        };
        let inside = self.index(walker).is_some();
        let mut found = None;
        for at in rim(area) {
            if self.index(at).is_none_or(|i| !self.free[i]) {
                continue;
            }
            let (seen, count) = self.flood(at);
            let met = around(walker, 1);
            let comes = (met.min.y..met.max.y).any(|y| {
                (met.min.x..met.max.x)
                    .any(|x| self.index(TileCoord::new(x, y)).is_some_and(|i| seen[i]))
            });
            if if inside { comes } else { count > 250 } {
                found = Some(count);
                break;
            }
        }
        let Some(before) = found else { return false };
        if !solid {
            return true;
        }
        let kept = self.free.clone();
        self.close(area);
        let after = rim(area).into_iter().map(|at| self.flood(at).1).max().unwrap_or(0);
        self.free = kept;
        let size = (area.width() * area.height()) as usize;
        after + size + 5 >= before
    }
}

fn towns_of(buildings: &[Building], home: TileCoord) -> Vec<TileCoord> {
    let mut towns: Vec<TileCoord> = buildings
        .iter()
        .filter(|b| b.kind() == B::TownCenter && b.complete())
        .map(Building::center)
        .collect();
    if towns.is_empty() {
        towns.push(home);
    }
    towns
}

impl Ai {
    /// Enemy arrows or schools are close. A camp or a field of his is no reason to leave him the
    /// whole forest. But where Villagers were killed a moment ago no crew goes: one game sent 355
    /// of them, camp after camp, into a forest on the road of two armies.
    fn guarded(&self, at: TileCoord, reach: i32) -> bool {
        self.graves.iter().filter(|(g, _)| near(*g, at, 12)).count() >= 3 || self.known.values().any(|k| {
            let far = if super::army::trains(k.kind) || arrows(k.kind) > 0 { reach } else { 6 };
            near(k.center(), at, far)
        })
    }

    /// When little wood comes in, the next Lumber Camp is paid first, in every decision until it
    /// stands.
    #[allow(clippy::too_many_arguments)]
    pub fn wood_line(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if self.due("timber", turn.now, 15 * turn.hz) {
            let nodes = turn.world.resources_in(Some(R::Wood), around(home, 24));
            self.land.timber = nodes.iter().map(|n| u32::from(n.remaining)).sum();
        }
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
        // One foundation nobody reaches must not forbid all other camps.
        let open = camps.iter().filter(|b| !b.complete()).count();
        if count < 12
            || camps.is_empty()
            || open > count / 45
            || eco.state.recent_deliveries[1] as usize >= count * 3
            || eco.stockpile().wood > 450
        {
            return;
        }
        if self.due("grove", turn.now, if count < 50 { 4 } else if count < 100 { 9 } else { 18 } * turn.hz) {
            self.land.grove = self.next_grove(turn, home, count, &camps, buildings);
        }
        if let Some(at) = self.land.grove
            && self.build(turn, B::LumberCamp, at, 5, 4, villagers, busy)
        {
            self.land.grove = None;
        }
    }

    fn next_grove(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        camps: &[&Building],
        buildings: &[Building],
    ) -> Option<TileCoord> {
        let towns = towns_of(buildings, home);
        let dry = self.woodless || self.land.timber < 600;
        let first: &[i32] = if dry { &[52, 95] } else { &[46] };
        for reach in first {
            // Each tree once, however many towns see it.
            let mut trees: BTreeMap<u64, (TileCoord, u32)> = BTreeMap::new();
            for town in towns.iter().take(8) {
                for t in turn.world.resources_in(Some(R::Wood), around(*town, *reach)) {
                    if near(t.tile, *town, *reach) {
                        trees.insert(t.id, (t.tile, u32::from(t.remaining)));
                    }
                }
            }
            let mut cells: BTreeMap<(i32, i32), (usize, u32, TileCoord, i64)> = BTreeMap::new();
            let mut stands = vec![0_usize; camps.len()];
            for (tile, left) in trees.values() {
                for (n, camp) in camps.iter().enumerate() {
                    stands[n] += usize::from(near(camp.center(), *tile, 7));
                }
                let away = towns.iter().map(|t| distance_squared(*t, *tile)).min().unwrap_or(0);
                let cell = (tile.x.div_euclid(7), tile.y.div_euclid(7));
                let entry = cells.entry(cell).or_insert((0, 0, *tile, away));
                entry.0 += 1;
                entry.1 += left;
                if (away, *tile) < (entry.3, entry.2) {
                    (entry.2, entry.3) = (*tile, away);
                }
            }
            // A camp that still has its forest needs hands, not a neighbour.
            let rich = stands.iter().filter(|n| **n >= 6).count();
            if rich * 13 > count.min(130) || (rich * 9 > count && !self.woodless) {
                return None;
            }
            let (few, apart, shy) = if dry { (2, 6, 20) } else { (6, 9, 24) };
            let mut spots: Vec<(i64, TileCoord)> = cells
                .into_values()
                .filter(|(size, _, at, _)| {
                    *size >= few
                        && !camps.iter().any(|c| near(c.center(), *at, apart))
                        && !self.guarded(*at, shy)
                })
                // A big forest is worth a walk of some tiles more.
                .map(|(_, left, at, away)| (away - i64::from(left.min(3000)) / 12, at))
                .collect();
            spots.sort_unstable();
            let found =
                spots.into_iter().take(24).map(|(_, at)| at).find(|at| approach(turn, home, *at));
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// A gold tile takes five miners and never runs out: income grows with the camps we hold.
    #[allow(clippy::too_many_arguments)]
    pub fn gold_line(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::MiningCamp).collect();
        let wanted = if count < 26 { 1 } else { (count / 12).clamp(2, 14) };
        if eco.stockpile().gold > 900
            || eco.state.recent_deliveries[2] as usize > count * 6
            || camps.iter().filter(|b| !b.complete()).count() > count / 90
            || camps.len() >= wanted
        {
            return;
        }
        if self.due("lode", turn.now, if count < 50 { 8 } else { 15 } * turn.hz) {
            let towns = towns_of(buildings, home);
            let far = |tile: TileCoord| {
                towns.iter().map(|t| distance_squared(*t, tile)).min().unwrap_or(0)
            };
            // A realm of 165 Villagers once lived on one mine for fifty minutes: when hardly any
            // gold comes in, a longer walk and a nearer enemy are the smaller evil.
            let poor = eco.state.recent_deliveries[2] as usize * 2 < count * 5;
            let (walk, shy) = if poor { (68, 16) } else { (50, 22) };
            let mut nodes = Vec::new();
            for town in towns.iter().take(8) {
                nodes.extend(turn.world.resources_in(Some(R::Gold), around(*town, walk)));
            }
            nodes.retain(|n| {
                far(n.tile) < i64::from(walk * walk)
                    && !camps.iter().any(|b| near(b.center(), n.tile, 8))
                    && !self.guarded(n.tile, shy)
                    && !self.bad_sites.iter().any(|(t, _)| near(*t, n.tile, 3))
            });
            nodes.sort_by_key(|n| (far(n.tile), n.id));
            nodes.dedup_by_key(|n| n.id);
            self.land.lode = nodes
                .into_iter()
                .take(12)
                .map(|n| n.tile)
                .find(|at| approach(turn, home, *at));
        }
        if let Some(at) = self.land.lode {
            let hands = if count < 40 { 3 } else { 5 };
            self.build(turn, B::MiningCamp, at, 4, hands, villagers, busy);
        }
    }

    /// Food near home that nobody planted: on land (berries, sheep, carcasses) and in the water.
    pub fn wild_food(&self, turn: &Turn<'_>, home: TileCoord) -> (u32, u32) {
        let world = turn.world;
        let (mut land, mut sea) = (0, 0);
        for n in world.resources_in(Some(R::Food), around(home, 28)) {
            if world.known_water(n.tile) {
                sea += u32::from(n.remaining);
            } else if near(n.tile, home, 18) && approach(turn, home, n.tile) {
                land += u32::from(n.remaining);
            }
        }
        for a in world.animals() {
            if near(a.position.tile_floor(), home, 14) && (a.kind == AnimalKind::Sheep || a.hp == 0)
            {
                land += u32::from(a.food_remaining);
            }
        }
        (land, sea)
    }

    /// The same, asked anew only now and then: each berry costs a question about the way to it.
    pub fn wild(&mut self, turn: &Turn<'_>, home: TileCoord, count: usize) -> (u32, u32) {
        if turn.now >= self.land.wild.2 {
            let (land, sea) = self.wild_food(turn, home);
            let wait = if count < 30 { 4 } else { 20 };
            self.land.wild = (land, sea, turn.now + wait * turn.hz);
        }
        (self.land.wild.0, self.land.wild.1)
    }

    /// How many farms the town should have: the hands that food needs, less those whom berries
    /// and animals still feed. The Steward starts too late, when the wood is already spent.
    pub fn farms_wanted(
        &mut self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        age: Age,
        saving: bool,
    ) -> usize {
        // Nothing to eat comes in: fields are the only way out then, however few we are.
        if self.starving {
            return (count / 3 + 1).max(2);
        }
        if count < 12 || turn.bank.food > 5000 {
            return 0;
        }
        let (wild, _) = self.wild(turn, home, count);
        // Food that is there but never arrives feeds nobody: then the fields come all the same.
        let brought = turn.world.economy().map_or(0, |e| e.state.recent_deliveries[0] as usize);
        let slow = turn.world.seconds() > 400 && brought < count * 11;
        let fed = (wild / if slow { 400 } else { 90 }).min(14) as usize;
        let share = match age {
            Age::Dark => 50,
            Age::Feudal if turn.bank.food > 600 => 34,
            Age::Feudal if saving => 52,
            Age::Feudal => 46,
            _ if turn.bank.food > 2000 => 25,
            _ if turn.bank.food > 1000 => 36,
            _ => 46,
        };
        (count * share / 100).saturating_sub(fed)
    }

    /// One more farm beside a Mill or Town Center; its builder farms it and the Steward keeps it.
    /// Without the wood for it, the wood is put aside.
    pub fn farms(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let open = buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        if open >= 3 || !buildings.iter().any(|b| b.kind() == B::Mill && b.complete()) {
            return;
        }
        let mut drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .collect();
        drops.sort_by_key(|d| (distance_squared(*d, home), *d));
        let plots: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::Farm).map(Building::center).collect();
        // Eight plots fit around a drop-off; the first one with room gets the next.
        let place = drops
            .iter()
            .find(|d| {
                plots.iter().filter(|p| near(**p, **d, 8)).count() < 8
                    && !self.bad_goals.contains_key(*d)
            })
            .copied();
        if let Some(at) = place {
            let before = self.no_site.get(&B::Farm).copied().unwrap_or(0);
            if !self.build(turn, B::Farm, at, 7, 1, villagers, busy)
                && before <= turn.now
                && self.no_site.get(&B::Farm).is_some_and(|t| *t > turn.now + 5 * turn.hz)
            {
                // No room here for a while: look beside the next one.
                self.bad_goals.insert(at, turn.now + 90 * turn.hz);
                self.no_site.remove(&B::Farm);
            }
            return;
        }
        let towns = towns_of(buildings, home);
        let mills = buildings.iter().filter(|b| b.kind() == B::Mill).count();
        // A Mill is for fields: a boxed-in town once laid twelve of them over its last free ground,
        // had no field and no Barracks for a hundred minutes, and died on 28,000 wood.
        if mills < 5 + 4 * towns.len()
            && mills <= 1 + plots.len() / 4
            && !buildings.iter().any(|b| b.kind() == B::Mill && !b.complete())
        {
            const RING: [(i32, i32); 8] =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let turns = (turn.now / (6 * turn.hz)) as usize;
            let d = RING[turns % RING.len()];
            let town = towns[turns / RING.len() % towns.len()];
            let at = TileCoord::new(town.x + d.0, town.y + d.1);
            self.build(turn, B::Mill, at, 8, 1, villagers, busy);
        }
    }

    /// A field without a farmer is 60 wood thrown away: idle hands, food gatherers without a
    /// field and spare woodcutters go to empty fields near them.
    pub fn reap(
        &mut self,
        turn: &mut Turn<'_>,
        stock: Stockpile,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if stock.food > 1200 || !self.due("reap", turn.now, 3 * turn.hz) {
            return;
        }
        let fields: Vec<(EntityId, TileCoord)> = buildings
            .iter()
            .filter(|b| b.kind() == B::Farm && b.complete() && !self.bad_target(b.id()))
            .map(|b| (b.id(), b.center()))
            .collect();
        // Only who is at a field counts, not everybody who walks after food.
        let at_field = |v: &Unit| fields.iter().any(|(_, f)| near(*f, v.tile(), 2));
        let farmers = villagers
            .iter()
            .filter(|v| {
                v.state.task == UnitTask::Farming
                    || (v.state.gathering == Some(R::Food)
                        && v.state.hunt_target.is_none()
                        && at_field(v))
            })
            .count();
        let hewers = villagers.iter().filter(|v| v.state.gathering == Some(R::Wood)).count();
        let mut spare = hewers.saturating_sub(villagers.len() * 3 / 10);
        let empty = fields.len().saturating_sub(farmers);
        let lonely: Vec<(EntityId, TileCoord)> = fields
            .iter()
            .filter(|(_, at)| {
                !villagers.iter().any(|v| {
                    v.state.gathering != Some(R::Wood)
                        && v.state.gathering != Some(R::Gold)
                        && near(v.tile(), *at, 2)
                })
            })
            .take(empty.min(6))
            .copied()
            .collect();
        for (farm, at) in lonely {
            let hand = villagers
                .iter()
                .filter(|v| {
                    let food = v.state.gathering == Some(R::Food)
                        && v.state.hunt_target.is_none()
                        && v.state.task == UnitTask::Moving
                        && !at_field(v);
                    !busy.contains(&v.id())
                        && (v.idle() || food || spare > 0 && v.state.gathering == Some(R::Wood))
                        && v.state.carried.is_none_or(|c| c.amount <= 3)
                        && near(v.tile(), at, 30)
                })
                .min_by_key(|v| (!v.idle(), distance_squared(v.tile(), at), v.id()));
            let Some(v) = hand else { continue };
            if v.state.gathering == Some(R::Wood) {
                spare = spare.saturating_sub(1);
            }
            busy.insert(v.id());
            self.jobs.insert(v.id(), turn.now + 15 * turn.hz);
            // Nobody else is sent there while he walks; a refusal blocks it for longer.
            self.bad_targets.insert(farm, turn.now + 20 * turn.hz);
            self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Animal(farm));
        }
    }

    /// Bows are paid in gold and wood; the Steward is slow to send anyone, so send them.
    #[allow(clippy::too_many_arguments)]
    pub fn miners(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        advancing: bool,
        busy: &mut BTreeSet<EntityId>,
    ) {
        let s = eco.stockpile();
        let count = villagers.len();
        let dark = eco.age() == Age::Dark;
        if (dark && !advancing) || !self.due("miners", turn.now, 4 * turn.hz) {
            return;
        }
        let on = |r| villagers.iter().filter(|v| v.state.gathering == Some(r)).count();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let (wood, gold) = (on(R::Wood), on(R::Gold));
        // The Town Center trains nobody during the research: food can wait, Barracks cannot. And
        // a town whose wood has run dry is helped by hand, whatever the Steward does.
        let dry = s.wood < 100 && (eco.state.recent_deliveries[1] as usize) < 30 + count;
        // The Steward leaves busy miners where they are, however much gold lies about.
        let glut = s.gold > 1000 && s.wood < 200;
        let need = if (glut || advancing || dry) && wood * 5 < count * 2 {
            R::Wood
        } else if (castle && s.gold < 700 && gold * 10 < count * 3)
            || (s.gold < 300 && gold * 5 < count)
        {
            R::Gold
        } else if s.wood < 120 && wood * 4 < count {
            R::Wood
        } else {
            return;
        };
        let drop = if need == R::Gold { B::MiningCamp } else { B::LumberCamp };
        let mut places: Vec<(TileCoord, i32)> = buildings
            .iter()
            .filter(|b| b.kind() == drop && b.complete())
            .map(|b| (b.center(), if need == R::Gold { 7 } else { 10 }))
            .collect();
        // Another camp has its turn each time, so that the last of a dozen is not forgotten.
        let turns = (turn.now / (4 * turn.hz)) as usize;
        if !places.is_empty() {
            let by = turns % places.len();
            places.rotate_left(by);
            places.truncate(8);
        }
        if need == R::Wood || places.is_empty() {
            // The Town Center takes wood as well: with the camps' forests gone, any tree will do.
            places.push((home, 24));
        }
        // Five miners fill a gold tile and two a tree: look for one with room.
        let room = if need == R::Gold { 5 } else { 2 };
        let world = turn.world;
        let mut best: Option<(u64, TileCoord, usize)> = None;
        for (camp, reach) in &places {
            let mut nodes = world.resources_in(Some(need), around(*camp, *reach));
            nodes.retain(|n| !self.bad_nodes.contains_key(&n.id));
            nodes.sort_by_key(|n| (distance_squared(n.tile, *camp), n.id));
            for n in nodes.iter().take(30) {
                let there = villagers
                    .iter()
                    .filter(|v| v.state.gathering == Some(need) && near(v.tile(), n.tile, 1))
                    .count();
                let open = !world.land_known(home)
                    || BESIDE[..4].iter().any(|d| {
                        let beside = TileCoord::new(n.tile.x + d.0, n.tile.y + d.1);
                        world.passable(beside) == Some(true) && world.land_reachable(home, beside)
                    });
                if there < room && open {
                    best = Some((n.id, n.tile, room - there));
                    break;
                }
            }
            if best.is_some() {
                break;
            }
        }
        let Some((node_id, node_tile, room)) = best else { return };
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                let on = v.state.gathering;
                !busy.contains(&v.id())
                    && on != Some(need)
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && v.state.carried.is_none_or(|c| c.amount < 6)
                    && near(v.tile(), node_tile, 45)
                    && (v.idle()
                        || glut && on == Some(R::Gold)
                        || on == Some(R::Food)
                            && (s.food > if castle { 600 } else { 350 } || advancing)
                        || on == Some(R::Wood) && s.wood > 250)
            })
            .collect();
        hands.sort_by_key(|v| {
            // A field without its farmer is wasted wood, as long as food is needed at all.
            let farmer = v.state.task == UnitTask::Farming && s.food < 2500;
            (!v.idle(), farmer, distance_squared(v.tile(), node_tile), v.id())
        });
        // The next pair gets another tile, also while this one is still on the way.
        self.bad_nodes.insert(node_id, turn.now + 40 * turn.hz);
        for v in hands.into_iter().take(room.min(4)) {
            busy.insert(v.id());
            let order = Order::Gather { unit: v.id(), resource: node_id };
            self.send(turn, order, Ask::Node(node_id));
        }
    }

    /// Whoever has a blade or an arrow close by runs under the nearest roof of ours, and comes out
    /// when it is quiet there.
    pub fn refuge(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("refuge", turn.now, turn.hz) {
            return;
        }
        let mut blades: Vec<(TileCoord, bool)> = Vec::new();
        for e in turn.enemies.iter() {
            if e.is_military() && blades.len() < 150 && !self.sightseer(turn, e) {
                blades.push((e.tile(), self.profile(e.kind()).ranged));
            }
        }
        let roofs: Vec<&Building> =
            buildings.iter().filter(|b| b.complete() && arrows(b.kind()) > 0).collect();
        if !blades.is_empty() {
            let guards: Vec<TileCoord> = turn
                .units
                .iter()
                .filter(|u| u.is_military())
                .map(Unit::tile)
                .collect();
            let mut room: BTreeMap<EntityId, usize> = roofs
                .iter()
                .map(|b| {
                    let size = usize::from(b.garrison_capacity());
                    (b.id(), size.saturating_sub(b.garrison().len()))
                })
                .collect();
            // Most Villagers have no enemy anywhere near: one look at a coarse map tells.
            let mut danger: BTreeSet<(i32, i32)> = BTreeSet::new();
            for (b, _) in &blades {
                let (cx, cy) = (b.x.div_euclid(8), b.y.div_euclid(8));
                for y in cy - 1..=cy + 1 {
                    danger.extend((cx - 1..=cx + 1).map(|x| (x, y)));
                }
            }
            for v in villagers {
                let at = v.tile();
                if !danger.contains(&(at.x.div_euclid(8), at.y.div_euclid(8))) {
                    continue;
                }
                let threats = blades
                    .iter()
                    .filter(|(b, ranged)| near(*b, at, if *ranged { 8 } else { 5 }))
                    .count();
                if threats == 0 || guards.iter().filter(|g| near(**g, at, 8)).count() > threats {
                    continue;
                }
                busy.insert(v.id());
                let roof = roofs
                    .iter()
                    .filter(|b| near(b.center(), at, 20) && room.get(&b.id()).is_some_and(|r| *r > 0))
                    .min_by_key(|b| (distance_squared(b.center(), at), b.id()));
                if let Some(roof) = roof {
                    if let Some(r) = room.get_mut(&roof.id()) {
                        *r -= 1;
                    }
                    // A second order while he walks would only be refused.
                    if self.due_unit(v.id(), turn.now, 8 * turn.hz) {
                        let order = Order::Garrison { unit: v.id(), building: roof.id() };
                        self.send(turn, order, Ask::Other("refuge"));
                    }
                }
            }
        }
        if !self.due("come out", turn.now, 4 * turn.hz) {
            return;
        }
        for b in roofs {
            if b.garrison().iter().any(|g| g.kind == U::Villager)
                && blades.iter().filter(|(t, _)| near(*t, b.center(), 11)).count() < 2
            {
                self.send(turn, Order::BackToWork { building: b.id() }, Ask::Other("come out"));
            }
        }
    }

    /// A Watch Tower over what is raided: the starting stone pays one without any mining.
    pub fn towers(
        &mut self,
        turn: &mut Turn<'_>,
        stone: u32,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let Some((raid, at)) = self.hit_at else { return };
        let towers: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::WatchTower).collect();
        let cap = if stone >= 400 { 5 } else { 2 };
        if turn.now > at + 90 * turn.hz
            || stone < 125
            || towers.len() >= cap
            || towers.iter().any(|b| !b.complete())
            || towers.iter().any(|t| near(t.center(), raid, 9))
        {
            return;
        }
        let spot = buildings
            .iter()
            .filter(|b| {
                matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::Mill | B::TownCenter)
                    && near(b.center(), raid, 22)
                    && !towers.iter().any(|t| near(t.center(), b.center(), 8))
            })
            .min_by_key(|b| (distance_squared(b.center(), raid), b.id()))
            .map(|b| b.center());
        if let Some(spot) = spot {
            self.build(turn, B::WatchTower, toward(spot, raid, 3), 6, 3, villagers, busy);
        }
    }

    /// Somebody goes back to every foundation that made no progress for a while.
    pub fn finish_foundations(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("foundations", turn.now, 12 * turn.hz) {
            return;
        }
        let mut progress = BTreeMap::new();
        // Only boats build fish traps.
        for b in buildings.iter().filter(|b| !b.complete() && b.kind() != B::FishTrap) {
            let at = b.state.progress_permille;
            progress.insert(b.id(), at);
            if self.progress.get(&b.id()) != Some(&at) {
                continue;
            }
            let hands = if matches!(b.kind(), B::TownCenter | B::Castle) { 3 } else { 1 };
            let mut builders = Vec::new();
            for _ in 0..hands {
                if let Some(v) = free_hand(villagers, b.center(), busy, &self.stuck) {
                    busy.insert(v.id());
                    self.jobs.insert(v.id(), turn.now + 11 * turn.hz);
                    builders.push(v.id());
                }
            }
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: b.id() };
                self.send(turn, order, Ask::Finish(b.id()));
            }
        }
        self.progress = progress;
        // What nobody can reach is given back, or the town waits for it for ever.
        let lost: Vec<EntityId> =
            self.stranded.iter().filter(|(_, n)| **n >= 2).map(|(id, _)| *id).collect();
        for id in lost {
            self.stranded.remove(&id);
            if let Some(b) = buildings.iter().find(|b| b.id() == id && !b.complete()) {
                self.bad_sites.push((b.footprint().min, turn.now + 1800 * turn.hz));
                let order = Order::CancelConstruction { building: id };
                self.send(turn, order, Ask::Other("give back"));
            }
        }
    }

    /// The nearest free site a Villager can walk to; mountains need a wide search.
    fn site(
        &mut self,
        turn: &Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        villagers: &[Unit],
    ) -> Option<TileCoord> {
        let world = turn.world;
        // Houses and schools: the map of the ground one can really walk on tells at once.
        if super::plat::roomy(kind)
            && let Some(site) = self.plot(turn, kind, at, radius, villagers)
        {
            return Some(site);
        }
        let layers = match kind {
            // A camp far from its trees, or a field far from its Mill, is worth nothing.
            B::LumberCamp | B::MiningCamp => [(radius, 0), (radius + 3, 0), (radius + 6, 0)],
            B::Farm if self.starving => [(radius, 0), (radius + 4, 0), (radius + 10, 0)],
            B::Farm => [(radius, 0), (radius + 1, 0), (radius + 3, 0)],
            B::Dock => [(radius, 0), (radius + 8, 0), (radius + 16, 0)],
            // A colony belongs where it was planned, or nobody finds its foundation again.
            B::TownCenter if radius <= 14 => [(radius, 1), (radius, 0), (radius + 8, 0)],
            _ => [(radius, 1), (radius + 12, 0), (60, 0)],
        };
        let walker = villagers
            .iter()
            .filter(|v| !self.stuck.contains_key(&v.id()))
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?
            .tile();
        // What the server refused is bad for all; what we only guess is bad for this kind alone. On
        // a small shelf the guesses about a Lumber Camp once kept the first House away for four
        // minutes.
        self.doubts.retain(|(_, _, until)| *until > turn.now);
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        avoid.extend(self.doubts.iter().filter(|(k, _, _)| *k == kind).map(|(_, tile, _)| *tile));
        // On closed ground every place narrows some way: a narrow way is better than no House.
        let boxed = self.land.boxed > 0 && turn.now > self.land.boxed + 15 * turn.hz;
        let tries = match villagers.len() {
            0..=29 if boxed => 24,
            0..=29 => 12,
            _ => 5,
        };
        let solid = !matches!(kind, B::Farm | B::Dock) && !boxed;
        let walls: Vec<TileRect> = world
            .my_buildings(None)
            .iter()
            .filter(|b| !matches!(b.kind(), B::Farm | B::Road | B::Bridge) && !b.kind().is_gate())
            .map(Building::footprint)
            .collect();
        let mut yard: Option<(TileCoord, Yard)> = None;
        for (reach, space) in layers {
            for _ in 0..tries {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                let beside = [
                    TileCoord::new(site.x - 1, site.y),
                    TileCoord::new(site.x + kind.side(), site.y),
                    TileCoord::new(site.x, site.y - 1),
                    TileCoord::new(site.x, site.y + kind.depth()),
                ];
                if !world.land_known(walker)
                    || beside.iter().any(|t| world.land_reachable(walker, *t))
                {
                    if yard.as_ref().is_none_or(|(m, _)| !near(*m, site, 8)) {
                        yard = Some((site, Yard::new(world, site, &walls)));
                    }
                    let end = TileCoord::new(site.x + kind.side(), site.y + kind.depth());
                    let area = TileRect::new(site, end);
                    if yard.as_mut().is_some_and(|(_, y)| y.allows(area, walker, solid)) {
                        return Some(site);
                    }
                }
                avoid.push(site);
                if kind == B::MiningCamp {
                    self.bad_sites.push((site, turn.now + 120 * turn.hz));
                } else {
                    self.doubts.push((kind, site, turn.now + 120 * turn.hz));
                }
            }
        }
        // Camps and fields on closed ground: any place that somebody can walk up to.
        if matches!(kind, B::LumberCamp | B::MiningCamp | B::Mill | B::Farm) && villagers.len() < 40 {
            return self.plot(turn, kind, at, radius + 6, villagers);
        }
        None
    }

    /// Wood hardly comes in: which one building ends that, or arms the town at all? The Steward
    /// spends every plank on Houses for 30 and fields for 60, so the 100 for a camp or the 175 for
    /// a school never come together by themselves: one town of ours stood with 60 Villagers, 2,200
    /// gold and no Barracks until it was razed. What cannot be paid in time steps aside for a while.
    pub fn ledger(&mut self, turn: &Turn<'_>, eco: &Economy, count: usize, buildings: &[Building]) {
        let now = turn.now;
        self.waived.retain(|_, until| *until > now);
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let hewn = eco.state.recent_deliveries[1] as usize;
        let (stock, dark) = (eco.stockpile(), eco.age() == Age::Dark);
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        // The second town is owed however much wood comes in: Houses, boats and men took each
        // plank of it from minute 30 to 59 in a game where the rivals had four towns.
        let second = castle && total(B::TownCenter) == 1 && stock.stone >= 100;
        if count < 12 || turn.world.seconds() < 420 || (hewn >= count * 2 && !second) {
            self.owed = None;
            return;
        }
        let digging = buildings.iter().any(|b| b.kind() == B::LumberCamp && !b.complete());
        let ladder = [
            (B::LumberCamp, self.land.grove.is_some() && !digging),
            // Gold that lies about becomes wood there.
            (B::Market, !dark && total(B::Market) == 0 && stock.gold > 350),
            (B::Barracks, !dark && total(B::Barracks) == 0),
            // The Castle Age waits for it.
            (
                B::Blacksmith,
                !dark && !castle && total(B::Blacksmith) == 0 && total(B::ArcheryRange) > 0,
            ),
            (B::TownCenter, castle && total(B::TownCenter) == 1 && stock.stone >= 100),
        ];
        let can = |kind| {
            turn.world.civilisation().is_none_or(|c| c.building_available(kind))
        };
        let want = ladder
            .into_iter()
            .find(|(kind, missing)| *missing && can(*kind) && !self.waived.contains_key(kind));
        match (want, self.owed) {
            (None, _) => self.owed = None,
            (Some((kind, _)), Some((old, since))) if old == kind => {
                if now > since + 180 * turn.hz {
                    self.waived.insert(old, now + 60 * turn.hz);
                    self.owed = None;
                }
            }
            (Some((kind, _)), _) => self.owed = Some((kind, now)),
        }
    }

    /// Whether the wood for what is owed is still missing.
    pub fn debt(&self, turn: &Turn<'_>, eco: &Economy) -> bool {
        self.owed.is_some_and(|(kind, _)| eco.stockpile().wood < turn.building_cost(kind).wood)
    }

    /// The Steward prepays reseeds at the Mills. That wood comes back at once, enough of it to
    /// place what is owed in this very turn, or none. (After g_anko59.)
    fn reclaim(&mut self, turn: &mut Turn<'_>, needed: u32) {
        let each = turn.building_cost(B::Farm).wood;
        if each == 0 || turn.sent > 36 {
            return;
        }
        let count = needed.div_ceil(each) as usize;
        let mills = turn.world.my_buildings(Some(B::Mill));
        let paid: Vec<EntityId> = mills
            .iter()
            .filter(|m| m.complete())
            .flat_map(|m| std::iter::repeat_n(m.id(), usize::from(m.state.farm_reseeds)))
            .take(count)
            .collect();
        if paid.len() < count {
            return;
        }
        for building in paid {
            self.send(turn, Order::FarmReseed { building, add: false }, Ask::Other("refund"));
            turn.bank.wood += each;
        }
    }

    /// Places a building near a tile, or saves for it.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        // What cannot be placed must not hold back the wood for everything else.
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
        {
            return false;
        }
        let cost = turn.building_cost(kind);
        if turn.bank.wood < cost.wood && self.owed.is_some_and(|(k, _)| k == kind) {
            self.reclaim(turn, cost.wood - turn.bank.wood);
        }
        if !turn.pay(cost) {
            turn.save(cost);
            return false;
        }
        // The verdict and the foundation arrive a decision later.
        self.no_site.insert(kind, turn.now + 3 * turn.hz);
        let Some(origin) = self.site(turn, kind, at, radius, villagers) else {
            *self.refusals.entry(format!("no site {kind:?}")).or_insert(0) += 1;
            // In the first seconds the ground is not even known.
            let early = turn.world.seconds() < 6;
            self.no_site.insert(kind, turn.now + if early { 1 } else { 10 } * turn.hz);
            if early {
                self.plats = super::plat::Plats::default();
                self.doubts.clear();
            } else if kind == B::House {
                if self.land.boxed == 0 {
                    self.land.boxed = turn.now;
                }
                self.clear(turn, at, villagers, busy);
            }
            return false;
        };
        if kind == B::House {
            self.land.boxed = 0;
        }
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(villagers, origin, busy, &self.stuck) {
                busy.insert(v.id());
                self.jobs.insert(v.id(), turn.now + 20 * turn.hz);
                builders.push(v.id());
            }
        }
        if builders.is_empty() {
            return false;
        }
        let order = Order::Build { builders, kind, origin };
        self.send(turn, order, Ask::Site(kind, origin));
        true
    }

    /// Early sheep, and work for whoever the Stewards leave standing.
    pub fn hands(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        dark: bool,
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        let mut sheep_left = false;
        if dark {
            let me = world.me();
            let herd: Vec<_> = world
                .animals()
                .into_iter()
                .filter(|a| {
                    let at = a.position.tile_floor();
                    let mine = a.owner.is_none() || a.owner == me;
                    a.food_remaining > 0
                        && !self.bad_target(a.id)
                        && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 14))
                            || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
                        && approach(turn, home, at)
                })
                .collect();
            sheep_left = herd.iter().any(|a| a.kind == AnimalKind::Sheep);
            // Our own sheep walk to the Town Center by themselves: a carcass far from it costs
            // more steps than food.
            if self.due("herd", turn.now, 2 * turn.hz) {
                let strays: Vec<(EntityId, TileCoord)> = world
                    .animals()
                    .into_iter()
                    .filter(|a| {
                        let at = a.position.tile_floor();
                        a.kind == AnimalKind::Sheep
                            && a.hp > 0
                            && a.owner.is_some()
                            && a.owner == me
                            && !near(at, home, 6)
                            && !villagers.iter().any(|v| v.state.hunt_target == Some(a.id))
                    })
                    .map(|a| (a.id, a.position.tile_floor()))
                    .take(6)
                    .collect();
                for (id, at) in strays {
                    let to = self.standable(world, toward(home, at, 4));
                    if self.due_unit(id, turn.now, 12 * turn.hz)
                        && (!world.land_known(at) || world.land_reachable(at, to))
                    {
                        self.send(turn, Order::Move { unit: id, to }, Ask::Other("herd"));
                    }
                }
            }
            let shepherds = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
            let wanted = if villagers.len() < 5 { 3 } else { 7 }.min(herd.len() * 5);
            if shepherds < wanted && self.due("sheep", turn.now, 2 * turn.hz) {
                let mut free: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| {
                        v.state.hunt_target.is_none()
                            && !busy.contains(&v.id())
                            && v.state.carried.is_none_or(|c| c.amount < 3)
                            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                            && v.state.gathering != Some(R::Wood)
                            && near(v.tile(), home, 20)
                    })
                    .collect();
                free.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), home), v.id()));
                for v in free.into_iter().take(wanted - shepherds) {
                    // One open carcass after the other, the nearest to the Town Center first.
                    let best = herd.iter().min_by_key(|a| {
                        let at = a.position.tile_floor();
                        let alive = i64::from(a.hp > 0) * 60;
                        (distance_squared(at, home) + distance_squared(at, v.tile()) / 2 + alive, a.id)
                    });
                    if let Some(a) = best {
                        self.chase(a.id, a.food_remaining as u16, turn.now, turn.hz);
                        self.jobs.insert(v.id(), turn.now + 5 * turn.hz);
                        busy.insert(v.id());
                        let order = Order::Hunt { units: vec![v.id()], animal: a.id };
                        self.send(turn, order, Ask::Animal(a.id));
                    }
                }
            }
        }
        if !sheep_left || villagers.len() >= 14 {
            self.big_game(turn, home, villagers, busy);
        }
        // The Steward gives idle Villagers work within seconds; the rest gather. A manual order
        // takes a Villager away from him, so with a Steward seated only those get one who stay
        // idle far longer than he needs.
        if !self.due("idle", turn.now, 6 * turn.hz) {
            return;
        }
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let now = turn.now;
        for v in villagers {
            if v.idle() {
                self.idle_since.entry(v.id()).or_insert(now);
            } else {
                self.idle_since.remove(&v.id());
            }
        }
        let patience = if seated { 16 * turn.hz } else { 0 };
        let idle: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.idle()
                    && !busy.contains(&v.id())
                    && self.idle_since.get(&v.id()).is_some_and(|t| now >= t + patience)
            })
            .collect();
        let camps: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::LumberCamp | B::MiningCamp))
            .map(Building::center)
            .collect();
        for (at, v) in idle.into_iter().take(14).enumerate() {
            let kind = match at % 3 {
                0 if turn.bank.food < 400 => R::Food,
                2 if turn.bank.gold < 600 => R::Gold,
                _ => R::Wood,
            };
            // Near him, or else near the camp that is nearest to him.
            let from = v.tile();
            let camp = camps.iter().min_by_key(|c| (distance_squared(**c, from), **c)).copied();
            let node = [(kind, from, 14), (R::Wood, camp.unwrap_or(from), 14), (R::Wood, from, 40)]
                .into_iter()
                .find_map(|(kind, middle, reach)| {
                    let mut nodes = world.resources_in(Some(kind), around(middle, reach));
                    nodes.retain(|n| {
                        !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile)
                    });
                    nodes.sort_by_key(|n| (distance_squared(n.tile, middle), n.id));
                    nodes.into_iter().nth(at / 2)
                });
            if let Some(node) = node {
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// One wolf eats ten Villagers one by one, and hunters whose deer is gone go for a boar
    /// alone. Whoever is near stands together at once: a boar killed like that is food as well.
    pub fn beasts(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if turn.world.seconds() > 2400 || !self.due("beasts", turn.now, turn.hz) {
            return;
        }
        for a in turn.world.animals() {
            let at = a.position.tile_floor();
            let wolf = a.kind == AnimalKind::Wolf;
            let angry = a.kind == AnimalKind::Boar && a.target.is_some();
            if a.hp == 0
                || !(wolf || angry)
                || self.bad_target(a.id)
                || !near(at, home, 30)
                || (wolf && !villagers.iter().any(|v| near(v.tile(), at, 8)))
            {
                continue;
            }
            let on_it = |v: &Unit| {
                v.state.attack_target == Some(a.id) || v.state.hunt_target == Some(a.id)
            };
            let already = villagers.iter().filter(|v| on_it(v)).count();
            let wanted: usize = if wolf { 6 } else { 8 };
            let mut party: Vec<&Unit> = villagers
                .iter()
                .filter(|v| !on_it(v) && !busy.contains(&v.id()) && near(v.tile(), at, 15))
                .collect();
            party.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            party.truncate(wanted.saturating_sub(already));
            if party.is_empty() || party.len() + already < 3 {
                continue;
            }
            let units: Vec<EntityId> = party.iter().map(|v| v.id()).collect();
            busy.extend(units.iter().copied());
            let order = if wolf {
                Order::AttackSelection { units, target: a.id }
            } else {
                Order::Hunt { units, animal: a.id }
            };
            self.send(turn, order, Ask::Animal(a.id));
        }
    }

    /// The Steward never hunts. A party takes one boar or deer at a time, and only Villagers who
    /// arrive together: a boar kills those who come one by one.
    fn big_game(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        if villagers.len() < 9
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 5 * turn.hz)
        {
            return;
        }
        let game: Vec<_> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && !self.bad_target(a.id)
                    && near(a.position.tile_floor(), home, 18)
                    && approach(turn, home, a.position.tile_floor())
            })
            .collect();
        let hunting = villagers
            .iter()
            .filter(|v| game.iter().any(|a| v.state.hunt_target == Some(a.id)))
            .count();
        if hunting >= 3 {
            return;
        }
        let Some(prey) = game.iter().min_by_key(|a| {
            // An open carcass rots, so it comes first.
            let alive = i64::from(a.hp > 0) * 400;
            (distance_squared(a.position.tile_floor(), home) + alive, a.id)
        }) else {
            return;
        };
        let at = prey.position.tile_floor();
        let fierce = prey.kind == AnimalKind::Boar && prey.hp > 0;
        let size = if fierce { 8 } else { 4 };
        if fierce && villagers.len() < 13 {
            return;
        }
        let mut party: Vec<(f64, &Unit)> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 7)
                    && !matches!(
                        v.state.task,
                        UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                    )
                    && near(v.tile(), home, 24)
            })
            .map(|v| (gap(v.tile(), at), v))
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id().cmp(&b.1.id())));
        // Those whose ways are the most alike.
        let Some(best) = party
            .windows(size)
            .min_by(|a, b| (a[size - 1].0 - a[0].0).total_cmp(&(b[size - 1].0 - b[0].0)))
        else {
            return;
        };
        if fierce && best[size - 1].0 - best[0].0 > 3.5 {
            return;
        }
        let chosen = if fierce { best } else { &party[..size] };
        let units: Vec<EntityId> = chosen.iter().map(|(_, v)| v.id()).collect();
        busy.extend(units.iter().copied());
        self.chase(prey.id, prey.food_remaining as u16, turn.now, turn.hz);
        for id in &units {
            self.jobs.insert(*id, turn.now + 6 * turn.hz);
        }
        self.send(turn, Order::Hunt { units, animal: prey.id }, Ask::Animal(prey.id));
    }
}

/// The best Villager to call away: idle or on wood, near, not already building.
fn free_hand<'a>(
    villagers: &'a [Unit],
    at: TileCoord,
    busy: &BTreeSet<EntityId>,
    stuck: &BTreeMap<EntityId, u64>,
) -> Option<&'a Unit> {
    villagers
        .iter()
        .filter(|v| {
            !busy.contains(&v.id())
                && !stuck.contains_key(&v.id())
                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
        })
        .min_by_key(|v| {
            let extra = if v.idle() {
                0
            } else if v.state.task == UnitTask::Farming {
                500
            } else if v.state.gathering == Some(R::Wood) {
                60
            } else {
                140
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}
