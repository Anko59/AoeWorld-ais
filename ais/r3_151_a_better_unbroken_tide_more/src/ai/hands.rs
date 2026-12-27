//! Who was refused, not only what. One Villager shut in between a Mining Camp, a Blacksmith and a
//! University got 199 refused orders in twenty minutes (s0063-07): he was the nearest hand to
//! everything, and the 71 trees he could not reach were struck off as felled, so the town stopped
//! seeing its forests. Now a refusal is booked on the hand first. Two in a row, and he rests and
//! the trees are cleared of blame; if he is walled in, what shuts him in is pulled down. And
//! nobody is sent to work where the engine itself keeps its Stewards away: within two cells of
//! eight tiles of an armed enemy.
use super::{Ai, Ask, Turn, dangerous};
use aoe_sdk::{
    Building, BuildingKind as B, CommandResult, EntityId, Order, ResourceKind, TileCoord, TileRect,
    Unit, UnitTask, World,
};
use std::collections::{BTreeMap, BTreeSet};

const CELL: i32 = 8;
const REACH: i32 = 14;
const SIDE: i32 = 2 * REACH + 1;

#[derive(Default)]
struct Strikes {
    /// Refusals without an accepted order between them.
    row: u32,
    nodes: Vec<u64>,
    rest: u64,
}

#[derive(Default)]
pub struct Hands {
    asked: BTreeMap<u64, (EntityId, u64)>,
    strikes: BTreeMap<EntityId, Strikes>,
    /// Who was sent to build where: a site is not to blame for a builder who cannot walk.
    sites: BTreeMap<u64, (Vec<EntityId>, TileCoord)>,
    /// Shut in and sent to the tree at his side, and until when that is not tried again.
    felling: BTreeMap<EntityId, u64>,
    peril: BTreeSet<(i32, i32)>,
    /// Gather orders sent, refused, and kept back because they would have been refused.
    pub sent: u32,
    pub refused: u32,
    pub spared: u32,
    pub freed: u32,
}

fn cell(at: TileCoord) -> (i32, i32) {
    (at.x.div_euclid(CELL), at.y.div_euclid(CELL))
}

impl Hands {
    pub fn perilous(&self, at: TileCoord) -> bool {
        self.peril.contains(&cell(at))
    }

    fn rests(&self, id: EntityId, now: u64) -> bool {
        self.strikes.get(&id).is_some_and(|s| s.rest > now)
    }

    /// Everybody who is not to be sent anywhere for now.
    pub fn resting(&self, now: u64) -> Vec<EntityId> {
        self.strikes.iter().filter(|(_, s)| s.rest > now).map(|(id, _)| *id).collect()
    }
}

impl Ai {
    /// Whether this order may go out. Asked for every order.
    pub(super) fn may_gather(&mut self, order: &Order, now: u64) -> bool {
        let Order::Gather { unit, resource } = order else { return true };
        if self.hands.rests(*unit, now) || self.bad_nodes.get(resource).is_some_and(|t| *t > now + 600)
        {
            self.hands.spared += 1;
            return false;
        }
        self.hands.sent += 1;
        true
    }

    pub(super) fn booked(&mut self, sequence: u64, unit: EntityId, node: u64) {
        self.hands.asked.insert(sequence, (unit, node));
    }

    pub(super) fn booked_site(&mut self, sequence: u64, builders: Vec<EntityId>, site: TileCoord) {
        self.hands.sites.insert(sequence, (builders, site));
    }

    /// Refused before, or where the engine lets nobody work.
    pub(super) fn poor_node(&self, id: u64, at: TileCoord) -> bool {
        self.bad_nodes.contains_key(&id) || self.hands.perilous(at)
    }

    pub(super) fn gather_verdict(&mut self, sequence: u64, result: CommandResult, now: u64, hz: u64) {
        if let Some((builders, site)) = self.hands.sites.remove(&sequence) {
            for id in builders {
                if result == CommandResult::Accepted {
                    self.hands.strikes.remove(&id);
                } else if result == CommandResult::RejectedUnreachable {
                    let s = self.hands.strikes.entry(id).or_default();
                    s.row += 1;
                    if s.row >= 2 {
                        s.rest = now + 40 * hz;
                        // Another builder may have the place.
                        self.bad_sites.retain(|(tile, _)| *tile != site);
                    }
                }
            }
            return;
        }
        let Some((unit, node)) = self.hands.asked.remove(&sequence) else { return };
        if result == CommandResult::Accepted {
            self.hands.strikes.remove(&unit);
            self.stumps.remove(&node);
            return;
        }
        self.hands.refused += 1;
        let s = self.hands.strikes.entry(unit).or_default();
        s.row += 1;
        s.nodes.push(node);
        if s.row >= 2 {
            s.rest = now + (30 * u64::from(s.row)).min(180) * hz;
            // It is he who cannot walk: the trees stand where they stood.
            for node in std::mem::take(&mut s.nodes) {
                self.stumps.remove(&node);
                self.bad_nodes.remove(&node);
            }
        }
    }

    /// The ground where an armed enemy is about, in the engine's own cells.
    pub(super) fn mark_peril(&mut self, world: &World, foes: &[Unit]) {
        self.hands.peril.clear();
        for e in foes.iter().filter(|e| dangerous(world, e)) {
            let (x, y) = cell(e.tile());
            for dy in -2..=2 {
                for dx in -2..=2 {
                    self.hands.peril.insert((x + dx, y + dy));
                }
            }
        }
    }

