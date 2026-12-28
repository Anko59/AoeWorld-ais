//! What the slot remembers of the map's fog. The server sends the state of
//! the subscribed region whole, then what changes in it; the SDK keeps older
//! regions so a bot that moves its view still knows what it explored.
use crate::model::Visibility;
use aoe_core::{TileCoord, TileRect};
use aoe_protocol::{FogDelta, FogState};
use std::collections::BTreeMap;

mod overview;

const CHUNK: i32 = 32;
type Chunk = (i32, i32);
type Discoveries = BTreeMap<Chunk, TileRect>;

/// One remembered bit per cell. The live window still distinguishes
/// visible cells from explored ones.
#[derive(Clone, Debug, Default)]
pub(crate) struct Explored([u64; 16]);

impl Explored {
    /// A run never crosses a chunk row. Two complete rows fit in a word.
    fn add_row(&mut self, cell: usize, mask: u64) -> u64 {
        let word = &mut self.0[cell / 64];
        let bits = mask << (cell % 64);
        let fresh = (bits & !*word) >> (cell % 64);
        *word |= bits;
        fresh
    }
}

impl std::ops::Index<usize> for Explored {
    type Output = u8;
    #[inline]
    fn index(&self, cell: usize) -> &u8 {
        if self.0[cell / 64] & (1 << (cell % 64)) == 0 {
            &0
        } else {
            &1
        }
    }
}

/// The last chunk a run of `visibility_memo` lookups read, and its remembered bits.
pub(crate) type ChunkMemo<'a> = Option<((i32, i32), Option<&'a Explored>)>;

/// The server's strategic overview is 256 x 256 pixels over the whole map.
const OVERVIEW_AXIS: i64 = 256;

#[derive(Clone, Debug, Default)]
pub struct FogMemory {
    /// The view the server last sent whole, with its changes since laid over.
    view: Option<FogState>,
    /// Explored chunks: 0 unexplored, 1 explored (never downgraded).
    explored: BTreeMap<(i32, i32), Box<Explored>>,
    /// Bounds of exact discoveries. There can still be holes inside.
    bounds: Option<TileRect>,
    /// Pixels of the strategic overview ever seen explored: the slot's whole
    /// map memory at coarse resolution, whatever window it subscribed to.
    overview_explored: overview::Overview,
    /// Row bits of each chunk in the current subscription, in row order.
    window: Vec<u32>,
    terrain_revision: u64,
    size: (i32, i32),
}

impl FogMemory {
    /// Bounds of newly explored tiles in each changed chunk.
    pub(crate) fn apply(&mut self, fog: FogState, size: (i32, i32)) -> Discoveries {
        let resized = self.view.is_some() && self.size != size;
        self.size = size;
        let previous = self
            .view
            .take()
            .filter(|held| held.region == fog.region && held.disabled == fog.disabled);
        if previous.is_none() {
            self.terrain_revision += 1;
            self.window.clear();
        }
        self.view = Some(fog);
        self.remember(
            previous.as_ref().map_or(&[], |view| &view.tiles),
            true,
            resized,
        )
    }

    /// A socket delta edits the held tiles in place. Never lay changes over
    /// another subscription, or over nothing.
    pub(crate) fn apply_delta(&mut self, delta: &FogDelta) -> Option<Discoveries> {
        self.view.as_mut()?.apply(delta).ok()?;
        Some(self.remember(&[], delta.changes_tiles(), false))
    }

