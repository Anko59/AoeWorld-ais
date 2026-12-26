//! Growing by conquest: a crew founds a town where an enemy Town Center fell, and another raises
//! Barracks right behind the biggest host. (From r2_032 and r3_066 by way of r3_113.)
use super::{Ai, Ask, Turn, around, gap, near, toward, trains};
use aoe_sdk::{
    Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, TileCoord, Unit, UnitTask,
    distance_squared,
};
use std::collections::BTreeSet;

const TOWNS: usize = 12;
const CREW: usize = 8;
const SCHOOLS: usize = 3;

type Busy = BTreeSet<EntityId>;

pub struct Trek {
    pub at: TileCoord,
    pub crew: BTreeSet<EntityId>,
    /// When it is given up.
    pub until: u64,
}

impl Ai {
    /// Sends the crew's idle hands to a foundation.
    fn join(&mut self, turn: &mut Turn<'_>, crew: &[Unit], site: EntityId, name: &'static str) {
        let builders: Vec<EntityId> =
            crew.iter().filter(|v| v.state.task != UnitTask::Building).map(Unit::id).collect();
        if !builders.is_empty() && self.due(name, turn.now, 6 * turn.hz) {
            self.send(turn, Order::Construct { builders, building: site }, Ask::Other(name));
        }
    }

    fn walk(&mut self, turn: &mut Turn<'_>, crew: &[Unit], at: TileCoord) {
        let to = self.standable(turn.world, at);
        for v in crew {
            if v.idle() && !near(v.tile(), at, 12) && self.due_unit(v.id(), turn.now, 8 * turn.hz) {
                self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
            }
        }
    }

