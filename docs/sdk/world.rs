//! The slot's world model, built only from what the server sends it.
use crate::{
    catalog::{Node, ResourceCatalog, STARTING_ID_BASE, StartingNodes},
    events::Event,
    fog::FogMemory,
    model::{Animal, Projectile, UnitTask},
};
use aoe_core::{EntityId, PlayerId};
use aoe_protocol::{
    GameplayBuildingState, GameplayPlayerState, GameplayServerMessage, GameplayUnitState, Tech,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod bridges;
pub(crate) mod buildings;
mod land;
pub(crate) use land::{Change, Turn, Villagers};
mod units;

/// Bound on remembered dying units (an event dedup set, not game state).
const MAX_DYING_MEMORY: usize = 8_192;

/// A snapshot of everything one slot knows. Cloning is cheap: the fog memory,
/// the resource catalog and resource amounts are shared until written.
#[derive(Clone, Debug)]
pub struct World {
    pub(crate) world_id: u64,
    pub(crate) tick: u64,
    pub(crate) tick_hz: u32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) map_hash: Option<[u8; 32]>,
    pub(crate) me: Option<PlayerId>,
    pub(crate) primary: EntityId,
    pub(crate) civilisation: Option<Arc<crate::rules::Civilisation>>,
    /// The subscription this model holds: its messages keep counting until
    /// the answer to a newer one arrives.
    pub(crate) subscription: u64,
    /// The newest subscription asked for.
    pub(crate) asked: u64,
    pub(crate) units: units::Units,
    pub(crate) buildings: buildings::Buildings,
    pub(crate) bridges: aoe_map::ResourceOverlay,
    pub(crate) site_search: crate::query::SiteSearch,
    land_index: land::SharedLand,
    land_revision: u64,
    pub(crate) relics: Option<aoe_protocol::RelicView>,
    pub(crate) diplomacy: Option<aoe_protocol::DiplomacyView>,
    pub(crate) animals: BTreeMap<EntityId, Animal>,
    pub(crate) projectiles: Vec<Projectile>,
    move_queues: Vec<aoe_protocol::MoveQueue>,
    pub(crate) economy: Option<GameplayPlayerState>,
    pub(crate) fog: Arc<FogMemory>,
    pub(crate) catalog: Arc<ResourceCatalog>,
    pub(crate) amounts: Arc<BTreeMap<u64, u16>>,
    pub(crate) starting: Arc<StartingNodes>,
    pub(crate) fog_dirty: bool,
    pub(crate) snapshot_seen: bool,
    dying_seen: BTreeSet<EntityId>,
}

impl World {
    /// Authoritative queued movement destinations, including the active leg.
    pub fn move_queue(&self, id: EntityId) -> &[aoe_core::WorldPosition] {
        self.move_queues
            .iter()
            .find(|q| q.entity_id == id)
            .map_or(&[], |q| q.destinations.as_slice())
    }
    /// A model for the match described by the server's `Welcome`.
    pub(crate) fn from_welcome(message: &GameplayServerMessage) -> Option<Self> {
        let GameplayServerMessage::Welcome {
            world_id,
            map_content_hash,
            width_tiles,
            height_tiles,
            tick_hz,
            primary_unit_id,
            ..
        } = message
        else {
            return None;
        };
        // Fog projects overview pixels onto chunks using these dimensions,
        // even for sessions that never download terrain.
        let supported = 1..=aoe_core::MAX_WORLD_DIMENSION_TILES;
        if !supported.contains(width_tiles) || !supported.contains(height_tiles) {
            return None;
        }
        Some(Self {
            world_id: *world_id,
            tick: 0,
            tick_hz: *tick_hz,
            width: *width_tiles,
            height: *height_tiles,
            map_hash: *map_content_hash,
            me: None,
            primary: *primary_unit_id,
            civilisation: None,
            subscription: 0,
            asked: 0,
            units: units::Units::default(),
            buildings: buildings::Buildings::default(),
            bridges: Default::default(),
            site_search: Default::default(),
            land_index: Default::default(),
            land_revision: 0,
            animals: BTreeMap::new(),
            relics: None,
            diplomacy: None,
            projectiles: Vec::new(),
            move_queues: Vec::new(),
            economy: None,
            fog: Arc::new(FogMemory::default()),
            catalog: Arc::new(ResourceCatalog::default()),
            amounts: Arc::new(BTreeMap::new()),
            starting: Arc::default(),
            fog_dirty: false,
            snapshot_seen: false,
            dying_seen: BTreeSet::new(),
        })
    }

