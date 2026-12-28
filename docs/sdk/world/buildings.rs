//! An ordinary house, farm or wall does not need space for two vectors,
//! a rally point, a bridge span and a hit. Scan the small records for
//! siting and camera queries, expand only the buildings the client asks for.
use aoe_core::{BridgeSpan, EntityId, PlayerId, TileRect};
use aoe_protocol::{
    Age, BuildingFlags, BuildingKind, BuildingUpkeep, ConstructionState,
    GameplayBuildingState as State, GarrisonUnitState, HitState, ProductionState, RallyPoint,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
struct Details {
    production_queue: Vec<ProductionState>,
    garrison: Vec<GarrisonUnitState>,
    rally_point: Option<RallyPoint>,
    bridge_span: Option<BridgeSpan>,
    last_hit: Option<HitState>,
}

#[derive(Clone, Debug)]
pub(crate) struct Record {
    pub(crate) id: EntityId,
    pub(crate) player: PlayerId,
    pub(crate) kind: BuildingKind,
    pub(crate) footprint: TileRect,
    pub(crate) construction: ConstructionState,
    progress_permille: u16,
    hp: u16,
    max_hp: u16,
    los: u8,
    food_remaining: Option<u16>,
    age: Age,
    flags: BuildingFlags,
    farm_reseeds: u8,
    upkeep: Option<BuildingUpkeep>,
    details: Option<Box<Details>>,
}

impl From<State> for Record {
    fn from(b: State) -> Self {
        let plain = b.production_queue.is_empty()
            && b.garrison.is_empty()
            && b.rally_point.is_none()
            && b.bridge_span.is_none()
            && b.last_hit.is_none();
        Self {
            id: b.id,
            player: b.player,
            kind: b.kind,
            footprint: b.footprint,
            construction: b.construction,
            progress_permille: b.progress_permille,
            hp: b.hp,
            max_hp: b.max_hp,
            los: b.los,
            food_remaining: b.food_remaining,
            age: b.age,
            flags: b.flags,
            farm_reseeds: b.farm_reseeds,
            upkeep: b.upkeep,
            details: (!plain).then(|| {
                Box::new(Details {
                    production_queue: b.production_queue,
                    garrison: b.garrison,
                    rally_point: b.rally_point,
                    bridge_span: b.bridge_span,
                    last_hit: b.last_hit,
                })
            }),
        }
    }
}

impl Record {
    pub(crate) fn garrison(&self) -> &[GarrisonUnitState] {
        self.details.as_ref().map_or(&[], |d| &d.garrison)
    }

    pub(crate) fn bridge_span(&self) -> Option<BridgeSpan> {
        self.details.as_ref()?.bridge_span
    }

    #[inline]
    pub(crate) fn state(&self) -> State {
        self.expand(self.details.as_deref().cloned().unwrap_or_default())
    }

    fn into_state(mut self) -> State {
        let details = self.details.take().map(|d| *d).unwrap_or_default();
        self.expand(details)
    }

    #[inline]
    fn expand(&self, details: Details) -> State {
        State {
            id: self.id,
            player: self.player,
            kind: self.kind,
            footprint: self.footprint,
            construction: self.construction,
            progress_permille: self.progress_permille,
            hp: self.hp,
            max_hp: self.max_hp,
            los: self.los,
            food_remaining: self.food_remaining,
            production_queue: details.production_queue,
            last_hit: details.last_hit,
            age: self.age,
            flags: self.flags,
            rally_point: details.rally_point,
            farm_reseeds: self.farm_reseeds,
            upkeep: self.upkeep,
            garrison: details.garrison,
            bridge_span: details.bridge_span,
        }
    }
}

impl PartialEq<State> for Record {
    fn eq(&self, other: &State) -> bool {
        // An unchanged queue or garrison must not be copied to compare it.
        let empty = Details::default();
        let d = self.details.as_deref().unwrap_or(&empty);
        self.id == other.id
            && self.player == other.player
            && self.kind == other.kind
            && self.footprint == other.footprint
            && self.construction == other.construction
            && self.progress_permille == other.progress_permille
            && self.hp == other.hp
            && self.max_hp == other.max_hp
            && self.los == other.los
            && self.food_remaining == other.food_remaining
            && self.age == other.age
            && self.flags == other.flags
            && self.farm_reseeds == other.farm_reseeds
            && self.upkeep == other.upkeep
            && d.last_hit == other.last_hit
            && d.bridge_span == other.bridge_span
            && d.rally_point == other.rally_point
            && d.production_queue == other.production_queue
            && d.garrison == other.garrison
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Buildings {
    by_id: BTreeMap<EntityId, Record>,
    detailed: usize,
    owner: Option<PlayerId>,
    own: usize,
}

impl Buildings {
    pub(super) fn snapshot(iter: Vec<State>, owner: Option<PlayerId>) -> Self {
        let by_id: BTreeMap<_, _> = iter.into_iter().map(|b| (b.id, Record::from(b))).collect();
        let detailed = by_id.values().filter(|b| b.details.is_some()).count();
        let own = by_id.values().filter(|b| Some(b.player) == owner).count();
        Self {
            by_id,
            detailed,
            owner,
            own,
        }
    }

    pub(crate) fn own(&self) -> usize {
        self.own
    }

    pub(crate) fn all_own(&self) -> bool {
        self.own == self.by_id.len()
    }

    pub(crate) fn records(&self) -> &BTreeMap<EntityId, Record> {
        &self.by_id
    }

    pub(crate) fn get(&self, id: &EntityId) -> Option<&Record> {
        self.by_id.get(id)
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &Record> {
        self.by_id.values()
    }

    pub(crate) fn insert(&mut self, id: EntityId, state: State) -> Option<State> {
        let record = Record::from(state);
        self.detailed += usize::from(record.details.is_some());
        self.own += usize::from(Some(record.player) == self.owner);
        let old = self.by_id.insert(id, record)?;
        self.detailed -= usize::from(old.details.is_some());
        self.own -= usize::from(Some(old.player) == self.owner);
        Some(old.into_state())
    }

    pub(crate) fn remove(&mut self, id: &EntityId) -> Option<State> {
        let old = self.by_id.remove(id)?;
        self.detailed -= usize::from(old.details.is_some());
        self.own -= usize::from(Some(old.player) == self.owner);
        Some(old.into_state())
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        *self = Self {
            owner: self.owner,
            ..Self::default()
        };
    }

    pub(crate) fn storage_bytes(&self) -> usize {
        self.by_id.len() * (size_of::<EntityId>() + size_of::<Record>())
            + self.detailed * size_of::<Details>()
    }
}