    /// Whoever was refused three times and stands still: is he walled in? Then the cheapest thing
    /// that shuts him in goes. Trees that shut him in he can fell himself.
    pub(super) fn free_the_shut_in(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let now = turn.now;
        let alive: BTreeSet<EntityId> = villagers.iter().map(Unit::id).collect();
        self.hands.strikes.retain(|id, _| alive.contains(id));
        busy.extend(self.hands.resting(now));
        if !self.due("shut in", now, 15 * turn.hz) {
            return;
        }
        let stuck: Vec<Unit> = villagers
            .iter()
            .filter(|v| {
                self.hands.strikes.get(&v.id()).is_some_and(|s| s.row >= 3)
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Farming)
            })
            .copied()
            .collect();
        for v in stuck.into_iter().take(3) {
            let Some(pocket) = pocket(turn.world, v.tile(), buildings) else {
                // The way is open: it was the crowd or an enemy. He may be asked again.
                if let Some(s) = self.hands.strikes.get_mut(&v.id()) {
                    s.row = 1;
                    s.rest = now + 45 * turn.hz;
                }
                continue;
            };
            let company = villagers.iter().filter(|o| pocket.contains(&o.tile())).count();
            // Through the trees, if there is one beside his ground.
            let tree = turn
                .world
                .resources_in(Some(ResourceKind::Wood), super::around(v.tile(), REACH))
                .into_iter()
                .filter(|n| touches(&pocket, super::around(n.tile, 0)))
                .min_by_key(|n| (n.remaining, n.id));
            let wall = buildings
                .iter()
                .filter(|b| touches(&pocket, b.footprint()))
                .filter_map(|b| {
                    let dear = match b.kind() {
                        _ if !b.complete() && b.kind() != B::TownCenter => 1,
                        B::House => 2,
                        B::Mill | B::LumberCamp | B::MiningCamp => 4,
                        B::Blacksmith | B::Barracks | B::Market if company >= 4 => 8,
                        _ => return None,
                    };
                    Some((dear, b.id()))
                })
                .min();
            let once = self.hands.felling.get(&v.id()).is_none_or(|t| *t < now);
            if let Some(n) = tree.filter(|_| once && wall.is_none_or(|(dear, _)| dear > 1)) {
                // Once: whoever is refused there too stands behind a corner he cannot pass.
                let order = Order::Gather { unit: v.id(), resource: n.id };
                self.hands.felling.insert(v.id(), now + 300 * turn.hz);
                if let Some(s) = self.hands.strikes.get_mut(&v.id()) {
                    s.rest = 0;
                }
                self.bad_nodes.remove(&n.id);
                self.send(turn, order, Ask::Node(n.id));
                busy.insert(v.id());
            } else if let Some((_, id)) = wall {
                eprintln!("{}s {company} shut in at {:?}: {id:?} goes", turn.world.seconds(), v.tile());
                self.hands.freed += company as u32;
                self.hands.strikes.remove(&v.id());
                self.send(turn, Order::Delete { entities: vec![id] }, Ask::Other("let out"));
                break;
            }
        }
    }
}

fn touches(pocket: &BTreeSet<TileCoord>, area: TileRect) -> bool {
    (area.min.y - 1..=area.max.y).any(|y| {
        (area.min.x - 1..=area.max.x).any(|x| {
            let corner = (x < area.min.x || x >= area.max.x) && (y < area.min.y || y >= area.max.y);
            !corner && pocket.contains(&TileCoord::new(x, y))
        })
    })
}

/// The ground he can walk on when it is closed on every side within fourteen tiles.
fn pocket(world: &World, from: TileCoord, buildings: &[Building]) -> Option<BTreeSet<TileCoord>> {
    let area = super::around(from, REACH);
    let index = |at: TileCoord| ((at.y - area.min.y) * SIDE + at.x - area.min.x) as usize;
    let mut free = vec![false; (SIDE * SIDE) as usize];
    for y in area.min.y..area.max.y {
        for x in area.min.x..area.max.x {
            let at = TileCoord::new(x, y);
            free[index(at)] = world.passable(at) == Some(true);
        }
    }
    let mut close = |r: TileRect| {
        for y in r.min.y.max(area.min.y)..r.max.y.min(area.max.y) {
            for x in r.min.x.max(area.min.x)..r.max.x.min(area.max.x) {
                free[index(TileCoord::new(x, y))] = false;
            }
        }
    };
    for n in world.resources_in(None, area) {
        close(super::around(n.tile, 0));
    }
    // People walk over fields, bridges, roads and through their own gates.
    for b in buildings.iter().filter(|b| {
        !matches!(b.kind(), B::Farm | B::Bridge | B::Road | B::FishTrap) && !b.kind().is_gate()
    }) {
        close(b.footprint());
    }
    let mut seen = BTreeSet::from([from]);
    let mut open = vec![from];
    while let Some(at) = open.pop() {
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let next = TileCoord::new(at.x + dx, at.y + dy);
            if next.x < area.min.x || next.x >= area.max.x || next.y < area.min.y || next.y >= area.max.y {
                return None;
            }
            if free[index(next)] && seen.insert(next) {
                open.push(next);
            }
        }
    }
    Some(seen)
}
