//! Ground sampled from this slot's exact memory and downloaded terrain.
use super::{RegionChunk, TileCoord, World};
use aoe_map::{RegionGround, RegionTile};

const CHUNK: i32 = 32;
const SIDE: i32 = CHUNK + 2;

#[derive(Clone, Copy, Default)]
struct Cell {
    height: Option<i16>,
    bridge: Option<u16>,
}

impl Cell {
    fn open(self) -> bool {
        self.height.is_some() || self.bridge.is_some()
    }

    fn level_edge(self, next: Self) -> bool {
        self.height
            .zip(next.height)
            .is_some_and(|(a, b)| a.abs_diff(b) <= 1)
    }
}

pub(super) struct KnownLand<'a>(pub(super) &'a World);

impl RegionGround for KnownLand<'_> {
    fn tile(&self, tile: TileCoord) -> RegionTile {
        if self.0.land_known(tile) {
            RegionTile::Open
        } else {
            RegionTile::Blocked
        }
    }

    fn edge_clear(&self, from: TileCoord, to: TileCoord) -> bool {
        self.0
            .bridges
            .bridge_edge(from, to)
            .unwrap_or_else(|| self.0.catalog.land_edge(from, to))
    }

    fn diagonal_override(&self, from: TileCoord, to: TileCoord) -> Option<bool> {
        Some(self.0.bridges.bridge_edge(from, to).unwrap_or_else(|| {
            [TileCoord::new(from.x, to.y), TileCoord::new(to.x, from.y)]
                .into_iter()
                .all(|corner| self.0.land_known(corner) && self.0.catalog.land_edge(from, corner))
        }))
    }

    fn gate_owner(&self, _: u32) -> u32 {
        aoe_map::ANY_PLAYER
    }

    fn chunk(&self, (cx, cy): (i32, i32), _: (i32, i32)) -> Option<RegionChunk> {
        let mut cells = [Cell::default(); (SIDE * SIDE) as usize];
        let origin = TileCoord::new(cx * CHUNK, cy * CHUNK);
        for sy in cy - 1..=cy + 1 {
            for sx in cx - 1..=cx + 1 {
                self.capture((sx, sy), origin, &mut cells);
            }
        }
        let mut steps = [None; (CHUNK * CHUNK) as usize];
        for y in 0..CHUNK {
            for x in 0..CHUNK {
                let at = ((y + 1) * SIDE + x + 1) as usize;
                let from = cells[at];
                if !from.open() {
                    continue;
                }
                let mut mask = 0;
                for (bit, (dx, dy)) in RegionChunk::STEP_OFFSETS.into_iter().enumerate() {
                    let dest = cells[(at as i32 + dy * SIDE + dx) as usize];
                    if !dest.open() {
                        continue;
                    }
                    let clear = if from.bridge.is_some() || dest.bridge.is_some() {
                        let forward = (dy + 1) * 3 + dx + 1;
                        from.bridge.is_none_or(|b| b & (1 << forward) != 0)
                            && dest.bridge.is_none_or(|b| b & (1 << (8 - forward)) != 0)
                    } else {
                        from.level_edge(dest)
                            && (dx == 0
                                || dy == 0
                                || (from.level_edge(cells[(at as i32 + dx) as usize])
                                    && from.level_edge(cells[(at as i32 + dy * SIDE) as usize])))
                    };
                    if clear {
                        mask |= 1 << bit;
                    }
                }
                steps[(y * CHUNK + x) as usize] = Some(mask);
            }
        }
        Some(RegionChunk::from_open_steps(&steps))
    }
}

/// The ground that may be walked: everything not known to be blocked.
pub(super) struct MaybeLand<'a>(pub(super) &'a World);

impl RegionGround for MaybeLand<'_> {
    fn tile(&self, tile: TileCoord) -> RegionTile {
        if self.0.in_bounds(tile) && !self.0.known_blocked(tile) {
            RegionTile::Open
        } else {
            RegionTile::Blocked
        }
    }

    fn edge_clear(&self, from: TileCoord, to: TileCoord) -> bool {
        // An edge can be judged only between two known tiles.
        !(self.0.land_known(from) && self.0.land_known(to))
            || KnownLand(self.0).edge_clear(from, to)
    }

    fn diagonal_override(&self, from: TileCoord, to: TileCoord) -> Option<bool> {
        Some(self.0.bridges.bridge_edge(from, to).unwrap_or_else(|| {
            [TileCoord::new(from.x, to.y), TileCoord::new(to.x, from.y)]
                .into_iter()
                .all(|corner| !self.0.known_blocked(corner) && self.edge_clear(from, corner))
        }))
    }

    fn gate_owner(&self, _: u32) -> u32 {
        aoe_map::ANY_PLAYER
    }
}

impl KnownLand<'_> {
    fn capture(
        &self,
        key: (i32, i32),
        origin: TileCoord,
        cells: &mut [Cell; (SIDE * SIDE) as usize],
    ) {
        let fog = self.0.fog.exact_chunk(key);
        if fog.is_none() && !self.0.fog.disabled() {
            return;
        }
        let ground = self.0.catalog.ground_chunk(key);
        let min = TileCoord::new(key.0 * CHUNK, key.1 * CHUNK);
        for y in (origin.y - 1).max(min.y).max(0)
            ..(origin.y + CHUNK + 1).min(min.y + CHUNK).min(self.0.height)
        {
            for x in (origin.x - 1).max(min.x).max(0)
                ..(origin.x + CHUNK + 1).min(min.x + CHUNK).min(self.0.width)
            {
                let cell = ((y - min.y) * CHUNK + x - min.x) as usize;
                if !self.0.fog.disabled() && fog.is_none_or(|bits| bits[cell] == 0) {
                    continue;
                }
                let at = ((y - origin.y + 1) * SIDE + x - origin.x + 1) as usize;
                let height = ground.and_then(|tiles| {
                    let tile = tiles[cell];
                    tile.passable().then_some(tile.height())
                });
                cells[at] = Cell {
                    height,
                    bridge: self.0.bridges.bridge_connections(TileCoord::new(x, y)),
                };
            }
        }
    }
}
