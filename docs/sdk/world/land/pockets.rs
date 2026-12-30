//! Places nobody can walk out of, and the cheapest way out of one.
//!
//! `land_reachable` leaves buildings and trees out, because an army's road
//! goes round them. Here they count: a yard between houses, or between a house
//! and a wood, keeps whoever stands in it.
use super::{KnownLand, TileHasher};
use crate::{BuildingKind, UnitKind, World};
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
    /// How far a walk leads away from its start before the ground counts as
    /// open. Kept walks use size alone, which no start changes.
    reach: i32,
    memo: Walked,
}

/// What has been walked. No tile is walked twice.
#[derive(Debug, Default)]
struct Walked {
    /// The building on a tile, or `None` for a tree or another resource.
    taken: ByTile<Option<EntityId>>,
    /// Map chunks whose resources are in `taken`.
    chunks: BTreeSet<(i32, i32)>,
    /// The ground of each tile seen, by its place in `grounds`.
    seen: ByTile<usize>,
    /// The tiles of a closed ground, or `None` for an open one.
    grounds: Vec<Option<Vec<TileCoord>>>,
    /// The searches that took this walk over from an earlier one.
    #[cfg(test)]
    reuses: usize,
}

impl<'a> Footing<'a> {
    fn new(world: &'a World) -> Self {
        let mut taken = ByTile::default();
        for building in world.buildings.values() {
            let shut = blocks(building.kind, building.footprint, building.construction);
            for tile in shut.into_iter().flat_map(tiles_of) {
                taken.insert(tile, Some(building.id));
            }
        }
        Self {
            world,
            reach: OPEN_REACH,
            memo: Walked {
                taken,
                ..Walked::default()
            },
        }
    }

    fn standing(&mut self, tile: TileCoord) -> Option<Option<EntityId>> {
        let chunk = (tile.x.div_euclid(CHUNK), tile.y.div_euclid(CHUNK));
        if self.memo.chunks.insert(chunk) {
            let area = TileRect::from_xywh(chunk.0 * CHUNK, chunk.1 * CHUNK, CHUNK, CHUNK);
            let world = self.world;
            for node in world.nodes(None, Some(area)) {
                let left = world.amounts.get(&node.id).copied();
                if node.blocks_walk && left.unwrap_or(node.initial) > 0 {
                    self.memo.taken.entry(node.tile).or_insert(None);
                }
            }
        }
        self.memo.taken.get(&tile).copied()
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
        if let Some(&known) = self.memo.seen.get(&start) {
            return known;
        }
        let own = self.memo.grounds.len();
        self.memo.grounds.push(None);
        self.memo.seen.insert(start, own);
        let mut tiles = vec![start];
        // The farthest tile first: open ground leads away in a few steps, and
        // only a closed one is walked whole.
        let mut edge = BinaryHeap::from([(0, start.y, start.x)]);
        while let Some((away, y, x)) = edge.pop() {
            if away >= self.reach || tiles.len() >= OPEN_TILES {
                return own;
            }
            let from = TileCoord::new(x, y);
            for to in sides(from) {
                match self.step(from, to) {
                    Step::Unknown => return own,
                    Step::Shut | Step::Into(_) => continue,
                    Step::Clear => {}
                }
                match self.memo.seen.get(&to) {
                    Some(&known) if known == own => {}
                    // Only an open ground is left before all of it is seen.
                    Some(_) => return own,
                    None => {
                        self.memo.seen.insert(to, own);
                        tiles.push(to);
                        let away = (to.x - start.x).abs().max((to.y - start.y).abs());
                        edge.push((away, to.y, to.x));
                    }
                }
            }
        }
        if tiles.len() >= OPEN_TILES {
            return own;
        }
        tiles.sort_unstable_by_key(|tile| (tile.y, tile.x));
        self.memo.grounds[own] = Some(tiles);
        own
    }

