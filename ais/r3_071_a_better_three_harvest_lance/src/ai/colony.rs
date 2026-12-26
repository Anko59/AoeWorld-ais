//! New towns: a crew founds one where an enemy Town Center fell, or on free forest and gold once
//! five towns stand. (After Flood Tide r2_032 and Frontier Lances r3_063.)
use super::{Ai, Ask, Turn, around, gap, near};
use aoe_sdk::{
    Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Stockpile, TileCoord,
    TradeResource, Unit, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const TOWNS: usize = 12;
const CREW: usize = 8;

pub struct Trek {
    pub at: TileCoord,
    crew: BTreeSet<EntityId>,
    until: u64,
}

impl Ai {
    /// Free ground with timber and gold. `remote`: beyond the land of the towns there are.
    pub(super) fn frontier(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        buildings: &[Building],
        timber: bool,
        remote: bool,
    ) -> Option<TileCoord> {
        let world = turn.world;
        let towns: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter).map(Building::center).collect();
        let radius = if remote { 100 } else if timber { 72 } else { 45 };
        let mut pockets = BTreeMap::new();
        for kind in [ResourceKind::Wood, ResourceKind::Gold] {
            for n in world.resources_in(Some(kind), around(home, radius + 45)) {
                let pocket = pockets
                    .entry((n.tile.x / 13, n.tile.y / 13))
                    .or_insert((0_u32, 0_i32, n.tile));
                if kind == ResourceKind::Wood {
                    pocket.0 += u32::from(n.remaining);
                } else {
                    pocket.1 += 1;
                    pocket.2 = n.tile;
                }
            }
        }
        let mut sites = Vec::new();
        for &(wood, gold, at) in pockets.values() {
            let from = towns.iter().min_by_key(|t| distance_squared(**t, at)).copied().unwrap_or(home);
            let far = gap(from, at) as i32;
            if far < if remote { 36 } else { 17 }
                || far > radius
                || (!remote && !near(home, at, radius + 7))
                || (remote && wood < 1000 && gold < 2)
            {
                continue;
            }
            let danger = self
                .known
                .values()
                .filter(|k| matches!(k.kind, B::TownCenter | B::Castle | B::Keep | B::GuardTower))
                .map(|k| gap(k.center(), at) as i32)
                .min()
                .unwrap_or(100);
            if danger < 37 {
                continue;
            }
            let mined = buildings.iter().any(|b| b.kind() == B::MiningCamp && near(at, b.center(), 8));
            let ore = if mined { 5 } else { 22 * gold.min(3) };
            let logs = wood.min(4500) as i32 / if timber { 65 } else { 180 };
            sites.push((far * 2 - logs - ore - danger.min(80) / 3, at, from));
        }
        sites.sort_unstable();
        sites.into_iter().take(10).find_map(|(_, at, from)| {
            if !self.quiet(turn, at) {
                return None;
            }
            self.standable_from(world, at, Some(from))
        })
    }

    /// One crew at a time. Its price is put aside while it walks.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn settle(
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
        let towns: Vec<&Building> = buildings.iter().filter(|b| b.kind() == B::TownCenter).collect();
        self.barren.retain(|(_, until)| *until > turn.now);
        self.fallen_towns.retain(|(_, at)| turn.now < *at + 2400 * turn.hz);
        if let Some(mut trek) = self.trek.take() {
            let crew: Vec<Unit> =
                villagers.iter().filter(|v| trek.crew.contains(&v.id())).copied().collect();
            trek.crew = crew.iter().map(Unit::id).collect();
            if let Some(town) = towns.iter().find(|t| near(t.center(), trek.at, 34)) {
                if town.complete() {
                    eprintln!("{}s colony stands at {:?}", world.seconds(), town.center());
                } else if crew.len() >= 2 && turn.now < trek.until {
                    busy.extend(trek.crew.iter().copied());
                    let builders: Vec<EntityId> = crew
                        .iter()
                        .filter(|v| v.state.task != UnitTask::Building)
                        .map(Unit::id)
                        .collect();
                    if !builders.is_empty() && self.due("found", turn.now, 6 * turn.hz) {
                        let order = Order::Construct { builders, building: town.id() };
                        self.send(turn, order, Ask::Other("found"));
                    }
                    self.trek = Some(trek);
                }
                return;
            }
            if crew.len() < 3 || turn.now > trek.until || !self.quiet(turn, trek.at) {
                eprintln!("{}s colony at {:?} given up, crew {}", world.seconds(), trek.at, crew.len());
                self.barren.push((trek.at, turn.now + 600 * turn.hz));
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
            if self.due("trek walk", turn.now, 8 * turn.hz) {
                let to = self.standable(world, trek.at);
                for v in crew.iter().filter(|v| v.idle() && !near(v.tile(), trek.at, 12)) {
                    self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
                }
            }
            self.trek = Some(trek);
            return;
        }

        let stock = eco.stockpile();
        if towns.len() >= TOWNS
            || towns.iter().any(|t| !t.complete())
            || count < 60
            || soldiers < 30
            || stock.wood < cost.wood
            || !self.due("trek", turn.now, 15 * turn.hz)
        {
            return;
        }
        let free = |at: TileCoord| {
            towns.iter().all(|t| !near(t.center(), at, 35))
                && !self.barren.iter().any(|(b, _)| near(*b, at, 20))
                && !self.known.values().any(|k| {
                    matches!(k.kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep)
                        && near(k.center(), at, 34)
                })
                && self.quiet(turn, at)
                && (!world.land_known(home) || world.land_reachable(home, self.standable(world, at)))
        };
        let won = self.fallen_towns.iter().map(|(at, _)| *at).filter(|at| free(*at)).min_by_key(|at| {
            (towns.iter().map(|t| distance_squared(t.center(), *at)).min().unwrap_or(i64::MAX), *at)
        });
        let place = won.or_else(|| {
            let ripe = towns.len() >= 5 && soldiers >= 80 && count >= 170 && stock.wood >= 460;
            let timber = eco.state.recent_deliveries[1] < count as u64 * 3;
            ripe.then(|| self.frontier(turn, home, buildings, timber, true)).flatten().filter(|at| free(*at))
        });
        let Some(at) = place else { return };
        if stock.stone < cost.stone {
            let gold = u32::from(eco.market_prices().stone) * 4 / 3 + 5;
            if let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete())
                && turn.bank.gold >= gold + 100
                && turn.pay(Stockpile { gold, ..Stockpile::default() })
            {
                let order = Order::MarketBuy { building: market.id(), resource: TradeResource::Stone };
                self.send(turn, order, Ask::Other("colony stone"));
            }
            return;
        }
        let to = self.standable(world, at);
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding | UnitTask::Farming)
            })
            .collect();
        hands.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
        let crew: BTreeSet<EntityId> = hands
            .iter()
            .take(40)
            .filter(|v| world.land_reachable(v.tile(), to))
            .take(CREW)
            .map(|v| v.id())
            .collect();
        if crew.len() < 5 {
            return;
        }
        let far = hands.first().map_or(0.0, |v| gap(v.tile(), at));
        busy.extend(crew.iter().copied());
        eprintln!("{}s crew of {} leaves for {at:?}, {far:.0} tiles", world.seconds(), crew.len());
        for unit in &crew {
            self.send(turn, Order::Move { unit: *unit, to }, Ask::Goal(to));
        }
        self.trek = Some(Trek { at, crew, until: turn.now + (240 + far as u64 * 3) * turn.hz });
    }

    /// Schools and a Castle beside each far town, so that the next host starts there.
    pub(super) fn develop(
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
                || local.iter().any(|b| !b.complete() && !matches!(b.kind(), B::Farm | B::House | B::FishTrap))
            {
                continue;
            }
            for (kind, wanted) in [(school, 1), (B::Castle, 1), (B::Barracks, 1), (school, 3), (B::ArcheryRange, 2)] {
                if local.iter().filter(|b| b.kind() == kind).count() >= wanted {
                    continue;
                }
                if !turn.has(turn.building_cost(kind)) {
                    if kind == B::Castle { continue } else { break }
                }
                let crew = if kind == B::Castle { 8 } else { 4 };
                if self.build(turn, kind, at, 18, crew, &hands, busy) {
                    break;
                }
            }
        }
    }
}
