//! The labour office: no Villager stands idle. Every idle hand gets the job the stock lacks most,
//! at a tree, mine, bush or empty field that somebody can really reach. When the drop-offs have
//! nothing left, the nearest untouched forest or vein on the whole known map gets a camp.
use super::{Ai, Ask, Turn, around, gap, near};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, ResourceKind as R, TileCoord, Unit, UnitTask,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const KINDS: [R; 4] = [R::Food, R::Wood, R::Gold, R::Stone];

struct Slot {
    node: u64,
    tile: TileCoord,
    haul: i32,
    room: usize,
}

/// What the office remembers between its sessions.
#[derive(Default)]
pub struct Labor {
    /// Refusals per node: a tree that was felled out of sight is refused for ever.
    pub strikes: BTreeMap<u64, u8>,
    /// The nearest good place beyond the camps, per kind: refreshed now and then.
    frontier: [Option<TileCoord>; 4],
    surveyed: [u64; 4],
}

impl Ai {
    pub(super) fn employ(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let now = turn.now;
        for v in villagers {
            if v.idle() {
                self.idle_since.entry(v.id()).or_insert(now);
            } else {
                self.idle_since.remove(&v.id());
            }
        }
        if turn.world.seconds() < 20 || !self.due("employ", now, 2 * turn.hz) {
            return;
        }
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let patience = if seated { 6 * turn.hz } else { turn.hz };

        // A field has ONE farmer. Proximity is not enough: one food gatherer beside six fields
        // used to make all six look staffed while the other hands hunted or cut wood. Put idle
        // hands and food gatherers (not woodcutters) onto fields that really have no farmer.
        let stock = turn.world.economy().map(|e| e.stockpile()).unwrap_or(turn.bank);
        let empty: Vec<(EntityId, TileCoord)> = if self.due("staff fields", now, 6 * turn.hz) {
            buildings
                .iter()
                .filter(|b| b.kind() == B::Farm && b.complete() && !self.bad_target(b.id()))
                .map(|b| (b.id(), b.center()))
                .filter(|(_, at)| {
                    !villagers.iter().any(|v| {
                        v.state.task == UnitTask::Farming && near(v.tile(), *at, 2)
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        if !empty.is_empty() {
            let hands: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && !matches!(v.state.task, UnitTask::Farming | UnitTask::Building | UnitTask::Seeding)
                        && (v.idle()
                            || v.state.gathering == Some(R::Food)
                            || (stock.food < 150 && matches!(v.state.gathering, Some(R::Gold | R::Stone))))
                })
                .collect();
            let mut choices: Vec<(i64, usize, usize)> = hands
                .iter()
                .enumerate()
                .filter_map(|(hi, v)| {
                    empty
                        .iter()
                        .enumerate()
                        .min_by_key(|(fi, (_, at))| {
                            (distance_squared(v.tile(), *at), empty[*fi].0)
                        })
                        .map(|(fi, _)| (distance_squared(v.tile(), empty[fi].1), fi, hi))
                })
                .collect();
            choices.sort_unstable();
            let mut used_fields = BTreeSet::new();
            let mut used_hands = BTreeSet::new();
            for (_, fi, hi) in choices.into_iter().take(24) {
                if !used_fields.insert(fi) || !used_hands.insert(hi) {
                    continue;
                }
                let (farm, _) = empty[fi];
                let v = hands[hi];
                self.bad_targets.insert(farm, now + 20 * turn.hz);
                busy.insert(v.id());
                self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Animal(farm));
                if used_fields.len() >= 12 {
                    break;
                }
            }
        }

        let idle: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.idle()
                    && !busy.contains(&v.id())
                    && self.idle_since.get(&v.id()).is_some_and(|t| now >= t + patience)
            })
            .take(40)
            .collect();
        if idle.is_empty() {
            return;
        }
        let world = turn.world;
        // Who works at what.
        let mut hands = [0_usize; 4];
        for v in villagers {
            if let Some(at) = v.state.gathering.and_then(|k| KINDS.iter().position(|x| *x == k)) {
                if !v.idle() {
                    hands[at] += 1;
                }
            }
        }
        let n = villagers.len().max(1);
        let s = turn.world.economy().map(|e| e.stockpile()).unwrap_or(turn.bank);
        // A store that runs over wants no hands, an empty one many.
        let pull = |have: u32, base: f64| {
            if have < 150 {
                base * 1.5
            } else if have > 2500 {
                base * 0.3
            } else if have > 1000 {
                base * 0.6
            } else {
                base
            }
        };
        let mut share = [
            pull(s.food, 0.45),
            pull(s.wood, 0.34),
            // Gold that nobody spends wants no more miners.
            if s.gold > 600 && s.wood < 200 { 0.02 } else { pull(s.gold, 0.21) },
            if s.stone < 500 && n > 30 { 0.05 } else { 0.0 },
        ];
        let whole: f64 = share.iter().sum();
        for part in &mut share {
            *part = *part / whole.max(0.01) * n as f64;
        }
        // Fields without a farmer.
        let mut fields: Vec<(EntityId, TileCoord)> = buildings
            .iter()
            .filter(|b| b.kind() == B::Farm && b.complete() && !self.bad_target(b.id()))
            .map(|b| (b.id(), b.center()))
            .filter(|(_, at)| {
                !villagers.iter().any(|v| {
                    !v.idle()
                        && v.state.gathering == Some(R::Food)
                        && v.state.hunt_target.is_none()
                        && near(v.tile(), *at, 6)
                })
            })
            .collect();
        // Room at the drop-offs.
        let mut slots: [Vec<Slot>; 4] = Default::default();
        let mut seen_nodes = BTreeSet::new();
        let working: Vec<(R, TileCoord)> = villagers
            .iter()
            .filter(|v| !v.idle())
            .filter_map(|v| v.state.gathering.map(|k| (k, v.tile())))
            .collect();
        let enemy: Vec<TileCoord> =
            self.known.values().filter(|k| !k.kind.is_wall()).map(super::Known::center).collect();
        for depot in buildings.iter().filter(|b| {
            b.complete()
                && matches!(b.kind(), B::TownCenter | B::Mill | B::LumberCamp | B::MiningCamp)
        }) {
            let at = depot.center();
            let kinds: &[(usize, R, usize)] = match depot.kind() {
                B::LumberCamp => &[(1, R::Wood, 2)],
                B::MiningCamp => &[(2, R::Gold, 4), (3, R::Stone, 4)],
                B::Mill => &[(0, R::Food, 3)],
                _ => &[(0, R::Food, 3), (1, R::Wood, 2), (2, R::Gold, 4), (3, R::Stone, 4)],
            };
            for &(i, kind, room) in kinds {
                let mut nodes = world.resources_in(Some(kind), around(at, 8));
                nodes.retain(|r| {
                    !self.bad_nodes.contains_key(&r.id)
                        && !world.known_water(r.tile)
                        && seen_nodes.insert(r.id)
                });
                nodes.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
                let mut taken = 0;
                for r in nodes {
                    let crowd =
                        working.iter().filter(|(k, t)| *k == kind && near(*t, r.tile, 1)).count();
                    if crowd >= room || !approach(turn, home, r.tile) {
                        continue;
                    }
                    let haul = gap(at, r.tile) as i32;
                    slots[i].push(Slot { node: r.id, tile: r.tile, haul, room: room - crowd });
                    taken += 1;
                    if taken >= 12 {
                        break;
                    }
                }
            }
        }
        let mut orders = 0;
        for v in idle {
            if orders >= 24 {
                break;
            }
            let from = v.tile();
            let mut order: Vec<usize> = (0..4).filter(|i| share[*i] > 0.0).collect();
            order.sort_by(|a, b| {
                let lack = |i: usize| (share[i] - hands[i] as f64) / share[i];
                lack(*b).total_cmp(&lack(*a))
            });
            let mut done = false;
            for i in order {
                if i == 0 {
                    let best = fields
                        .iter()
                        .enumerate()
                        .filter(|(_, (_, at))| near(*at, from, 60))
                        .min_by_key(|(_, (id, at))| (distance_squared(*at, from), *id))
                        .map(|(j, _)| j);
                    if let Some(j) = best {
                        let (farm, _) = fields.swap_remove(j);
                        self.bad_targets.insert(farm, now + 20 * turn.hz);
                        self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Animal(farm));
                        done = true;
                    }
                }
                if !done {
                    let best = slots[i]
                        .iter()
                        .enumerate()
                        .filter(|(_, slot)| near(slot.tile, from, 90))
                        .min_by_key(|(_, slot)| {
                            (gap(slot.tile, from) as i32 + 4 * slot.haul, slot.node)
                        })
                        .map(|(j, _)| j);
                    if let Some(j) = best {
                        let node = slots[i][j].node;
                        slots[i][j].room -= 1;
                        if slots[i][j].room == 0 {
                            slots[i].swap_remove(j);
                        }
                        self.send(turn, Order::Gather { unit: v.id(), resource: node }, Ask::Node(node));
                        done = true;
                    }
                }
                if done {
                    hands[i] += 1;
                    busy.insert(v.id());
                    orders += 1;
                    break;
                }
                // Nothing at any drop-off: go and found one.
                if i > 0 && self.pioneer(turn, i, home, &enemy, v, villagers, buildings, busy) {
                    hands[i] += 1;
                    orders += 1;
                    done = true;
                    break;
                }
            }
            let _ = done;
        }
    }

    /// Send a hand to the best untouched place of this kind and put a camp there.
    #[allow(clippy::too_many_arguments)]
    fn pioneer(
        &mut self,
        turn: &mut Turn<'_>,
        i: usize,
        home: TileCoord,
        enemy: &[TileCoord],
        v: &Unit,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        let world = turn.world;
        let kind = KINDS[i];
        let stale = self.labor.frontier[i].is_none_or(|t| {
            world.resources_in(Some(kind), around(t, 1)).iter().all(|r| self.bad_nodes.contains_key(&r.id))
        });
        if turn.now >= self.labor.surveyed[i] + if stale { 8 } else { 40 } * turn.hz {
            self.labor.surveyed[i] = turn.now;
            let towns: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.kind() == B::TownCenter)
                .map(Building::center)
                .collect();
            let mut spots: Vec<(i64, u64, TileCoord)> = world
                .resources(Some(kind))
                .into_iter()
                .filter(|r| !self.bad_nodes.contains_key(&r.id) && !world.known_water(r.tile))
                .filter(|r| !enemy.iter().any(|e| near(*e, r.tile, 22)))
                .map(|r| {
                    let d = towns.iter().map(|t| distance_squared(*t, r.tile)).min();
                    (d.unwrap_or_else(|| distance_squared(home, r.tile)), r.id, r.tile)
                })
                .collect();
            spots.sort_unstable();
            self.labor.frontier[i] = spots
                .into_iter()
                .step_by(3)
                .take(60)
                .map(|(_, _, t)| t)
                .find(|t| {
                    !self.worker_losses.iter().any(|(_, at)| near(*at, *t, 12))
                        && approach(turn, home, *t)
                });
        }
        let Some(at) = self.labor.frontier[i] else { return false };
        let mut nodes = world.resources_in(Some(kind), around(at, 4));
        nodes.retain(|r| !self.bad_nodes.contains_key(&r.id));
        let Some(node) = nodes.iter().min_by_key(|r| (distance_squared(r.tile, v.tile()), r.id))
        else {
            self.labor.frontier[i] = None;
            return false;
        };
        let camp = match kind {
            R::Wood => B::LumberCamp,
            _ => B::MiningCamp,
        };
        let served = buildings.iter().any(|b| {
            (b.kind() == camp || b.kind() == B::TownCenter) && near(b.center(), at, 9)
        });
        if !served && turn.bank.wood >= turn.building_cost(camp).wood {
            busy.insert(v.id());
            if self.build(turn, camp, at, 5, 3, villagers, busy) {
                return true;
            }
        }
        busy.insert(v.id());
        let order = Order::Gather { unit: v.id(), resource: node.id };
        self.send(turn, order, Ask::Node(node.id));
        true
    }
}

/// Whether somebody from home can stand somewhere beside this place.
fn approach(turn: &Turn<'_>, home: TileCoord, at: TileCoord) -> bool {
    const SIDES: [(i32, i32); 8] =
        [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)];
    !turn.world.land_known(home)
        || (1..=2).any(|d| {
            SIDES.iter().any(|(x, y)| {
                turn.world.land_reachable(home, TileCoord::new(at.x + x * d, at.y + y * d))
            })
        })
}

/// Idle tasks are those a Villager does not come out of by himself.
#[allow(dead_code)]
pub fn working(v: &Unit) -> bool {
    !v.idle() && !matches!(v.state.task, UnitTask::Idle)
}
