//! A seat played inside the server reads one fog-filtered `Observation` per
//! decision instead of a stream of frames. It is the same data a session's
//! frames carry (own and visible units, known buildings, the economy, wildlife,
//! relics, diplomacy, the fog and the resource amounts it knows), taken whole
//! from the world frozen after a tick, with incremental building and resource
//! updates. [`Mirror::observe`] folds it into the model
//! the way the frames would have been, so every query answers the same.
use crate::{events::Event, world::World};
use aoe_core::{EntityId, Tick};
use aoe_protocol::{
    AnimalState, DiplomacyView, FogState, GameplayBuildingState, GameplayPlayerState,
    GameplayServerMessage as M, GameplayUnitState, MoveQueue, ProjectileState, RelicView,
    ResourceAmount, ResourceState,
};
use std::collections::{BTreeMap, BTreeSet};

use super::Mirror;
use crate::catalog::{Node, STARTING_ID_BASE, StartingNodes};
use std::sync::Arc;

/// Complete observations can be installed directly in every mirror with
/// the same knowledge. A later private delta detaches only its recipient.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ResourceObservation {
    Snapshot(ResourceSnapshot),
    Changes(Vec<ResourceAmount>),
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceSnapshot {
    amounts: Arc<BTreeMap<u64, u16>>,
    starting: Arc<StartingNodes>,
}

impl ResourceObservation {
    pub fn snapshot(amounts: impl IntoIterator<Item = (u64, u16)>) -> Self {
        let amounts: BTreeMap<_, _> = amounts.into_iter().collect();
        let mut starting = StartingNodes::default();
        for (&id, _) in amounts.range(STARTING_ID_BASE..) {
            if let Some(node) = Node::from_starting_id(id) {
                starting.insert(node);
            }
        }
        Self::Snapshot(ResourceSnapshot {
            amounts: Arc::new(amounts),
            starting: Arc::new(starting),
        })
    }

    fn extend(&mut self, changes: Vec<ResourceAmount>) {
        match self {
            Self::Snapshot(snapshot) => {
                crate::world::apply_amounts(&mut snapshot.amounts, &mut snapshot.starting, changes);
            }
            Self::Changes(older) => {
                let mut merged: BTreeMap<_, _> = std::mem::take(older)
                    .into_iter()
                    .map(|a| (a.id, a))
                    .collect();
                merged.extend(changes.into_iter().map(|a| (a.id, a)));
                *older = merged.into_values().collect();
            }
        }
    }
}

/// What one realm sees at one tick. Buildings and amounts can carry changes. `None`
/// means the held value is still current.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Observation {
    /// Subscription that produced this seat's view.
    pub revision: u64,
    pub tick: Tick,
    /// Own units and the units the realm sees, by id.
    pub units: Vec<GameplayUnitState>,
    /// Own and remembered buildings, by id: all of them when `buildings_full`,
    /// else only those changed since the seat's last observation.
    pub buildings: Vec<GameplayBuildingState>,
    pub buildings_full: bool,
    /// Buildings forgotten since then (only when not `buildings_full`).
    pub building_removals: Vec<EntityId>,
    pub players: Vec<GameplayPlayerState>,
    pub move_queues: Vec<MoveQueue>,
    pub animals: Vec<AnimalState>,
    pub projectiles: Vec<ProjectileState>,
    pub relics: Option<RelicView>,
    /// The stances worth telling; `None` when the realm has none.
    pub diplomacy: Option<DiplomacyView>,
    pub fog: Option<FogState>,
    pub resources: Option<ResourceObservation>,
}

impl Observation {
    /// Takes the building changes of `older`, an observation the seat never
    /// read, so that reading only this one still brings its mirror up to date.
    pub fn absorb(&mut self, older: Observation) {
        // What the newer left out because the seat held it is what the older
        // carried, and the seat never read the older.
        if self.fog.is_none() {
            self.fog = older.fog;
        }
        self.resources = match (self.resources.take(), older.resources) {
            (None, older) => older,
            (Some(ResourceObservation::Changes(changes)), Some(mut older)) => {
                older.extend(changes);
                Some(older)
            }
            (newer, _) => newer,
        };
        if self.buildings_full {
            return;
        }
        let mut merged: std::collections::BTreeMap<EntityId, GameplayBuildingState> =
            older.buildings.into_iter().map(|b| (b.id, b)).collect();
        let mut removed: BTreeSet<EntityId> = older.building_removals.into_iter().collect();
        for building in std::mem::take(&mut self.buildings) {
            removed.remove(&building.id);
            merged.insert(building.id, building);
        }
        for id in std::mem::take(&mut self.building_removals) {
            merged.remove(&id);
            removed.insert(id);
        }
        if older.buildings_full {
            self.buildings_full = true;
            removed.clear();
        }
        self.buildings = merged.into_values().collect();
        self.building_removals = removed.into_iter().collect();
    }
}

