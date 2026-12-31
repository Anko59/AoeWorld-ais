//! The marches: a town with an enemy close by gets more than the one Tower of the kit, stone is
//! kept back for it, and the army grows before the blow instead of after it.
use super::{Ai, Out, View, near, toward};
use aoe_sdk::{BuildingKind as B, TileCoord, distance_squared};

/// An enemy building this close makes a town a frontier town.
const MARCH: i32 = 80;

impl Ai {
    /// The enemy building nearest to a town, if it is within `reach`.
    fn neighbour(&self, town: TileCoord, reach: i32) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !k.kind.is_wall() && !k.kind.is_gate() && near(k.at(), town, reach))
            .map(super::Known::at)
            .min_by_key(|k| (distance_squared(*k, town), *k))
    }

    /// Whether somebody lives near enough to come for any of our towns.
    pub fn threatened(&self, v: &View<'_>, reach: i32) -> bool {
        v.towns.iter().any(|t| self.neighbour(*t, reach).is_some())
    }

    /// Up to three Towers for each frontier town, the most exposed first.
    pub fn bulwark(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !v.castle() || v.count < 60 || !self.due("bulwark", v.now, 10) {
            return;
        }
        let open = v.total(B::WatchTower) - v.done(B::WatchTower);
        let price = v.building_cost(B::WatchTower);
        // The next town comes first.
        let kept = if self.grab.want > v.total(B::TownCenter) {
            v.building_cost(B::TownCenter).stone
        } else {
            0
        };
        if open >= 2 || v.eco.stockpile().stone < price.stone + kept || !o.has(price) {
            return;
        }
        let mut front: Vec<(i64, TileCoord, TileCoord)> = v
            .towns
            .iter()
            .filter_map(|t| self.neighbour(*t, MARCH).map(|f| (distance_squared(f, *t), *t, f)))
            .collect();
        front.sort_unstable();
        for (_, town, foe) in front {
            let towers = v
                .b
                .iter()
                .filter(|b| matches!(b.kind(), B::WatchTower | B::GuardTower | B::Keep))
                .filter(|b| near(b.center(), town, 16))
                .count();
            // The kit puts the first one; these stand on both sides of it.
            if !(1..3).contains(&towers) {
                continue;
            }
            let ahead = toward(town, foe, 8);
            let side = if towers == 1 { 6 } else { -6 };
            let at = TileCoord::new(
                ahead.x - (ahead.y - town.y).signum() * side,
                ahead.y + (ahead.x - town.x).signum() * side,
            );
            self.build(v, o, B::WatchTower, at, 7, 3);
            return;
        }
    }
}
