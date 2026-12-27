//! Home defence by the same reckoning as the war abroad: a raid that our guard beats in the open is
//! met in the open; against one that it does not beat the men on foot go under the roof that is
//! attacked, where each of them is one arrow more, and sally when the play says so.
//! (Roofs of Wind over the Forts, r3_057 and r3_117, with a judge of its own.)
use super::foresight::{self, Side};
use super::{Ai, Ask, Turn, near, reckon};
use aoe_sdk::{BuildingKind as B, EntityId, Order, Unit, UnitKind, distance_squared};

impl Ai {
    /// Returns whether the guard loses in the open, so that it stays under the arrows.
    pub fn man_roofs(&mut self, turn: &mut Turn<'_>, reserve: &[Unit], armed: &[Unit]) -> bool {
        self.war.entering.retain(|_, until| *until > turn.now);
        let world = turn.world;
        let mut roofs = world.my_complete_buildings(Some(B::Castle));
        roofs.extend(world.my_complete_buildings(Some(B::TownCenter)));
        let mut lost = false;
        for roof in roofs {
            let at = roof.center();
            let inside: Vec<(EntityId, UnitKind)> = roof
                .garrison()
                .iter()
                .filter(|g| g.kind != UnitKind::Villager && g.kind != UnitKind::Steward)
                .map(|g| (g.id, g.kind))
                .collect();
            let foes: Vec<Unit> = armed.iter().filter(|e| near(e.tile(), at, 20)).copied().collect();
            let mut out = foes.len() < 2;
            if !out {
                let mut ours =
                    reckon::force(reserve.iter().filter(|u| near(u.tile(), at, 45)));
                for (_, kind) in &inside {
                    *ours.entry(*kind).or_default() += 0.6;
                }
                let ours = Side { now: ours, later: Vec::new(), forts: 0.8 };
                let theirs = Side { now: reckon::force(&foes), ..Side::default() };
                let end = foresight::play(&ours, &theirs);
                // Out again only for a clear victory, in again only for a clear defeat.
                out = end.won && end.killed > 1.3 * end.lost;
                let beaten = !end.won && end.killed < 0.9 * end.lost;
                lost |= beaten;
                if beaten && foes.len() >= 4 {
                    // Ten arrows more are all a Town Center has; other places are for Villagers.
                    let most: usize = if roof.kind() == B::Castle { 20 } else { 10 };
                    let room = usize::from(roof.garrison_capacity())
                        .saturating_sub(roof.garrison().len())
                        .min(most.saturating_sub(inside.len()));
                    let mut hands: Vec<(bool, i64, EntityId)> = Vec::new();
                    for u in reserve {
                        let p = self.profile(u.kind());
                        if !p.rider
                            && !p.siege
                            && !self.war.entering.contains_key(&u.id())
                            && near(u.tile(), at, 14)
                        {
                            hands.push((u.health() > 0.55, distance_squared(u.tile(), at), u.id()));
                        }
                    }
                    hands.sort_unstable();
                    let units: Vec<EntityId> =
                        hands.into_iter().take(room).map(|h| h.2).collect();
                    if !units.is_empty() {
                        for id in &units {
                            self.war.entering.insert(*id, turn.now + 9 * turn.hz);
                        }
                        self.war.manned += units.len() as u32;
                        let order = Order::GarrisonSelection { units, building: roof.id() };
                        self.send(turn, order, Ask::Other("under the roof"));
                    }
                }
            }
            if out && !inside.is_empty() {
                for (id, _) in inside.into_iter().take(12) {
                    let order = Order::Ungarrison { building: roof.id(), unit: Some(id) };
                    self.send(turn, order, Ask::Other("sally"));
                }
            }
        }
        lost
    }
}