    fn remember(&mut self, previous: &[u8], tiles: bool, resized: bool) -> Discoveries {
        let mut changed = Discoveries::new();
        let Some(view) = &self.view else {
            return changed;
        };
        if self
            .overview_explored
            .remember(&view.overview, self.size, resized)
        {
            self.terrain_revision += 1;
        }
        if !tiles {
            return changed;
        }
        if view.disabled || view.region.width() <= 0 {
            return changed;
        }
        if previous == view.tiles {
            return changed;
        }
        let width = view.region.width() as usize;
        let left = view.region.min.x;
        let top = view.region.min.y;
        let across = (width + left.rem_euclid(CHUNK) as usize).div_ceil(CHUNK as usize);
        let high = (view.tiles.len().div_ceil(width) + top.rem_euclid(CHUNK) as usize)
            .div_ceil(CHUNK as usize);
        self.window.resize(across * high, 0);
        // Keep a bit for each lit row of each live chunk. The last row
        // going dark removes a window-only chunk from the wanted set,
        // without ever forgetting the tile-exact exploration below.
        for (dy, row) in view.tiles.chunks(width).enumerate() {
            let start = dy * width;
            let held = previous.get(start..start + row.len());
            if held == Some(row) {
                continue;
            }
            let y = top + dy as i32;
            let cy = y.div_euclid(CHUNK);
            let local = y.rem_euclid(CHUNK);
            let offset = (cy - top.div_euclid(CHUNK)) as usize * across;
            let mut dx = 0;
            let mut column = 0;
            while dx < row.len() {
                let x = left + dx as i32;
                let first = x.rem_euclid(CHUNK);
                let end = (dx + (CHUNK - first) as usize).min(row.len());
                let cells = &row[dx..end];
                let rows = &mut self.window[offset + column];
                column += 1;
                let same = held.is_some_and(|old| &old[dx..end] == cells);
                dx = end;
                if same {
                    continue;
                }
                let mut mask = 0;
                for (bit, state) in cells.iter().enumerate() {
                    mask |= u64::from(matches!(*state, 1 | 2)) << bit;
                }
                if mask == 0 {
                    *rows &= !(1 << local);
                    continue;
                }
                if *rows == 0 {
                    self.terrain_revision += 1;
                }
                *rows |= 1 << local;
                let chunk = (x.div_euclid(CHUNK), cy);
                let cell = (local * CHUNK + first) as usize;
                let fresh = self.explored.entry(chunk).or_default().add_row(cell, mask);
                if fresh != 0 {
                    // A region reads only one tile beyond its edges. An
                    // interior discovery cannot change its neighbours.
                    let min = x + fresh.trailing_zeros() as i32;
                    let max = x + (64 - fresh.leading_zeros()) as i32;
                    let area = changed
                        .entry(chunk)
                        .or_insert_with(|| TileRect::from_xywh(min, y, max - min, 1));
                    area.min.x = area.min.x.min(min);
                    area.max.x = area.max.x.max(max);
                    area.max.y = y + 1;
                }
            }
        }
        for &area in changed.values() {
            let bounds = self.bounds.get_or_insert(area);
            bounds.min.x = bounds.min.x.min(area.min.x);
            bounds.min.y = bounds.min.y.min(area.min.y);
            bounds.max.x = bounds.max.x.max(area.max.x);
            bounds.max.y = bounds.max.y.max(area.max.y);
        }
        changed
    }

    pub(crate) fn explored_bounds(&self) -> Option<TileRect> {
        if self.disabled() {
            Some(TileRect::from_xywh(0, 0, self.size.0, self.size.1))
        } else {
            self.bounds
        }
    }

    pub(crate) fn terrain_revision(&self) -> u64 {
        self.terrain_revision
    }

    /// The region the last whole fog view covered.
    pub fn region(&self) -> Option<TileRect> {
        self.view.as_ref().map(|view| view.region)
    }

    /// True when the server runs this match without fog of war.
    pub fn disabled(&self) -> bool {
        self.view.as_ref().is_some_and(|view| view.disabled)
    }

    /// Sparse 256x256 strategic overview: `(pixel index, 1 explored | 2 visible)`.
    pub fn overview(&self) -> &[(u16, u8)] {
        self.view
            .as_ref()
            .map_or(&[], |view| view.overview.as_slice())
    }

    /// The held view when its window covers `tile`, and the tile's place in it.
    fn live(&self, tile: TileCoord) -> Option<(&FogState, usize)> {
        let view = self.view.as_ref()?;
        let region = view.region.contains(tile).then_some(view.region)?;
        let index = (tile.y - region.min.y) * region.width() + tile.x - region.min.x;
        Some((view, index as usize))
    }

    /// Build sites need tile-exact knowledge: an overview pixel may include
    /// unseen tiles. Older exact subscriptions remain usable after moving away.
    pub(crate) fn explored_exactly(&self, tile: TileCoord) -> bool {
        if self.disabled() {
            return true;
        }
        self.exact_chunk((tile.x.div_euclid(CHUNK), tile.y.div_euclid(CHUNK)))
            .is_some_and(|bits| {
                bits[(tile.y.rem_euclid(CHUNK) * CHUNK + tile.x.rem_euclid(CHUNK)) as usize] != 0
            })
    }

    pub(crate) fn exact_chunk(&self, chunk: (i32, i32)) -> Option<&Explored> {
        #[cfg(test)]
        crate::catalog::CHUNK_LOOKUPS.with(|n| n.set(n.get() + 1));
        self.explored.get(&chunk).map(Box::as_ref)
    }

    pub fn visibility(&self, tile: TileCoord) -> Visibility {
        self.visibility_memo(tile, &mut None)
    }

    /// Whether `visibility(tile)` is `Visible`. Only the live window says so:
    /// a tile outside it is remembered at best, and its chunk is not read.
    pub(crate) fn visible_now(&self, tile: TileCoord) -> bool {
        if self.disabled() {
            return true;
        }
        self.live(tile)
            .is_some_and(|(view, index)| view.tiles.get(index) == Some(&2))
    }

