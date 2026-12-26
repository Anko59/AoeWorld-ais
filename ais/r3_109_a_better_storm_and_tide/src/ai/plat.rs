//! The ground round a place as people really walk on it: water, cliffs, trees and houses closed,
//! and flooded from where most Villagers stand. One such map answers every question for a House or
//! a school for twenty seconds. The old way asked for the nearest free site, found that nobody gets
//! there, banned it for two minutes and asked again: a town in a forest never came past the first
//! sixty sites, and stood for a hundred minutes without Barracks.
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{
    BuildingKind as B, EntityId, Order, ResourceKind, TileCoord, TileRect, Unit, World,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const REACH: i32 = 48;
const SIDE: i32 = 2 * REACH + 1;

#[derive(Default)]
pub struct Plats {
    kept: Vec<Plat>,
}

struct Plat {
    middle: TileCoord,
    until: u64,
    min: TileCoord,
    /// Nothing stands there.
    free: Vec<bool>,
    /// Somebody of ours can walk there.
    walk: Vec<bool>,
}

/// What may stand anywhere in town.
pub fn roomy(kind: B) -> bool {
    matches!(
        kind,
        B::House
            | B::Barracks
            | B::ArcheryRange
            | B::Stable
            | B::SiegeWorkshop
            | B::Blacksmith
            | B::Market
            | B::University
            | B::Monastery
            | B::Castle
            | B::WatchTower
    )
}

impl Plat {
    fn new(
        world: &World,
        middle: TileCoord,
        walls: &[TileRect],
        people: &[TileCoord],
        until: u64,
    ) -> Self {
        let area = around(middle, REACH);
        let mut free = vec![false; (SIDE * SIDE) as usize];
        for y in 0..SIDE {
            for x in 0..SIDE {
                let at = TileCoord::new(area.min.x + x, area.min.y + y);
                free[(y * SIDE + x) as usize] = world.land_known(at);
            }
        }
        let mut plat = Self { middle, until, min: area.min, free, walk: Vec::new() };
        for n in world.resources_in(None, area) {
            plat.close(around(n.tile, 0));
        }
        for w in walls {
            plat.close(*w);
        }
        // Several may be shut in somewhere: the ground that most of them share is the town.
        let mut most = 0;
        let mut town = vec![false; plat.free.len()];
        let mut left: Vec<TileCoord> = people.to_vec();
        for _ in 0..6 {
            let Some(first) = left.first().copied() else { break };
            let seen = plat.flood(first);
            let before = left.len();
            left.retain(|p| *p != first && !plat.touches(&seen, *p));
            if before - left.len() > most {
                most = before - left.len();
                town = seen;
            }
        }
        plat.walk = town;
        plat
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        let (x, y) = (x - self.min.x, y - self.min.y);
        ((0..SIDE).contains(&x) && (0..SIDE).contains(&y)).then_some((y * SIDE + x) as usize)
    }

    fn close(&mut self, area: TileRect) {
        for y in area.min.y.max(self.min.y)..area.max.y.min(self.min.y + SIDE) {
            for x in area.min.x.max(self.min.x)..area.max.x.min(self.min.x + SIDE) {
                if let Some(i) = self.index(x, y) {
                    self.free[i] = false;
                    if let Some(w) = self.walk.get_mut(i) {
                        *w = false;
                    }
                }
            }
        }
    }

    /// Farmers stand on their field and miners beside their tile: one step aside counts.
    fn touches(&self, seen: &[bool], at: TileCoord) -> bool {
        (-1..=1).any(|dy| {
            (-1..=1).any(|dx| self.index(at.x + dx, at.y + dy).is_some_and(|i| seen[i]))
        })
    }

    fn flood(&self, from: TileCoord) -> Vec<bool> {
        let mut seen = vec![false; self.free.len()];
        let mut open: Vec<i32> = Vec::new();
        for dy in -1..=1 {
            for dx in -1..=1 {
                if let Some(i) = self.index(from.x + dx, from.y + dy).filter(|i| self.free[*i]) {
                    seen[i] = true;
                    open.push(i as i32);
                }
            }
        }
        while let Some(i) = open.pop() {
            let (x, y) = (i % SIDE, i / SIDE);
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (x + dx, y + dy);
                if (0..SIDE).contains(&nx) && (0..SIDE).contains(&ny) {
                    let n = (ny * SIDE + nx) as usize;
                    if self.free[n] && !seen[n] {
                        seen[n] = true;
                        open.push(n as i32);
                    }
                }
            }
        }
        seen
    }

    fn walked(&self, x: i32, y: i32) -> bool {
        self.index(x, y).is_some_and(|i| self.walk[i])
    }

    /// Every tile is free, and so is a lane all around: then it closes nobody in. `tight` takes
    /// any place that somebody can walk up to.
    fn fits(&self, x: i32, y: i32, (wide, deep): (i32, i32), tight: bool) -> bool {
        if !(y..y + deep).all(|b| (x..x + wide).all(|a| self.walked(a, b))) {
            return false;
        }
        let mut rim = (x - 1..=x + wide)
            .flat_map(|a| [(a, y - 1), (a, y + deep)])
            .chain((y..y + deep).flat_map(|b| [(x - 1, b), (x + wide, b)]));
        if tight {
            rim.any(|(a, b)| self.walked(a, b))
        } else {
            rim.all(|(a, b)| self.walked(a, b))
        }
    }

    /// The nearest place for this footprint, ring by ring.
    fn place(
        &self,
        size: (i32, i32),
        at: TileCoord,
        reach: i32,
        tight: bool,
        banned: &[TileCoord],
    ) -> Option<TileCoord> {
        for ring in 0..=reach {
            for dy in -ring..=ring {
                let step = if dy.abs() == ring { 1 } else { (2 * ring).max(1) };
                let mut dx = -ring;
                while dx <= ring {
                    let site = TileCoord::new(at.x + dx, at.y + dy);
                    if self.fits(site.x, site.y, size, tight) && !banned.contains(&site) {
                        return Some(site);
                    }
                    dx += step;
                }
            }
        }
        None
    }
}

