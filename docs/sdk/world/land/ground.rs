//! Ground sampled from this slot's exact memory and downloaded terrain.
use super::{RegionChunk, TileCoord, World};
use crate::catalog::{Ground, GroundChunk};
use crate::fog::Explored;
use aoe_map::{RegionGround, RegionTile};

const CHUNK: i32 = 32;
const SIDE: i32 = CHUNK + 2;

struct Chunk<'a> {
    key: (i32, i32),
    fog: Option<&'a Explored>,
    terrain: Option<&'a GroundChunk>,
}

/// A villager walk often crosses a seam and comes straight back. Keep the
/// four chunks round a corner until the walk ends or moves on. Nothing from
/// this view is kept in the search state between turns.
#[derive(Default)]
pub(super) struct WalkGround<'a> {
    chunks: [Option<Chunk<'a>>; 4],
}

impl<'a> WalkGround<'a> {
    fn read(&mut self, world: &'a World, at: TileCoord) -> (bool, Option<Ground>) {
        let key = (at.x.div_euclid(CHUNK), at.y.div_euclid(CHUNK));
        let slot = &mut self.chunks[((key.0 & 1) + 2 * (key.1 & 1)) as usize];
        slot.take_if(|chunk| chunk.key != key);
        let chunk = slot.get_or_insert_with(|| Chunk {
            key,
            fog: world.fog.exact_chunk(key),
            terrain: world.catalog.ground_chunk(key),
        });
        let i = (at.y.rem_euclid(CHUNK) * CHUNK + at.x.rem_euclid(CHUNK)) as usize;
        let explored = world.fog.disabled() || chunk.fog.is_some_and(|bits| bits[i] != 0);
        (explored, chunk.terrain.map(|tiles| tiles[i]))
    }

    /// Unknown ground ends a search for a closed yard. A deck can make
    /// a known tile walkable even when its terrain chunk has not arrived.
    pub(super) fn step(
        &mut self,
        world: &'a World,
        from: TileCoord,
        to: TileCoord,
    ) -> Option<bool> {
        if !world.in_bounds(to) {
            return Some(false);
        }
        if world.map_hash.is_none() {
            return Some(true);
        }
        let (explored, next) = self.read(world, to);
        if !explored {
            return None;
        }
        if let Some(clear) = world.bridges.bridge_edge(from, to) {
            return world.passable(to).map(|open| open && clear);
        }
        let next = next?;
        Some(
            self.read(world, from)
                .1
                .is_some_and(|here| here.land_edge(next)),
        )
    }
}

#[derive(Clone, Copy, Default)]
struct Cell {
    height: Option<i16>,
    bridge: Option<u16>,
    unknown: bool,
}

impl Cell {
    fn open(self) -> bool {
        self.unknown || self.height.is_some() || self.bridge.is_some()
    }

    fn level_edge(self, next: Self) -> bool {
        self.height
            .zip(next.height)
            .is_some_and(|(a, b)| a.abs_diff(b) <= 1)
    }

    fn bridge_edge(self, next: Self, dx: i32, dy: i32) -> bool {
        let forward = (dy + 1) * 3 + dx + 1;
        self.bridge.is_none_or(|b| b & (1 << forward) != 0)
            && next.bridge.is_none_or(|b| b & (1 << (8 - forward)) != 0)
    }

    // A diagonal without a deck must also be able to take each side.
    // KnownLand judges those two steps on terrain alone. MaybeLand allows
    // unknown ground and checks the direction of a deck on either side.
    fn corner(self, next: Self, dx: i32, dy: i32, maybe: bool) -> bool {
        if !maybe {
            return self.level_edge(next);
        }
        next.open()
            && (self.unknown
                || next.unknown
                || if next.bridge.is_some() {
                    self.bridge_edge(next, dx, dy)
                } else {
                    self.level_edge(next)
                })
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

    fn chunk(&self, key: (i32, i32), _: (i32, i32)) -> Option<RegionChunk> {
        Some(self.read_chunk(key, false))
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

    fn chunk(&self, key: (i32, i32), _: (i32, i32)) -> Option<RegionChunk> {
        Some(KnownLand(self.0).read_chunk(key, true))
    }
}

impl KnownLand<'_> {
    /// One fog and terrain lookup per contributing chunk, including
    /// the one-tile border shared with neighbouring chunks.
    fn read_chunk(&self, (cx, cy): (i32, i32), maybe: bool) -> RegionChunk {
        let mut cells = [Cell::default(); (SIDE * SIDE) as usize];
        let origin = TileCoord::new(cx * CHUNK, cy * CHUNK);
        for sy in cy - 1..=cy + 1 {
            for sx in cx - 1..=cx + 1 {
                self.capture((sx, sy), origin, &mut cells, maybe);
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
                    let diagonal = dx != 0 && dy != 0;
                    let unknown = from.unknown || dest.unknown;
                    let clear = if from.bridge.is_some() || dest.bridge.is_some() {
                        // Only the diagonal override still applies to an
                        // unknown endpoint. A straight step may go on.
                        (unknown && !diagonal) || from.bridge_edge(dest, dx, dy)
                    } else {
                        (unknown || from.level_edge(dest))
                            && (!diagonal
                                || (from.corner(cells[(at as i32 + dx) as usize], dx, 0, maybe)
                                    && from.corner(
                                        cells[(at as i32 + dy * SIDE) as usize],
                                        0,
                                        dy,
                                        maybe,
                                    )))
                    };
                    if clear {
                        mask |= 1 << bit;
                    }
                }
                steps[(y * CHUNK + x) as usize] = Some(mask);
            }
        }
        RegionChunk::from_open_steps(&steps)
    }

    fn capture(
        &self,
        key: (i32, i32),
        origin: TileCoord,
        cells: &mut [Cell; (SIDE * SIDE) as usize],
        maybe: bool,
    ) {
        let fog = self.0.fog.exact_chunk(key);
        let all = self.0.fog.disabled();
        if !maybe && fog.is_none() && !all {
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
                let explored = all || fog.is_some_and(|bits| bits[cell] != 0);
                if !maybe && !explored {
                    continue;
                }
                let at = ((y - origin.y + 1) * SIDE + x - origin.x + 1) as usize;
                let height = ground.filter(|_| explored).and_then(|tiles| {
                    let tile = tiles[cell];
                    tile.passable().then_some(tile.height())
                });
                let bridge = self.0.bridges.bridge_connections(TileCoord::new(x, y));
                cells[at] = Cell {
                    height,
                    bridge,
                    unknown: maybe && (!explored || (ground.is_none() && bridge.is_none())),
                };
            }
        }
    }
}
