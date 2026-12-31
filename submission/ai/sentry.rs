//! A soldier under every roof. A town is taken by twenty seconds of soldiers beside it while nobody
//! of its owner is there, and one man in its garrison is somebody: with him inside a weak town can
//! only be razed, slowly, and neither its Villagers nor its fields go to the enemy. Nor does it burn
//! down by itself. He counts as strength in there as he does outside.
use super::{Ai, NONE, Out, View, court, near};
use aoe_sdk::{EntityId, Order, Unit, UnitKind as U, distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Sentry {
    /// The seat and the man who keeps it, or who is on his way there until some moment.
    posts: BTreeMap<EntityId, (EntityId, u64)>,
    /// Seats that refused everybody not long ago.
    shut: BTreeMap<EntityId, u64>,
}

impl Sentry {
    /// Whether this man stays under his roof when the others come out.
    pub fn keeps(&self, seat: EntityId, man: EntityId) -> bool {
        self.posts.get(&seat).is_some_and(|p| p.0 == man)
    }
}

fn guard(kind: U) -> bool {
    !matches!(
        kind,
        U::Villager | U::Engineer | U::Monk | U::King | U::Governor | U::Steward | U::Vassal
            | U::Abbot | U::Ranger | U::Spy | U::TradeCart | U::Scout
    )
}

impl Ai {
    /// Fills the posts. Those who walk to one are out of the war's hands.
    pub fn stand_watch(&mut self, v: &mut View<'_>, o: &mut Out<'_>) {
        let now = v.now;
        let mut posts = std::mem::take(&mut self.sentry.posts);
        posts.retain(|seat, (man, until)| {
            let Some(b) = v.b.iter().find(|b| b.id() == *seat) else { return false };
            b.garrison().iter().any(|g| g.id == *man)
                || now < *until && v.w.unit(*man).is_some_and(|u| u.mine && u.alive())
        });
        if self.due("watch", now, 3) && !v.men.is_empty() {
            self.sentry.shut.retain(|_, t| now < *t);
            let capital = self.court.seat;
            let mut open = Vec::new();
            for b in v.b.iter().filter(|b| court::seat(b)) {
                if posts.contains_key(&b.id()) {
                    continue;
                }
                // Somebody is in there already: he has the post.
                if let Some(g) = b.garrison().iter().find(|g| guard(g.kind)) {
                    posts.insert(b.id(), (g.id, now));
                    continue;
                }
                if b.garrison().len() >= usize::from(b.garrison_capacity())
                    || self.sentry.shut.contains_key(&b.id())
                {
                    continue;
                }
                let at = b.center();
                let hurt = u32::from(b.state.hp) * 100 < u32::from(b.state.max_hp) * 62;
                let close = v.foes.iter().any(|e| self.armed(v, e) && near(e.tile(), at, 26));
                let royal = capital.is_some_and(|c| near(c, at, 5));
                open.push((!(hurt || close), !hurt, !royal, b.id(), at));
            }
            open.sort_unstable();
            // In peace a post is filled only from a guard that does not miss him.
            let spare = v.men.len() / 4;
            let mut calm = posts.len();
            for (peace, _, _, seat, at) in open {
                if peace {
                    if calm >= spare {
                        continue;
                    }
                    calm += 1;
                }
                let reach = if peace { 45 } else { 24 };
                let man = v
                    .men
                    .iter()
                    .filter(|u| {
                        let t = self.of(u.kind());
                        !t.siege && !t.rider && guard(u.kind()) && !super::battery::bolt(u.kind())
                            && near(u.tile(), at, reach)
                            && !posts.values().any(|p| p.0 == u.id())
                            && (!peace || !self.war.marches(u.id()) || near(u.tile(), at, 14))
                    })
                    .min_by_key(|u| {
                        // The wounded heal in there.
                        let hp = (u.health() * 100.0) as i64;
                        // A town just taken has nobody but the host that took it.
                        (self.war.marches(u.id()), distance_squared(u.tile(), at) + hp * 2, u.id())
                    })
                    .map(Unit::id);
                let Some(man) = man else { continue };
                let wait = if peace { 45 } else { 24 };
                posts.insert(seat, (man, now + wait));
                self.sentry.shut.insert(seat, now + wait + 20);
                self.send(o, Order::Garrison { unit: man, building: seat }, "watch", NONE, 0);
            }
        }
        v.men.retain(|u| !posts.values().any(|p| p.0 == u.id()));
        self.sentry.posts = posts;
    }
}
