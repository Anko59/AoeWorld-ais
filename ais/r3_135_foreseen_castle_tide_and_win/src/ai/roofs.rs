//! Villagers under the roof that is about to be attacked, before the blades arrive: an empty Town
//! Center shoots nothing, a full one eleven arrows, and nobody inside can be hit. Whether the guard
//! needs them is played through on paper first, so a raid that the guard beats stops no field.
//! (After hold.rs of Hold and Strike Back, r3_126.)
use super::foresight::{self, Side};
use super::{Ai, Ask, Turn, dangerous, gap, near, reckon};
use aoe_sdk::{Building, BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind as U, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Roofs {
    /// When a roof last had an armed enemy near, and when it may next let its people out.
    alert: BTreeMap<EntityId, u64>,
    released: BTreeMap<EntityId, u64>,
    pub sheltered: u32,
}

impl Ai {
    pub fn fill_roofs(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if self.belled || !self.due("roofs", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        let blades: Vec<Unit> =
            world.visible_enemies().into_iter().filter(|e| dangerous(world, e)).take(200).collect();
        if blades.is_empty() && self.roofs.alert.is_empty() {
            return;
        }
        let guards: Vec<Unit> =
            world.my_units(None).into_iter().filter(|u| u.is_military()).collect();
        let roofs = buildings.iter().filter(|b| {
            b.complete()
                && matches!(
                    b.kind(),
                    B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep
                )
        });
        for b in roofs {
            let at = b.center();
            let tower = !matches!(b.kind(), B::TownCenter | B::Castle);
            let close: Vec<Unit> = blades
                .iter()
                .filter(|e| near(e.tile(), at, if tower { 12 } else { 14 }))
                .copied()
                .collect();
            let inside = b.garrison().iter().filter(|g| g.kind == U::Villager).count();
            if close.is_empty() {
                // Whoever goes out too soon is cut down at the door.
                let Some(last) = self.roofs.alert.get(&b.id()).copied() else { continue };
                if now > last + 5 * hz {
                    if inside > 0 {
                        if self.roofs.released.get(&b.id()).is_none_or(|t| *t <= now) {
                            self.roofs.released.insert(b.id(), now + 4 * hz);
                            let order = Order::BackToWork { building: b.id() };
                            self.send(turn, order, Ask::Other("out of the roof"));
                        }
                    } else {
                        self.roofs.alert.remove(&b.id());
                    }
                }
                continue;
            }
            self.roofs.alert.insert(b.id(), now);
            if close.len() < 2 {
                continue;
            }
            let ours = Side {
                now: reckon::force(guards.iter().filter(|u| near(u.tile(), at, 18))),
                ..Side::default()
            };
            let theirs = Side { now: reckon::force(&close), ..Side::default() };
            let end = foresight::play(&ours, &theirs);
            // The guard has it in hand: everybody stays in the fields.
            if end.won && end.lost < 0.5 * end.killed {
                continue;
            }
            self.start.menaced = now;
            let n = close.len() as i32;
            let (x, y) = close.iter().fold((0, 0), |s, e| (s.0 + e.tile().x, s.1 + e.tile().y));
            self.start.raid_at = Some(TileCoord::new(x / n, y / n));
            let coming = self.start.sheltering.values().filter(|(r, _)| *r == b.id()).count();
            let room =
                usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len() + coming);
            // Eleven arrows are all a Town Center has, five a tower.
            let most = if tower { 5 } else { (4 + close.len() * 2).min(15) };
            let wanted = room.min(most.saturating_sub(inside + coming));
            let mut hands: Vec<(i64, EntityId)> = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && near(v.tile(), at, if tower { 9 } else { 14 })
                        // Nobody runs through the enemy to reach the door.
                        && !close.iter().any(|e| {
                            gap(e.tile(), at) + 1.0 < gap(v.tile(), at)
                                && near(e.tile(), v.tile(), 4)
                        })
                })
                .map(|v| (distance_squared(v.tile(), at), v.id()))
                .collect();
            hands.sort_unstable();
            let units: Vec<EntityId> = hands.into_iter().take(wanted).map(|h| h.1).collect();
            if units.is_empty() {
                continue;
            }
            for id in &units {
                busy.insert(*id);
                self.start.sheltering.insert(*id, (b.id(), now + 10 * hz));
            }
            self.roofs.sheltered += units.len() as u32;
            let order = Order::GarrisonSelection { units, building: b.id() };
            self.send(turn, order, Ask::Other("man the roof"));
        }
    }
}
