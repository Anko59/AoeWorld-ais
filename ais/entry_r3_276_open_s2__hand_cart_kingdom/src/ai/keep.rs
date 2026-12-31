//! A castle is a shelter for the court and an extra seat even after
//! the town falls. Site the first one between the court and its
//! supporting towns. A second row may cover mine and workshop clusters.
use super::{Ai, View, Out, NONE, near, fort, gap, toward};
use aoe_sdk::{TileCoord, EntityId, BuildingKind as B, Order, UnitTask, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Keep {
    pending: BTreeMap<EntityId, u64>,
    pub posts: BTreeSet<EntityId>,
}

impl Ai {
    pub fn stronghold(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.count < 48 || !v.castle() || !v.can(B::Castle) || v.towns.is_empty()
            || v.total(B::Castle) != v.done(B::Castle) || self.retreat.travelling
            || !o.has(v.building_cost(B::Castle)) || !self.due("stone sites", v.now, 22) {
            return;
        }
        let cost = v.building_cost(B::Castle);
        let first = v.total(B::Castle) == 0;
        if !first && (v.total(B::Castle) > v.towns.len() / 3 || o.bank.stone < cost.stone + 115) { return; }
        if v.towns.len() < 3 && !self.treeless(v) && o.bank.stone < cost.stone + 100 { return; }
        let home = self.court.seat.unwrap_or(v.home);
        let mut shortlist = Vec::new();
        for &town in &v.towns {
            if first && !near(town, home, 20) { continue; }
            if v.b.iter().any(|b| b.kind() == B::Castle && near(town, b.center(), 17)) { continue; }
            let front = self.known.values().filter(|k| fort(k.kind))
                .min_by_key(|k| distance_squared(k.at(), town)).map(|k| k.at());
            let mut candidates = vec![town];
            if let Some(f) = front { candidates.push(toward(town, f, 6)); }
            for b in v.b.iter().filter(|b| matches!(b.kind(), B::TownCenter | B::Monastery | B::MiningCamp)
                && near(b.center(), town, 18) && !near(b.center(), town, 6)).take(4) {
                candidates.push(toward(town, b.center(), 6));
            }
            for t in candidates {
                if self.covered(t, 15) || v.foes.iter().any(|u| self.armed(v, u) && near(u.tile(), t, 10))
                    || self.cursed(t, 5) { continue; }
                let mut score = 0_i32;
                for b in &v.b {
                    if !near(b.center(), t, 12) { continue; }
                    score += match b.kind() {
                        B::TownCenter => 30,
                        B::MiningCamp | B::Monastery => 14,
                        B::Barracks | B::SiegeWorkshop | B::Stable => 7,
                        B::Farm | B::Mill => 3,
                        B::Castle => - 90,
                        _ => 0,
                    };
                }
                if first && near(t, home, 10) { score += 85; }
                let workers = v.v.iter().filter(|u| near(u.tile(), t, 17)).take(13).count();
                if workers < 4 { continue; }
                let approach = front.map_or(0, |p| (90 - gap(p, t) as i32).max(0) / 3);
                shortlist.push((score + approach + workers as i32 * 2, t));
            }
        }
        if let Some((_, at)) = shortlist.into_iter().max() {
            let origin = TileCoord::new(at.x - 2, at.y - 2);
            self.build(v, o, B::Castle, origin, 10, (v.count / 10).clamp(6, 12));
        }
    }

    /// The King contributes no arrows to a town. Put a few of the
    /// nearest workers under a roof while attackers are approaching,
    /// even if there is already friendly infantry on the ground.
    pub fn man_walls(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let now = v.now;
        self.keep.pending.retain(|_, t|*t > now);
        self.keep.posts.clear();
        let threats: Vec<_> = v.foes.iter().filter(|e| self.armed(v, e)).map(|u| u.tile()).collect();
        if threats.is_empty() { return; }
        let castle = v.castle();
        let court = self.court.seat.unwrap_or(v.home);
        let mut posts = Vec::new();
        for b in v.b.iter().filter(|b| super::court::seat(b)) {
            let t = b.center();
            let royal = near(court, t, 7);
            let d = if b.kind() == B::Castle { 17 } else { 14 };
            let n = threats.iter().filter(|p| near(**p, t, d)).take(22).count();
            if n == 0 { continue; }
            self.keep.posts.insert(b.id());
            let capacity = usize::from(b.garrison_capacity()).saturating_sub(2);
            let need = if n >= 9 { capacity } else if n >= 3 { 4 + n } else { n + 1 };
            let quota = need.min(capacity).saturating_sub(b.garrison().len());
            if quota > 0 && !self.keep.pending.contains_key(&b.id()) {
                posts.push((!royal, b.kind() != B::Castle, 22 - n, b.id(), quota, t));
            }
        }
        posts.sort_unstable();
        for (_, _, _, building, quota, t) in posts.into_iter().take(4) {
            let mut list = Vec::new();
            for u in &v.v {
                if !near(u.tile(), t, if castle { 11 } else { 8 }) || o.busy.contains(&u.id())
                    || matches!(u.state.task, UnitTask::Building|UnitTask::Seeding) { continue; }
                let d = distance_squared(u.tile(), t);
                list.push((d + if u.idle() { 0 } else { 10 }, u.id()));
            }
            list.sort_unstable();
            let units: Vec<_> = list.into_iter().take(quota).map(|p| p.1).collect();
            if !units.is_empty() {
                self.keep.pending.insert(building, now + 10);
                o.busy.extend(units.iter().copied());
                self.land.sheltering.extend(units.iter().map(|u| (*u, now + 8)));
                self.send(o, Order::GarrisonSelection { units, building }, "walls", NONE, 0);
            }
        }
    }
}
