//! Keep the capital out of the first line of battle. In a quiet
//! interval move the King to a nearby castle, leaving the original
//! Steward at the first town. A failed walk falls back to a safe seat.
use super::{Ai, NONE, View, Out, near, gap, toward};
use aoe_sdk::{BuildingKind as B, UnitKind as U, EntityId, TileCoord, Unit, Order, distance_squared};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct Court {
    destination: Option<(EntityId, u64)>,
    pub capital: Option<TileCoord>,
}

impl Ai {
    pub fn crown(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let seated = v.b.iter().find_map(|b| {
            b.garrison().iter().find(|u| u.kind == U::King).map(|u| (b, u.id))
        });
        self.court.capital = seated.map(|(b, _)| b.center());
        let safe = |at| !v.foes.iter().any(|e| near(e.tile(), at, 25));
        if let Some((b, king)) = seated {
            if b.kind() != B::TownCenter || !v.castle()
                || !self.due("castle transfer", v.now, 22) || !safe(b.center())
                || v.now < self.home_hit + 65 || !self.losses.is_empty()
                || self.court.destination.is_some_and(|(_, t)| t + 180 > v.now)
            {
                return;
            }
            if let Some(castle) = v.b.iter()
                .filter(|s| s.complete() && s.kind() == B::Castle && s.state.hp == s.state.max_hp
                    && near(s.center(), b.center(), 29) && safe(s.center())
                    && s.garrison().len() < usize::from(s.garrison_capacity()))
                .min_by_key(|s| (distance_squared(b.center(), s.center()), s.id()))
            {
                self.court.destination = Some((castle.id(), v.now));
                let order = Order::Ungarrison { building: b.id(), unit: Some(king) };
                self.send(o, order, "court", NONE, 0);
            }
        } else if let Some(king) = v.w.own_units(Some(U::King)).next()
            && (king.idle() || self.due("royal escort", v.now, 10))
        {
            let at = king.tile();
            let wanted = self.court.destination.filter(|(_, t)| t + 75 > v.now).map(|d| d.0);
            let seats = v.b.iter().filter(|s| s.complete() && matches!(s.kind(), B::Castle | B::TownCenter)
                && s.garrison().len() < usize::from(s.garrison_capacity()));
            if let Some(b) = seats.min_by_key(|b| {
                (!safe(b.center()), Some(b.id()) != wanted, distance_squared(at, b.center()), b.id())
            }) {
                self.send(o, Order::Garrison { unit: king.id(), building: b.id() }, "reseat", NONE, 0);
            }
        }
    }

    /// Build the first Castle behind the original town so that the two
    /// cover one another. Keep the stone of the next settlement.
    pub fn keep(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.count < 64 || v.towns.len() < 3 || v.total(B::Castle) > 0
            || !v.can(B::Castle) || o.bank.stone < v.building_cost(B::Castle).stone + 100
            || !self.due("keep", v.now, 12)
        {
            return;
        }
        let behind = self.war.front().map_or(v.home, |at| toward(v.home, at, -8));
        self.build(v, o, B::Castle, behind, 11, 7);
    }

    /// Attack orders take precedence over formation moves, so pick
    /// these men only after groups have received their marching orders.
    pub fn intercept(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.foes.is_empty() || v.men.is_empty() {
            return;
        }
        let mut priority = Vec::new();
        for e in &v.foes {
            let royal = e.kind() == U::King;
            if !royal && !self.of(e.kind()).siege { continue; }
            let at = e.tile();
            let distance = gap(v.hold(at), at) as i32;
            let crown = self.court.capital.is_some_and(|c| near(at, c, 18));
            if royal || distance <= 15 || crown {
                priority.push((!royal, !crown, distance, e.id(), at));
            }
        }
        priority.sort_unstable();
        let mut used = BTreeSet::new();
        for (ordinary, away, distance, target, at) in priority.into_iter().take(6) {
            let mut guards: Vec<&Unit> = v.men.iter().filter(|u| {
                !self.of(u.kind()).siege && !used.contains(&u.id())
                    && (!ordinary || !self.of(u.kind()).ranged)
                    && near(u.tile(), at, if ordinary && away { 12 } else { 18 })
            }).collect();
            guards.sort_unstable_by_key(|u| {
                let t = self.of(u.kind());
                let d = gap(u.tile(), at) as i32;
                (u.state.attack_target != Some(target), d + if t.spear { 3 } else { 0 }
                    - if t.rider { 3 } else { 0 }, u.id())
            });
            let limit = if !ordinary { 16 } else if !away || distance < 8 { 6 } else { 4 };
            let mut units = Vec::new();
            for u in guards.into_iter().take(limit) {
                used.insert(u.id());
                if u.state.attack_target != Some(target) {
                    units.push(u.id());
                }
            }
            if !units.is_empty() {
                self.send(o, Order::AttackSelection { units, target }, "intercept", NONE, 0);
            }
        }
    }
}
