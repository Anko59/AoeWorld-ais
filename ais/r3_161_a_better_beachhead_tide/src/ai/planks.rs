//! The way out of the plank trap. In nearly every lost game of r3_142 a Castle town stood for half
//! an hour with one Lumber Camp and under fifty wood while sixty Villagers were idle and eight
//! hundred stone lay unsold: every plank that came in went into the next House or field, so the
//! hundred for a new camp never came together. Here the shortage itself is measured; while it
//! lasts camps are paid before anything else, stone and gold become wood, idle hands dig what
//! there is, and nobody hatches Villagers who find no work.
use super::{Ai, Ask, Turn, around, land::approach, near};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, TileCoord,
    TradeResource, Unit, distance_squared,
};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct Planks {
    /// Seconds of shortage, filled while wood is out and emptied twice as fast.
    pub thirst: u32,
    looked: u64,
    /// The next place to dig, and when it was looked up.
    pit: Option<TileCoord>,
}

impl Planks {
    /// The town has lacked wood for more than a minute and a half.
    pub fn pinched(&self) -> bool {
        self.thirst >= 90
    }
}

impl Ai {
    /// Measures the shortage once a second.
    pub fn feel_planks(&mut self, turn: &Turn<'_>, wood: u32, count: usize, dark: bool) {
        let p = &mut self.planks;
        let passed = ((turn.now.saturating_sub(p.looked)) / turn.hz).min(5) as u32;
        if passed == 0 {
            return;
        }
        p.looked = turn.now;
        p.thirst = if !dark && count >= 24 && wood < 110 {
            (p.thirst + passed).min(180)
        } else if wood > 260 {
            p.thirst.saturating_sub(4 * passed)
        } else {
            p.thirst.saturating_sub(passed)
        };
    }

    /// Hands without work: more Villagers would only stand beside them.
    pub fn overstaffed(&self, villagers: &[Unit]) -> bool {
        let jobless = villagers.iter().filter(|v| v.idle()).count();
        jobless >= 6 && jobless * 8 > villagers.len()
    }

    /// Camps before everything else: first the next forest, then a pit for those who stand idle.
    /// Returns whether a camp still waits for its price, which is put aside then.
    #[allow(clippy::too_many_arguments)]
    pub fn camps_first(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.planks.pinched() {
            return;
        }
        let open = |kind: B| buildings.iter().filter(|b| b.kind() == kind && !b.complete()).count();
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
        if open(B::LumberCamp) == 0 && camps.len() * 9 < count + 9 {
            if self.due("pinch grove", turn.now, 8 * turn.hz) {
                self.grove = self.next_grove(turn, home, count, &camps, buildings, 0).or_else(|| {
                    self.next_grove(turn, home, count, &camps, buildings, 110)
                });
            }
            if let Some(at) = self.grove {
                if self.build(turn, B::LumberCamp, at, 5, 4, villagers, busy) {
                    self.grove = None;
                }
                return;
            }
        }
        let jobless = villagers.iter().filter(|v| v.idle()).count();
        let pits = buildings.iter().filter(|b| b.kind() == B::MiningCamp).count();
        if jobless < 5 || open(B::MiningCamp) > 0 || pits * 8 > count + 8 {
            return;
        }
        if self.due("pinch pit", turn.now, 15 * turn.hz) {
            self.planks.pit = self.next_pit(turn, home, buildings);
        }
        if let Some(at) = self.planks.pit
            && self.build(turn, B::MiningCamp, at, 4, 5, villagers, busy)
        {
            self.planks.pit = None;
        }
    }

