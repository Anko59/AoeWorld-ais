//! The way to work. The Steward and most plans measure in a straight line; on real ground the tree
//! across the river is two hundred tiles away. Here the length of the walk counts: no camp, field or
//! House goes up where the way round is long, and whoever walks far with empty hands, or has just
//! carried a load a long way home, gets work beside a drop-off instead.
use super::{Ai, FOE, NODE, NONE, Out, SITE, View, around, gap, key, near};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord, Unit, UnitTask,
    distance_squared,
};
use std::collections::BTreeMap;

/// A walk of so many tiles is far.
const FAR: f64 = 20.0;
/// New routes measured in one decision.
const ROUTES: usize = 14;

struct Walk {
    at: TileCoord,
    steps: f64,
    still: u8,
    loaded: bool,
    /// How far the last load was carried.
    trip: f64,
}

#[derive(Default)]
pub struct Haul {
    /// For each cell of three tiles: whether the way from town goes round, and until when we trust it.
    roads: BTreeMap<(i32, i32), (bool, u64)>,
    walks: BTreeMap<EntityId, Walk>,
    called: BTreeMap<EntityId, u64>,
    asked: usize,
    /// Fields across a long way round, laid on purpose.
    pub colonies: Vec<TileCoord>,
    /// Hands on long walks just now, by what they fetch.
    pub far: [usize; 4],
    /// Of those, the ones nobody had near work for, at the last count.
    pub stuck: usize,
    pub turned: u32,
    /// Our own buildings pulled down because they shut somebody in.
    pub opened: u32,
    /// Places refused because the way there goes round.
    pub round: u32,
}

fn slot(kind: R) -> usize {
    match kind {
        R::Food => 0,
        R::Wood => 1,
        R::Gold => 2,
        _ => 3,
    }
}