    /// The nearest free hands to a far place.
    fn hire(&self, turn: &Turn<'_>, at: TileCoord, n: usize, villagers: &[Unit], busy: &Busy) -> (Busy, f64) {
        let world = turn.world;
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && (!world.land_known(v.tile()) || world.land_reachable(v.tile(), at))
            })
            .collect();
        hands.sort_by_key(|v| {
            let farmer = if v.state.task == UnitTask::Farming { 30 } else { 0 };
            (gap(v.tile(), at) as i64 + farmer, v.id())
        });
        let far = hands.first().map_or(0.0, |v| gap(v.tile(), at));
        (hands.iter().take(n).map(|v| v.id()).collect(), far)
    }

    /// One crew at a time. Its price is put aside while it walks.
    #[allow(clippy::too_many_arguments)]
    pub fn settle(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        soldiers: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let world = turn.world;
        let cost = turn.building_cost(B::TownCenter);
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter).collect();
        self.barren.retain(|(_, until)| *until > turn.now);
        self.taken_towns.retain(|(_, at)| turn.now < *at + 2400 * turn.hz);
        if let Some(mut trek) = self.trek.take() {
            let crew: Vec<Unit> =
                villagers.iter().filter(|v| trek.crew.contains(&v.id())).copied().collect();
            trek.crew = crew.iter().map(Unit::id).collect();
            if let Some(town) = towns.iter().find(|t| near(t.center(), trek.at, 34)) {
                if !town.complete() && crew.len() >= 2 && turn.now < trek.until {
                    busy.extend(trek.crew.iter().copied());
                    self.join(turn, &crew, town.id(), "found");
                    self.trek = Some(trek);
                }
                return;
            }
            if crew.len() < 3 || turn.now > trek.until {
                eprintln!("{}s colony at {:?} given up", world.seconds(), trek.at);
                self.barren.push((trek.at, turn.now + 900 * turn.hz));
                return;
            }
            busy.extend(trek.crew.iter().copied());
            let here: Vec<Unit> =
                crew.iter().filter(|v| near(v.tile(), trek.at, 14)).copied().collect();
            if here.len() * 2 >= crew.len() {
                let mut hired = BTreeSet::new();
                self.build(turn, B::TownCenter, trek.at, 14, CREW, &here, &mut hired);
            } else {
                turn.save(cost);
            }
            self.walk(turn, &crew, trek.at);
            self.trek = Some(trek);
            return;
        }

        let s = eco.stockpile();
        if towns.len() >= TOWNS
            || towns.iter().any(|t| !t.complete())
            || count < 60
            || soldiers < 30
            || s.wood < cost.wood
            || s.stone < cost.stone
            || !self.due("trek", turn.now, 15 * turn.hz)
        {
            return;
        }
        let free = |at: TileCoord, apart: i32| {
            towns.iter().all(|t| !near(t.center(), at, apart))
                && !self.barren.iter().any(|(b, _)| near(*b, at, 20))
                && !self.known.values().any(|k| {
                    matches!(k.kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep)
                        && near(k.center(), at, 34)
                })
        };
        let reachable = |at: TileCoord| {
            let to = self.standable(world, at);
            !world.land_known(home) || world.land_reachable(home, to)
        };
        let mut place = self
            .taken_towns
            .iter()
            .map(|(at, _)| *at)
            .filter(|at| free(*at, 36) && reachable(*at))
            .min_by_key(|at| (distance_squared(*at, home), *at));
        // Nothing conquered: a gold field nobody holds, once the first towns are full.
        if place.is_none() && count >= 110 && towns.len() >= 4 {
            let mut fields = world.resources_in(Some(ResourceKind::Gold), around(home, 120));
            fields.retain(|n| free(n.tile, 48));
            fields.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
            place = fields.iter().step_by(4).take(6).map(|n| n.tile).find(|at| reachable(*at));
        }
        let Some(at) = place else { return };
        let to = self.standable(world, at);
        let (crew, far) = self.hire(turn, to, CREW, villagers, busy);
        busy.extend(crew.iter().copied());
        eprintln!("{}s crew of {} leaves for {at:?}, {far:.0} tiles", world.seconds(), crew.len());
        for id in &crew {
            self.send(turn, Order::Move { unit: *id, to }, Ask::Goal(to));
        }
        self.trek = Some(Trek { at, crew, until: turn.now + (240 + far as u64 * 3) * turn.hz });
    }

    /// Two schools of this kind have nothing to do: money is short, not room.
    pub fn rests(&self, buildings: &[Building], kind: B) -> bool {
        let idle = |b: &&Building| {
            b.kind() == kind && b.complete() && b.state.production_queue.is_empty()
        };
        buildings.iter().filter(idle).count() >= 2
    }

    /// What stands beside each far Town Center: Barracks and siege first, then a Castle.
    pub fn develop(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("develop", turn.now, 4 * turn.hz) {
            return;
        }
        let far: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete() && !near(b.center(), home, 40))
            .map(Building::center)
            .collect();
        for at in far {
            let hands: Vec<Unit> =
                villagers.iter().filter(|v| near(v.tile(), at, 36)).copied().collect();
            let local: Vec<&Building> =
                buildings.iter().filter(|b| near(b.center(), at, 30)).collect();
            if hands.len() < 6 || local.iter().any(|b| !b.complete() && trains(b.kind())) {
                continue;
            }
            let has = |kind: B| local.iter().filter(|b| b.kind() == kind).count();
            let rich = turn.bank.food > 1500 && turn.bank.gold > 700;
            let plan = [
                (B::Barracks, 2),
                (B::SiegeWorkshop, 1),
                (B::Castle, 1),
                (B::Barracks, 4),
                (B::Barracks, if rich { 8 } else { 4 }),
            ];
            for (kind, wanted) in plan {
                let open = turn.world.civilisation().is_none_or(|c| c.building_available(kind));
                if has(kind) >= wanted || !open || (wanted > 2 && self.rests(buildings, kind)) {
                    continue;
                }
                if turn.has(turn.building_cost(kind)) {
                    let crew = if kind == B::Castle { 8 } else { 4 };
                    if self.build(turn, kind, at, 18, crew, &hands, busy) {
                        break;
                    }
                }
                if kind != B::Castle {
                    break;
                }
            }
        }
    }

    /// Barracks at the front: a tide that starts at home is a trickle when it arrives.
    pub fn vanguard(
        &mut self,
        turn: &mut Turn<'_>,
        soldiers: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let world = turn.world;
        if let Some(mut camp) = self.camp.take() {
            let crew: Vec<Unit> =
                villagers.iter().filter(|v| camp.crew.contains(&v.id())).copied().collect();
            camp.crew = crew.iter().map(Unit::id).collect();
            let local: Vec<&Building> = buildings
                .iter()
                .filter(|b| b.kind() == B::Barracks && near(b.center(), camp.at, 24))
                .collect();
            let done = local.iter().filter(|b| b.complete()).count();
            if done >= SCHOOLS || crew.len() < 2 || turn.now > camp.until {
                eprintln!("{}s front camp at {:?}: {done} Barracks", world.seconds(), camp.at);
                return;
            }
            busy.extend(camp.crew.iter().copied());
            let here: Vec<Unit> =
                crew.iter().filter(|v| near(v.tile(), camp.at, 16)).copied().collect();
            if here.len() * 2 >= crew.len() {
                if let Some(open) = local.iter().find(|b| !b.complete()) {
                    self.join(turn, &here, open.id(), "camp hands");
                } else if local.len() < SCHOOLS {
                    let mut hired = BTreeSet::new();
                    self.build(turn, B::Barracks, camp.at, 12, 5, &here, &mut hired);
                }
            }
            self.walk(turn, &crew, camp.at);
            self.camp = Some(camp);
            return;
        }

        if soldiers < 34
            || turn.bank.wood < 350
            || villagers.len() < 55
            || !self.due("camp", turn.now, 30 * turn.hz)
        {
            return;
        }
        let Some(front) = self.war.spearhead(24) else { return };
        // The nearest school of ours says how far the next man has to walk.
        let Some(base) = buildings
            .iter()
            .filter(|b| b.kind() == B::Barracks && b.complete())
            .map(Building::center)
            .min_by_key(|b| distance_squared(*b, front))
        else {
            return;
        };
        if gap(base, front) < 48.0 {
            return;
        }
        let at = self.standable(world, toward(front, base, 14));
        let shot = self.known.values().any(|k| {
            matches!(k.kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep | B::WatchTower)
                && near(k.center(), at, 18)
        });
        if shot || self.barren.iter().any(|(b, _)| near(*b, at, 14)) {
            return;
        }
        let (crew, far) = self.hire(turn, at, 5, villagers, busy);
        if crew.len() < 5 {
            return;
        }
        busy.extend(crew.iter().copied());
        eprintln!("{}s front camp for {at:?}, {far:.0} tiles away", world.seconds());
        for id in &crew {
            self.send(turn, Order::Move { unit: *id, to: at }, Ask::Goal(at));
        }
        self.barren.push((at, turn.now + 600 * turn.hz));
        self.camp = Some(Trek { at, crew, until: turn.now + (200 + far as u64 * 2) * turn.hz });
    }
}