    /// The nearest gold, or stone, that no camp of ours works yet.
    fn next_pit(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        buildings: &[Building],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::MiningCamp | B::TownCenter))
            .map(Building::center)
            .collect();
        let mut spots: Vec<(i64, u64, TileCoord)> = Vec::new();
        for (kind, extra) in [(R::Gold, 0), (R::Stone, 400)] {
            for n in world.resources_in(Some(kind), around(home, 80)) {
                if self.bad_nodes.contains_key(&n.id)
                    || self.is_deadly(n.tile)
                    || drops.iter().any(|d| near(*d, n.tile, 8))
                    || self.known.values().any(|k| near(k.center(), n.tile, 18))
                    || self.bad_sites.iter().any(|(t, _)| near(*t, n.tile, 3))
                {
                    continue;
                }
                spots.push((distance_squared(n.tile, home) + extra, n.id, n.tile));
            }
        }
        spots.sort_unstable();
        spots.into_iter().step_by(3).take(12).map(|s| s.2).find(|at| approach(turn, home, *at))
    }

    /// Idle hands go to free gold and stone beside our camps: the Market makes planks of it.
    pub fn dig(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.planks.pinched() || !self.due("dig", turn.now, 4 * turn.hz) {
            return;
        }
        let world = turn.world;
        let mut idle: Vec<&Unit> =
            villagers.iter().filter(|v| v.idle() && !busy.contains(&v.id())).collect();
        if idle.len() < 3 {
            return;
        }
        let mut places: Vec<(u64, TileCoord)> = Vec::new();
        for b in buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::MiningCamp | B::TownCenter))
            .take(16)
        {
            for kind in [R::Gold, R::Stone] {
                for n in world.resources_in(Some(kind), around(b.center(), 8)) {
                    if self.bad_nodes.contains_key(&n.id) || self.is_deadly(n.tile) {
                        continue;
                    }
                    let there = villagers
                        .iter()
                        .filter(|v| v.state.gathering == Some(kind) && near(v.tile(), n.tile, 1))
                        .count();
                    for _ in there..4 {
                        places.push((n.id, n.tile));
                    }
                }
            }
        }
        for _ in 0..6 {
            let best = idle
                .iter()
                .enumerate()
                .flat_map(|(i, v)| {
                    places.iter().enumerate().map(move |(j, (id, at))| {
                        (distance_squared(v.tile(), *at), v.id(), *id, i, j)
                    })
                })
                .filter(|(far, ..)| *far <= 45 * 45)
                .min();
            let Some((_, unit, resource, i, j)) = best else { return };
            idle.swap_remove(i);
            places.swap_remove(j);
            if !self.due_unit(unit, turn.now, 25 * turn.hz) {
                continue;
            }
            busy.insert(unit);
            self.send(turn, Order::Gather { unit, resource }, Ask::Node(resource));
        }
    }

    /// Stone beyond the next town and gold beyond the next recruits become planks, up to the price
    /// of a Town Center. Returns whether it traded.
    pub fn barter(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        towns: usize,
    ) -> bool {
        if !self.planks.pinched() || eco.age() == Age::Dark {
            return false;
        }
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return false;
        };
        let building = market.id();
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let plank = u32::from(prices.wood) * 4 / 3 + 5;
        // A hundred for the next town; a Castle that is nearly paid for is built and not sold.
        let keep = if towns < 4 { 100 } else { 0 };
        let castles = buildings.iter().filter(|b| b.kind() == B::Castle).count();
        let fort = towns >= 2 && castles < towns && (500..700).contains(&s.stone);
        let gold = s.gold.saturating_sub(self.purse);
        let mut traded = false;
        if s.wood < 280 && gold >= plank + 40 && plank < 320 {
            let lots = ((gold - 40) / plank).min(2);
            for _ in 0..lots {
                let order = Order::MarketBuy { building, resource: TradeResource::Wood };
                self.send(turn, order, Ask::Other("planks"));
            }
            turn.bank.gold = turn.bank.gold.saturating_sub(plank * lots);
            traded = true;
        }
        if s.stone >= keep + 100 && !fort && prices.stone > 22 && gold < 400 {
            let order = Order::MarketSell { building, resource: TradeResource::Stone };
            self.send(turn, order, Ask::Other("planks"));
            turn.bank.stone = turn.bank.stone.saturating_sub(100);
            traded = true;
        } else if s.food > 900 && gold < plank + 40 && prices.food > 25 && self.purse == 0 {
            let order = Order::MarketSell { building, resource: TradeResource::Food };
            self.send(turn, order, Ask::Other("planks"));
            turn.bank.food = turn.bank.food.saturating_sub(100);
            traded = true;
        }
        traded
    }
}
