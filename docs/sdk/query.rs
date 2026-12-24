//! Queries over a [`World`]: what a bot asks before it decides.
mod sites;

use crate::{
    model::{
        Animal, Building, BuildingKind, ConstructionState, Economy, ResourceKind, ResourceNode,
        Unit, UnitKind, Visibility, distance_squared,
    },
    world::World,
};
use aoe_core::{EntityId, PlayerId, TileCoord, TileRect};

impl World {
    /// The unit the seat started with, whether or not it still lives.
    pub fn primary_unit_id(&self) -> EntityId {
        self.primary
    }

    /// Static rules supplied to this seat when it joined the match.
    pub fn civilisation(&self) -> Option<&crate::rules::Civilisation> {
        self.civilisation.as_deref()
    }

    /// Relics and Monasteries the current subscription can see.
    pub fn diplomacy(&self) -> Option<&aoe_protocol::DiplomacyView> {
        // Diplomacy is match-wide. Changing the camera does not reset a stance.
        self.diplomacy.as_ref()
    }

    fn hostile(&self, player: PlayerId) -> bool {
        Some(player) != self.me
            && self
                .diplomacy()
                .is_none_or(|view| view.stance(player) == aoe_protocol::DiplomaticStance::Enemy)
    }

    pub fn relics(&self) -> Option<&aoe_protocol::RelicView> {
        self.relics
            .as_ref()
            .filter(|view| view.revision == self.subscription)
    }

    /// Identifies the match; it changes when the server starts a new one.
    pub fn world_id(&self) -> u64 {
        self.world_id
    }
    pub fn tick(&self) -> u64 {
        self.tick
    }
    pub fn tick_hz(&self) -> u32 {
        self.tick_hz
    }
    /// Game time in whole seconds.
    pub fn seconds(&self) -> u64 {
        self.tick / u64::from(self.tick_hz.max(1))
    }
    /// Map size in tiles (width, height).
    pub fn map_size(&self) -> (i32, i32) {
        (self.width, self.height)
    }
    /// The player this slot controls, once the first snapshot told it.
    pub fn me(&self) -> Option<PlayerId> {
        self.me
    }
    /// True once the first snapshot arrived; queries are meaningful after it.
    pub fn ready(&self) -> bool {
        self.snapshot_seen
    }
    pub fn economy(&self) -> Option<Economy> {
        self.economy.clone().map(|state| Economy { state })
    }

    pub(crate) fn wrap_unit(&self, state: aoe_protocol::GameplayUnitState) -> Unit {
        Unit {
            state,
            mine: Some(state.player) == self.me,
        }
    }

    pub fn unit(&self, id: EntityId) -> Option<Unit> {
        self.units.get(&id).map(|state| self.wrap_unit(*state))
    }

    /// Living units of the slot, optionally of one kind.
    pub fn my_units(&self, kind: Option<UnitKind>) -> Vec<Unit> {
        self.units
            .values()
            .map(|state| self.wrap_unit(*state))
            .filter(|unit| unit.mine && unit.alive() && kind.is_none_or(|k| unit.kind() == k))
            .collect()
    }

    /// Living own units of `kind` that are doing nothing.
    pub fn idle_units(&self, kind: Option<UnitKind>) -> Vec<Unit> {
        self.my_units(kind).into_iter().filter(Unit::idle).collect()
    }

    /// Hostile units visible right now.
    pub fn visible_enemies(&self) -> Vec<Unit> {
        self.units
            .values()
            .filter(|state| self.hostile(state.player))
            .map(|state| self.wrap_unit(*state))
            .filter(Unit::alive)
            .collect()
    }

    /// Neutral contacts in the same fog-filtered view as enemy units. Combat
    /// queries continue to exclude them, even if they are visible.
    pub fn visible_neutrals(&self) -> Vec<Unit> {
        use aoe_protocol::DiplomaticStance::Neutral;
        let Some(view) = self.diplomacy() else {
            return Vec::new();
        };
        if !view.seats.iter().any(|seat| seat.stance == Neutral) {
            return Vec::new();
        }
        self.units
            .values()
            .filter(|state| view.stance(state.player) == Neutral)
            .map(|state| self.wrap_unit(*state))
            .filter(Unit::alive)
            .collect()
    }

    fn wrap_building(&self, state: &aoe_protocol::GameplayBuildingState) -> Building {
        let mine = Some(state.player) == self.me;
        let f = state.footprint;
        let visible = mine
            || (f.min.y..f.max.y)
                .any(|y| (f.min.x..f.max.x).any(|x| self.fog.visible_now(TileCoord::new(x, y))));
        Building {
            state: state.clone(),
            mine,
            visible,
        }
    }

    pub fn building(&self, id: EntityId) -> Option<Building> {
        self.buildings.get(&id).map(|b| self.wrap_building(b))
    }

    /// Own buildings, foundations included, optionally of one kind.
    pub fn my_buildings(&self, kind: Option<BuildingKind>) -> Vec<Building> {
        self.buildings
            .values()
            .filter(|b| Some(b.player) == self.me && kind.is_none_or(|k| b.kind == k))
            .map(|b| self.wrap_building(b))
            .collect()
    }

    /// Own buildings that are finished.
    pub fn my_complete_buildings(&self, kind: Option<BuildingKind>) -> Vec<Building> {
        self.my_buildings(kind)
            .into_iter()
            .filter(Building::complete)
            .collect()
    }

