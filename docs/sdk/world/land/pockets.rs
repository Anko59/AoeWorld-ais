//! Places nobody can walk out of, and the cheapest way out of one.
//!
//! `land_reachable` leaves buildings and trees out, because an army's road
//! goes round them. Here they count: a yard between houses, or between a house
//! and a wood, keeps whoever stands in it.
use super::{KnownLand, TileHasher};
use crate::{BuildingKind, World};
use aoe_core::{EntityId, TileCoord, TileRect};
use aoe_map::RegionGround;
use aoe_protocol::ConstructionState;
use std::{
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap, HashMap, HashSet},
    hash::BuildHasherDefault,
};

/// A ground that leads this many tiles away from somebody is open to them.
const OPEN_REACH: i32 = 256;
/// So many joined tiles are open ground too: an island, or a small map.
const OPEN_TILES: usize = 8_192;
const CHUNK: i32 = 32;
/// A diagonal step needs a free corner, so the four sides decide.
const SIDES: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];

type ByTile<T> = HashMap<TileCoord, T, BuildHasherDefault<TileHasher>>;
type Tiles = HashSet<TileCoord, BuildHasherDefault<TileHasher>>;

enum Step {
    Clear,
    Into(EntityId),
    Shut,
    /// Unexplored: nobody can say that the place is closed.
    Unknown,
}

struct Footing<'a> {
    world: &'a World,
    /// The building on a tile, or `None` for a tree or another resource.
    taken: ByTile<Option<EntityId>>,
    /// Map chunks whose resources are in `taken`.
    chunks: BTreeSet<(i32, i32)>,
    /// The ground of each tile seen, by its place in `grounds`.
    seen: ByTile<usize>,
    /// The tiles of a closed ground, or `None` for an open one.
    grounds: Vec<Option<Vec<TileCoord>>>,
}

impl<'a> Footing<'a> {
    fn new(world: &'a World) -> Self {
        let mut taken = ByTile::default();
        for building in world.buildings.values() {
            // A gate opens for somebody: it never shuts a place for good.
            if building.kind.is_gate() {
                continue;
            }
            let complete = building.construction == ConstructionState::Complete;
            let native = crate::rules::native_building(building.kind);
            let Some(rect) = native.collision_rect(building.footprint, complete) else {
                continue;
            };
            for y in rect.min.y..rect.max.y {
                for x in rect.min.x..rect.max.x {
                    taken.insert(TileCoord::new(x, y), Some(building.id));
                }
            }
        }
        Self {
            world,
            taken,
            chunks: BTreeSet::new(),
            seen: ByTile::default(),
            grounds: Vec::new(),
        }
    }

    fn standing(&mut self, tile: TileCoord) -> Option<Option<EntityId>> {
        let chunk = (tile.x.div_euclid(CHUNK), tile.y.div_euclid(CHUNK));
        if self.chunks.insert(chunk) {
            let area = TileRect::from_xywh(chunk.0 * CHUNK, chunk.1 * CHUNK, CHUNK, CHUNK);
            for node in self.world.nodes(None, Some(area)) {
                let left = self.world.amounts.get(&node.id).copied();
                if node.blocks_walk && left.unwrap_or(node.initial) > 0 {
                    self.taken.entry(node.tile).or_insert(None);
                }
            }
        }
        self.taken.get(&tile).copied()
    }

    fn step(&mut self, from: TileCoord, to: TileCoord) -> Step {
        let world = self.world;
        if !world.in_bounds(to) {
            return Step::Shut;
        }
        if !world.land_known(to) {
            let shut = world.fog.explored_exactly(to) && world.passable(to) == Some(false);
            return if shut { Step::Shut } else { Step::Unknown };
        }
        if world.map_hash.is_some() && !KnownLand(world).edge_clear(from, to) {
            return Step::Shut;
        }
        match self.standing(to) {
            None => Step::Clear,
            Some(None) => Step::Shut,
            Some(Some(building)) => Step::Into(building),
        }
    }

