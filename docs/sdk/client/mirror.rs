//! The in-process client state: what a socket session keeps (the world model,
//! the follow-view subscription, the wanted map chunks) without the socket.
//! The socket session and a seat played inside the server use this one code.
use crate::{client::ViewPolicy, events::Event, model::UnitKind, world::World};
use aoe_core::{TileCoord, TileRect};
use aoe_map::CompactChunk;
use aoe_protocol::{GameplayClientMessage, GameplayServerMessage};
use std::sync::Arc;

#[path = "observation.rs"]
mod observation;
pub use observation::{Observation, ResourceObservation};

/// Ticks a window is held before the follow view may ask for another.
pub(crate) const RESUBSCRIBE_MIN_TICKS: u64 = 20;
const RESUBSCRIBE_DRIFT: i32 = 12;

/// A client's model of the match: fed the server's messages, it reports what
/// happened and what the client should ask for next.
pub struct Mirror {
    world: World,
    policy: ViewPolicy,
    view: TileRect,
    view_tick: u64,
    requested: Requests,
}

/// All terrain through this key is loaded or in flight. New keys or
/// failed transfers can precede the cursor and require a fresh scan.
#[derive(Clone, Copy)]
enum Requests {
    Start,
    Through(u64, (i32, i32)),
    Complete(u64),
}

impl Mirror {
    /// Join at subscription 1. Reject non-welcome messages and unsupported world dimensions.
    pub fn new(welcome: &GameplayServerMessage) -> Option<Mirror> {
        let mut world = World::from_welcome(welcome)?;
        world.subscription = 1;
        let view = initial_region(&world);
        Some(Mirror {
            world,
            policy: ViewPolicy::default(),
            view,
            view_tick: 0,
            requested: Requests::Start,
        })
    }

