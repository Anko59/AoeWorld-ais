//! The build-site search: the nearest free footprint around a tile.
use crate::catalog::Ground;
use crate::{model::BuildingKind, world::World};
use aoe_core::{TileCoord, TileRect};
use std::sync::Mutex;

/// One unsuccessful search without exclusions. A narrower search with
/// more constraints cannot turn up a site until the slot learns of a
/// change to the ground or an obstacle. Never keep a caller's avoid list.
#[derive(Debug, Default)]
pub(crate) struct SiteSearch(Mutex<Option<Search>>);

#[derive(Debug, Clone, Copy)]
struct Search {
    kind: BuildingKind,
    origins: TileRect,
    gap: i32,
}

impl Clone for SiteSearch {
    fn clone(&self) -> Self {
        // A guest may keep querying an older view during the next delivery.
        Self::default()
    }
}

impl SiteSearch {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    fn remember_miss(&self, query: Search) {
        if let Ok(mut last) = self.0.try_lock() {
            *last = Some(query);
        }
    }

    fn rules_out(&self, query: Search) -> bool {
        // Queries of the same view can run concurrently. A busy cache
        // just means this reader will do its own search.
        self.0.try_lock().is_ok_and(|last| {
            last.is_some_and(|old| {
                old.kind == query.kind
                    && old.gap <= query.gap
                    && old.origins.min.x <= query.origins.min.x
                    && old.origins.min.y <= query.origins.min.y
                    && old.origins.max.x >= query.origins.max.x
                    && old.origins.max.y >= query.origins.max.y
            })
        })
    }
}

impl World {
    /// A tile for a new `kind` building near `near`, or `None`: every footprint
    /// tile explored exactly (not inferred from the overview), walkable and
    /// free of resources and known buildings, with
    /// `gap` free tiles around so villagers can still pass. Even with no gap
    /// one tile stays free to a building that blocks the way too: a town that
    /// fills its streets shuts in the soldiers standing there. A top-left tile in
    /// `avoid` is never returned: a caller whose nearest site was refused asks
    /// again without it and gets the next one, not the same one forever.
    pub fn find_build_site(
        &self,
        kind: BuildingKind,
        near: TileCoord,
        max_radius: i32,
        gap: i32,
        avoid: &[TileCoord],
    ) -> Option<TileCoord> {
        if kind == BuildingKind::Bridge || max_radius < 0 {
            return None;
        }
        let side = kind.side();
        let depth = kind.depth();
        // The entire footprint must fit in the explored bounds and leave
        // two tiles at the map edge. Still test every hole inside the bounds.
        let seen = self.fog.explored_bounds()?;
        let origins = TileRect::new(
            TileCoord::new(
                (near.x - max_radius).max(2).max(seen.min.x),
                (near.y - max_radius).max(2).max(seen.min.y),
            ),
            TileCoord::new(
                (near.x + max_radius + 1).min(seen.max.x.min(self.width - 2) - side + 1),
                (near.y + max_radius + 1).min(seen.max.y.min(self.height - 2) - depth + 1),
            ),
        );
        if origins.width() <= 0 || origins.height() <= 0 {
            return None;
        }
        let query = Search { kind, origins, gap };
        if self.site_search.rules_out(query) {
            return None;
        }
        // Obstacles in the gap still count, including those outside the fog bounds.
        let pad = gap.max(0);
        let area = TileRect::new(
            TileCoord::new(origins.min.x - pad, origins.min.y - pad),
            TileCoord::new(
                origins.max.x + side - 1 + pad,
                origins.max.y + depth - 1 + pad,
            ),
        );
        let mut blocked = self.blocked_origins(origins, area, kind, gap);
        let mut excluded = false;
        for &tile in avoid {
            if origins.contains(tile) && !blocked.contains(tile) {
                excluded = true;
                blocked.mark(TileRect::from_xywh(tile.x, tile.y, 1, 1));
            }
        }
        // Keep the square ring order. Skip whole rings and rows that
        // cannot contain an explored footprint.
        let mut chunks = SiteChunks::new(self, area);
        let (left, right) = (origins.min.x - near.x, origins.max.x - 1 - near.x);
        let (top, bottom) = (origins.min.y - near.y, origins.max.y - 1 - near.y);
        let first = 0.max(left).max(-right).max(top).max(-bottom);
        let last = (-left).max(right).max(-top).max(bottom);
        for radius in first..=last {
            for dy in top.max(-radius)..=bottom.min(radius) {
                // A ring: its top and bottom rows whole, else its two ends.
                let full = dy.abs() == radius;
                let mut dx = if full { left.max(-radius) } else { -radius };
                while dx <= right.min(radius) {
                    let origin = TileCoord::new(near.x + dx, near.y + dy);
                    if dx >= left
                        && !blocked.contains(origin)
                        && Self::suitable_ground(
                            kind,
                            TileRect::from_xywh(origin.x, origin.y, side, depth),
                            &mut chunks,
                        )
                    {
                        return Some(origin);
                    }
                    dx += if full { 1 } else { 2 * radius };
                }
            }
        }
        if !excluded {
            self.site_search.remember_miss(query);
        }
        None
    }

    /// Mark every origin whose footprint and gap would touch an obstacle.
    /// This leaves just one bit to read for each candidate in the ring walk.
    fn blocked_origins(
        &self,
        origins: TileRect,
        area: TileRect,
        kind: BuildingKind,
        gap: i32,
    ) -> BlockedOrigins {
        let (side, depth) = (kind.side(), kind.depth());
        let mut blocked = BlockedOrigins::new(origins);
        for building in self.buildings.values() {
            let street = i32::from(kind.keeps_street() && building.kind.keeps_street());
            blocked.obstacle(building.footprint, side, depth, gap.max(street));
        }
        let mut obstacle = |rect| blocked.obstacle(rect, side, depth, gap);
        for node in self.nodes(None, Some(area)) {
            if self.amounts.get(&node.id).copied().unwrap_or(node.initial) > 0 {
                obstacle(TileRect::from_xywh(node.tile.x, node.tile.y, 1, 1));
            }
        }
        for relic in self.relics().into_iter().flat_map(|view| &view.ground) {
            let tile = relic.position.tile_floor();
            obstacle(TileRect::from_xywh(tile.x, tile.y, 1, 1));
        }
        blocked
    }

