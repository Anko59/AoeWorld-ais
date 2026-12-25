//! Growing by conquest: where an enemy Town Center has fallen a crew founds ours. A Steward fills
//! it with Villagers and local schools put the next soldiers a short walk from the next realm.
//! (From Flood Tide, r2_032.)
use super::{Ai, Ask, Turn, gap, near};
use aoe_sdk::{
    Building, BuildingKind as B, Economy, EntityId, Order, Stockpile, TileCoord, TradeResource,
    Unit, UnitTask, distance_squared,
};
use std::collections::BTreeSet;

const TOWNS: usize = 16;
const CREW: usize = 8;

fn trains(kind: B) -> bool {
    matches!(
        kind,
        B::TownCenter
            | B::Barracks
            | B::ArcheryRange
            | B::Stable
            | B::SiegeWorkshop
            | B::Castle
            | B::Dock
            | B::Monastery
            | B::Market
            | B::Wonder
    )
}

pub struct Trek {
    pub at: TileCoord,
    pub crew: BTreeSet<EntityId>,
    /// When it is given up.
    pub until: u64,
}

impl Ai {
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
        busy: &mut BTreeSet<EntityId>,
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
                    let idle: Vec<EntityId> = crew
                        .iter()
                        .filter(|v| v.state.task != UnitTask::Building)
                        .map(Unit::id)
                        .collect();
                    if !idle.is_empty() && self.due("found", turn.now, 6 * turn.hz) {
                        let order = Order::Construct { builders: idle, building: town.id() };
                        self.send(turn, order, Ask::Other("found"));
                    }
                    self.trek = Some(trek);
                } else if town.complete() {
                    eprintln!("{}s colony stands at {:?}", world.seconds(), town.center());
                }
                return;
            }
            // Settlers who walk into an army are eight Villagers lost and no town.
            let ambush = world
                .visible_enemies()
                .iter()
                .filter(|e| {
                    super::dangerous(world, e)
                        && (near(e.tile(), trek.at, 16)
                            || crew.first().is_some_and(|v| near(v.tile(), e.tile(), 12)))
                })
                .count()
                >= 5;
            if crew.len() < 3 || turn.now > trek.until || ambush {
                eprintln!(
                    "{}s colony at {:?} given up, crew {}",
                    world.seconds(),
                    trek.at,
                    crew.len()
                );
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
            let to = self.standable(world, trek.at);
            for v in &crew {
                if v.idle()
                    && !near(v.tile(), trek.at, 12)
                    && self.due_unit(v.id(), turn.now, 8 * turn.hz)
                {
                    self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
                }
            }
            self.trek = Some(trek);
            return;
        }

        let s = eco.stockpile();
        // Each new town wants twenty Villagers to fill it and some soldiers to hold it.
        let grown = towns.len() >= 4 && count >= 21 * towns.len() && soldiers >= 9 * towns.len();
        let fallen = count >= 60 && soldiers >= 30 && !self.taken_towns.is_empty();
        if towns.len() >= TOWNS
            || towns.iter().filter(|t| !t.complete()).count() > 0
            || !(grown || fallen)
            || s.wood < cost.wood
            || !self.due("trek", turn.now, 6 * turn.hz)
        {
            return;
        }
        let threatened = |at: TileCoord| {
            self.known.values().any(|k| {
                matches!(k.kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep)
                    && near(k.center(), at, 34)
            })
        };
        let free = |at: TileCoord, apart: i32| {
            towns.iter().all(|t| !near(t.center(), at, apart))
                && !self.barren.iter().any(|(b, _)| near(*b, at, 20))
                && !threatened(at)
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
        // Nothing conquered: the best ground nobody holds, a march away from one of our towns.
        if place.is_none() && grown {
            let thirst = eco.state.recent_deliveries[1] < count as u64 * 2;
            place = self
                .claim(turn, home, buildings, 26, 85, thirst)
                .filter(|at| reachable(*at));
        }
        let Some(at) = place else { return };
        if s.stone < cost.stone {
            // The Market sells the stone: waiting for miners kept the realm in five towns.
            let gold = u32::from(eco.market_prices().stone) * 4 / 3 + 5;
            if let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete())
                && turn.pay(Stockpile { gold, ..Stockpile::default() })
            {
                let order =
                    Order::MarketBuy { building: market.id(), resource: TradeResource::Stone };
                self.send(turn, order, Ask::Other("colony stone"));
            }
            return;
        }
        let to = self.standable(world, at);
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && (!world.land_known(v.tile()) || world.land_reachable(v.tile(), to))
            })
            .collect();
        hands.sort_by_key(|v| {
            let farmer = if v.state.task == UnitTask::Farming { 30 } else { 0 };
            (gap(v.tile(), at) as i64 + farmer, v.id())
        });
        let crew: BTreeSet<EntityId> = hands.iter().take(CREW).map(|v| v.id()).collect();
        if crew.len() < 4 {
            return;
        }
        let far = hands.first().map_or(0.0, |v| gap(v.tile(), at));
        busy.extend(crew.iter().copied());
        eprintln!("{}s crew of {} leaves for {at:?}, {far:.0} tiles", world.seconds(), crew.len());
        for id in &crew {
            self.send(turn, Order::Move { unit: *id, to }, Ask::Goal(to));
        }
        let until = turn.now + (240 + far as u64 * 3) * turn.hz;
        self.trek = Some(Trek { at, crew, until });
    }

    /// Two schools of this kind have nothing to do: money is short, not room.
    fn rests(&self, buildings: &[Building], kind: B) -> bool {
        let idle = |b: &&Building| {
            b.kind() == kind && b.complete() && b.state.production_queue.is_empty()
        };
        buildings.iter().filter(idle).count() >= 2
    }

    /// What stands beside each far Town Center: schools and siege first, then a Castle.
    #[allow(clippy::too_many_arguments)]
    pub fn develop(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        lance: bool,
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
        let school = if lance { B::Stable } else { B::ArcheryRange };
        for at in far {
            let hands: Vec<Unit> =
                villagers.iter().filter(|v| near(v.tile(), at, 36)).copied().collect();
            let local: Vec<&Building> =
                buildings.iter().filter(|b| near(b.center(), at, 30)).collect();
            if hands.len() < 6 || local.iter().any(|b| !b.complete() && trains(b.kind())) {
                continue;
            }
            let has = |kind: B| local.iter().filter(|b| b.kind() == kind).count();
            let rich = turn.bank.food > 1500 && turn.bank.gold > 1500;
            let plan = [
                (school, 1),
                (B::ArcheryRange, 1),
                (B::SiegeWorkshop, 1),
                (B::Castle, 1),
                (school, 3),
                (B::ArcheryRange, 2),
                (school, if rich { 6 } else { 3 }),
            ];
            for (kind, wanted) in plan {
                let open = turn.world.civilisation().is_none_or(|c| c.building_available(kind));
                if has(kind) >= wanted || !open || (wanted > 1 && self.rests(buildings, kind)) {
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
}
