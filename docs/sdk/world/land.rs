//! Shared reachability, frontier and route queries over explored public terrain.
use crate::World;
use aoe_core::{TileCoord, TileRect};
use aoe_map::{ANY_PLAYER, LandBucket, RegionChunk, Regions};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    hash::{BuildHasherDefault, Hasher},
    sync::{Arc, Mutex},
};

mod ground;
mod pockets;
pub(crate) use pockets::{Change, Turn, Villagers, blocks};
#[cfg(test)]
mod tests;
use ground::{KnownLand, MaybeLand};

/// A tile coordinate's two halves, mixed (as `aoe_simulation`'s tile maps do).
#[derive(Default)]
struct TileHasher(u64);

impl Hasher for TileHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_i32(i32::from(*byte));
        }
    }
    fn write_i32(&mut self, value: i32) {
        self.0 =
            (self.0.rotate_left(5) ^ u64::from(value as u32)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

const MAX_LAND_NODES: usize = 8_192;
/// The search's records, read and written by tile, never iterated: its
/// hasher decides nothing but speed (std's SipHash was a third of a search).
type Records = HashMap<TileCoord, (u32, Option<TileCoord>), BuildHasherDefault<TileHasher>>;
// Fixed buckets keep route-cache collision costs repeatable in decision probes.
type Routes = HashMap<(TileCoord, TileCoord), Vec<TileCoord>, BuildHasherDefault<TileHasher>>;

#[derive(Debug)]
pub(super) struct LandIndex {
    regions: Regions,
    /// The same land with what nobody knows yet taken as walkable.
    maybe: Regions,
    routes: Routes,
}

pub(super) type SharedLand = Arc<Mutex<Option<LandIndex>>>;

fn distance(a: TileCoord, b: TileCoord) -> u32 {
    let dx = a.x.abs_diff(b.x);
    let dy = a.y.abs_diff(b.y);
    10 * dx.max(dy) + 4 * dx.min(dy)
}

fn trace(records: &Records, mut tile: TileCoord) -> Vec<TileCoord> {
    let mut path = vec![tile];
    while let Some((_, Some(parent))) = records.get(&tile) {
        tile = *parent;
        path.push(tile);
    }
    path.reverse();
    path
}

impl World {
    /// Changes when this slot learns new land geometry or observes a changed
    /// bridge. Visibility-only updates leave the revision alone.
    pub fn land_revision(&self) -> u64 {
        self.land_revision
    }

    /// Certify that the endpoints are connected through exact explored land
    /// without constructing a route. Temporary occupancy is ignored.
    pub fn land_reachable(&self, from: TileCoord, to: TileCoord) -> bool {
        if !self.land_known(from) || !self.land_known(to) {
            return false;
        }
        self.map_hash.is_none()
            || self.with_land(|land| {
                land.regions
                    .reachable(&KnownLand(self), ANY_PLAYER, from, to)
            })
    }

    /// Whether no known ground cuts `to` off from `from`: unlike
    /// [`land_reachable`](Self::land_reachable), unexplored land leads on.
    pub(crate) fn land_may_reach(&self, from: TileCoord, to: TileCoord) -> bool {
        self.map_hash.is_none()
            || self.with_land(|land| land.maybe.reachable(&MaybeLand(self), ANY_PLAYER, from, to))
    }

    /// Whether this tile is explored land that nobody can stand on.
    pub(crate) fn known_blocked(&self, tile: TileCoord) -> bool {
        self.fog.explored_exactly(tile) && self.passable(tile) == Some(false)
    }

    /// A route through explored land, ignoring temporary unit/building
    /// occupancy. None means the explored terrain cannot prove a connection.
    pub fn land_route(&self, from: TileCoord, to: TileCoord) -> Option<Vec<TileCoord>> {
        if self.map_hash.is_none() {
            return self.flat_land_route(from, to);
        }
        if !self.land_known(from) || !self.land_known(to) {
            return None;
        }
        self.with_land(|land| {
            let key = (from, to);
            if let Some(route) = land.routes.get(&key) {
                return Some(route.clone());
            }
            let ground = KnownLand(self);
            if !land.regions.reachable(&ground, ANY_PLAYER, from, to) {
                return None;
            }
            let route = search_land(from, to, |at| land.regions.sparse_steps(&ground, at))
                .or_else(|| land.regions.sparse_route(&ground, ANY_PLAYER, from, to))?;
            // Small paths are the ones most likely to be requested again.
            if route.len() <= 256 {
                if land.routes.len() >= 128 {
                    land.routes.clear();
                }
                land.routes.insert(key, route.clone());
            }
            Some(route)
        })
    }

    /// A reachable explored tile toward an exploration goal. Walking there
    /// reveals more terrain without sending an army across an unproven river.
    pub fn land_frontier(&self, from: TileCoord, toward: TileCoord) -> Option<TileCoord> {
        if !self.land_known(from) || !self.in_bounds(toward) {
            return None;
        }
        if self.map_hash.is_none() {
            return Some(toward);
        }
        self.with_land(|land| {
            land.regions
                .sparse_frontier(&KnownLand(self), ANY_PLAYER, from, toward)
                .filter(|&tile| tile != from || toward == from)
        })
    }

    fn with_land<T>(&self, query: impl FnOnce(&mut LandIndex) -> T) -> T {
        let mut cache = self.land_index.lock().unwrap_or_else(|error| {
            let mut cache = error.into_inner();
            *cache = None;
            self.land_index.clear_poison();
            cache
        });
        query(cache.get_or_insert_with(|| LandIndex {
            regions: Regions::new(self.width, self.height, LandBucket::Large),
            maybe: Regions::new(self.width, self.height, LandBucket::Large),
            routes: Routes::default(),
        }))
    }

    /// Dirty labels in the touched chunks and their seams. A previously
    /// cloned World retains its own view and can still use the old proof.
    pub(super) fn invalidate_land(&mut self, chunks: impl IntoIterator<Item = (i32, i32)>) {
        let last_x = self.width.saturating_sub(1).div_euclid(32);
        let last_y = self.height.saturating_sub(1).div_euclid(32);
        self.invalidate_areas(
            chunks
                .into_iter()
                .filter(|&(x, y)| (0..=last_x).contains(&x) && (0..=last_y).contains(&y))
                .map(|(x, y)| TileRect::from_xywh(x * 32, y * 32, 32, 32)),
        );
    }

    pub(super) fn invalidate_areas(&mut self, areas: impl IntoIterator<Item = TileRect>) {
        let areas: Vec<_> = areas.into_iter().collect();
        self.site_search.ground_changed(&areas);
        let (width, height) = (self.width, self.height);
        let mut areas = areas
            .into_iter()
            .filter(|area| {
                area.min.x < width && area.max.x > 0 && area.min.y < height && area.max.y > 0
            })
            .peekable();
        if self.map_hash.is_none() || areas.peek().is_none() {
            return;
        }
        self.land_revision += 1;
        let Some(index) = Arc::get_mut(&mut self.land_index) else {
            self.land_index = SharedLand::default();
            return;
        };
        let Ok(cache) = index.get_mut() else {
            *index = Mutex::default();
            return;
        };
        if let Some(land) = cache {
            land.routes.clear();
            for area in areas {
                land.regions.invalidate(area.min, area.max);
                land.maybe.invalidate(area.min, area.max);
            }
        }
    }

    pub(crate) fn reset_land_index(&mut self) {
        self.site_search.clear();
        self.land_revision += 1;
        self.land_index = SharedLand::default();
    }

    pub(super) fn in_bounds(&self, tile: TileCoord) -> bool {
        tile.x >= 0 && tile.y >= 0 && tile.x < self.width && tile.y < self.height
    }

    fn flat_land_route(&self, from: TileCoord, to: TileCoord) -> Option<Vec<TileCoord>> {
        if !self.in_bounds(from) || !self.in_bounds(to) {
            return None;
        }
        let mut path = vec![from];
        let mut at = from;
        while at != to {
            at = TileCoord::new(at.x + (to.x - at.x).signum(), at.y + (to.y - at.y).signum());
            path.push(at);
        }
        Some(path)
    }

    /// Whether this tile has enough exact land data to be a route endpoint.
    pub fn land_known(&self, tile: TileCoord) -> bool {
        self.in_bounds(tile)
            && (self.map_hash.is_none()
                || (self.fog.explored_exactly(tile) && self.passable(tile) == Some(true)))
    }
}

fn search_land(
    from: TileCoord,
    goal: TileCoord,
    mut steps_at: impl FnMut(TileCoord) -> u8,
) -> Option<Vec<TileCoord>> {
    let mut records = Records::default();
    records.insert(from, (0, None));
    let mut open = BinaryHeap::from([Reverse((
        2 * distance(from, goal),
        u32::MAX,
        from.y,
        from.x,
    ))]);
    while let Some(Reverse((_, inverse, y, x))) = open.pop() {
        let at = TileCoord::new(x, y);
        let cost = u32::MAX - inverse;
        let Some((best, _)) = records.get_mut(&at) else {
            continue;
        };
        if *best != cost {
            continue;
        }
        if at == goal {
            return Some(trace(&records, at));
        }
        // The doubled heuristic can rediscover a tile by cheaper detours
        // many times. Expand it once. Every step costs at least ten, so
        // zero closes the tile to both relaxations and stale heap entries
        // while retaining its parent for the walk back.
        *best = 0;
        let steps = steps_at(at);
        for (bit, (dx, dy)) in RegionChunk::STEP_OFFSETS.into_iter().enumerate() {
            if steps & (1 << bit) == 0 {
                continue;
            }
            let next = TileCoord::new(x + dx, y + dy);
            let next_cost = cost + if dx == 0 || dy == 0 { 10 } else { 14 };
            if records
                .get(&next)
                .is_some_and(|record| record.0 <= next_cost)
            {
                continue;
            }
            if records.len() >= MAX_LAND_NODES || open.len() >= MAX_LAND_NODES {
                return None;
            }
            records.insert(next, (next_cost, Some(at)));
            open.push(Reverse((
                next_cost + 2 * distance(next, goal),
                u32::MAX - next_cost,
                next.y,
                next.x,
            )));
        }
    }
    None
}
