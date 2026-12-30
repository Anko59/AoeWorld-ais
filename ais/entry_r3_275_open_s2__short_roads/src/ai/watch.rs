//! What the camera misses. A seat can lose half its health before one of the attackers was in
//! sight, and a King who goes under a roof is gone from the eyes of the enemy: both are read here
//! from the health of our own towns and from the last step of a King we saw. (The idea of both is
//! from Saw and Bolt r3_279.) New: ground that lies under the arrows of an enemy fort is no camp.
//! 480 men of Short Roads died so at one spot, a few at a time.
use super::{Ai, View, court, fort, near, toward};
use aoe_sdk::{EntityId, PlayerId, TileCoord, UnitKind as U, Visibility, distance_squared};
use std::collections::BTreeMap;

struct Pulse {
    hp: u16,
    hit: u64,
    burst: f64,
}

#[derive(Default)]
pub struct Watch {
    pulse: BTreeMap<EntityId, Pulse>,
    /// A seat under attack, and how hard it is hit, as the worth of soldiers.
    pub alarm: Option<(TileCoord, f64)>,
    kings: BTreeMap<PlayerId, (TileCoord, u64)>,
    /// The seat where an enemy King went under a roof.
    nests: BTreeMap<PlayerId, (EntityId, u64)>,
    forts: Vec<TileCoord>,
}

impl Ai {
    pub fn keep_watch(&mut self, v: &View<'_>) {
        // --- The pulse of our own seats.
        let court = self.court.seat;
        let watch = &mut self.watch;
        watch.alarm = None;
        let mut first = 0.0;
        for b in v.b.iter().filter(|b| court::seat(b)) {
            let hp = b.state.hp;
            let p = watch.pulse.entry(b.id()).or_insert(Pulse { hp, hit: 0, burst: 0.0 });
            if v.now > p.hit + 8 {
                p.burst = 0.0;
            }
            if hp < p.hp {
                p.burst = p.burst * 0.6 + f64::from(p.hp - hp);
                p.hit = v.now;
            }
            p.hp = hp;
            // A single stray arrow calls nobody home.
            if p.hit == 0 || v.now > p.hit + 14 || p.burst < 12.0 {
                continue;
            }
            let force = (4.0 + p.burst / 8.0).min(70.0);
            let royal = court.is_some_and(|c| near(c, b.center(), 4));
            let weight = force + if royal { 100.0 } else { 0.0 };
            if weight > first {
                first = weight;
                watch.alarm = Some((b.center(), force));
            }
        }
        if v.now % 60 < 2 {
            watch.pulse.retain(|id, _| v.w.building(*id).is_some_and(|b| b.mine));
        }
        // --- The Kings of the others.
        for u in v.foes.iter().filter(|u| u.kind() == U::King) {
            watch.kings.insert(u.owner(), (u.tile(), v.now));
            watch.nests.remove(&u.owner());
        }
        let known = &self.known;
        watch.nests.retain(|p, (id, t)| {
            v.now < *t + 700 && known.get(id).is_some_and(|k| k.owner == *p)
        });
        let nests = &mut watch.nests;
        watch.kings.retain(|p, (at, seen)| {
            if *seen == v.now {
                return true;
            }
            if v.now <= *seen + 8 && v.w.visibility(*at) == Visibility::Visible {
                let roof = known
                    .iter()
                    .filter(|(_, k)| k.owner == *p && fort(k.kind) && near(k.at(), *at, 7))
                    .min_by_key(|(id, k)| (distance_squared(k.at(), *at), **id));
                if let Some((id, _)) = roof {
                    nests.insert(*p, (*id, *seen));
                    return false;
                }
            }
            v.now <= *seen + 6
        });
        if self.due("forts", v.now, 6) {
            self.watch.forts =
                self.known.values().filter(|k| fort(k.kind) && !k.weak).map(super::Known::at).collect();
        }
    }

    /// The King of this realm went into this seat and was not seen since.
    pub fn nest(&self, owner: PlayerId, seat: EntityId) -> bool {
        self.watch.nests.get(&owner).is_some_and(|n| n.0 == seat)
    }

    pub fn shot_at(&self, at: TileCoord) -> bool {
        self.watch.forts.iter().any(|f| near(*f, at, 13))
    }

    /// `steps` from our town towards the enemy, or behind the town, or in the next one, wherever no
    /// enemy fort reaches.
    pub fn safe_camp(&self, v: &View<'_>, base: TileCoord, foe: TileCoord, steps: i32) -> TileCoord {
        let first = toward(base, foe, steps);
        if !self.shot_at(first) {
            return first;
        }
        let behind = toward(base, foe, -8);
        if !self.shot_at(base) {
            return base;
        }
        if !self.shot_at(behind) {
            return behind;
        }
        v.towns
            .iter()
            .copied()
            .filter(|t| !self.shot_at(*t))
            .min_by_key(|t| (distance_squared(*t, base), *t))
            .unwrap_or(base)
    }
}
