//! Resource nodes read from public map chunks, the same terrain the browser
//! downloads. A node is exposed to a bot only once its tile is explored.
use aoe_core::{TileCoord, TileRect};
use aoe_map::{
    CompactChunk, LandscapeChunk, NavigationSnapshot, ObjectKind, ResourceKind as MapKind,
    WaterKind,
};
use aoe_protocol::ResourceKind;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Node {
    pub id: u64,
    pub tile: TileCoord,
    pub kind: ResourceKind,
    pub initial: u16,
    pub blocks_walk: bool,
}

/// The first resource id of the starting kit (bit 37, see `aoe_map::ResourceNode::starting`).
pub(crate) const STARTING_ID_BASE: u64 = 1 << 37;

impl Node {
    fn from_map(node: aoe_map::ResourceNode) -> Self {
        Self {
            id: node.id,
            tile: node.tile,
            kind: map_kind(node.kind),
            initial: node.initial_amount,
            blocks_walk: !matches!(node.object, ObjectKind::ShoreFish | ObjectKind::DeepFish),
        }
    }

    /// A starting-kit node (berries, gold, stone, trees placed beside a village)
    /// is not in any map chunk: its id alone says what and where it is.
    pub(crate) fn from_starting_id(id: u64) -> Option<Self> {
        let node = aoe_map::ResourceNode::starting_from_id(id)?;
        Some(Self {
            id,
            tile: node.tile,
            kind: map_kind(node.kind),
            initial: node.initial_amount,
            blocks_walk: true,
        })
    }
}

fn map_kind(kind: MapKind) -> ResourceKind {
    match kind {
        MapKind::Food => ResourceKind::Food,
        MapKind::Wood => ResourceKind::Wood,
        MapKind::Gold => ResourceKind::Gold,
        MapKind::Stone => ResourceKind::Stone,
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Ground {
    // Keep the full signed height without padding every cell to i16 alignment.
    height: [u8; 2],
    flags: u8,
}

impl Ground {
    const PASSABLE: u8 = 1;
    const WATER: u8 = 2;
    const DRY: u8 = 4;

    fn new(height: i16, kind: WaterKind, passable: bool, walkable_surface: bool) -> Self {
        let water = kind != WaterKind::None;
        let dry = !water && passable;
        Self {
            height: height.to_le_bytes(),
            flags: (u8::from(passable && walkable_surface) * Self::PASSABLE)
                | (u8::from(water) * Self::WATER)
                | (u8::from(dry) * Self::DRY),
        }
    }

    pub(crate) fn passable(self) -> bool {
        self.flags & Self::PASSABLE != 0
    }

    pub(crate) fn height(self) -> i16 {
        i16::from_le_bytes(self.height)
    }

    pub(crate) fn land_edge(self, next: Self) -> bool {
        self.passable() && next.passable() && self.height().abs_diff(next.height()) <= 1
    }

    pub(crate) fn water(self) -> bool {
        self.flags & Self::WATER != 0
    }

    pub(crate) fn dry(self) -> bool {
        self.flags & Self::DRY != 0
    }
}

fn chunk_index(tile: TileCoord) -> usize {
    (tile.y.rem_euclid(32) * 32 + tile.x.rem_euclid(32)) as usize
}

type ChunkKey = (i32, i32);

fn chunk_key(tile: TileCoord) -> ChunkKey {
    (tile.x.div_euclid(32), tile.y.div_euclid(32))
}

/// A local search visits only the requested columns and the loaded chunks in
/// each column's y range. For a very wide query on a sparse map it costs less
/// to check the known keys than to seek across every empty column.
fn chunks_in<T>(
    chunks: &BTreeMap<ChunkKey, T>,
    area: Option<TileRect>,
) -> impl Iterator<Item = &T> {
    let ((x0, y0), (x1, y1)) = area.map_or(((i32::MIN, i32::MIN), (i32::MAX, i32::MAX)), |rect| {
        let last = TileCoord::new(rect.max.x.saturating_sub(1), rect.max.y.saturating_sub(1));
        (chunk_key(rect.min), chunk_key(last))
    });
    let scan = area.is_none() || x1.saturating_sub(x0) as usize >= chunks.len();
    let local = (!scan && y0 <= y1)
        .then_some(x0..=x1)
        .into_iter()
        .flatten()
        .flat_map(move |x| chunks.range((x, y0)..=(x, y1)));
    let sparse = scan
        .then(|| chunks.iter())
        .into_iter()
        .flatten()
        .filter(move |&(&(x, y), _)| (x0..=x1).contains(&x) && (y0..=y1).contains(&y));
    local.chain(sparse).map(|(_, value)| value)
}

/// Only the resource feed describes village kits. Index the locations in the
/// seat that learned them, separately from the shared terrain. Amount changes
/// (including exhaustion and regrowth) need no index update.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct StartingNodes(BTreeMap<ChunkKey, Vec<Node>>);

impl StartingNodes {
    pub(crate) fn insert(&mut self, node: Node) {
        self.0.entry(chunk_key(node.tile)).or_default().push(node);
    }

    pub(crate) fn nodes(
        &self,
        kind: Option<ResourceKind>,
        area: Option<TileRect>,
    ) -> impl Iterator<Item = Node> + '_ {
        chunks_in(&self.0, area)
            .flatten()
            .copied()
            .filter(move |node| kind.is_none_or(|k| node.kind == k))
    }
}

/// Keep each kind together so looking for fish skips an entire forest.
#[derive(Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
struct ChunkNodes([nodes::Group; 4]);

impl FromIterator<Node> for ChunkNodes {
    fn from_iter<I: IntoIterator<Item = Node>>(nodes: I) -> Self {
        let mut groups: [Vec<Node>; 4] = Default::default();
        for node in nodes {
            groups[node.kind as usize].push(node);
        }
        Self(groups.map(nodes::Group::pack))
    }
}

impl ChunkNodes {
    fn matching(&self, kind: Option<ResourceKind>) -> impl Iterator<Item = Node> + '_ {
        let groups = match kind {
            Some(kind) => std::slice::from_ref(&self.0[kind as usize]),
            None => self.0.as_slice(),
        };
        groups.iter().flat_map(nodes::Group::iter)
    }
}

