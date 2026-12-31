//! Until the first armies meet, a mine or a wood line is often
//! undefended. Walk a pair of Monks towards the near side of a camp.
//! Approach from outside the nearest fort, stopping at conversion
//! range, and fall back towards our own town during the long rest.
use super::{Ai, View, gap, near, toward, fort, key, GOAL};
use aoe_sdk::{EntityId, TileCoord, Unit, BuildingKind as B, UnitKind as U, distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Mission {
    pair: Vec<EntityId>,
    camp: Option<(EntityId, TileCoord, u64)>,
    visited: BTreeMap<EntityId, u64>,
    pub moves: BTreeMap<EntityId, TileCoord>,
    started: usize,
}

impl Ai {
    fn pick_camp(&self, v: &View<'_>, from: TileCoord) -> Option<(EntityId, TileCoord, u64)> {
        let forts: Vec<_> = self.known.values().filter(|k| fort(k.kind)).map(|k| k.at()).collect();
        let mut places = Vec::new();
        for (&id, k) in &self.known {
            let priority = match k.kind {
                B::LumberCamp | B::MiningCamp => 16,
                B::Mill => 12,
                B::Farm => 1,
                _ => continue,
            };
            let at = k.at();
            let base = v.hold(at);
            if self.mission.visited.get(&id).is_some_and(|t| *t > v.now)
                || !near(at, base, 115) || !near(from, at, 130) || near(from, at, 2)
                || self.losses.iter().any(|l| near(l.1, at, 12))
            { continue; }
            let front = toward(at, base, 6);
            let d = gap(from, front) as i32;
            if forts.iter().any(|p| near(front, *p, 11) || (d > 16 &&
                (near(*p, toward(front, from, 12), 11) || near(*p, toward(front, from, d / 2), 11))))
                || v.foes.iter().any(|u| self.armed(v, u) && near(u.tile(), front, 15))
            { continue; }
            let workers = v.foes.iter()
                .filter(|u| u.kind() == U::Villager && near(u.tile(), at, 9))
                .take(5).count() as i32;
            places.push((d - priority - workers * 7, id, at, front));
        }
        places.sort_unstable();
        places.into_iter().take(6).find_map(|(_, id, at, front)| {
            let waypoint = self.standable(v, front);
            (v.walk(from, waypoint) && !self.banned(GOAL, key(waypoint)))
              .then_some((id, at, v.now + 65 + (gap(from, waypoint) * 1.8) as u64))
        })
    }

    pub fn missions(&mut self, v: &View<'_>) {
        self.mission.moves.clear();
        if v.now > 2320 || v.men.len() > 46 || v.monks.is_empty() || self.war.danger() > 3. {
            return;
        }
        self.mission.pair.retain(|id| v.w.unit(*id).is_some_and(|u| u.mine && u.alive()));
        if self.mission.started < 3 && self.mission.pair.len() < 2 {
            for u in &v.monks {
                if self.mission.pair.contains(&u.id()) || !near(u.tile(), v.hold(u.tile()), 33) { continue; }
                self.mission.pair.push(u.id());
                self.mission.started += 1;
                break;
            }
        }
        let Some(leader) = self.mission.pair.first().and_then(|id| v.w.unit(*id)) else { return };
        let from = leader.tile();
        if let Some((id, at, until)) = self.mission.camp {
            let deserted = near(from, at, 9) && v.w.visibility(at) == aoe_sdk::Visibility::Visible
                && !v.foes.iter().any(|u| near(u.tile(), at, 10) && u.kind() == U::Villager);
            if until <= v.now || deserted || !self.known.contains_key(&id) || self.covered(toward(at, v.hold(at), 6), 10) {
                self.mission.visited.insert(id, v.now + 300);
                self.mission.camp = None;
            }
        }
        if self.mission.camp.is_none() && self.due("next mission", v.now, 16) {
            self.mission.camp = self.pick_camp(v, from);
        }
        let Some((_, at, _)) = self.mission.camp else { return };
        for id in self.mission.pair.clone() {
            let Some(u) = v.w.unit(id) else { continue };
            let from = u.tile();
            let home = v.hold(from);
            let ready = self.abbey.ready(id).saturating_sub(v.now);
            let danger = v.foes.iter().filter(|e| self.armed(v, e) && near(e.tile(), from, 13))
                .min_by_key(|e| distance_squared(from, e.tile())).map(Unit::tile);
            let mut to = toward(at, v.hold(at), 6);
            if self.covered(from, 10) || danger.is_some() && ready > 0 {
                to = home;
            } else if ready > 14 {
                to = toward(at, v.hold(at), gap(at, v.hold(at)).min(21.) as i32);
            } else if let Some(prey) = front_worker(v, &u, at) {
                let approach = toward(prey, from, 7);
                if !self.covered(approach, 10) { to = approach; }
            }
            if self.covered(to, 9) { to = home; }
            self.mission.moves.insert(id, to);
        }
    }
}

fn front_worker(v: &View<'_>, u: &Unit, at: TileCoord) -> Option<TileCoord> {
    v.foes.iter().filter(|e| e.kind() == U::Villager && near(e.tile(), at, 13))
        .min_by_key(|e| distance_squared(u.tile(), e.tile())).map(Unit::tile)
}