impl Ai {
    /// No room for a House anywhere: the Villagers fell what stands on the place that is cleared
    /// the soonest. A shelf with three Villagers waited ten minutes for a tree to fall by chance.
    pub fn clear(
        &mut self,
        turn: &mut Turn<'_>,
        at: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if villagers.len() >= 40 || !self.due("clear", turn.now, 8 * turn.hz) {
            return;
        }
        let Some(plat) = self.plats.kept.iter().find(|p| near(p.middle, at, 10)) else { return };
        let world = turn.world;
        let nodes: BTreeMap<(i32, i32), (u64, u32)> = world
            .resources_in(None, around(at, 20))
            .into_iter()
            .filter(|n| matches!(n.kind, ResourceKind::Wood | ResourceKind::Food))
            .filter(|n| !world.known_water(n.tile))
            .map(|n| ((n.tile.x, n.tile.y), (n.id, u32::from(n.remaining))))
            .collect();
        let (wide, deep) = (B::House.side(), B::House.depth());
        let beside = |x: i32, y: i32| {
            [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| plat.walked(x + d.0, y + d.1))
        };
        let mut best: Option<(u32, TileCoord)> = None;
        for y in at.y - 18..=at.y + 18 {
            for x in at.x - 18..=at.x + 18 {
                let mut work = 0;
                let mut open = false;
                let whole = (y..y + deep).all(|b| {
                    (x..x + wide).all(|a| {
                        open |= beside(a, b);
                        if plat.walked(a, b) {
                            return true;
                        }
                        nodes.get(&(a, b)).is_some_and(|n| {
                            work += n.1;
                            true
                        })
                    })
                });
                let site = TileCoord::new(x, y);
                if whole && open && work > 0 && best.is_none_or(|(w, t)| (work, site) < (w, t)) {
                    best = Some((work, site));
                }
            }
        }
        let Some((_, site)) = best else { return };
        let mut goals: Vec<(u32, u64, TileCoord)> = Vec::new();
        for y in site.y..site.y + deep {
            for x in site.x..site.x + wide {
                if let Some((id, left)) = nodes.get(&(x, y))
                    && beside(x, y)
                {
                    goals.push((*left, *id, TileCoord::new(x, y)));
                }
            }
        }
        goals.sort_unstable();
        for (_, id, tile) in goals.into_iter().take(3) {
            let there = villagers
                .iter()
                .filter(|v| v.state.gathering.is_some() && near(v.tile(), tile, 1))
                .count();
            let mut hands: Vec<&Unit> = villagers
                .iter()
                .filter(|v| !busy.contains(&v.id()) && near(v.tile(), at, 24))
                .filter(|v| !near(v.tile(), tile, 1))
                .collect();
            hands.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), tile), v.id()));
            for v in hands.into_iter().take(3_usize.saturating_sub(there)) {
                busy.insert(v.id());
                self.jobs.insert(v.id(), turn.now + 20 * turn.hz);
                self.send(turn, Order::Gather { unit: v.id(), resource: id }, Ask::Other("clear"));
            }
        }
    }

    /// Room for a House or a school near `at`, or as near as there is any.
    pub fn plot(
        &mut self,
        turn: &Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        villagers: &[Unit],
    ) -> Option<TileCoord> {
        let now = turn.now;
        self.plats.kept.retain(|p| p.until > now);
        let slot = match self.plats.kept.iter().position(|p| near(p.middle, at, 10)) {
            Some(slot) => slot,
            None => {
                let people: Vec<TileCoord> = villagers
                    .iter()
                    .filter(|v| near(v.tile(), at, REACH - 2) && !self.stuck.contains_key(&v.id()))
                    .map(Unit::tile)
                    .collect();
                if self.plats.kept.len() >= 8 {
                    self.plats.kept.remove(0);
                }
                // What we place ourselves is closed at once; a big town has many such maps.
                let until = now + match villagers.len() {
                    0..=11 => 8,
                    12..=59 => 20,
                    _ => 60,
                } * turn.hz;
                self.plats.kept.push(Plat::new(turn.world, at, &self.walls, &people, until));
                self.plats.kept.len() - 1
            }
        };
        let banned: Vec<TileCoord> = self.bad_sites.iter().map(|(t, _)| *t).collect();
        let size = (kind.side(), kind.depth());
        // A camp far from its trees is worth nothing.
        let far = if roomy(kind) { REACH } else { radius };
        let plat = &mut self.plats.kept[slot];
        let site = plat
            .place(size, at, radius, false, &banned)
            .or_else(|| plat.place(size, at, radius, true, &banned))
            .or_else(|| plat.place(size, at, far, false, &banned))
            .or_else(|| plat.place(size, at, far, true, &banned))?;
        plat.close(TileRect::new(site, TileCoord::new(site.x + size.0, site.y + size.1)));
        Some(site)
    }
}