impl Mirror {
    /// Takes `observation` as the current state and reports what changed
    /// since the last one, as the same frames would have.
    pub fn observe(&mut self, mut observation: Observation) -> Vec<Event> {
        let world = &mut self.world;
        // The seat sees the subscription move through the observation
        // itself. There is no separate ViewMoved frame on this path.
        world.subscription = world.subscription.max(observation.revision);
        let revision = world.subscription;
        let tick = observation.tick;
        let mut events = Vec::new();
        let delta = world
            .snapshot_seen
            .then(|| tick_message(world, revision, tick, &mut observation, &mut events));
        if let Some(mut fog) = observation.fog {
            fog.revision = revision;
            events.extend(world.apply(M::FogState(fog)));
        }
        if let Some(delta) = delta {
            events.extend(world.apply(delta));
        } else {
            let mut units = observation.units;
            units.sort_unstable_by_key(|unit| unit.id);
            events.extend(world.apply(M::Snapshot {
                revision,
                tick,
                units,
                players: observation.players,
                buildings: observation.buildings,
            }));
        }
        events.extend(world.apply(M::MoveQueues {
            revision,
            tick,
            queues: observation.move_queues,
        }));
        events.extend(world.apply(M::WildlifeState {
            revision,
            tick,
            animals: observation.animals,
        }));
        if observation.diplomacy.is_some() || world.diplomacy.is_some() {
            let mut view = observation.diplomacy.unwrap_or_default();
            view.revision = revision;
            view.viewer = world.me.unwrap_or(view.viewer);
            events.extend(world.apply(M::Diplomacy(view)));
        }
        // Frames name relics only once there is something to say; a realm
        // that sees none again hears an empty view.
        if observation.relics.is_some() || world.relics.is_some() {
            let mut relics = observation.relics.unwrap_or_default();
            relics.revision = revision;
            events.extend(world.apply(M::Relics(relics)));
        }
        events.extend(world.apply(M::Projectiles {
            revision,
            tick,
            projectiles: observation.projectiles,
        }));
        match observation.resources {
            Some(ResourceObservation::Snapshot(snapshot)) => {
                // A fog-free seat gets the whole list each time: the walked
                // ground holds while no resource appears or goes.
                if snapshot
                    .amounts
                    .iter()
                    .any(|(&id, &remaining)| world.opens_or_shuts(id, remaining))
                    || world
                        .amounts
                        .keys()
                        .any(|id| !snapshot.amounts.contains_key(id))
                {
                    world.site_search.clear();
                }
                world.amounts = snapshot.amounts;
                world.starting = snapshot.starting;
            }
            Some(ResourceObservation::Changes(changes)) => {
                events.extend(world.apply(M::ResourceState(ResourceState {
                    subscription_revision: revision,
                    from_revision: Some(0),
                    revision: tick.0,
                    changes,
                    snapshot_page: None,
                })));
            }
            None => {}
        }
        events
    }
}

/// How the complete list `seen` differs from the entries `held`: the entries
/// that are new or changed, in the order `seen` gives them, and the ids held
/// that it no longer names, ascending.
///
/// Both run by id, so one walk along each answers it. The first version asked
/// the ordered map about every entry and built a set of the list's ids to ask
/// about every key: three searches per unit, at every observation of a realm
/// with thousands of them. A list out of order is still answered that way.
pub(super) fn difference<T: Clone>(
    held: &BTreeMap<EntityId, impl PartialEq<T>>,
    seen: &[T],
    id: impl Fn(&T) -> EntityId,
) -> (Vec<T>, Vec<EntityId>) {
    if !seen.windows(2).all(|pair| id(&pair[0]) < id(&pair[1])) {
        return difference_by_lookup(held, seen, id);
    }
    let (mut changed, mut removed) = (Vec::new(), Vec::new());
    let mut held = held.iter().peekable();
    for entry in seen {
        let key = id(entry);
        while let Some((&older, _)) = held.next_if(|(older, _)| **older < key) {
            removed.push(older);
        }
        match held.next_if(|(same, _)| **same == key) {
            Some((_, value)) if value == entry => {}
            _ => changed.push(entry.clone()),
        }
    }
    removed.extend(held.map(|(&id, _)| id));
    (changed, removed)
}

/// `difference` for a list in any order, one search per entry and per key.
pub(super) fn difference_by_lookup<T: Clone>(
    held: &BTreeMap<EntityId, impl PartialEq<T>>,
    seen: &[T],
    id: impl Fn(&T) -> EntityId,
) -> (Vec<T>, Vec<EntityId>) {
    let changed = seen
        .iter()
        .filter(|entry| held.get(&id(entry)).is_none_or(|old| old != *entry))
        .cloned()
        .collect();
    let kept: BTreeSet<EntityId> = seen.iter().map(&id).collect();
    let removed = held
        .keys()
        .filter(|id| !kept.contains(id))
        .copied()
        .collect();
    (changed, removed)
}

/// The `Tick` frame that takes the model from what it holds to `observation`.
fn tick_message(
    world: &mut World,
    revision: u64,
    tick: Tick,
    observation: &mut Observation,
    events: &mut Vec<Event>,
) -> M {
    let (changed_units, removals) = if observation
        .units
        .windows(2)
        .all(|pair| pair[0].id < pair[1].id)
    {
        world.observe_units(std::mem::take(&mut observation.units), events);
        (Vec::new(), Vec::new())
    } else {
        // Preserve the supplied event order and repeated-id semantics.
        difference_by_lookup(world.units.index(), &observation.units, |unit| unit.id)
    };
    let (changed_buildings, building_removals) = if observation.buildings_full {
        difference(world.buildings.records(), &observation.buildings, |b| b.id)
    } else {
        // A few changed buildings: ask about each, and leave the rest alone.
        let changed = observation
            .buildings
            .iter()
            .filter(|building| {
                world
                    .buildings
                    .get(&building.id)
                    .is_none_or(|old| old != *building)
            })
            .cloned()
            .collect();
        (changed, observation.building_removals.clone())
    };
    let changed_players = observation
        .players
        .iter()
        .filter(|player| Some(player.player) == world.me && world.economy.as_ref() != Some(player))
        .cloned()
        .collect();
    M::Tick {
        revision,
        tick,
        changed_units,
        removals,
        changed_players,
        changed_buildings,
        building_removals,
    }
}