    /// Whether a view of this revision is the one held or one asked for since.
    fn answers(&self, revision: u64) -> bool {
        (self.subscription..=self.asked.max(self.subscription)).contains(&revision)
    }

    /// Folds one server message into the model and reports what happened.
    pub(crate) fn apply(&mut self, message: GameplayServerMessage) -> Vec<Event> {
        use GameplayServerMessage as M;
        let mut events = Vec::new();
        match message {
            M::MoveQueues {
                revision,
                tick,
                queues,
            } if revision == self.subscription && tick.0 >= self.tick => {
                self.move_queues = queues;
            }
            M::Snapshot {
                revision,
                tick,
                units,
                players,
                buildings,
            } if self.answers(revision) => {
                self.site_search.clear();
                self.subscription = revision;
                self.tick = tick.0;
                self.units = units::Units::Indexed(units.into_iter().map(|u| (u.id, u)).collect());
                self.move_queues.clear();
                let mut overlay = aoe_map::ResourceOverlay::default();
                for b in &buildings {
                    let _ = bridges::update(&mut overlay, None, Some(b));
                }
                if self.bridges != overlay {
                    self.bridges = overlay;
                    self.reset_land_index();
                }
                self.dying_seen = self
                    .units
                    .values()
                    .filter(|u| dying(u))
                    .map(|u| u.id)
                    .collect();
                if self.me.is_none() {
                    self.me = self.identify(&players);
                }
                self.buildings = buildings::Buildings::snapshot(buildings, self.me);
                self.economy = players.into_iter().find(|p| Some(p.player) == self.me);
                self.snapshot_seen = true;
            }
            // The view moved: the rest of what it holds stays as it is.
            M::ViewMoved {
                revision,
                tick,
                entered,
                left,
            } if self.answers(revision) => {
                // A new revision can hide the previous view's ground relics.
                self.site_search.forget_miss();
                self.subscription = revision;
                self.tick = tick.0;
                if let Some(view) = &mut self.diplomacy {
                    view.revision = revision;
                }
                for id in left {
                    self.units.remove(&id);
                    self.dying_seen.remove(&id);
                }
                for unit in entered {
                    if dying(&unit) {
                        self.dying_seen.insert(unit.id);
                    }
                    self.units.insert(unit.id, unit);
                }
            }
            M::Tick {
                revision,
                tick,
                changed_units,
                removals,
                changed_players,
                changed_buildings,
                building_removals,
            } if revision == self.subscription => {
                if !changed_buildings.is_empty() || !building_removals.is_empty() {
                    self.site_search.forget_miss();
                }
                let previous_tick = self.tick;
                self.tick = tick.0;
                for unit in changed_units {
                    self.apply_unit(unit, previous_tick, &mut events);
                }
                for id in removals {
                    self.units.remove(&id);
                    self.dying_seen.remove(&id);
                }
                for player in changed_players {
                    self.apply_player(player, &mut events);
                }
                for building in changed_buildings {
                    let held = self.buildings.get(&building.id);
                    let old = held.and_then(|b| land::blocks(b.kind, b.footprint, b.construction));
                    let new =
                        land::blocks(building.kind, building.footprint, building.construction);
                    if old != new {
                        self.site_search.building_changed(building.id, (old, new));
                    }
                    self.apply_building(building, &mut events);
                }
                for id in building_removals {
                    if let Some(old) = self.buildings.remove(&id) {
                        let was = land::blocks(old.kind, old.footprint, old.construction);
                        if was.is_some() {
                            self.site_search.building_changed(id, (was, None));
                        }
                        self.observe_bridge(Some(&old), None);
                        events.push(Event::BuildingDestroyed {
                            id,
                            kind: old.kind,
                            owner: old.player,
                            mine: Some(old.player) == self.me,
                        });
                    }
                }
            }
            M::Diplomacy(view) if view.revision == self.subscription => {
                self.diplomacy = Some(view);
            }
            M::Relics(view) if view.revision == self.subscription => {
                if self.relics().is_some_and(|held| held.ground != view.ground) {
                    self.site_search.forget_miss();
                }
                self.relics = Some(view);
            }
            M::WildlifeState {
                revision, animals, ..
            } if revision == self.subscription => {
                self.animals = animals.into_iter().map(|a| (a.id, a)).collect();
            }
            M::Projectiles {
                revision,
                projectiles,
                ..
            } if revision == self.subscription => self.projectiles = projectiles,
            M::FogState(fog) if fog.revision == self.subscription => {
                let size = (self.width, self.height);
                let toggled = self.fog.disabled() != fog.disabled;
                let changed = Arc::make_mut(&mut self.fog).apply(fog, size);
                if toggled || !changed.is_empty() {
                    self.site_search.forget_miss();
                }
                if toggled {
                    self.reset_land_index();
                } else {
                    self.invalidate_areas(changed.into_values());
                }
                self.fog_dirty = true;
            }
            M::FogDelta(delta) if delta.revision == self.subscription => {
                if let Some(changed) = Arc::make_mut(&mut self.fog).apply_delta(&delta) {
                    if !changed.is_empty() {
                        self.site_search.forget_miss();
                    }
                    self.invalidate_areas(changed.into_values());
                    self.fog_dirty = true;
                }
            }
            M::ResourceState(state) => {
                // A positive amount still blocks the tile. A cut tree or
                // replacement of the starting kit can open a site.
                // So does a tree that stands again, or a starting node learned.
                if state.from_revision.is_none()
                    || state
                        .changes
                        .iter()
                        .any(|c| self.opens_or_shuts(c.id, c.remaining))
                {
                    self.site_search.clear();
                }
                if state.from_revision.is_none()
                    && state.snapshot_page.is_none_or(|(offset, _)| offset == 0)
                {
                    self.amounts = Arc::default();
                    self.starting = Arc::default();
                }
                apply_amounts(&mut self.amounts, &mut self.starting, state.changes);
            }
            M::CommandAck {
                sequence, result, ..
            } => events.push(Event::OrderResult { sequence, result }),
            M::WorldReset { .. } => events.push(Event::WorldReset),
            M::Error { code, message } => events.push(Event::ServerError { code, message }),
            _ => {}
        }
        events
    }

