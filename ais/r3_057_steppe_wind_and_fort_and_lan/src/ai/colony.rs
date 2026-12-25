//! Growing by conquest (after Flood Tide, r2_032, and Bastion Ledger, r3_041): where an enemy Town
//! Center has fallen a crew founds ours, and schools and a Castle beside it put the next soldiers a
//! short walk from the next realm. Without conquered ground a grown town takes a free gold field:
//! that is also where the realm lives on when its first home burns.
use super::{Ai, Ask, Turn, around, gap, near};
use aoe_sdk::{
    Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, TileCoord, Unit, UnitTask,
    distance_squared,
};
use std::collections::BTreeSet;

/// Town Centers in all, and Villagers who go out to found one.
const TOWNS: usize = 12;
const CREW: usize = 8;

struct Trek {
    at: TileCoord,
    crew: BTreeSet<EntityId>,
    /// When it is given up.
    until: u64,
}

#[derive(Default)]
pub struct Colony {
    trek: Option<Trek>,
    /// Places where nothing could be founded, and until when.
    barren: Vec<(TileCoord, u64)>,
    /// Where enemy Town Centers fell, and when.
    pub fallen: Vec<(TileCoord, u64)>,
}

impl Ai {
    /// One crew at a time. The price is put aside while it walks.
    #[allow(clippy::too_many_arguments)]
    pub fn colonise(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        soldiers: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        let cost = turn.building_cost(B::TownCenter);
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter).collect();
        self.colony.barren.retain(|(_, until)| *until > turn.now);
        self.colony.fallen.retain(|(_, at)| turn.now < *at + 2400 * turn.hz);
        if let Some(mut trek) = self.colony.trek.take() {
            let crew: Vec<Unit> =
                villagers.iter().filter(|v| trek.crew.contains(&v.id())).copied().collect();
            trek.crew = crew.iter().map(Unit::id).collect();
            if let Some(town) = towns.iter().find(|t| near(t.center(), trek.at, 34)) {
                // The foundation stands: all hands on it until it is done.
                if town.complete() {
                    eprintln!("{}s colony stands at {:?}", world.seconds(), town.center());
                } else if crew.len() >= 2 && turn.now < trek.until {
                    busy.extend(trek.crew.iter().copied());
                    let idle: Vec<EntityId> = crew
                        .iter()
                        .filter(|v| v.state.task != UnitTask::Building)
                        .map(Unit::id)
                        .collect();
                    if !idle.is_empty() && self.due("found", turn.now, 6 * turn.hz) {
                        let order = Order::Construct { builders: idle, building: town.id() };
                        self.send(turn, order, Ask::Other("found"));
                    }
                    self.colony.trek = Some(trek);
                }
                return;
            }
            if crew.len() < 3 || turn.now > trek.until {
                eprintln!("{}s colony at {:?} given up", world.seconds(), trek.at);
                self.colony.barren.push((trek.at, turn.now + 900 * turn.hz));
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
            if self.due("trek on", turn.now, 6 * turn.hz) {
                let to = self.standable(world, trek.at);
                for v in crew.iter().filter(|v| v.idle() && !near(v.tile(), trek.at, 12)) {
                    self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
                }
            }
            self.colony.trek = Some(trek);
            return;
        }

        let s = eco.stockpile();
        if towns.len() >= TOWNS
            || towns.iter().any(|t| !t.complete())
            || count < 70
            || soldiers < 45
            || s.wood < cost.wood
            || s.stone < cost.stone
            || !self.due("trek", turn.now, 15 * turn.hz)
        {
            return;
        }
        let free = |at: TileCoord, apart: i32| {
            towns.iter().all(|t| !near(t.center(), at, apart))
                && !self.colony.barren.iter().any(|(b, _)| near(*b, at, 20))
                && !self.known.values().any(|k| {
                    matches!(k.kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep)
                        && near(k.center(), at, 34)
                })
        };
        let reachable = |at: TileCoord| {
            !world.land_known(home) || world.land_reachable(home, self.standable(world, at))
        };
        let mut place = self
            .colony
            .fallen
            .iter()
            .map(|(at, _)| *at)
            .filter(|at| free(*at, 36) && reachable(*at))
            .min_by_key(|at| (distance_squared(*at, home), *at));
        if place.is_none() && count >= 110 && towns.len() >= 4 {
            let mut fields = world.resources_in(Some(ResourceKind::Gold), around(home, 120));
            fields.retain(|n| free(n.tile, 48));
            fields.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
            place = fields.iter().step_by(4).take(6).map(|n| n.tile).find(|at| reachable(*at));
        }
        let Some(at) = place else { return };
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && (!world.land_known(v.tile()) || world.land_reachable(v.tile(), home))
            })
            .collect();
        hands.sort_by_key(|v| {
            let farmer = if v.state.task == UnitTask::Farming { 30 } else { 0 };
            (gap(v.tile(), at) as i64 + farmer, v.id())
        });
        let crew: BTreeSet<EntityId> = hands.iter().take(CREW).map(|v| v.id()).collect();
        let far = hands.first().map_or(0.0, |v| gap(v.tile(), at));
        busy.extend(crew.iter().copied());
        eprintln!("{}s crew of {} leaves for {at:?}, {far:.0} tiles", world.seconds(), crew.len());
        let to = self.standable(world, at);
        for id in &crew {
            self.send(turn, Order::Move { unit: *id, to }, Ask::Goal(to));
        }
        let until = turn.now + (240 + far as u64 * 3) * turn.hz;
        self.colony.trek = Some(Trek { at, crew, until });
    }

    /// Schools, siege and a Castle beside each far Town Center, paid only from what is there, so
    /// that no colony ever holds up the home town.
    pub fn develop(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        school: B,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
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
            if hands.len() < 6
                || local.iter().any(|b| !b.complete() && super::war::trains(b.kind()))
            {
                continue;
            }
            for (kind, wanted) in
                [(school, 2), (B::ArcheryRange, 2), (B::Castle, 1), (B::SiegeWorkshop, 1)]
            {
                let open = turn.world.civilisation().is_none_or(|c| c.building_available(kind));
                if !open || local.iter().filter(|b| b.kind() == kind).count() >= wanted {
                    continue;
                }
                if turn.has(turn.building_cost(kind)) {
                    let crew = if kind == B::Castle { 8 } else { 4 };
                    if self.build(turn, kind, at, 18, crew, &hands, busy) {
                        break;
                    }
                }
                // A Castle's stone may be long in coming: what follows does not wait for it.
                if kind != B::Castle {
                    break;
                }
            }
        }
    }
}