    /// The ground `start` lies on, by its place in `grounds`.
    fn ground(&mut self, start: TileCoord) -> usize {
        if let Some(&known) = self.seen.get(&start) {
            return known;
        }
        let own = self.grounds.len();
        self.grounds.push(None);
        self.seen.insert(start, own);
        let mut tiles = vec![start];
        // The farthest tile first: open ground leads away in a few steps, and
        // only a closed one is walked whole.
        let mut edge = BinaryHeap::from([(0, start.y, start.x)]);
        while let Some((away, y, x)) = edge.pop() {
            if away >= OPEN_REACH || tiles.len() >= OPEN_TILES {
                return own;
            }
            let from = TileCoord::new(x, y);
            for to in sides(from) {
                match self.step(from, to) {
                    Step::Unknown => return own,
                    Step::Shut | Step::Into(_) => continue,
                    Step::Clear => {}
                }
                match self.seen.get(&to) {
                    Some(&known) if known == own => {}
                    // Only an open ground is left before all of it is seen.
                    Some(_) => return own,
                    None => {
                        self.seen.insert(to, own);
                        tiles.push(to);
                        let away = (to.x - start.x).abs().max((to.y - start.y).abs());
                        edge.push((away, to.y, to.x));
                    }
                }
            }
        }
        tiles.sort_unstable_by_key(|tile| (tile.y, tile.x));
        self.grounds[own] = Some(tiles);
        own
    }

    fn open(&mut self, tile: TileCoord) -> bool {
        let ground = self.ground(tile);
        self.grounds[ground].is_none()
    }

    /// The cheapest way from a closed ground into the open for no more than
    /// `worth`: its first building, and the `price` of all on the way.
    fn way_out(
        &mut self,
        (from, worth): (TileCoord, u32),
        price: &dyn Fn(BuildingKind) -> Option<u32>,
    ) -> Option<(EntityId, u32)> {
        if self.open(from) {
            return None;
        }
        let world = self.world;
        let mut settled = Tiles::default();
        let mut queue = BinaryHeap::from([Reverse((0_u32, from.y, from.x, None))]);
        while let Some(Reverse((cost, y, x, first))) = queue.pop() {
            let at = TileCoord::new(x, y);
            if !settled.insert(at) {
                continue;
            }
            let inside = self.standing(at).flatten();
            if inside.is_none()
                && let Some(first) = first
                && self.open(at)
            {
                return Some((first, cost));
            }
            for to in sides(at) {
                if settled.contains(&to) {
                    continue;
                }
                let (first, toll) = match self.step(at, to) {
                    Step::Clear => (first, 0),
                    Step::Into(id) if inside == Some(id) => (first, 0),
                    Step::Into(id) => {
                        let own = world
                            .buildings
                            .get(&id)
                            .filter(|building| Some(building.player) == world.me);
                        let Some(toll) = own.and_then(|building| price(building.kind)) else {
                            continue;
                        };
                        (first.or(Some(id)), toll)
                    }
                    Step::Shut | Step::Unknown => continue,
                };
                // Nobody pays more than the soldiers are worth.
                if cost + toll <= worth {
                    queue.push(Reverse((cost + toll, to.y, to.x, first)));
                }
            }
        }
        None
    }
}

fn sides(at: TileCoord) -> impl Iterator<Item = TileCoord> {
    SIDES
        .into_iter()
        .map(move |(dx, dy)| TileCoord::new(at.x + dx, at.y + dy))
}

impl World {
    /// The closed grounds among those the tiles of `stand` lie on: all the
    /// tiles of each, from the top left. Buildings, trees and other resources
    /// shut a ground in; one that reaches unexplored land counts as open.
    pub fn closed_grounds(&self, stand: &[TileCoord]) -> Vec<Vec<TileCoord>> {
        let mut footing = Footing::new(self);
        for &tile in stand {
            if footing.standing(tile).is_none() {
                footing.ground(tile);
            }
        }
        footing.grounds.into_iter().flatten().collect()
    }

    /// The first of `places`, each a tile of a closed ground and what the
    /// soldiers there are worth, that has a way out for no more than that: its
    /// number, the first building on the cheapest way, and the `price` of all
    /// on it. Only buildings of this slot fall, and `price` gives `None` for a
    /// kind that has to stay. The buildings are read once for all places.
    pub fn way_out(
        &self,
        places: &[(TileCoord, u32)],
        price: &dyn Fn(BuildingKind) -> Option<u32>,
    ) -> Option<(usize, EntityId, u32)> {
        if places.is_empty() {
            return None;
        }
        let mut footing = Footing::new(self);
        places.iter().enumerate().find_map(|(number, &place)| {
            let (building, cost) = footing.way_out(place, price)?;
            Some((number, building, cost))
        })
    }
}