    /// Whether `remaining` at resource `id` takes an obstacle away or puts
    /// one up. A node of the map stands until it is known to be spent; one of
    /// a starting kit is not there until it is named.
    pub(crate) fn opens_or_shuts(&self, id: u64, remaining: u16) -> bool {
        let stood = self
            .amounts
            .get(&id)
            .map_or(id < STARTING_ID_BASE, |&amount| amount > 0);
        stood != (remaining > 0)
    }

    /// Which player is this slot? A fogged snapshot lists only its own
    /// economy; otherwise the owner of the primary unit.
    fn identify(&self, players: &[GameplayPlayerState]) -> Option<PlayerId> {
        match players {
            [only] => Some(only.player),
            _ => self.units.get(&self.primary).map(|unit| unit.player),
        }
    }

    fn apply_unit(&mut self, unit: GameplayUnitState, previous_tick: u64, events: &mut Vec<Event>) {
        let old = self.units.insert(unit.id, unit);
        self.unit_events(&unit, old.as_ref(), previous_tick, events);
    }

    fn apply_building(&mut self, building: GameplayBuildingState, events: &mut Vec<Event>) {
        let mine = Some(building.player) == self.me;
        let old = self.buildings.insert(building.id, building.clone());
        self.observe_bridge(old.as_ref(), Some(&building));
        if !mine {
            return;
        }
        let complete =
            |b: &GameplayBuildingState| b.construction == aoe_protocol::ConstructionState::Complete;
        if complete(&building) && old.as_ref().is_some_and(|o| !complete(o)) {
            events.push(Event::BuildingCompleted {
                id: building.id,
                kind: building.kind,
            });
        }
        if let Some(hit) = building.last_hit
            && old.as_ref().and_then(|o| o.last_hit) != Some(hit)
        {
            let f = building.footprint;
            events.push(Event::UnderAttack {
                target: building.id,
                attacker: Some(hit.attacker),
                building: true,
                tile: aoe_core::TileCoord::new((f.min.x + f.max.x) / 2, (f.min.y + f.max.y) / 2),
            });
        }
    }

