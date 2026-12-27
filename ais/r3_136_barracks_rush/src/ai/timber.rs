//! The second Barracks costs more than any economic building. An active
//! Steward may spend the saved wood as soon as a camp becomes affordable.
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord, Unit,
    UnitKind as U, UnitTask, distance_squared,
};
use std::collections::BTreeSet;

impl Ai {
    pub(super) fn timber_detail(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        let yards = buildings.iter().filter(|b| b.kind() == B::Barracks).count();
        let wood = world.economy().map_or(0, |e| e.stockpile().wood);
        let short = yards < 2 && world.seconds() < 500 && !self.starving;
        let Some(town) = buildings.iter().find(|b| b.kind() == B::TownCenter && b.complete())
        else { return };
        let seat = town.garrison().iter().find(|g| g.kind == U::Steward);
        // Keep the Steward nearby until the timber is committed. A raid,
        // failure to find space or a stalled food supply cancels the hold.
        let initial = yards == 0 && world.seconds() < 90
            && buildings.iter().any(|b| b.kind() == B::House);
        let second = yards == 1 && (wood >= 78 || (seat.is_none() && wood >= 45));
        let hold = short && (initial || second) && self.home_hit == 0 && !self.boxed;
        if hold {
            if let Some(s) = seat && self.due("reserve wood", turn.now, 6 * turn.hz) {
                let order = Order::Ungarrison { building: town.id(), unit: Some(s.id) };
                self.send(turn, order, Ask::Other("reserve wood"));
            }
        } else if seat.is_none() && self.due("seat", turn.now, 5 * turn.hz)
            && let Some(s) = world.my_units(Some(U::Steward)).first() {
            let order = Order::Garrison { unit: s.id(), building: town.id() };
            self.send(turn, order, Ask::Other("seat"));
        }

        if villagers.len() < 4 || !(short || world.seconds() < 120)
            || !self.due("timber detail", turn.now, 4 * turn.hz) {
            return;
        }
        let cutters = villagers.iter().filter(|v| v.state.gathering == Some(R::Wood)).count();
        let wanted = match villagers.len() {
            0..=4 => 1,
            5..=6 => 2,
            7..=9 => 3,
            n => n / 3 + 1,
        };
        let mut hands: Vec<_> = villagers.iter().filter(|v| {
            !busy.contains(&v.id()) && v.state.gathering != Some(R::Wood)
                && v.state.carried.is_none_or(|c| c.amount < 3)
                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding | UnitTask::Farming)
                && near(home,v.tile(),17)
        }).collect();
        hands.sort_by_key(|v| (!v.idle(),v.state.hunt_target.is_some(),v.id()));
        let mut trees = world.resources_in(Some(R::Wood),around(home,18));
        trees.retain(|t| !self.bad_nodes.contains_key(&t.id));
        trees.sort_by_key(|t| (distance_squared(t.tile,home),t.id));
        for (i,v) in hands.into_iter().take(wanted.saturating_sub(cutters).min(2)).enumerate() {
            if let Some(t) = trees.get(i) {
                self.send(turn,Order::Gather{unit:v.id(),resource:t.id},Ask::Node(t.id));
                busy.insert(v.id());
            }
        }
        // While the Steward is outside, the other helpers in land.rs hunt
        // and employ idle hands. Give berries priority over distant hunts.
        if hold {
            let berries = world.resources_in(Some(R::Food),around(home,13));
            for v in villagers.iter().filter(|v| v.idle()) {
                if !busy.contains(&v.id()) && let Some(b) = berries.iter()
                    .filter(|b| !world.known_water(b.tile) && !self.bad_nodes.contains_key(&b.id))
                    .min_by_key(|b| (distance_squared(b.tile,home),b.id)) {
                    self.send(turn,Order::Gather{unit:v.id(),resource:b.id},Ask::Node(b.id));
                    busy.insert(v.id());
                }
            }
        }
    }
}