    /// The `Subscribe` that opens revision 1.
    pub fn first_subscribe(&self) -> GameplayClientMessage {
        GameplayClientMessage::Subscribe {
            revision: 1,
            region: self.view,
            unit_zoom: false,
        }
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    /// Add the public rules of the slot this mirror joined.
    pub fn set_civilisation(&mut self, rules: crate::rules::Civilisation) {
        self.world.civilisation = Some(Arc::new(rules));
    }

    pub fn policy(&self) -> ViewPolicy {
        self.policy
    }

    /// Changes the follow policy; the next frame may resubscribe at once.
    pub fn set_policy(&mut self, policy: ViewPolicy) {
        self.policy = policy;
        self.view_tick = 0;
    }

    /// Centers the view on `tile`, or restores `default` (a connection's own
    /// policy) when `None`.
    pub fn focus_view(&mut self, tile: Option<TileCoord>, default: ViewPolicy) {
        let size = self.world.map_size();
        self.set_policy(focus_policy(default, size, tile));
    }

    /// Folds one server message into the model and reports what happened.
    pub fn apply(&mut self, message: GameplayServerMessage) -> Vec<Event> {
        self.world.apply(message)
    }

    /// The next `Subscribe` the follow view wants, at most once per drift.
    pub fn take_subscribe(&mut self) -> Option<GameplayClientMessage> {
        let world = &mut self.world;
        if !world.snapshot_seen || world.tick < self.view_tick + RESUBSCRIBE_MIN_TICKS {
            return None;
        }
        let want = desired_region(world, self.policy)?;
        if !drifted(want, self.view) {
            return None;
        }
        self.view = want;
        self.view_tick = world.tick;
        world.asked = world.asked.max(world.subscription) + 1;
        Some(GameplayClientMessage::Subscribe {
            revision: world.asked,
            region: want,
            unit_zoom: false,
        })
    }

    /// Map hash and chunk of what the fog knows and was not yet requested,
    /// at most `limit`; empty until the fog changed.
    pub fn wanted_chunks(&mut self, limit: usize) -> Vec<([u8; 32], (i32, i32))> {
        let world = &mut self.world;
        if !world.fog_dirty {
            return Vec::new();
        }
        world.fog_dirty = false;
        let Some(hash) = world.map_hash else {
            return Vec::new();
        };
        let revision = world.fog.terrain_revision();
        if limit == 0 {
            return Vec::new();
        }
        let after = match self.requested {
            Requests::Complete(held) if held == revision => return Vec::new(),
            Requests::Through(held, key) if held == revision => Some(key),
            _ => None,
        };
        let chunks = world.fog.known_chunks(after);
        let fresh = Arc::make_mut(&mut world.catalog).take_wanted(chunks, limit);
        self.requested = if fresh.len() == limit {
            Requests::Through(revision, fresh[limit - 1])
        } else {
            Requests::Complete(revision)
        };
        fresh.into_iter().map(|chunk| (hash, chunk)).collect()
    }

    /// A fetched chunk; a failed fetch lets it be requested again.
    pub fn insert_chunk(&mut self, chunk: (i32, i32), result: Result<CompactChunk, String>) {
        let loaded = result
            .and_then(|data| self.world.insert_land_chunk(&data))
            .is_ok();
        self.finish_chunk(chunk, loaded);
    }

    /// Installs the same public terrain from a shared in-process observation.
    pub fn insert_observation(
        &mut self,
        chunk: (i32, i32),
        result: Result<Arc<crate::TerrainObservation>, String>,
    ) {
        let loaded = result
            .map(|observation| self.world.insert_terrain_observation(observation))
            .is_ok();
        self.finish_chunk(chunk, loaded);
    }

    fn finish_chunk(&mut self, chunk: (i32, i32), loaded: bool) {
        if !loaded {
            self.requested = Requests::Start;
            Arc::make_mut(&mut self.world.catalog).forget(chunk);
        }
        self.world.fog_dirty = true;
    }
}

/// The policy that centers a view on `tile` (same size as `default`'s window),
/// or `default` itself without one.
pub(crate) fn focus_policy(
    default: ViewPolicy,
    (map_width, map_height): (i32, i32),
    tile: Option<TileCoord>,
) -> ViewPolicy {
    let Some(tile) = tile else {
        return default;
    };
    let (width, height) = match default {
        ViewPolicy::Follow { max_side, .. } => (max_side, max_side),
        ViewPolicy::Fixed(rect) => (rect.width(), rect.height()),
    };
    let bound = |span: i32, limit| {
        span.clamp(16, aoe_protocol::MAX_SUBSCRIPTION_TILES)
            .min(limit)
    };
    let (width, height) = (bound(width, map_width), bound(height, map_height));
    let x = tile.x.saturating_sub(width / 2).clamp(0, map_width - width);
    let y = tile
        .y
        .saturating_sub(height / 2)
        .clamp(0, map_height - height);
    ViewPolicy::Fixed(TileRect::from_xywh(x, y, width, height))
}

/// Until the first snapshot tells where the slot's units are, look at a small
/// window at the map's centre; own units are reported regardless.
pub(crate) fn initial_region(world: &World) -> TileRect {
    let side = world.width.min(world.height).clamp(1, 64);
    TileRect::from_xywh(
        (world.width - side) / 2,
        (world.height - side) / 2,
        side,
        side,
    )
}

/// The window the policy wants for the model as it stands.
pub(crate) fn desired_region(world: &World, policy: ViewPolicy) -> Option<TileRect> {
    match policy {
        ViewPolicy::Fixed(region) => Some(region.clamp(world.width, world.height)),
        ViewPolicy::Follow { padding, max_side } => {
            let (mut min_x, mut min_y, mut max_x, mut max_y) =
                (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
            let mut cover = |point: TileCoord| {
                min_x = min_x.min(point.x);
                min_y = min_y.min(point.y);
                max_x = max_x.max(point.x);
                max_y = max_y.max(point.y);
            };
            // The living army's tiles, summed in the same walk: each of its
            // soldiers is one of the units the box covers.
            let (mut x, mut y, mut count) = (0_i64, 0_i64, 0_i64);
            for u in world.units.values() {
                if Some(u.player) != world.me || u.hp == 0 || u.kind == UnitKind::Scout {
                    continue;
                }
                let tile = u.position.tile_floor();
                cover(tile);
                if crate::Unit::military_kind(u.kind) && crate::Unit::living(u) {
                    x += i64::from(tile.x);
                    y += i64::from(tile.y);
                    count += 1;
                }
            }
            for building in world.buildings.values() {
                if Some(building.player) == world.me {
                    cover(building.footprint.min);
                }
            }
            if min_x > max_x {
                return None; // nothing of ours to follow
            }
            let max_side = max_side.clamp(16, aoe_protocol::MAX_SUBSCRIPTION_TILES);
            let width = (max_x - min_x + 1 + 2 * padding).min(max_side);
            let height = (max_y - min_y + 1 + 2 * padding).min(max_side);
            let mut center = ((min_x + max_x) / 2, (min_y + max_y) / 2);
            let capped = max_x - min_x + 1 + 2 * padding > max_side
                || max_y - min_y + 1 + 2 * padding > max_side;
            if capped && count > 0 {
                // Centering between a distant army and home describes empty
                // ground: even buildings beside our soldiers appear fogged.
                // Use the army's mean rather than its bounding box so fresh
                // reinforcements at home do not pull the view off the front.
                center = ((x / count) as i32, (y / count) as i32);
            }
            Some(
                TileRect::from_xywh(center.0 - width / 2, center.1 - height / 2, width, height)
                    .clamp(world.width, world.height),
            )
        }
    }
}

fn drifted(a: TileRect, b: TileRect) -> bool {
    (a.min.x - b.min.x).abs() > RESUBSCRIBE_DRIFT
        || (a.min.y - b.min.y).abs() > RESUBSCRIBE_DRIFT
        || (a.width() - b.width()).abs() > RESUBSCRIBE_DRIFT
        || (a.height() - b.height()).abs() > RESUBSCRIBE_DRIFT
}
