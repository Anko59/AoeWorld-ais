//! The managers. Every Town Center gets a Steward. A Steward gathers first whatever is lowest
//! against its weight, counting stock and the last minute's income, so weights in proportion to
//! what the realm is about to buy make him fill exactly that shopping list.
use super::{Ai, Ask, Turn, near};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, Order, Stockpile, Tech, UnitKind as U,
    distance_squared, rules,
};

/// Villagers one realm grows to.
pub const WORKERS: usize = 155;

impl Ai {
    /// What the realm wants to spend in the next two minutes, as food, wood, gold, stone.
    fn shopping(&self, turn: &Turn<'_>, buildings: &[Building], count: usize) -> [u32; 4] {
        let done = |k: B| buildings.iter().filter(|b| b.kind() == k && b.complete()).count() as u32;
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count() as u32;
        let mut list = [0_u32; 4];
        let mut add = |cost: Stockpile, times: u32| {
            list[0] += cost.food * times;
            list[1] += cost.wood * times;
            list[2] += cost.gold * times;
            list[3] += cost.stone * times;
        };
        // Production that never pauses: about four of each per building in two minutes.
        add(rules::unit_cost(U::Archer), 3 * done(B::ArcheryRange));
        add(rules::unit_cost(U::Knight), 3 * done(B::Stable));
        add(rules::unit_cost(U::BatteringRam), 2 * done(B::SiegeWorkshop));
        if count < WORKERS {
            add(rules::unit_cost(U::Villager), 4 * done(B::TownCenter));
        }
        // Fields are reseeded and new ones laid.
        let fields = total(B::Farm) / 3 + (self.farm_goal as u32).saturating_sub(total(B::Farm));
        add(rules::building_cost(B::Farm), fields.min(14));
        add(rules::building_cost(B::House), 3);
        if total(B::TownCenter) < towns_wanted(count) as u32 {
            add(rules::building_cost(B::TownCenter), 1);
        }
        let seats = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .filter(|b| !b.garrison().iter().any(|g| g.kind == U::Steward))
            .count();
        if seats > 0 && turn.world.my_units(Some(U::Steward)).is_empty() {
            add(rules::unit_cost(U::Steward), 1);
        }
        list
    }

    fn shares(
        &mut self,
        turn: &Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
        count: usize,
    ) -> [u8; 4] {
        let s = eco.stockpile();
        let advancing = buildings
            .iter()
            .any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        let ranges = buildings.iter().filter(|b| b.kind() == B::ArcheryRange).count();
        match eco.age() {
            // Mine, Barracks and two Ranges cost 625 wood: that decides when the first Archer
            // stands.
            Age::Dark if advancing => [22, 62, 16, 0],
            Age::Dark if saving => [70, 30, 0, 0],
            // He would send them after food that nobody can reach.
            Age::Dark if self.starving && eco.state.recent_deliveries[0] == 0 => [5, 95, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            Age::Feudal if ranges < 2 && s.food > 60 => [26, 56, 18, 0],
            // Blacksmith and Market are missing: wood first, as the Castle waits for them.
            Age::Feudal
                if ranges >= 1
                    && s.food > 150
                    && (!buildings.iter().any(|b| b.kind() == B::Blacksmith)
                        || !buildings.iter().any(|b| b.kind() == B::Market)) =>
            {
                [30, 56, 14, 0]
            }
            _ if s.food < 200 && s.gold > 600 => [72, 26, 2, 0],
            // Ranges, Blacksmith and Market wait for wood while food lies about.
            Age::Feudal if s.food > 550 && s.wood < 300 => [28, 50, 22, 0],
            Age::Feudal if saving => [54, 24, 22, 0],
            Age::Feudal => [42, 37, 21, 0],
            _ => {
                let mut list = self.shopping(turn, buildings, count);
                if saving {
                    list[0] += 1000;
                    list[2] += 800;
                }
                // What lies in store needs no gathering: each share is what is still missing,
                // plus a tenth of the list so that no trade ever dies out.
                let stock = [s.food, s.wood, s.gold, s.stone];
                let mut need = [0_u32; 4];
                for i in 0..3 {
                    need[i] = list[i].saturating_sub(stock[i]) + list[i] / 6 + 40;
                }
                if s.stone < 100 && list[3] > 0 {
                    need[3] = 200;
                }
                let sum: u32 = need.iter().sum::<u32>().max(1);
                let mut w = need.map(|n| (n * 100 / sum) as u8);
                // Coarse steps, so that the order is not sent again for every plank.
                for x in &mut w {
                    *x = (*x + 2) / 4 * 4;
                }
                w[0] = w[0].max(8);
                w[1] = w[1].max(8);
                w
            }
        }
    }

    /// Seats a Steward in every Town Center and tells each one what to fetch and whether to
    /// train.
    pub fn stewards(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
        count: usize,
    ) {
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let weights = self.shares(turn, eco, buildings, saving, count);
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && count < WORKERS;
                    let moved = report.weights.iter().zip(weights).any(|(a, b)| a.abs_diff(b) >= 4);
                    if (moved || report.training != training || report.cap != 100)
                        && self.due("steward", turn.now, 2 * turn.hz)
                    {
                        let order =
                            Order::StewardSettings { unit: seat.id, weights, cap: 100, training };
                        self.send(turn, order, Ask::Other("steward"));
                    }
                }
            }
        }
        let empty: Vec<&&Building> = towns
            .iter()
            .filter(|t| !t.garrison().iter().any(|g| g.kind == U::Steward))
            .collect();
        if empty.is_empty() {
            return;
        }
        let roaming = turn.world.my_units(Some(U::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle())
            && self.due("seat", turn.now, 6 * turn.hz)
        {
            let at = steward.tile();
            if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), at)) {
                let order = Order::Garrison { unit: steward.id(), building: town.id() };
                self.send(turn, order, Ask::Other("seat"));
            }
        }
        let queued = buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        // The first town without a Steward is urgent; further ones pay off with more hands.
        let seated = towns.len() - empty.len();
        let enough = match seated {
            0 => count >= 20,
            1 => count >= 34,
            2 => count >= 70,
            _ => count >= 110,
        };
        if castle && roaming.is_empty() && !queued && !saving && enough {
            let cost = rules::unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 55 && self.home_hit + 60 * turn.hz < turn.now {
                    // The whole price is put aside, a part of it would never grow into the rest.
                    turn.save(cost);
                }
            }
        }
    }

    /// Whether a tile lies far from every town of mine, so a new Steward gets his own land.
    pub fn own_land(buildings: &[Building], at: aoe_sdk::TileCoord, apart: i32) -> bool {
        buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .all(|t| !near(t.center(), at, apart))
    }
}

pub fn towns_wanted(count: usize) -> usize {
    match count {
        0..30 => 1,
        30..65 => 3,
        65..105 => 4,
        _ => 5,
    }
}
