//! Watch moving Kings and recently captured towns. The army can be
//! days away from the border when a third party captures a domain.
//! A small force already there can take it with the very next blow.
use super::{Ai, NONE, Out, View, court, near};
use aoe_sdk::{EntityId, Order, PlayerId, TileCoord, UnitKind, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Watch {
    seen: BTreeMap<PlayerId, (TileCoord, u64)>,
    seats: BTreeMap<PlayerId, (EntityId, u64)>,
    // For a short time after we lose a seat commit more nearby troops.
    lost: BTreeMap<EntityId, u64>,
    next: BTreeMap<EntityId, u64>,
    // Previous health, last attack, damage in the recent burst.
    health: BTreeMap<EntityId, (u16, u64, u32)>,
    pub alarm: Option<(TileCoord, f64)>,
}

impl Watch {
    pub fn damage(&mut self, v: &View<'_>, court: Option<TileCoord>) {
        self.alarm = None;
        let mut priority = 0.0;
        for b in v.b.iter().filter(|b| court::seat(b)) {
            let at = b.center();
            let hp = b.state.hp;
            let (last, when, damage) = self.health.entry(b.id()).or_insert((hp, 0, 0));
            if v.now > *when + 8 {
                *damage = 0;
            }
            if hp < *last {
                *damage = (*damage * 3 / 5 + u32::from(*last - hp)).min(8000);
                *when = v.now;
            }
            *last = hp;
            if *when == 0 || v.now > *when + 16 {
                continue;
            }
            let royal = court.is_some_and(|p| near(p, at, 3));
            let force = (4.0 + f64::from(*damage) / 8.0).min(70.);
            let weight = if royal { 100.0 } else { 0.0 }
                + force / (1.0 + (v.now - *when) as f64 / 4.0);
            if weight > priority {
                self.alarm = Some((at, force));
                priority = weight;
            }
        }
        // A recapture resets the health baseline.
        self.health.retain(|id, _| v.w.building(*id).is_some_and(|b| b.mine));
    }

    pub fn likely(&self, player: PlayerId, id: EntityId) -> bool {
        self.seats.get(&player).is_some_and(|s| s.0 == id)
    }

    pub fn loss(&mut self, town: EntityId, now: u64) {
        self.lost.insert(town, now + 65);
    }
}

impl Ai {
    /// Buy the current report when facing a large, scattered kingdom.
    /// The cost depends on all wars, so a busy border may rule it out.
    pub fn scout_crowns(&mut self, v:&View<'_>, o:&mut Out<'_>) {
        use aoe_sdk::{Tech,BuildingKind as B};
        if v.men.len()<80 || v.done(B::Castle)==0 || v.studying(Tech::Spies)
            || !self.due("spy price",v.now,16) {return;}
        let intel=&v.eco.state.spies;
        if intel.gold==0 || !intel.kings.is_empty() || o.bank.gold<intel.gold.saturating_add(460) {
            return;
        }
        let hunted=self.war.victims();
        if intel.targets.iter().any(|p|hunted.contains(p) && !self.watch.seats.contains_key(p))
            && let Some((0,building))=v.desks[B::Castle as usize] {
            o.bank.gold-=intel.gold;
            o.busy.insert(building);
            self.send(o,Order::Research{building,tech:Tech::Spies},"locate",super::TECH,Tech::Spies as u64);
            self.put_off("spy price",v.now+210);
        }
    }

    // When a King vanishes on a visible tile next to a seat, make
    // this the new priority until another sighting or a change of flag.
    pub fn track(&mut self, v: &View<'_>) {
        let w = &mut self.watch;
        for &(player,p,confidence) in &v.eco.state.spies.kings {
            if confidence<75 {continue;}
            if let Some((&id,_))=self.known.iter().find(|(_,k)|k.owner==player &&
                matches!(k.kind,aoe_sdk::BuildingKind::TownCenter|aoe_sdk::BuildingKind::Castle)
                && k.area.contains(p)) {
                w.seats.insert(player,(id,v.now));
            } else {
                w.seats.remove(&player);
                w.seen.insert(player,(p,v.now));
            }
        }
        for u in &v.foes {
            if u.kind() == UnitKind::King {
                w.seen.insert(u.owner(), (u.tile(), v.now));
                w.seats.remove(&u.owner());
            }
        }
        w.seats
            .retain(|p, (id, t)| {
                v.now < *t + 700 && self.known.get(id).is_some_and(|k| k.owner == *p)
            });
        w.seen
            .retain(|&p, &mut (at, last)| {
                if last == v.now {
                    return true;
                }
                if v.now <= last + 8
                    && v.w.visibility(at) == aoe_sdk::Visibility::Visible
                    && let Some(b) = v
                        .w
                        .enemy_buildings()
                        .filter(|b| b.owner() == p && b.visible && court::seat(b))
                        .min_by_key(|b| (distance_squared(at, b.center()), b.id()))
                    && near(at, b.center(), 7)
                {
                    w.seats.insert(p, (b.id(), last));
                    return false;
                }
                v.now <= last + 6
            });
    }

    pub fn claim(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.now < 780 || o.sent >= 89 {
            return;
        }
        self.watch.lost.retain(|_, t| v.now < *t);
        self.watch.next.retain(|_, t| v.now < *t);
        let mut targets = Vec::new();
        for b in v.w.enemy_buildings().filter(|b| b.visible && court::seat(b)) {
            let hp = u32::from(b.state.hp) * 100 / u32::from(b.state.max_hp.max(1));
            let retake = self.watch.lost.contains_key(&b.id());
            if hp > 56 || self.watch.next.contains_key(&b.id()) {
                continue;
            }
            targets.push((!retake, hp, b.id(), b.center()));
        }
        targets.sort_unstable();
        let mut used = BTreeSet::new();
        for (away, hp, target, at) in targets.into_iter().take(6) {
            let mut candidates = Vec::new();
            for u in &v.men {
                if used.contains(&u.id()) || !near(u.tile(), at, 25) {
                    continue;
                }
                let t = self.of(u.kind());
                let d = super::gap(u.tile(), at) as i32;
                // Keep troops already at another seat on that job.
                let current = u.state.attack_target;
                if current != Some(target)
                    && current
                        .and_then(|id| self.known.get(&id))
                        .is_some_and(|k| {
                            matches!(
                                k.kind, aoe_sdk::BuildingKind::TownCenter |
                                aoe_sdk::BuildingKind::Castle
                            )
                        })
                {
                    continue;
                }
                let eta = if t.ranged { d - 6 } else if t.rider { d * 2 / 3 } else { d };
                if eta <= if away { 13 } else { 18 } {
                    candidates.push((current != Some(target), eta, u.id()));
                }
            }
            if hp <= 50 {
                for u in v
                    .v
                    .iter()
                    .filter(|u| near(u.tile(), at, 7) && !o.busy.contains(&u.id()))
                {
                    let d = super::gap(u.tile(), at) as i32;
                    candidates
                        .push((u.state.attack_target != Some(target), d + 6, u.id()));
                }
            }
            let quota = if !away { 7 } else if hp > 50 { 8 } else { 3 };
            if away && hp > 50 && candidates.len() < 4 {
                continue;
            }
            candidates.sort_unstable();
            let mut units = Vec::new();
            for (fresh, _, id) in candidates.into_iter().take(quota) {
                used.insert(id);
                if fresh {
                    units.push(id);
                }
            }
            if units.is_empty() {
                continue;
            }
            self.watch.next.insert(target, v.now + 6);
            self.send(
                o,
                Order::AttackSelection {
                    units,
                    target,
                },
                "claim",
                NONE,
                0,
            );
        }
    }
}
