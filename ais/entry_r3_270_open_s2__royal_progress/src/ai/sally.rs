//! Idle raiders. The engine calls every Villager of a Steward under a roof while an armed enemy
//! stands within some twenty tiles, for as long as he stands there: one Militia on a hill kept 13
//! of 35 hands inside for eleven minutes. A few of them come out and kill him. Where nobody can
//! walk to him he cannot walk to us: then everybody works by our own order, which the Steward
//! leaves alone.
use super::{Ai, NONE, NODE, Out, View, around, near};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord, UnitKind as U,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Sally {
    /// Loiterers near a town: since when, and when last seen.
    seen: BTreeMap<EntityId, (u64, u64)>,
    /// Who is out, against whom, until when.
    party: BTreeMap<EntityId, (EntityId, u64)>,
    /// Raiders who could not be caught.
    spared: BTreeMap<EntityId, u64>,
    released: u64,
    pub sorties: u32,
    pub ignored: u32,
}

impl Ai {
    pub fn run_sally(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let mut raiders: Vec<(EntityId, TileCoord, TileCoord, bool, bool)> = v
            .foes
            .iter()
            // The SDK does not count a Scout as a soldier; the engine hides everybody from him.
            .filter(|e| e.is_military() || e.kind() == U::Scout)
            .filter_map(|e| {
                let town = v.hold(e.tile());
                let t = self.of(e.kind());
                near(town, e.tile(), 28).then_some((
                    e.id(),
                    e.tile(),
                    town,
                    t.ranged,
                    e.kind() == U::Scout,
                ))
            })
            .take(12)
            .collect();
        for r in &raiders {
            self.sally.seen.entry(r.0).or_insert((v.now, v.now)).1 = v.now;
        }
        self.sally.seen.retain(|_, s| v.now < s.1 + 40);
        self.sally.spared.retain(|_, until| *until > v.now);
        self.sally.party.retain(|_, p| p.1 > v.now && raiders.iter().any(|r| r.0 == p.0));
        o.busy.extend(self.sally.party.keys().copied());
        // Whoever came out of a door without hearing the order gets it again.
        let again: Vec<(EntityId, EntityId)> = v
            .v
            .iter()
            .filter(|u| u.idle())
            .filter_map(|u| self.sally.party.get(&u.id()).map(|p| (u.id(), p.0)))
            .collect();
        for (unit, target) in again {
            self.send(o, Order::Attack { unit, target }, "sally", NONE, 0);
        }
        // More than three are an attack, and that is for the soldiers and the roofs.
        if raiders.is_empty() || raiders.len() > 3 {
            return;
        }
        raiders.sort_unstable_by_key(|r| (distance_squared(r.1, r.2), r.0));
        let inside: Vec<(EntityId, EntityId, TileCoord)> = v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Castle))
            .flat_map(|b| {
                b.garrison()
                    .iter()
                    .filter(|g| g.kind == U::Villager && g.hp * 2 > g.max_hp)
                    .map(move |g| (g.id, b.id(), b.center()))
            })
            .collect();
        for (id, at, town, ranged, scout) in raiders.iter().copied() {
            let since = self.sally.seen.get(&id).map_or(v.now, |s| s.0);
            // Whoever only passes is left to pass.
            if v.now < since + 14 || self.covered(at, 13) {
                continue;
            }
            let soldiers = v.men.iter().filter(|m| near(m.tile(), town, 30)).count();
            if soldiers >= 3 {
                continue;
            }
            let out = self.sally.party.values().filter(|p| p.0 == id).count();
            // Only a raider who keeps people inside is worth the time of others.
            let held = inside.iter().filter(|i| near(i.2, at, 34)).count();
            let fresh = v.now < self.sally.released + 7;
            if held < 3 && out == 0 && !(fresh && self.sally.released > 0) {
                continue;
            }
            let door = v.v.iter().map(|u| u.tile()).find(|t| near(*t, town, 12)).unwrap_or(town);
            let open = !v.w.land_known(door) || v.w.land_route(door, at).is_some_and(|r| r.len() < 60);
            // Hands do not beat a grown swordsman or a knight.
            let weak = v.foes.iter().any(|e| e.id() == id && (scout || e.state.max_hp <= 50));
            if open && !weak {
                continue;
            }
            if open && !self.sally.spared.contains_key(&id) {
                let need = if scout { 5 } else { 7 };
                if out >= need - 2 {
                    continue;
                }
                let mut hands: Vec<(i64, EntityId)> = v
                    .v
                    .iter()
                    .filter(|u| {
                        near(u.tile(), at, 26) && u.state.hp >= 20 && !o.busy.contains(&u.id())
                    })
                    .map(|u| (distance_squared(u.tile(), at), u.id()))
                    .collect();
                hands.sort_unstable();
                let mut party: Vec<EntityId> = hands.iter().take(need - out).map(|h| h.1).collect();
                for (unit, building, roof) in &inside {
                    if party.len() + out >= need {
                        break;
                    }
                    if !near(*roof, at, 28) || self.sally.party.contains_key(unit) {
                        continue;
                    }
                    let order = Order::Ungarrison { building: *building, unit: Some(*unit) };
                    self.send(o, order, "sally out", NONE, 0);
                    party.push(*unit);
                }
                if party.len() + out < need - 1 {
                    continue;
                }
                // Forty seconds; whoever still stands there then is too quick or too high up.
                if out == 0 {
                    self.sally.sorties += 1;
                }
                for unit in party {
                    self.sally.party.insert(unit, (id, v.now + 40));
                    o.busy.insert(unit);
                    self.send(o, Order::Attack { unit, target: id }, "sally", NONE, 0);
                }
                if v.now > since + if scout { 45 } else { 75 } {
                    self.sally.spared.insert(id, v.now + 240);
                }
                return;
            }
            // Out of reach: no blade gets to us from there, so nobody hides from it. Nor from a rider
            // who is too quick for us: he alone does little harm.
            if (scout || !open) && !ranged && (fresh || v.now >= self.sally.released + 20) {
                if fresh {
                    let idle: Vec<(EntityId, Option<EntityId>, TileCoord)> = v
                        .v
                        .iter()
                        .filter(|u| u.idle() && near(u.tile(), town, 9) && !o.busy.contains(&u.id()))
                        .map(|u| (u.id(), None, town))
                        .collect();
                    self.work_on(v, o, &idle, at);
                    return;
                }
                self.sally.released = v.now;
                self.sally.ignored += 1;
                let all: Vec<_> = inside.iter().map(|i| (i.0, Some(i.1), i.2)).collect();
                self.work_on(v, o, &all, at);
                return;
            }
        }
    }

    /// Lets everybody out with an order of our own in hand.
    fn work_on(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        inside: &[(EntityId, Option<EntityId>, TileCoord)],
        foe: TileCoord,
    ) {
        let farmed: Vec<TileCoord> = v.v.iter().map(|u| u.tile()).collect();
        let mut fields: Vec<&Building> = v
            .b
            .iter()
            .filter(|b| {
                b.kind() == B::Farm
                    && b.complete()
                    && !near(b.center(), foe, 7)
                    && !farmed.iter().any(|t| near(*t, b.center(), 3))
            })
            .collect();
        let camps: Vec<TileCoord> = v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::LumberCamp | B::MiningCamp))
            .map(Building::center)
            .collect();
        let mut taken: BTreeSet<u64> = BTreeSet::new();
        for (i, (unit, building, town)) in inside.iter().copied().take(20).enumerate() {
            fields.sort_by_key(|b| (std::cmp::Reverse(distance_squared(b.center(), town)), b.id()));
            let job = if i % 5 < 3 && !fields.is_empty() {
                fields.pop().map(|f| Order::Farm { unit, farm: f.id() })
            } else {
                None
            };
            let job = job.or_else(|| {
                camps
                    .iter()
                    .filter(|c| near(**c, town, 45) && !near(**c, foe, 9))
                    .flat_map(|c| {
                        let kind = if i % 5 == 4 { None } else { Some(R::Wood) };
                        v.w.resources_in(kind, around(*c, 7)).into_iter().map(move |n| (*c, n))
                    })
                    .filter(|(_, n)| {
                        matches!(n.kind, R::Wood | R::Gold)
                            && !taken.contains(&n.id)
                            && !self.banned(NODE, n.id)
                            && v.approach(n.tile)
                    })
                    .min_by_key(|(c, n)| {
                        (distance_squared(*c, n.tile) + distance_squared(*c, town) / 4, n.id)
                    })
                    .map(|(_, n)| {
                        taken.insert(n.id);
                        Order::Gather { unit, resource: n.id }
                    })
            });
            let Some(job) = job else { continue };
            if let Some(building) = building {
                let out = Order::Ungarrison { building, unit: Some(unit) };
                self.send(o, out, "come out", NONE, 0);
            }
            o.busy.insert(unit);
            self.send(o, job, "work on", NONE, 0);
        }
    }
}