    /// `visibility` for tiles read in row order (as node ids run): `memo`
    /// keeps the last chunk's remembered bits, so a run of tiles in one chunk
    /// looks the chunk up once.
    pub(crate) fn visibility_memo<'a>(
        &'a self,
        tile: TileCoord,
        memo: &mut ChunkMemo<'a>,
    ) -> Visibility {
        if self.disabled() {
            return Visibility::Visible;
        }
        // Inside the live window the tile-exact state is authoritative.
        if let Some((view, index)) = self.live(tile) {
            return match view.tiles.get(index) {
                Some(2) => Visibility::Visible,
                Some(1) => Visibility::Explored,
                _ => Visibility::Unexplored,
            };
        }
        let chunk = (tile.x.div_euclid(CHUNK), tile.y.div_euclid(CHUNK));
        let bits = match *memo {
            Some((at, bits)) if at == chunk => bits,
            _ => {
                let bits = self.explored.get(&chunk).map(|bits| &**bits);
                *memo = Some((chunk, bits));
                bits
            }
        };
        let remembered = bits.is_some_and(|bits| {
            bits[(tile.y.rem_euclid(CHUNK) * CHUNK + tile.x.rem_euclid(CHUNK)) as usize] != 0
        });
        if remembered || self.overview_pixel_explored(tile) {
            Visibility::Explored
        } else {
            Visibility::Unexplored
        }
    }

    /// The overview pixel covering the middle of `tile`.
    fn overview_pixel(&self, tile: TileCoord) -> Option<usize> {
        let (width, height) = (i64::from(self.size.0), i64::from(self.size.1));
        if width <= 0 || height <= 0 || tile.x < 0 || tile.y < 0 {
            return None;
        }
        let pixel = |coordinate: i32, axis: i64| {
            (((2 * i64::from(coordinate) + 1) * OVERVIEW_AXIS) / (2 * axis)).min(OVERVIEW_AXIS - 1)
        };
        Some((pixel(tile.y, height) * OVERVIEW_AXIS + pixel(tile.x, width)) as usize)
    }

    fn overview_pixel_explored(&self, tile: TileCoord) -> bool {
        self.overview_pixel(tile)
            .is_some_and(|index| self.overview_explored.contains(index))
    }

    #[cfg(test)]
    pub(crate) fn known_chunks_for_test(&self) -> Vec<Chunk> {
        self.known_chunks(None).collect()
    }

    /// The game's request order is by (x, y), except for the fog-free
    /// window which uses row order. Stop walking both sources as soon as
    /// the caller has collected a batch.
    pub(crate) fn known_chunks(&self, after: Option<Chunk>) -> impl Iterator<Item = Chunk> {
        let disabled = self.disabled();
        let mut live = self
            .window_chunks()
            .filter(move |&(x, y)| {
                after.is_none_or(|(a, b)| {
                    if disabled {
                        (y, x) > (b, a)
                    } else {
                        (x, y) > (a, b)
                    }
                })
            })
            .peekable();
        let mut remembered = self.overview_explored.chunks(after).peekable();
        std::iter::from_fn(move || {
            if disabled {
                return live.next();
            }
            // Merge in order. When a chunk is in both, advance both.
            match (live.peek(), remembered.peek()) {
                (_, None) => live.next(),
                (Some(a), Some(b)) if a < b => live.next(),
                (Some(a), Some(b)) if a == b => {
                    live.next();
                    remembered.next()
                }
                _ => remembered.next(),
            }
        })
    }

    fn window_chunks(&self) -> impl Iterator<Item = Chunk> {
        self.view.iter().flat_map(move |view| {
            let r = view.region;
            let span = |min: i32, max: i32| min.div_euclid(CHUNK)..=(max - 1).div_euclid(CHUNK);
            let xs = span(r.min.x, r.max.x);
            let ys = span(r.min.y, r.max.y);
            let width = xs.clone().count();
            let (outer, inner) = if view.disabled { (ys, xs) } else { (xs, ys) };
            outer.enumerate().flat_map(move |(i, a)| {
                inner.clone().enumerate().filter_map(move |(j, b)| {
                    if view.disabled {
                        Some((b, a))
                    } else {
                        // The row mask is stored in row order, read in column order.
                        self.window
                            .get(j * width + i)
                            .is_some_and(|&rows| rows != 0)
                            .then_some((a, b))
                    }
                })
            })
        })
    }
}

impl FogMemory {
    pub(crate) fn storage_bytes(&self) -> usize {
        let chunks = self.explored.len()
            * (size_of::<(i32, i32)>() + size_of::<Box<Explored>>() + size_of::<Explored>());
        let view = self.view.as_ref().map_or(0, |v| {
            v.tiles.capacity() + v.overview.capacity() * size_of::<(u16, u8)>()
        });
        chunks
            + self.overview_explored.storage_bytes()
            + self.window.capacity() * size_of::<u32>()
            + view
    }
}
