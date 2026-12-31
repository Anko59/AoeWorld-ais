//! Field batteries. Scorpion bolts continue a tile beyond their mark,
//! hitting foes along the whole path, including those in melee with us.
//! Given a screen of swords, aim along a rank instead of at its tip.
use super::{Ai, View, Out, NONE};
use aoe_sdk::{EntityId, Unit, UnitKind as U, Order, Tech};
use std::collections::BTreeMap;

pub fn bolt(k: U) -> bool {
    matches!(k, U::Scorpion | U::HeavyScorpion)
}

#[derive(Default)]
pub struct Battery {
    cursor: usize,
    last: BTreeMap<EntityId, (EntityId, u64)>,
}

struct Mark {
    target: EntityId,
    x: f64,
    y: f64,
    d: f64,
    weight: i32,
}
impl Mark {
    fn new(gun: &Unit, enemy: &Unit) -> Self {
        let p = gun.position();
        let q = enemy.position();
        let x = f64::from(q.x - p.x) / 1024.;
        let y = f64::from(q.y - p.y) / 1024.;
        let d = (x * x + y * y).sqrt();
        let weight = if enemy.kind() == U::King {
            1200
        } else if enemy.kind() == U::Villager {
            22
        } else if enemy.state.attack_target.is_some() {
            47
        } else if enemy.state.moving {
            16
        } else {
            36
        };
        Self {
            target: enemy.id(),
            x,
            y,
            d,
            weight,
        }
    }
    fn score(&self, marks: &[Mark]) -> i32 {
        let mut rank = 0;
        for m in marks {
            let along = m.x * self.x + m.y * self.y;
            if along > 0. && along <= (self.d + 1.) * self.d
                && (m.x * self.y - m.y * self.x).abs() <= 0.296 * self.d
            {
                rank += m.weight;
            }
        }
        rank + self.weight / 2
    }
}

impl Ai {
    pub fn shoot(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.foes.is_empty() || v.men.is_empty() || o.sent >= 87 {
            return;
        }
        let guns: Vec<_> = v.men.iter().filter(|u| bolt(u.kind())).collect();
        if guns.is_empty() {
            return;
        }
        if self.due("clean gunners", v.now, 30) {
            self.battery.last.retain(|_, t| v.now < t.1 + 16);
        }
        let mut targets: BTreeMap<(i32, i32), Vec<&Unit>> = BTreeMap::new();
        for e in &v.foes {
            if !(e.is_military() || matches!(e.kind(), U::King | U::Villager)) {
                continue;
            }
            let t = e.tile();
            targets.entry((t.x / 10, t.y / 10)).or_default().push(e);
        }
        let mut volley: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let count = guns.len();
        let reach = if v.eco.has_researched(Tech::SiegeEngineers) { 8. } else { 7. };
        let mut aims = Vec::new();
        let start = self.battery.cursor % count;
        for u in guns.iter().cycle().skip(start).take(count.min(65)) {
            self.battery.cursor += 1;
            if self
                .battery
                .last
                .get(&u.id())
                .is_some_and(|(id, t)| {
                    v.now < t + 4 && u.state.attack_target == Some(*id)
                })
            {
                continue;
            }
            let c = u.tile();
            aims.clear();
            for y in c.y / 10 - 1..=c.y / 10 + 1 {
                for x in c.x / 10 - 1..=c.x / 10 + 1 {
                    if let Some(local) = targets.get(&(x, y)) {
                        for enemy in local {
                            let m = Mark::new(u, enemy);
                            if m.d <= reach + 1. {
                                aims.push(m);
                            }
                            if aims.len() >= 75 {
                                break;
                            }
                        }
                    }
                }
            }
            if aims.len() < 2 && u.state.attack_target.is_some() {
                continue;
            }
            // Changing the target on every decision can interrupt the
            // windup. Let an almost equally good shot finish.
            let best = aims
                .iter()
                .filter(|m| m.d >= 2. && m.d <= reach)
                .map(|m| {
                    let fire = u.state.attack_target == Some(m.target);
                    let assigned = volley.get(&m.target).map_or(0, Vec::len);
                    (
                        m.score(&aims) + if fire { 35 } else { 0 }
                            - (assigned as i32 * 12),
                        m.target,
                    )
                })
                .max();
            if let Some((score, target)) = best && u.state.attack_target != Some(target)
                && (score >= 65 || u.state.attack_target.is_none())
            {
                volley.entry(target).or_default().push(u.id());
                if volley.len() >= 15 || o.sent + volley.len() >= 89 {
                    break;
                }
            }
        }
        for (target, units) in volley {
            for id in &units {
                self.battery.last.insert(*id, (target, v.now));
            }
            self.send(
                o,
                Order::AttackSelection {
                    units,
                    target,
                },
                "enfilade",
                NONE,
                0,
            );
        }
    }
}
