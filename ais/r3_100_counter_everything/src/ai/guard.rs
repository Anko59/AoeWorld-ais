//! A town defends the approaches covered by its own arrows (from Gatehouse Guard, r3_096): shelters
//! that count who is still on the way, wounded men in the firing slots, repairs, towers, Castles.
use super::{Ai, Ask, Turn, dangerous, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind as U, UnitTask,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

type Busy = BTreeSet<EntityId>;

#[derive(Default)]
pub struct Guard {
    pub hit: Option<TileCoord>,
    /// Position, realm, strength, last seen.
    pub raid: Option<(TileCoord, u64, usize, u64)>,
    waves: Vec<(usize, u64)>,
    pub entering: BTreeMap<EntityId, (EntityId, u64)>,
    quiet: BTreeMap<EntityId, u64>,
    repairs: BTreeMap<EntityId, u64>,
    bell: Option<EntityId>,
}

impl Guard {
    pub fn alarm(&self, t: &Turn<'_>) -> usize {
        self.raid.filter(|r| t.now < r.3 + 12 * t.hz).map_or(0, |r| r.2)
    }
    pub fn peak(&self, t: &Turn<'_>) -> usize {
        self.waves.iter().filter(|w| t.now < w.1 + 300 * t.hz).map(|w| w.0).max().unwrap_or(0)
    }
    pub fn answer(&self, t: &Turn<'_>) -> Option<u64> {
        self.raid
            .filter(|r| r.2 >= 4 && t.now > r.3 + 10 * t.hz && t.now < r.3 + 180 * t.hz)
            .map(|r| r.1)
    }
}

pub fn roof(k: B) -> bool {
    k.is_tower() || matches!(k, B::TownCenter | B::Castle)
}

impl Ai {
    fn approach_from(&self, t: &Turn<'_>, home: TileCoord) -> TileCoord {
        if let Some((at, _, _, when)) = self.guard.raid
            && t.now < when + 550 * t.hz
            && near(at, home, 45)
            && !near(at, home, 3)
        {
            return at;
        }
        self.known
            .values()
            .filter(|k| {
                matches!(k.kind, B::TownCenter | B::Barracks | B::Stable | B::ArcheryRange | B::Castle)
            })
            .map(|k| k.center())
            .min_by_key(|at| distance_squared(*at, home))
            .unwrap_or_else(|| {
                let (w, h) = t.world.map_size();
                TileCoord::new(w / 2, h / 2)
            })
    }

    pub fn watch_gate(
        &mut self,
        t: &mut Turn<'_>,
        home: TileCoord,
        workers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let w = t.world;
        self.guard
            .entering
            .retain(|id, (_, until)| *until > t.now && w.unit(*id).is_some_and(|u| u.alive()));
        busy.extend(self.guard.entering.keys().copied());
        if !self.due("ward", t.now, t.hz) {
            return;
        }
        let roofs: Vec<_> = buildings.iter().filter(|b| b.complete() && roof(b.kind())).collect();
        let mut foes: Vec<_> = w
            .visible_enemies()
            .into_iter()
            .filter(|e| {
                dangerous(w, e)
                    && e.alive()
                    && !self.profile(e.kind()).naval
                    && roofs.iter().any(|b| near(b.center(), e.tile(), 29))
            })
            .collect();
        foes.sort_by_key(|e| (distance_squared(e.tile(), home), e.id()));
        self.guard.waves.retain(|(_, at)| t.now < *at + 300 * t.hz);
        if let Some(first) = foes.first() {
            let who = self.owner_index(first.owner());
            let n = foes.len();
            let peak = self
                .guard
                .raid
                .filter(|r| r.1 == who && t.now < r.3 + 25 * t.hz)
                .map_or(n, |r| n.max(r.2));
            if n >= 2 || self.guard.alarm(t) == 0 {
                self.guard.raid = Some((first.tile(), who, peak, t.now));
            }
            if n >= 3 {
                self.start.menaced = t.now;
                self.guard.waves.push((n, t.now));
            }
        }
        let soldiers: Vec<_> =
            w.my_units(None).into_iter().filter(|u| u.is_military() && u.alive()).collect();
        let mut room = BTreeMap::new();
        let mut fire = Vec::new();
        for b in &roofs {
            let at = b.center();
            let town = b.kind() == B::TownCenter;
            let reach = if town { 12 } else { 15 };
            let nearby = foes.iter().filter(|e| near(e.tile(), at, reach)).count();
            let hit = self.home_hit > 0
                && self.home_hit + 8 * t.hz > t.now
                && self.guard.hit.is_some_and(|p| near(p, at, 11));
            let inbound = self.guard.entering.values().filter(|(id, _)| *id == b.id()).count();
            let open = usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len() + inbound);
            room.insert(b.id(), open);
            if nearby > 0 || hit {
                self.guard.quiet.insert(b.id(), t.now);
                if town
                    && self.guard.bell.is_none()
                    && nearby >= 6
                    && open >= 5
                    && soldiers.iter().filter(|s| near(at, s.tile(), 15)).count() < nearby
                    && self.due("bell", t.now, 30 * t.hz)
                {
                    self.send(t, Order::TownBell { building: b.id() }, Ask::Other("bell"));
                    self.guard.bell = Some(b.id());
                    busy.extend(workers.iter().filter(|v| near(v.tile(), at, 25)).map(Unit::id));
                    room.insert(b.id(), 0);
                } else if nearby >= 2 || hit {
                    fire.push(*b);
                }
            } else if self.guard.quiet.get(&b.id()).is_none_or(|x| *x + 9 * t.hz < t.now) {
                if self.guard.bell == Some(b.id()) {
                    self.guard.bell = None;
                }
                if b.garrison().iter().any(|g| g.kind == U::Villager) {
                    self.send(t, Order::BackToWork { building: b.id() }, Ask::Other("all clear"));
                }
                for g in b.garrison().iter().filter(|g| !matches!(g.kind, U::Villager | U::Steward)).take(5)
                {
                    if t.sent >= 16 {
                        break;
                    }
                    let order = Order::Ungarrison { building: b.id(), unit: Some(g.id) };
                    self.send(t, order, Ask::Other("sortie"));
                }
            }
        }
        if self.guard.bell.is_some_and(|id| !room.contains_key(&id)) {
            self.guard.bell = None;
        }
        let mut groups: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        if !foes.is_empty() {
            for v in workers {
                if busy.contains(&v.id())
                    || !foes.iter().take(240).any(|e| near(v.tile(), e.tile(), 7))
                {
                    continue;
                }
                let at = v.tile();
                if let Some(b) = roofs
                    .iter()
                    .filter(|b| near(b.center(), at, 16) && room[&b.id()] > 0)
                    .min_by_key(|b| (distance_squared(at, b.center()), b.id()))
                {
                    groups.entry(b.id()).or_default().push(v.id());
                    *room.entry(b.id()).or_default() -= 1;
                    busy.insert(v.id());
                } else if t.sent < 9 && !near(at, home, 8) && self.due_unit(v.id(), t.now, 9 * t.hz) {
                    busy.insert(v.id());
                    let to = self.standable(w, toward(at, home, 9));
                    self.send(t, Order::Move { unit: v.id(), to }, Ask::Goal(to));
                }
            }
        }
        // Fill unused firing slots first with wounded infantry or archers.
        for b in fire {
            let spare = match b.kind() {
                B::Castle => 4,
                B::TownCenter => 5,
                _ => 0,
            };
            let empty = room[&b.id()].saturating_sub(spare);
            if empty == 0 {
                continue;
            }
            let mut candidates: Vec<_> = Vec::new();
            for s in soldiers.iter().filter(|s| near(s.tile(), b.center(), 8)) {
                let p = self.profile(s.kind());
                if !self.guard.entering.contains_key(&s.id())
                    && !busy.contains(&s.id())
                    && !p.siege
                    && !p.rider
                    && (!b.kind().is_tower() || p.ranged)
                {
                    candidates.push((s.health() > 0.6, !p.ranged, distance_squared(s.tile(), b.center()), s.id()));
                }
            }
            candidates.sort();
            for (_, _, _, id) in candidates.into_iter().take(empty.min(8)) {
                groups.entry(b.id()).or_default().push(id);
                busy.insert(id);
            }
        }
        for (building, units) in groups {
            if t.sent >= 23 {
                break;
            }
            for id in &units {
                self.guard.entering.insert(*id, (building, t.now + 19 * t.hz));
            }
            self.send(t, Order::GarrisonSelection { units, building }, Ask::Other("shelter"));
        }
        self.guard.repairs.retain(|_, until| *until > t.now);
        for b in roofs {
            if u32::from(b.state.hp) * 100 >= u32::from(b.state.max_hp) * 94
                || self.guard.repairs.contains_key(&b.id())
            {
                continue;
            }
            let mut hands: Vec<_> = workers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && near(v.tile(), b.center(), 10)
                        && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                        && !foes.iter().take(80).any(|e| near(e.tile(), v.tile(), 4))
                })
                .collect();
            hands.sort_by_key(|v| distance_squared(v.tile(), b.center()));
            let n = if foes.is_empty() { 1 } else { 3 };
            let builders: Vec<_> = hands.into_iter().take(n).map(Unit::id).collect();
            if !builders.is_empty() {
                self.guard.repairs.insert(b.id(), t.now + 25 * t.hz);
                busy.extend(builders.iter().copied());
                self.send(t, Order::Construct { builders, building: b.id() }, Ask::Other("repair"));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fortify(
        &mut self,
        t: &mut Turn<'_>,
        home: TileCoord,
        n: usize,
        castle: bool,
        workers: &[Unit],
        bs: &[Building],
        busy: &mut Busy,
    ) {
        let towers: Vec<_> = bs.iter().filter(|b| b.kind().is_tower()).collect();
        let forts: Vec<_> = bs.iter().filter(|b| b.kind() == B::Castle).collect();
        let towns: Vec<_> =
            bs.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        let pressured = self.guard.peak(t) > 0 || self.start.foe.is_some_and(|d| d < 80);
        if castle
            && n >= 44
            && t.has(t.building_cost(B::Castle))
            && forts.iter().all(|b| b.complete())
            && let Some(v) = towns
                .iter()
                .filter(|v| !forts.iter().any(|b| near(b.center(), v.center(), 16)))
                .min_by_key(|v| distance_squared(v.center(), home))
        {
            let at = toward(v.center(), self.approach_from(t, v.center()), 7);
            self.build(t, B::Castle, at, 5, 10, workers, busy);
        }
        if n < 20 || !t.has(t.building_cost(B::WatchTower)) || towers.iter().any(|b| !b.complete()) {
            return;
        }
        let first = towers.is_empty() && (pressured || n >= 27);
        let another = n >= 45
            && self.guard.peak(t) >= 4
            && towers.len() < towns.len().min(5)
            && t.bank.stone >= 295;
        if first || another {
            let raid = self.approach_from(t, home);
            let at = toward(home, raid, 9);
            let aim = if first {
                at
            } else {
                workers
                    .iter()
                    .filter(|v| {
                        near(v.tile(), home, 29) && !towers.iter().any(|b| near(b.center(), v.tile(), 8))
                    })
                    .min_by_key(|v| distance_squared(v.tile(), raid))
                    .map_or(at, Unit::tile)
            };
            if !towers.iter().any(|b| near(b.center(), aim, 7)) {
                self.build(t, B::WatchTower, aim, 4, 4, workers, busy);
            }
        }
    }
}