    fn suitable_ground(kind: BuildingKind, rect: TileRect, chunks: &mut SiteChunks<'_>) -> bool {
        let (mut dry, mut wet) = (false, false);
        for y in rect.min.y..rect.max.y {
            for x in rect.min.x..rect.max.x {
                let (explored, ground) = chunks.tile(TileCoord::new(x, y));
                if !explored {
                    return false;
                }
                let Some(ground) = ground else {
                    return false;
                };
                if kind == BuildingKind::Dock {
                    let (land, water) = (ground.dry(), ground.water());
                    if !land && !water {
                        return false;
                    }
                    dry |= land;
                    wet |= water;
                } else if !ground.passable() {
                    return false;
                }
            }
        }
        kind != BuildingKind::Dock || (dry && wet)
    }
}

/// One bit per candidate origin. Most searches fit in one word per row.
struct BlockedOrigins {
    area: TileRect,
    stride: usize,
    bits: Vec<u64>,
}

impl BlockedOrigins {
    fn new(area: TileRect) -> Self {
        let stride = (area.width() as usize).div_ceil(64);
        Self {
            area,
            stride,
            bits: vec![0; stride * area.height() as usize],
        }
    }

    fn obstacle(&mut self, obstacle: TileRect, side: i32, depth: i32, gap: i32) {
        // [x - gap, x + side + gap) touches [a, b) exactly when
        // a - side - gap < x < b + gap. The lower bound is exclusive.
        if side + 2 * gap <= 0 || depth + 2 * gap <= 0 {
            return;
        }
        self.mark(TileRect::new(
            TileCoord::new(
                obstacle.min.x - side - gap + 1,
                obstacle.min.y - depth - gap + 1,
            ),
            TileCoord::new(obstacle.max.x + gap, obstacle.max.y + gap),
        ));
    }

    fn mark(&mut self, rect: TileRect) {
        let x0 = rect.min.x.max(self.area.min.x);
        let y0 = rect.min.y.max(self.area.min.y);
        let x1 = rect.max.x.min(self.area.max.x);
        let y1 = rect.max.y.min(self.area.max.y);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let start = (x0 - self.area.min.x) as usize;
        let end = (x1 - self.area.min.x) as usize;
        for column in start / 64..end.div_ceil(64) {
            let left = start.saturating_sub(column * 64);
            let right = (column * 64 + 64).saturating_sub(end);
            let mask = (u64::MAX << left) & (u64::MAX >> right);
            for y in y0..y1 {
                self.bits[(y - self.area.min.y) as usize * self.stride + column] |= mask;
            }
        }
    }

    fn contains(&self, origin: TileCoord) -> bool {
        let x = (origin.x - self.area.min.x) as usize;
        let y = (origin.y - self.area.min.y) as usize;
        self.bits[y * self.stride + x / 64] & (1 << (x % 64)) != 0
    }
}

#[cfg(test)]
mod tests;

/// The fog and ground chunks under one build-site search, each looked up the
/// first time a tile in it is read: a tile read is then an array index, not
/// two ordered-map walks.
struct SiteChunks<'a> {
    world: &'a World,
    /// Chunk coordinates of the first cached chunk, and the cache's width.
    first: (i32, i32),
    width: i32,
    cache: Vec<Option<ChunkPair<'a>>>,
}

/// One chunk's exact-fog bits (`None`: never seen) and ground (`None`: unread).
type ChunkPair<'a> = (
    Option<&'a crate::fog::Explored>,
    Option<&'a crate::catalog::GroundChunk>,
);

impl<'a> SiteChunks<'a> {
    const SIDE: i32 = 32;

    /// A lazy cache of the chunks under `area`, clipped to the map.
    fn new(world: &'a World, area: TileRect) -> Self {
        let chunk = |t: i32| t.max(0).div_euclid(Self::SIDE);
        let (x, y) = (chunk(area.min.x), chunk(area.min.y));
        let last = |t: i32, side: i32| chunk((t - 1).min(side - 1));
        let (cols, rows) = (
            last(area.max.x, world.width) - x + 1,
            last(area.max.y, world.height) - y + 1,
        );
        Self {
            world,
            first: (x, y),
            width: cols.max(0),
            cache: vec![None; (cols.max(0) * rows.max(0)) as usize],
        }
    }

    /// Whether `tile` is explored exactly, and its ground if that chunk is read.
    /// `tile` lies inside the map: the caller has rejected edge sites.
    fn tile(&mut self, tile: TileCoord) -> (bool, Option<Ground>) {
        let key = (tile.x.div_euclid(Self::SIDE), tile.y.div_euclid(Self::SIDE));
        let slot = (key.1 - self.first.1) * self.width + key.0 - self.first.0;
        let world = self.world;
        let (fog, ground) = *self.cache[slot as usize]
            .get_or_insert_with(|| (world.fog.exact_chunk(key), world.catalog.ground_chunk(key)));
        let at =
            (tile.y.rem_euclid(Self::SIDE) * Self::SIDE + tile.x.rem_euclid(Self::SIDE)) as usize;
        let explored = world.fog.disabled() || fog.is_some_and(|bits| bits[at] != 0);
        (explored, ground.map(|tiles| tiles[at]))
    }
}
