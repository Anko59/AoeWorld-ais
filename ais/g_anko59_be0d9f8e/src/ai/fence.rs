//! Closed circles. A Town Center with people inside kills a man every second or two, and half of all
//! soldiers in this war died that way: one by one, newly trained, sent against raiders who stood
//! under their own arrows, ten tiles from our gate. So the reach of every enemy town and castle is
//! closed ground. Nobody is sent into it and nobody stays, until enough men stand before it to
//! take the place in one blow; then it is open to all of them together.
use super::{Ai, NONE, Out, View, bows::spot};
use aoe_sdk::{BuildingKind as B, EntityId, Formation, Order, TileCoord};
use std::collections::BTreeMap;

type P = (f64, f64);

struct Circle {
    id: EntityId,
    at: P,
    reach: f64,
    open: bool,
    gates: Vec<TileCoord>,
}

#[derive(Default)]
pub struct Fence {
    circles: Vec<Circle>,
    men: BTreeMap<EntityId, P>,
    foes: BTreeMap<EntityId, P>,
    /// Assaults that are under way.
    open: BTreeMap<EntityId, u64>,
    told: BTreeMap<EntityId, u64>,
    pub tally: [u32; 4],
}

fn off(a: P, b: P) -> f64 {
    ((a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1)).sqrt()
}

fn point(t: TileCoord) -> P {
    (f64::from(t.x) + 0.5, f64::from(t.y) + 0.5)
}

impl Fence {
    fn closed(&self, at: P) -> Option<&Circle> {
        self.circles
            .iter()
            .filter(|c| !c.open && off(c.at, at) < c.reach)
            .min_by(|a, b| off(a.at, at).total_cmp(&off(b.at, at)))
    }

    fn gate(&self, c: &Circle, from: P) -> Option<TileCoord> {
        c.gates.iter().copied().min_by(|a, b| off(point(*a), from).total_cmp(&off(point(*b), from)))
    }

    fn middle(&self, units: &[EntityId]) -> Option<P> {
        let spots: Vec<P> = units.iter().filter_map(|u| self.men.get(u).copied()).collect();
        let n = spots.len() as f64;
        (n > 0.0).then(|| {
            (spots.iter().map(|p| p.0).sum::<f64>() / n, spots.iter().map(|p| p.1).sum::<f64>() / n)
        })
    }

    /// Whether the arrows of an enemy town reach a place at all: no ground for bows, even while the
    /// swords storm it, for an arrow does nothing to a wall.
    pub fn reached(&self, at: P) -> bool {
        self.circles.iter().any(|c| off(c.at, at) < c.reach + 0.3)
    }

    /// Whether a place lies under arrows that we do not challenge now.
    pub fn shut(&self, at: TileCoord) -> bool {
        self.closed(point(at)).is_some()
    }

    pub fn outside(&self, at: TileCoord) -> TileCoord {
        self.closed(point(at)).and_then(|c| self.gate(c, point(at))).unwrap_or(at)
    }
}

