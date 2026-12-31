//! One collector at a time. Remember a relic discovered by the scout
//! until a Monk is available. The pickup itself needs fresh vision.
use super::{Ai, View, Out, NONE, GOAL, near, key, gap};
use aoe_sdk::{BuildingKind as B, EntityId, TileCoord, Order, RelicAction, Visibility, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Collection {
    map: BTreeMap<EntityId, TileCoord>,
    // Monk, relic, deadline, next order, whether a pickup has started.
    trip: Option<(EntityId, EntityId, u64, u64, bool)>,
    avoid: BTreeMap<EntityId, u64>,
    returned: BTreeMap<EntityId, u64>,
    pub stored: u32,
}

impl Ai {
    pub fn remember_relics(&mut self, v: &View<'_>) {
        if let Some(view) = v.w.relics() {
            for relic in &view.ground {
                self.collection.map.insert(relic.id, relic.position.tile_floor());
            }
            self.collection.map.retain(|id, tile| {
                v.w.visibility(*tile) != Visibility::Visible
                    || view.ground.iter().any(|r| r.id == *id)
            });
            self.collection.stored = view.monasteries.iter()
                .filter(|m| v.w.building(m.id).is_some_and(|b| b.mine))
                .map(|m| u32::from(m.count))
                .sum();
        }
    }

    pub fn collect(&mut self, v: &View<'_>, o: &mut Out<'_>) -> BTreeSet<EntityId> {
        let mut reserved = BTreeSet::new();
        let Some(view) = v.w.relics() else { return reserved };
        if v.done(B::Monastery) == 0 { return reserved; }
        let now = v.now;
        let space = |id| !view.monasteries.iter().any(|b| b.id == id && b.full);
        // Delivery uses Garrison, which deposits the relic and releases
        // the carrier. If he has already started home, let him walk.
        for &unit in &view.carriers {
            let Some(u) = v.w.unit(unit).filter(|u| u.mine) else { continue };
            if self.collection.trip.is_some_and(|p| p.0 == unit) {
                self.collection.trip = None;
            }
            reserved.insert(unit);
            let retry = self.collection.returned.get(&unit).copied().unwrap_or_default();
            if retry > now && !u.idle() || retry > now + 47 { continue; }
            let Some(b) = v.b.iter().filter(|b| {
                b.complete() && b.kind() == B::Monastery && space(b.id())
            }).min_by_key(|b| (distance_squared(b.center(), u.tile()), b.id())) else {
                self.send(o, Order::Relic(RelicAction::Drop { monk: unit }), "drop", NONE, 0);
                continue;
            };
            self.send(o, Order::Garrison { unit, building: b.id() }, "deposit", NONE, 0);
            self.collection.returned.insert(unit, now + 53);
        }
        if self.collection.trip.is_none() && !self.collection.map.is_empty()
            && self.war.danger() < 3. && o.sent < 49 && self.due("collect", now, 12)
            && v.b.iter().any(|b| b.kind() == B::Monastery && b.complete() && space(b.id()))
        {
            let mut candidates = Vec::new();
            for (&relic, &tile) in &self.collection.map {
                if self.collection.avoid.get(&relic).is_some_and(|t| *t > now)
                    || self.covered(tile, 16) || !near(tile, v.hold(tile), 66)
                    || self.banned(GOAL, key(tile))
                    || self.losses.iter().any(|l| near(tile, l.1, 15))
                    || v.foes.iter().any(|e| self.armed(v,e) && near(e.tile(), tile, 19))
                { continue; }
                let Some(u) = v.monks.iter().filter(|u| !reserved.contains(&u.id())
                    && !self.mission.moves.contains_key(&u.id())
                    && near(u.tile(), tile, 67) && near(u.tile(), v.hold(u.tile()), 33))
                    .min_by_key(|u| (distance_squared(u.tile(), tile), u.id())) else { continue };
                if !v.walk(u.tile(), tile) { continue; }
                let cost = (gap(u.tile(), tile) + gap(v.hold(tile), tile)) as u64;
                candidates.push((cost, u.id(), relic));
            }
            if let Some((cost, unit, relic)) = candidates.into_iter().min() {
                self.collection.trip = Some((unit, relic, now + 65 + cost * 2, 0, false));
            }
        }
        let Some((monk, relic, deadline, next, started)) = self.collection.trip else { return reserved };
        let Some(u) = v.w.unit(monk).filter(|u| u.mine && u.alive()) else {
            self.collection.trip = None;
            self.collection.avoid.insert(relic, now + 300);
            return reserved;
        };
        let Some(&tile) = self.collection.map.get(&relic) else {
            self.collection.trip = None;
            return reserved;
        };
        if now > deadline || self.war.danger() > 5. || self.covered(tile, 12)
            || v.foes.iter().any(|e| self.armed(v,e) && near(e.tile(), u.tile(), 12)) {
            self.collection.trip = None;
            self.collection.avoid.insert(relic, now + 170);
            return reserved;
        }
        reserved.insert(monk);
        let visible = view.ground.iter().any(|r| r.id == relic);
        if now >= next || visible && !started {
            if visible {
                let action = RelicAction::PickUp { monk, relic };
                self.send(o, Order::Relic(action), "collect", NONE, 0);
            } else if !started {
                let to = self.standable(v, tile);
                self.send(o, Order::Move { unit: monk, to }, "visit", GOAL, key(to));
            }
            self.collection.trip = Some((monk, relic, deadline, now + 23, started || visible));
        }
        reserved
    }
}