    /// Hostile buildings the slot has seen (fog memory, possibly stale).
    pub fn known_enemy_buildings(&self) -> Vec<Building> {
        self.buildings
            .values()
            .filter(|b| self.hostile(b.player))
            .map(|b| self.wrap_building(b))
            .collect()
    }

    /// The slot's first finished Town Center.
    pub fn town_center(&self) -> Option<Building> {
        // The first by id, found without copying every own building first.
        self.buildings
            .values()
            .find(|b| {
                Some(b.player) == self.me
                    && b.kind == BuildingKind::TownCenter
                    && b.construction == ConstructionState::Complete
            })
            .map(|b| self.wrap_building(b))
    }

    /// Animals the slot can see (or owns).
    pub fn animals(&self) -> Vec<Animal> {
        self.animals.values().copied().collect()
    }

    pub fn projectiles(&self) -> &[crate::model::Projectile] {
        &self.projectiles
    }

    /// Map and starting resources. Both indexes select chunks before we test
    /// individual tiles on the boundary of the requested rectangle.
    pub(crate) fn nodes(
        &self,
        kind: Option<ResourceKind>,
        area: Option<TileRect>,
    ) -> impl Iterator<Item = crate::catalog::Node> + '_ {
        self.catalog
            .nodes(kind, area)
            .chain(self.starting.nodes(kind, area))
            .filter(move |node| area.is_none_or(|rect| rect.contains(node.tile)))
    }

    /// Resource nodes on explored tiles that still hold something, with the
    /// last amount the slot saw.
    pub fn resources(&self, kind: Option<ResourceKind>) -> Vec<ResourceNode> {
        Self::in_id_order(self.known_resources(kind, None))
    }

    /// The nodes of `resources` that stand on a tile of `area`, in the same
    /// order. It reads the map chunks under the area, not every node the slot
    /// knows: a bot that asks about the surroundings of one place pays for
    /// that place, however much of the map it has explored.
    pub fn resources_in(&self, kind: Option<ResourceKind>, area: TileRect) -> Vec<ResourceNode> {
        Self::in_id_order(self.known_resources(kind, Some(area)))
    }

    fn in_id_order(nodes: impl Iterator<Item = ResourceNode>) -> Vec<ResourceNode> {
        // Chunk order differs from id order. Sort only the answer, so a
        // search for food in a forest pays no sorting cost for trees.
        let mut known: Vec<_> = nodes.collect();
        known.sort_unstable_by_key(|node| node.id);
        known
    }

    /// Matching explored nodes that still have stock.
    fn known_resources(
        &self,
        kind: Option<ResourceKind>,
        area: Option<TileRect>,
    ) -> impl Iterator<Item = ResourceNode> {
        let mut memo = None;
        self.nodes(kind, area)
            .filter(move |node| {
                self.fog.visibility_memo(node.tile, &mut memo) != Visibility::Unexplored
            })
            .filter_map(move |node| {
                let remaining = self.amounts.get(&node.id).copied().unwrap_or(node.initial);
                (remaining > 0).then_some(ResourceNode {
                    id: node.id,
                    tile: node.tile,
                    kind: node.kind,
                    remaining,
                })
            })
    }

    /// The explored node of `kind` closest to `from`.
    pub fn nearest_resource(&self, kind: ResourceKind, from: TileCoord) -> Option<ResourceNode> {
        self.known_resources(Some(kind), None)
            .min_by_key(|node| (distance_squared(node.tile, from), node.id))
    }

    /// How the slot sees one tile.
    pub fn visibility(&self, tile: TileCoord) -> Visibility {
        self.fog.visibility(tile)
    }

    pub fn fog(&self) -> &crate::fog::FogMemory {
        &self.fog
    }

    /// Explored water without a known bridge. This reports terrain only.
    /// Occupants and routes are still checked by the server.
    pub fn known_water(&self, tile: TileCoord) -> bool {
        self.visibility(tile) != Visibility::Unexplored
            && self.catalog.water(tile) == Some(true)
            && self.bridges.bridge_connections(tile).is_none()
    }

    /// Footprints to exclude from a water course, including unfinished and
    /// remembered buildings. Read them once for the whole fleet.
    pub fn water_obstacles(&self) -> impl Iterator<Item = TileRect> + '_ {
        self.buildings.values().flat_map(|b| {
            let footprint = (b.kind.is_wall()
                || b.kind.is_gate()
                || matches!(b.kind, BuildingKind::Dock | BuildingKind::FishTrap))
            .then_some(b.footprint);
            // A diagonal span reserves its rasterized lane, even during construction.
            let deck = b
                .bridge_span
                .into_iter()
                .flat_map(|span| span.tiles())
                .map(|tile| TileRect::from_xywh(tile.x, tile.y, 1, 1));
            footprint.into_iter().chain(deck)
        })
    }

    /// Whether ground units can stand on `tile`; `None` until its map chunk loaded.
    pub fn passable(&self, tile: TileCoord) -> Option<bool> {
        if self.bridges.bridge_connections(tile).is_some() {
            Some(true)
        } else {
            self.catalog.passable(tile)
        }
    }

    /// Chunks of map data the SDK has read so far.
    pub fn loaded_chunks(&self) -> usize {
        self.catalog.loaded_chunks()
    }

    /// Own foundations that are not finished and have no one building them.
    pub fn unfinished_buildings(&self) -> Vec<Building> {
        self.my_buildings(None)
            .into_iter()
            .filter(|b| b.state.construction == ConstructionState::UnderConstruction)
            .collect()
    }
}