impl Ai {
    /// A tile to stand on at or beside a place.
    fn footing(v: &View<'_>, at: TileCoord) -> Option<TileCoord> {
        for ring in 0..=2_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let tile = TileCoord::new(at.x + dx, at.y + dy);
                    if dx.abs().max(dy.abs()) == ring && v.w.land_known(tile) {
                        return Some(tile);
                    }
                }
            }
        }
        None
    }

    /// Whether the walk from our nearest town is much longer than it looks. What is not explored
    /// or not measured yet counts as straight: others test whether it can be reached at all.
    pub fn detour(&mut self, v: &View<'_>, at: TileCoord) -> bool {
        let town = v.hold(at);
        let straight = gap(town, at);
        if straight < 5.0
            || v.towns.is_empty()
            || self.haul.colonies.iter().any(|c| near(*c, at, 9))
        {
            return false;
        }
        let cell = (at.x.div_euclid(3), at.y.div_euclid(3));
        if let Some((round, until)) = self.haul.roads.get(&cell)
            && (v.now < *until || self.haul.asked >= ROUTES)
        {
            return *round;
        }
        if self.haul.asked >= ROUTES {
            return false;
        }
        let Some(to) = Self::footing(v, at) else { return false };
        // The next town in a straight line may itself lie across the river: the second one counts too.
        let mut towns: Vec<(i64, TileCoord)> =
            v.towns.iter().map(|t| (distance_squared(*t, at), *t)).collect();
        towns.sort_unstable();
        let mut round = false;
        for (_, town) in towns.into_iter().take(2) {
            let away = gap(town, at);
            if away > straight * 1.6 + 12.0 {
                break;
            }
            let Some(from) = Self::footing(v, town) else { continue };
            if !v.w.land_reachable(from, to) {
                continue;
            }
            self.haul.asked += 1;
            round = v.w.land_route(from, to).is_none_or(|r| r.len() as f64 > straight * 1.7 + 12.0);
            if !round {
                break;
            }
        }
        // Unexplored ground is soon known better.
        let trust = if v.now < 900 { 60 } else { 240 };
        self.haul.roads.insert(cell, (round, v.now + trust));
        self.haul.round += u32::from(round);
        round
    }

    /// Follows every pair of hands, and turns those on a long way to near work.
    pub fn run_haul(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        self.haul.asked = 0;
        if self.haul.roads.len() > 6000 {
            self.haul.roads.retain(|_, r| r.1 > v.now);
        }
        self.haul.called.retain(|_, until| *until > v.now);
        let mut walks = std::mem::take(&mut self.haul.walks);
        let mut far: Vec<(bool, &Unit)> = Vec::new();
        self.haul.far = [0; 4];
        let mut fresh = BTreeMap::new();
        for u in &v.v {
            let at = u.tile();
            let loaded = u.state.carried.is_some_and(|c| c.amount as u16 > 0);
            let mut w = walks.remove(&u.id()).unwrap_or(Walk {
                at,
                steps: 0.0,
                still: 0,
                loaded,
                trip: 0.0,
            });
            let moved = gap(w.at, at);
            w.at = at;
            if moved < 0.5 {
                w.still = w.still.saturating_add(1);
                if w.still >= 3 {
                    w.steps = 0.0;
                }
            } else {
                w.still = 0;
                w.steps += moved;
            }
            if w.loaded != loaded {
                if w.loaded {
                    w.trip = w.steps;
                }
                w.loaded = loaded;
                w.steps = 0.0;
            }
            let job = u.state.gathering.or(u.state.hunt_target.map(|_| R::Food));
            let long = w.trip.max(w.steps) >= FAR;
            if let Some(job) = job
                && long
                && !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding | UnitTask::Farming)
            {
                self.haul.far[slot(job)] += 1;
                if !loaded && !o.busy.contains(&u.id()) && !self.haul.called.contains_key(&u.id()) {
                    far.push((w.trip < FAR, u));
                }
            }
            fresh.insert(u.id(), w);
        }
        self.haul.walks = fresh;
        if v.now < 90 || far.is_empty() {
            self.haul.stuck = 0;
            return;
        }
        // Those who have just delivered stand beside the drop-off: they turn first.
        far.sort_by_key(|(out, u)| (*out, u.id()));
        let kinds = self.needs(v);
        let mut stuck = 0;
        for (_, u) in far.into_iter().take(if v.count > 150 { 10 } else { 6 }) {
            // The gold of the Castle Age is worth a walk when there is none near home.
            let gold = u.state.gathering == Some(R::Gold);
            if gold && !v.castle() && self.land.gold_room == 0 && self.haul.far[2] <= 5 {
                continue;
            }
            self.haul.called.insert(u.id(), v.now + 25);
            if self.near_work(v, o, u, &kinds) {
                self.haul.turned += 1;
                self.haul.called.insert(u.id(), v.now + 70);
                if let Some(w) = self.haul.walks.get_mut(&u.id()) {
                    (w.trip, w.steps) = (0.0, 0.0);
                }
            } else {
                stuck += 1;
            }
        }
        self.haul.stuck = stuck;
    }

    /// The goods in the order they are lacking, as the Steward reckons.
    fn needs(&self, v: &View<'_>) -> Vec<R> {
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let w = self.town.weights;
        let mut kinds: Vec<(u64, usize, R)> = [
            (R::Food, u64::from(s.food) + r[0]),
            (R::Wood, u64::from(s.wood) + r[1]),
            (R::Gold, u64::from(s.gold) + r[2]),
        ]
        .into_iter()
        .enumerate()
        .filter(|(i, _)| w[*i] > 0)
        .map(|(i, (kind, have))| (have * 100 / u64::from(w[i]), i, kind))
        .collect();
        kinds.sort_unstable_by_key(|k| (k.0, k.1));
        kinds.into_iter().map(|k| k.2).collect()
    }

    /// A free field, a tree beside a camp, a place at the mine: whatever is lacking most and near.
    fn near_work(&mut self, v: &View<'_>, o: &mut Out<'_>, u: &Unit, kinds: &[R]) -> bool {
        let at = u.tile();
        for kind in kinds {
            if *kind == R::Food {
                let farm = v
                    .b
                    .iter()
                    .filter(|b| {
                        b.kind() == B::Farm
                            && b.complete()
                            && near(b.center(), at, 34)
                            && !self.banned(FOE, u64::from(b.id().0))
                            && !v.v.iter().any(|x| {
                                x.id() != u.id()
                                    && near(x.tile(), b.center(), 3)
                                    && (x.state.task == UnitTask::Farming
                                        || x.state.gathering == Some(R::Food))
                            })
                    })
                    .min_by_key(|b| (distance_squared(b.center(), at), b.id()))
                    .map(|b| (b.id(), b.center()));
                if let Some((farm, place)) = farm
                    && self.short_walk(v, at, place)
                {
                    self.ban(FOE, u64::from(farm.0), v.now + 40);
                    o.busy.insert(u.id());
                    let order = Order::Farm { unit: u.id(), farm };
                    self.send(o, order, "near field", FOE, u64::from(farm.0));
                    return true;
                }
                continue;
            }
            let (camp, crowd) =
                if *kind == R::Wood { (B::LumberCamp, 2) } else { (B::MiningCamp, 5) };
            let mut drops: Vec<TileCoord> = v
                .b
                .iter()
                .filter(|b| b.complete() && (b.kind() == camp || b.kind() == B::TownCenter))
                .map(|b| b.center())
                .filter(|d| near(*d, at, 34))
                .collect();
            drops.sort_by_key(|d| (distance_squared(*d, at), *d));
            for drop in drops.into_iter().take(4) {
                let mut nodes = v.w.resources_in(Some(*kind), around(drop, 7));
                let crew: Vec<TileCoord> = v
                    .v
                    .iter()
                    .filter(|x| x.state.gathering == Some(*kind) && near(x.tile(), drop, 12))
                    .map(Unit::tile)
                    .collect();
                nodes.retain(|n| {
                    !self.banned(NODE, n.id)
                        && crew.iter().filter(|x| near(**x, n.tile, 1)).count() < crowd
                });
                nodes.sort_by_key(|n| (distance_squared(n.tile, drop), n.id));
                let node = nodes.iter().take(3).find(|n| self.short_walk(v, at, n.tile));
                if let Some(node) = node {
                    // One call for each tree at a time.
                    if *kind == R::Wood {
                        self.ban(NODE, node.id, v.now + 20);
                    }
                    o.busy.insert(u.id());
                    let order = Order::Gather { unit: u.id(), resource: node.id };
                    self.send(o, order, "near work", NODE, node.id);
                    return true;
                }
            }
        }
        false
    }

    fn short_walk(&mut self, v: &View<'_>, from: TileCoord, to: TileCoord) -> bool {
        if self.haul.asked >= ROUTES + 10 {
            return false;
        }
        self.haul.asked += 1;
        let (Some(a), Some(b)) = (Self::footing(v, from), Self::footing(v, to)) else {
            return false;
        };
        v.w.land_reachable(a, b)
            && v.w.land_route(a, b).is_some_and(|r| r.len() as f64 <= gap(a, b) * 1.7 + 12.0)
    }

    /// Our own Houses can shut a yard: land_reachable knows nothing of buildings, and whoever stands
    /// inside is refused every order. The cheapest building on the way out comes down.
    pub fn open_yard(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.count < 12 || !self.due("yard", v.now, 20) {
            return;
        }
        let people: Vec<TileCoord> = v.v.iter().chain(&v.men).map(Unit::tile).collect();
        let stand: Vec<TileCoord> =
            people.iter().step_by(people.len().div_ceil(60).max(1)).copied().collect();
        let mut places: Vec<(usize, TileCoord)> = Vec::new();
        for yard in v.w.closed_grounds(&stand) {
            let inside = people
                .iter()
                .filter(|p| yard.binary_search_by_key(&(p.y, p.x), |t| (t.y, t.x)).is_ok())
                .count();
            if inside >= 3
                && let Some(first) = yard.first()
            {
                places.push((inside, *first));
            }
        }
        places.sort_unstable_by_key(|p| (std::cmp::Reverse(p.0), p.1));
        let places: Vec<(TileCoord, u32)> =
            places.into_iter().take(4).map(|(n, at)| (at, 60 + 25 * n.min(14) as u32)).collect();
        let price = |kind: B| match kind {
            B::House => Some(30),
            B::Mill | B::LumberCamp | B::MiningCamp => Some(80),
            B::Barracks | B::Stable | B::ArcheryRange | B::Blacksmith => Some(170),
            _ => None,
        };
        if let Some((_, id, cost)) = v.w.way_out(&places, &price)
            && let Some(b) = v.b.iter().find(|b| b.id() == id)
        {
            eprintln!("{}s {:?} at {:?} comes down, way out for {cost}", v.now, b.kind(), b.center());
            self.haul.opened += 1;
            self.ban(SITE, key(b.footprint().min), v.now + 1800);
            self.send(o, Order::Delete { entities: vec![id] }, "open yard", NONE, 0);
        }
    }

    /// Whether long walks for wood ask for another camp.
    pub fn wood_far(&self, v: &View<'_>) -> bool {
        self.haul.far[1] >= 3 + v.count / 25 && v.age >= Age::Dark
    }
}