    fn open(&mut self, tile: TileCoord) -> bool {
        let ground = self.ground(tile);
        self.memo.grounds[ground].is_none()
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

/// What the villagers of a slot can walk to, small enough to keep: one tile of
/// each part of the open land and the first tile of each closed ground.
#[derive(Clone, Debug, Default)]
pub(crate) struct Villagers {
    open: Vec<TileCoord>,
    closed: BTreeSet<(i32, i32)>,
}

/// Where this slot's villagers can walk to, for judging building places.
pub(crate) struct Builders<'a> {
    footing: Footing<'a>,
    pub(crate) villagers: Villagers,
    /// Each tile beside a site is judged once: neighbouring sites share them.
    tiles: ByTile<bool>,
}

/// The walked ground, which holds until something changes on land it reached,
/// and what the searches of one turn read on it.
#[derive(Debug)]
pub(crate) struct Turn {
    /// The tick `villagers` and `tiles` were read at; `None` to read again.
    tick: Option<u64>,
    walked: Walked,
    villagers: Villagers,
    tiles: ByTile<bool>,
}

/// The tiles a building blocks before and after a change of it.
pub(crate) type Change = (Option<TileRect>, Option<TileRect>);

/// The tiles `building` shuts, if any.
pub(crate) fn blocks(
    kind: BuildingKind,
    footprint: TileRect,
    construction: ConstructionState,
) -> Option<TileRect> {
    // A gate opens for somebody: it never shuts a place for good.
    if kind.is_gate() {
        return None;
    }
    let complete = construction == ConstructionState::Complete;
    crate::rules::native_building(kind).collision_rect(footprint, complete)
}

fn tiles_of(rect: TileRect) -> impl Iterator<Item = TileCoord> {
    (rect.min.y..rect.max.y)
        .flat_map(move |y| (rect.min.x..rect.max.x).map(move |x| TileCoord::new(x, y)))
}

impl Turn {
    pub(crate) fn read_chunk_again(&mut self, key: (i32, i32)) {
        self.walked.chunks.remove(&key);
    }

    pub(crate) fn read_again(&mut self) {
        self.tick = None;
    }

    /// Whether no tile of `areas`, or beside them, has been walked. The
    /// resources of the chunks they cover are read again when next needed.
    pub(crate) fn keeps(&mut self, areas: &[TileRect]) -> bool {
        let walked = &mut self.walked;
        let touched = areas.iter().any(|area| {
            let beside = TileRect::new(
                TileCoord::new(area.min.x - 1, area.min.y - 1),
                TileCoord::new(area.max.x + 1, area.max.y + 1),
            );
            tiles_of(beside).any(|tile| walked.seen.contains_key(&tile))
        });
        walked.chunks.retain(|&(x, y)| {
            !areas.iter().any(|area| {
                area.min.x < (x + 1) * CHUNK
                    && area.max.x > x * CHUNK
                    && area.min.y < (y + 1) * CHUNK
                    && area.max.y > y * CHUNK
            })
        });
        self.tick = None;
        !touched
    }

    /// Move a building's tiles in the kept walk.
    pub(crate) fn block(&mut self, id: EntityId, old: Option<TileRect>, new: Option<TileRect>) {
        for tile in old.into_iter().flat_map(tiles_of) {
            // A wall put up in its place may hold the tile already.
            if self.walked.taken.get(&tile) == Some(&Some(id)) {
                self.walked.taken.remove(&tile);
            }
        }
        for tile in new.into_iter().flat_map(tiles_of) {
            self.walked.taken.insert(tile, Some(id));
        }
    }
}

impl Drop for Builders<'_> {
    fn drop(&mut self) {
        let world = self.footing.world;
        if let Ok(mut turn) = world.site_search.turn.try_lock() {
            *turn = Some(Turn {
                tick: Some(world.tick),
                walked: std::mem::take(&mut self.footing.memo),
                villagers: std::mem::take(&mut self.villagers),
                tiles: std::mem::take(&mut self.tiles),
            });
        }
    }
}