impl Ai {
    /// Which circles are closed now, once for each ordinary decision.
    pub(super) fn raise_fence(&mut self, v: &View<'_>) {
        let now = v.now;
        self.fence.men = v.men.iter().map(|u| (u.id(), spot(u))).collect();
        self.fence.foes = v.foes.iter().map(|u| (u.id(), spot(u))).collect();
        self.fence.open.retain(|_, until| *until > now);
        self.fence.told.retain(|_, until| *until > now);
        let forts: Vec<(EntityId, B, TileCoord, bool)> = self
            .known
            .iter()
            .filter(|(_, k)| matches!(k.kind, B::TownCenter | B::Castle))
            .map(|(id, k)| (*id, k.kind, k.at(), k.weak))
            .collect();
        let mut circles = Vec::new();
        for (id, kind, tile, weak) in forts {
            let at = point(tile);
            if !v.towns.iter().any(|t| off(point(*t), at) < 34.0)
                && !self.fence.men.values().any(|p| off(*p, at) < 30.0)
            {
                continue;
            }
            let castle = kind == B::Castle;
            let reach = if castle { 12.5 } else { 10.0 } + if now > 2700 { 0.8 } else { 0.0 };
            let there: Vec<&aoe_sdk::Unit> =
                v.men.iter().filter(|u| off(spot(u), at) < reach + 9.0).collect();
            let engines = there.iter().filter(|u| self.of(u.kind()).siege).count();
            let ours = self.worth(
                there.iter().copied().filter(|u| !self.of(u.kind()).siege && !self.bow(u.kind())),
            );
            let theirs = self.worth(
                v.foes.iter().filter(|e| self.armed(v, e) && off(spot(e), at) < reach + 5.0),
            );
            let health = v.w.building(id).filter(|b| b.visible).map_or(
                if weak { 0.5 } else { 1.0 },
                |b| f64::from(b.state.hp) / f64::from(b.state.max_hp.max(1)),
            );
            let left = ((health - 0.5) * 2.0).clamp(0.0, 1.0);
            let blow = if castle { 26.0 + 34.0 * left } else { 9.0 + 19.0 * left };
            let need = blow * if engines >= 2 { 0.7 } else { 1.0 } + theirs * 1.15;
            let running = self.fence.open.contains_key(&id);
            let open = ours >= if running { need * 0.5 } else { need };
            if open {
                if !running {
                    self.fence.tally[0] += 1;
                }
                self.fence.open.insert(id, now + 8);
            } else {
                self.fence.open.remove(&id);
            }
            circles.push(Circle { id, at, reach, open, gates: Vec::new() });
        }
        // The places before a closed circle where men can stand, none of them in another one.
        let rims: Vec<(P, f64)> =
            circles.iter().filter(|c| !c.open).map(|c| (c.at, c.reach)).collect();
        let (w, h) = v.w.map_size();
        for c in &mut circles {
            for k in 0..20 {
                let a = f64::from(k) * std::f64::consts::TAU / 20.0;
                for more in [3.0, 5.0] {
                    let p = (c.at.0 + a.cos() * (c.reach + more), c.at.1 + a.sin() * (c.reach + more));
                    let t = TileCoord::new(p.0.floor() as i32, p.1.floor() as i32);
                    if t.x > 1
                        && t.y > 1
                        && t.x < w - 2
                        && t.y < h - 2
                        && v.w.passable(t) == Some(true)
                        && !rims.iter().any(|r| off(r.0, p) < r.1 + 0.5)
                        && !v.b.iter().any(|b| b.footprint().contains(t))
                    {
                        c.gates.push(t);
                        break;
                    }
                }
            }
        }
        self.fence.circles = circles;
    }

    /// An order that would lead men under closed arrows brings them before the circle instead.
    pub(super) fn halt_before(&mut self, order: Order) -> Option<Order> {
        if self.fence.circles.iter().all(|c| c.open) {
            return Some(order);
        }
        let (units, goal) = match &order {
            Order::FormationMove { units, to, .. } => (units.clone(), Some(point(*to))),
            Order::AttackSelection { units, target } => {
                let place = self.fence.foes.get(target).copied();
                (units.clone(), place.or_else(|| {
                    self.fence.circles.iter().find(|c| c.id == *target).map(|c| c.at)
                }))
            }
            Order::Move { unit, to } => (vec![*unit], Some(point(*to))),
            _ => return Some(order),
        };
        let Some(goal) = goal else { return Some(order) };
        let Some(from) = self.fence.middle(&units) else { return Some(order) };
        let Some(circle) = self.fence.closed(goal) else { return Some(order) };
        let Some(gate) = self.fence.gate(circle, from) else { return Some(order) };
        self.fence.tally[1] += 1;
        if off(point(gate), from) < 4.0 {
            return None;
        }
        Some(Order::FormationMove {
            units,
            formation: Formation::Box,
            to: gate,
            queued: false,
            attack_move: true,
        })
    }

    /// Whoever stands under closed arrows leaves.
    pub(super) fn evacuate(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let now = v.now;
        let mut parties: BTreeMap<TileCoord, Vec<EntityId>> = BTreeMap::new();
        for u in &v.men {
            let at = spot(u);
            if self.fence.told.contains_key(&u.id()) {
                continue;
            }
            let under = self.fence.closed(at).or_else(|| {
                let bow = self.bow(u.kind());
                self.fence.circles.iter().find(|c| bow && off(c.at, at) < c.reach)
            });
            let Some(c) = under else { continue };
            // Out by the shortest way, but rather towards our own land.
            let home = point(v.hold(u.tile()));
            let gate = c.gates.iter().copied().min_by(|a, b| {
                let cost = |g: &TileCoord| off(point(*g), at) + 0.25 * off(point(*g), home);
                cost(a).total_cmp(&cost(b))
            });
            if let Some(gate) = gate {
                parties.entry(gate).or_default().push(u.id());
            }
        }
        for (gate, units) in parties {
            self.fence.tally[2] += units.len() as u32;
            for id in &units {
                self.fence.told.insert(*id, now + 6);
                self.bows.hiding.insert(*id, self.looked + 25);
            }
            let order = Order::FormationMove {
                units,
                formation: Formation::Box,
                to: gate,
                queued: false,
                attack_move: false,
            };
            self.send(o, order, "evacuate", NONE, 0);
        }
    }
}