mod ground;
mod nodes;
pub(crate) use ground::GroundChunk;

/// The immutable ground and resources the SDK reads from a public map chunk.
#[derive(Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TerrainObservation {
    pub(crate) key: (i32, i32),
    ground: GroundChunk,
    nodes: ChunkNodes,
}

impl TerrainObservation {
    /// The public fields of one prepared map chunk, before the catalog
    /// applies the slot's own exploration and resource updates.
    pub fn from_snapshot(snapshot: &NavigationSnapshot, key: (i32, i32)) -> Option<Self> {
        let mut ground = [Ground::default(); 1024];
        let mut nodes = Vec::new();
        for (index, cell) in snapshot.terrain_chunk(key)?.enumerate() {
            let Some((walk, water)) = cell else { continue };
            ground[index] = Ground::new(
                walk.game_height_level,
                water,
                walk.passable,
                walk.walkable_surface,
            );
            if let Some(node) = walk.node {
                nodes.push(Node::from_map(node));
            }
        }
        Some(Self {
            key,
            ground: GroundChunk::pack(ground),
            nodes: nodes.into_iter().collect(),
        })
    }

    pub fn from_landscape(chunk: &LandscapeChunk) -> Self {
        let mut ground = [Ground::default(); 1024];
        for tile in &chunk.tiles {
            let terrain = tile.terrain;
            ground[chunk_index(tile.tile)] = Ground::new(
                terrain.game_height_level,
                terrain.water,
                terrain.passable,
                terrain.surface.walkable(),
            );
        }
        let nodes = chunk
            .resources
            .iter()
            .map(|resource| Node::from_map(resource.node))
            .collect();
        Self {
            key: (chunk.x, chunk.y),
            ground: GroundChunk::pack(ground),
            nodes,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ResourceCatalog {
    /// Seats share the immutable ground and nodes. Fog and remaining amounts
    /// belong to each World and are applied when it answers a query.
    chunks: BTreeMap<(i32, i32), Arc<TerrainObservation>>,
    /// Fetches in flight.
    requested: BTreeSet<(i32, i32)>,
}

impl ResourceCatalog {
    /// Chunks not yet requested, marked as requested (at most `limit`).
    pub(crate) fn take_wanted(
        &mut self,
        wanted: impl IntoIterator<Item = ChunkKey>,
        limit: usize,
    ) -> Vec<ChunkKey> {
        let fresh: Vec<_> = wanted
            .into_iter()
            .filter(|chunk| !self.chunks.contains_key(chunk) && !self.requested.contains(chunk))
            .take(limit)
            .collect();
        self.requested.extend(fresh.iter().copied());
        fresh
    }

    /// Allows a failed chunk to be requested again.
    pub(crate) fn forget(&mut self, chunk: (i32, i32)) {
        self.requested.remove(&chunk);
    }

    pub(crate) fn insert(&mut self, chunk: &CompactChunk) -> Result<(), String> {
        let landscape: LandscapeChunk = chunk.decode().map_err(|error| error.to_string())?;
        self.insert_observation(Arc::new(TerrainObservation::from_landscape(&landscape)));
        Ok(())
    }

    pub(crate) fn insert_observation(&mut self, observation: Arc<TerrainObservation>) {
        let key = observation.key;
        self.requested.remove(&key);
        self.chunks.insert(key, observation);
    }

    pub(crate) fn nodes(
        &self,
        kind: Option<ResourceKind>,
        area: Option<TileRect>,
    ) -> impl Iterator<Item = Node> + '_ {
        chunks_in(&self.chunks, area).flat_map(move |chunk| chunk.nodes.matching(kind))
    }

    /// The public physical step rule, including cliff ledges between tiles.
    pub(crate) fn land_edge(&self, from: TileCoord, to: TileCoord) -> bool {
        match (self.ground_at(from), self.ground_at(to)) {
            (Some(a), Some(b)) => a.land_edge(b),
            _ => false,
        }
    }

    pub(crate) fn water(&self, tile: TileCoord) -> Option<bool> {
        self.ground_at(tile).map(Ground::water)
    }

    pub fn loaded_chunks(&self) -> usize {
        self.chunks.len()
    }

    pub(crate) fn ground_chunk(&self, chunk: (i32, i32)) -> Option<&GroundChunk> {
        #[cfg(test)]
        CHUNK_LOOKUPS.with(|n| n.set(n.get() + 1));
        self.chunks
            .get(&chunk)
            .map(|observation| &observation.ground)
    }

    fn ground_at(&self, tile: TileCoord) -> Option<Ground> {
        let chunk = self.ground_chunk((tile.x.div_euclid(32), tile.y.div_euclid(32)))?;
        Some(chunk[chunk_index(tile)])
    }

    /// Whether ground units can walk on `tile`, if its chunk has been read.
    pub fn passable(&self, tile: TileCoord) -> Option<bool> {
        self.ground_at(tile).map(Ground::passable)
    }

    #[cfg(test)]
    pub(crate) fn dock_terrain(&self, tile: TileCoord) -> Option<(bool, bool)> {
        let ground = self.ground_at(tile)?;
        Some((ground.dry(), ground.water()))
    }
}

// Chunk-map lookups this thread made, for tests that pin a search's cost.
#[cfg(test)]
thread_local! {
    pub(crate) static CHUNK_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests;

impl ResourceCatalog {
    pub(crate) fn index_bytes(&self) -> usize {
        self.chunks.len() * size_of::<(ChunkKey, Arc<TerrainObservation>)>()
            + self.requested.len() * size_of::<ChunkKey>()
    }
}

impl TerrainObservation {
    /// Retained public ground and node lists. The host can count this once
    /// on insertion, regardless of how many seats have seen this chunk.
    pub fn storage_bytes(&self) -> usize {
        size_of::<Self>()
            + self.ground.storage_bytes()
            + self
                .nodes
                .0
                .iter()
                .map(nodes::Group::storage_bytes)
                .sum::<usize>()
    }
}