impl Builders<'_> {
    /// Whether some villager can walk to a tile beside `rect`.
    pub(crate) fn reach(&mut self, rect: TileRect) -> bool {
        let across = (rect.min.x..rect.max.x).flat_map(|x| [(x, rect.min.y - 1), (x, rect.max.y)]);
        let along = (rect.min.y..rect.max.y).flat_map(|y| [(rect.min.x - 1, y), (rect.max.x, y)]);
        across
            .chain(along)
            .any(|(x, y)| self.walkable(TileCoord::new(x, y)))
    }

    fn walkable(&mut self, tile: TileCoord) -> bool {
        if let Some(&known) = self.tiles.get(&tile) {
            return known;
        }
        let world = self.footing.world;
        let walkable = world.in_bounds(tile)
            && !world.known_blocked(tile)
            && self.footing.standing(tile).is_none()
            && {
                let ground = self.footing.ground(tile);
                match &self.footing.memo.grounds[ground] {
                    Some(tiles) => self.villagers.closed.contains(&(tiles[0].y, tiles[0].x)),
                    None => self
                        .villagers
                        .open
                        .iter()
                        .any(|&from| world.land_may_reach(from, tile)),
                }
            };
        self.tiles.insert(tile, walkable);
        walkable
    }
}

fn sides(at: TileCoord) -> impl Iterator<Item = TileCoord> {
    SIDES
        .into_iter()
        .map(move |(dx, dy)| TileCoord::new(at.x + dx, at.y + dy))
}

impl World {
    /// `None` when no villager of this slot stands on known land: then there
    /// is nothing to judge a building place by.
    pub(crate) fn builders(&self) -> Option<Builders<'_>> {
        let kept = self
            .site_search
            .turn
            .try_lock()
            .ok()
            .and_then(|mut turn| turn.take());
        #[cfg(test)]
        let kept = kept.map(|mut turn| {
            turn.walked.reuses += 1;
            turn
        });
        let mut footing = match kept {
            Some(turn) if turn.tick == Some(self.tick) => {
                return Some(Builders {
                    footing: Footing {
                        world: self,
                        reach: i32::MAX,
                        memo: turn.walked,
                    },
                    villagers: turn.villagers,
                    tiles: turn.tiles,
                });
            }
            Some(turn) => Footing {
                world: self,
                reach: i32::MAX,
                memo: turn.walked,
            },
            None => Footing {
                reach: i32::MAX,
                ..Footing::new(self)
            },
        };
        let mut villagers = Villagers::default();
        // Villagers on one walked ground are asked about once.
        let mut met = BTreeSet::new();
        for unit in self.own_units(Some(UnitKind::Villager)) {
            let tile = unit.tile();
            if !self.land_known(tile) || footing.standing(tile).is_some() {
                continue;
            }
            let ground = footing.ground(tile);
            if let Some(tiles) = &footing.memo.grounds[ground] {
                villagers.closed.insert((tiles[0].y, tiles[0].x));
            } else if met.insert(ground)
                && !villagers
                    .open
                    .iter()
                    .any(|&from| self.land_may_reach(from, tile))
            {
                villagers.open.push(tile);
            }
        }
        (!villagers.open.is_empty() || !villagers.closed.is_empty()).then(|| Builders {
            footing,
            villagers,
            tiles: ByTile::default(),
        })
    }

    /// The tiles the build-site searches of this turn have walked, and how
    /// many of those searches went on from an earlier one's walk.
    #[cfg(test)]
    pub(crate) fn walked(&self) -> (usize, usize) {
        let turn = self.site_search.turn.lock().ok();
        turn.and_then(|turn| {
            let walked = &turn.as_ref()?.walked;
            Some((walked.seen.len(), walked.reuses))
        })
        .unwrap_or_default()
    }

    /// Whether villagers standing as `now` reach nothing that they did not
    /// reach standing as `before`.
    pub(crate) fn reach_no_more(&self, before: &Villagers, now: &Villagers) -> bool {
        now.closed.is_subset(&before.closed)
            && now.open.iter().all(|&to| {
                before
                    .open
                    .iter()
                    .any(|&from| self.land_may_reach(from, to))
            })
    }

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
        footing.memo.grounds.into_iter().flatten().collect()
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