    fn apply_player(&mut self, player: GameplayPlayerState, events: &mut Vec<Event>) {
        if Some(player.player) != self.me {
            return;
        }
        if let Some(old) = &self.economy {
            for tech in Tech::ALL {
                if player.researched & tech.bit() != 0 && old.researched & tech.bit() == 0 {
                    events.push(Event::ResearchCompleted { tech });
                }
            }
            if player.age != old.age {
                events.push(Event::AgeAdvanced { age: player.age });
            }
        }
        self.economy = Some(player);
    }

    pub(crate) fn insert_land_chunk(
        &mut self,
        chunk: &aoe_map::CompactChunk,
    ) -> Result<(), String> {
        Arc::make_mut(&mut self.catalog).insert(chunk)?;
        self.refresh_observed_land((chunk.x, chunk.y));
        Ok(())
    }

    pub(crate) fn insert_terrain_observation(
        &mut self,
        observation: Arc<crate::TerrainObservation>,
    ) {
        let key = observation.key;
        Arc::make_mut(&mut self.catalog).insert_observation(observation);
        self.refresh_observed_land(key);
    }

    fn refresh_observed_land(&mut self, key: (i32, i32)) {
        // A node beyond the explored edge can still be in the requested gap.
        self.site_search.chunk_arrived(key);
        if self.fog.disabled() || self.fog.exact_chunk(key).is_some() {
            self.invalidate_land([key]);
        }
    }
}

fn dying(unit: &GameplayUnitState) -> bool {
    unit.task == UnitTask::Dying || unit.death_tick.is_some()
}

pub(crate) fn apply_amounts(
    amounts: &mut Arc<BTreeMap<u64, u16>>,
    starting: &mut Arc<StartingNodes>,
    changes: Vec<aoe_protocol::ResourceAmount>,
) {
    if changes.is_empty() {
        return;
    }
    let amounts = Arc::make_mut(amounts);
    for change in changes {
        if amounts.insert(change.id, change.remaining).is_none()
            && change.id >= STARTING_ID_BASE
            && let Some(node) = Node::from_starting_id(change.id)
        {
            Arc::make_mut(starting).insert(node);
        }
    }
}

impl World {
    /// Estimate private mirror storage from collection sizes without scanning
    /// entities. Shared terrain is counted once by the serving catalog. Shared
    /// resource snapshots, path caches and tree node overhead are excluded.
    pub fn mirror_storage_bytes(&self) -> usize {
        let units = self.units.storage_bytes();
        let buildings = self.buildings.storage_bytes();
        let amounts = if Arc::strong_count(&self.amounts) == 1 {
            self.amounts.len() * (size_of::<u64>() + size_of::<u16>())
        } else {
            0
        };
        size_of::<Self>()
            + units
            + buildings
            + amounts
            + self.animals.len() * (size_of::<EntityId>() + size_of::<Animal>())
            + self.projectiles.capacity() * size_of::<Projectile>()
            + self.dying_seen.len() * size_of::<EntityId>()
            + self.move_queues.capacity() * size_of::<aoe_protocol::MoveQueue>()
            + self.catalog.index_bytes()
            + self.fog.storage_bytes()
    }
}
