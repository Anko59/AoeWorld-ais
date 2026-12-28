//! A delivery is either a list of changes, needing indexed edits, or a
//! complete roster already in id order. Keep the latter in the allocation
//! it arrived in. Both give clients the same id order and point lookups.
use super::{BTreeMap, EntityId, Event, GameplayUnitState as State, World, dying};

#[derive(Clone, Debug)]
pub(crate) enum Units {
    Indexed(BTreeMap<EntityId, State>),
    Ordered { list: Vec<State>, live_own: usize },
}

impl Default for Units {
    fn default() -> Self {
        Self::Indexed(BTreeMap::new())
    }
}

impl Units {
    pub(crate) fn values(&self) -> impl Iterator<Item = &State> {
        let (indexed, ordered) = match self {
            Self::Indexed(map) => (Some(map.values()), &[][..]),
            Self::Ordered { list, .. } => (None, list.as_slice()),
        };
        indexed.into_iter().flatten().chain(ordered)
    }

    pub(crate) fn all_own(&self) -> bool {
        matches!(self, Self::Ordered { list, live_own } if *live_own == list.len())
    }

    pub(crate) fn living_own(&self) -> Option<usize> {
        match self {
            Self::Ordered { live_own, .. } => Some(*live_own),
            Self::Indexed(_) => None,
        }
    }

    pub(crate) fn get(&self, id: &EntityId) -> Option<&State> {
        match self {
            Self::Indexed(map) => map.get(id),
            Self::Ordered { list, .. } => list
                .binary_search_by_key(id, |u| u.id)
                .ok()
                .map(|i| &list[i]),
        }
    }

    /// The first incremental edit after a full observation needs an index.
    /// Socket clients stay indexed between frames.
    pub(crate) fn index(&mut self) -> &mut BTreeMap<EntityId, State> {
        if let Self::Ordered { list, .. } = self {
            *self = Self::Indexed(list.drain(..).map(|u| (u.id, u)).collect());
        }
        let Self::Indexed(map) = self else {
            unreachable!()
        };
        map
    }

    pub(crate) fn insert(&mut self, id: EntityId, unit: State) -> Option<State> {
        self.index().insert(id, unit)
    }

    pub(crate) fn remove(&mut self, id: &EntityId) {
        self.index().remove(id);
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn storage_bytes(&self) -> usize {
        match self {
            Self::Indexed(map) => map.len() * (size_of::<EntityId>() + size_of::<State>()),
            Self::Ordered { list, .. } => list.capacity() * size_of::<State>(),
        }
    }
}

impl World {
    /// Compare only what can generate events. All other fields, including
    /// movement, come straight from the next roster.
    pub(crate) fn observe_units(&mut self, units: Vec<State>, events: &mut Vec<Event>) {
        let held = std::mem::take(&mut self.units);
        let mut previous = held.values().peekable();
        let mut live_own = 0;
        for unit in &units {
            live_own += usize::from(Some(unit.player) == self.me && crate::Unit::living(unit));
            while previous.next_if(|u| u.id < unit.id).is_some() {}
            let old = previous.next_if(|u| u.id == unit.id);
            // An unchanged corpse is not a new death, even if the bounded
            // dedup set filled up. Live records only need the last hit.
            if old.is_none()
                || (dying(unit) && old != Some(unit))
                || unit
                    .last_hit
                    .is_some_and(|hit| old.and_then(|u| u.last_hit) != Some(hit))
            {
                self.unit_events(unit, old, self.tick, events);
            }
        }
        self.units = Units::Ordered {
            list: units,
            live_own,
        };
        self.dying_seen.retain(|id| self.units.get(id).is_some());
    }

    pub(super) fn unit_events(
        &mut self,
        unit: &State,
        old: Option<&State>,
        previous_tick: u64,
        events: &mut Vec<Event>,
    ) {
        let mine = Some(unit.player) == self.me;
        if mine {
            if old.is_none() && !dying(unit) {
                events.push(Event::UnitSpawned {
                    id: unit.id,
                    kind: unit.kind,
                });
            }
            // A unit returning from garrison or a view change can still
            // carry the hit it had when it disappeared.
            if let Some(hit) = unit.last_hit
                && old.map_or(hit.tick.0 >= previous_tick, |unit| {
                    unit.last_hit != Some(hit)
                })
            {
                events.push(Event::UnderAttack {
                    target: unit.id,
                    attacker: Some(hit.attacker),
                    building: false,
                    tile: unit.position.tile_floor(),
                });
            }
        }
        if dying(unit) && self.dying_seen.insert(unit.id) {
            if self.dying_seen.len() > super::MAX_DYING_MEMORY {
                self.dying_seen.clear();
                self.dying_seen.insert(unit.id);
            }
            events.push(Event::UnitDied {
                id: unit.id,
                kind: unit.kind,
                owner: unit.player,
                mine,
                tile: unit.position.tile_floor(),
            });
        }
    }
}
