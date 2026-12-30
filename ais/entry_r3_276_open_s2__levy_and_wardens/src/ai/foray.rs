//! Forays. In a recorded game of twenty the realm that later ate three others began at minute 35
//! with nineteen swordsmen and five spears: a third realm had just killed its neighbour's army.
//! An empty Town Center shoots no arrows, and twenty Long Swordsmen cut one down in a minute, so
//! what a first conquest needs is not rams but news. One man rides round the Town Centers of the
//! neighbours and counts who stands there; when a fresh look shows a seat that is nearly bare, the
//! men at hand go at once.
use super::{Ai, FOE, GOAL, NONE, Out, View, gap, key, near, toward};
use aoe_sdk::{BuildingKind as B, EntityId, Order, PlayerId, Tech, TileCoord, Unit};
use std::collections::BTreeMap;

/// How far from our nearest town a seat may lie.
const REACH: f64 = 135.0;
/// Seconds a look stays true.
const FRESH: u64 = 100;

#[derive(Default)]
pub struct Foray {
    /// What stood round each seat when it was looked at last: when, and its worth.
    looks: BTreeMap<EntityId, (u64, f64)>,
    pub agent: Option<EntityId>,
    /// The seat the agent rides to, until when, and since when the view rests on him there.
    goal: Option<(EntityId, u64)>,
    rested: u64,
    pub focus: Option<TileCoord>,
    pub seen: u32,
    pub sent: u32,
    lost: u32,
}

impl Ai {
    /// Rides from seat to seat. Called before the army is divided up.
    pub fn run_foray(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        self.foray.focus = None;
        // Until minute 27 the first scout watches the camps of others.
        if v.now < 1620 || !v.castle() || v.men.len() > 260 {
            self.foray.agent = None;
            return;
        }
        let alive = |id: &EntityId| v.w.unit(*id).filter(|u| u.mine && u.alive());
        if self.foray.agent.is_some_and(|id| alive(&id).is_none()) {
            self.foray.agent = None;
            self.foray.goal = None;
            self.foray.lost += 1;
            self.ban(NONE, 77, v.now + 75);
        }
        if self.foray.agent.is_none() && !self.banned(NONE, 77) && self.foray.lost < 6 {
            let spy = self.war.spy.filter(|id| alive(id).is_some());
            self.foray.agent = spy.or_else(|| {
                // A rider if there is one; the levy can spare one man in fourteen.
                let calm = v.men.len() >= 14 && self.war.danger() < 1.0;
                v.men
                    .iter()
                    .filter(|u| calm && !self.of(u.kind()).siege && u.health() > 0.8)
                    .filter(|u| near(u.tile(), v.hold(u.tile()), 25))
                    .min_by_key(|u| (!self.of(u.kind()).rider, u.id()))
                    .map(Unit::id)
            });
        }
        let Some(agent) = self.foray.agent.and_then(|id| alive(&id)) else { return };
        let at = agent.tile();
        let seats: Vec<(EntityId, TileCoord)> = self
            .known
            .iter()
            .filter(|(id, k)| {
                k.kind == B::TownCenter
                    && gap(k.at(), v.hold(k.at())) < REACH
                    && !self.banned(FOE, u64::from(id.0))
            })
            .map(|(id, k)| (*id, k.at()))
            .collect();
        self.foray.looks.retain(|id, l| v.now < l.0 + 900 && seats.iter().any(|s| s.0 == *id));
        // --- There: the view must rest on the place for a moment before the count is true.
        if let Some((id, until)) = self.foray.goal {
            let place = seats.iter().find(|s| s.0 == id).map(|s| s.1);
            match place {
                Some(place) if near(at, place, 17) => {
                    self.foray.focus = Some(place);
                    if self.foray.rested == 0 {
                        self.foray.rested = v.now;
                    } else if v.now >= self.foray.rested + 4 {
                        let owner = self.known.get(&id).map(|k| k.owner);
                        let guard = v.foes.iter().filter(|e| {
                            Some(e.owner()) == owner && e.is_military() && near(e.tile(), place, 28)
                        });
                        let worth = self.worth(guard);
                        self.foray.looks.insert(id, (v.now, worth));
                        self.foray.seen += 1;
                        self.foray.goal = None;
                    }
                }
                Some(_) if v.now < until => {}
                Some(_) => {
                    // Not reached: he looks elsewhere first.
                    self.foray.looks.entry(id).or_insert((v.now.saturating_sub(300), 99.0)).0 =
                        v.now.saturating_sub(300);
                    self.foray.goal = None;
                }
                None => self.foray.goal = None,
            }
        }
        if self.foray.goal.is_none() {
            self.foray.rested = 0;
            let next = seats.iter().min_by_key(|(id, place)| {
                let age = self.foray.looks.get(id).map_or(600, |l| v.now - l.0).min(600) as i64;
                (gap(*place, at) as i64 + gap(*place, v.hold(*place)) as i64 - age, *id)
            });
            let Some((id, place)) = next.copied() else { return };
            let post = self.standable(v, toward(place, at, 14));
            self.foray.goal = Some((id, v.now + 40 + gap(at, post) as u64 * 2));
            self.send(o, Order::Move { unit: agent.id(), to: post }, "agent", GOAL, key(post));
        } else if agent.idle()
            && self.foray.rested == 0
            && self.due("agent", v.now, 8)
            && let Some((id, _)) = self.foray.goal
            && let Some((_, place)) = seats.iter().find(|s| s.0 == id)
        {
            let post = self.standable(v, toward(*place, at, 13));
            self.send(o, Order::Move { unit: agent.id(), to: post }, "agent", GOAL, key(post));
        }
    }

    /// What a realm can put in our way: the men seen lately, or the men its known schools have
    /// sent out, whichever is more. Who is out of sight is not gone.
    pub fn might(&self, owner: PlayerId) -> f64 {
        let schools = self
            .known
            .values()
            .filter(|k| {
                k.owner == owner && matches!(k.kind, B::Barracks | B::Stable | B::ArcheryRange)
            })
            .count();
        self.war.strength_of(owner).max(schools as f64 * 6.5)
    }

    /// A seat worth going for with `force` men of this worth: whose it is.
    pub fn bare_seat(&self, v: &View<'_>, blades: usize, force: f64) -> Option<PlayerId> {
        if blades < 21 || !v.eco.has_researched(Tech::LongSwordsman) {
            return None;
        }
        self.foray
            .looks
            .iter()
            .filter(|(_, l)| v.now < l.0 + FRESH)
            .filter_map(|(id, l)| self.known.get(id).map(|k| (k, l.1)))
            // People under the roof shoot like five men; the rest may be out of sight.
            .filter(|(k, worth)| {
                // Only the feeble. In two studies 34 and 42 swordsmen went for neighbours of their own
                // size and died under the arrows of the town and among fresh recruits, two for one.
                let count = |kind: B| {
                    self.known.values().filter(|x| x.owner == k.owner && x.kind == kind).count()
                };
                let schools = count(B::Barracks) + count(B::Stable) + count(B::ArcheryRange);
                let known = self.might(k.owner).max(*worth);
                force > known * 2.0 + 9.0
                    && schools <= 1
                    && count(B::Castle) == 0
                    && count(B::TownCenter) <= 2.min(v.towns.len())
            })
            .min_by_key(|(k, worth)| {
                (gap(k.at(), v.hold(k.at())) as i64 + (*worth * 3.0) as i64, k.owner)
            })
            .map(|(k, _)| k.owner)
    }
}
