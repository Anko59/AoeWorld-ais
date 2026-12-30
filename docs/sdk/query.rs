//! Queries over a [`World`]: what a bot asks before it decides.
mod roster;
mod sites;
use roster::roster;
pub(crate) use sites::SiteSearch;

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

    /// The living King, including when off the map in a seat or a ship.
    pub fn king(&self) -> Option<crate::CrownState> {
        if let Some(view) = self.diplomacy() {
            return view.crown;
        }
        // The socket may wake a bot for its first decision on Snapshot,
        // before the following Diplomacy frame. A seated King is already
        // identified by the player's own garrison in that snapshot.
        let me = self.me?;
        self.buildings
            .values()
            .filter(|b| b.player == me)
            .find_map(|b| {
                let king = b
                    .garrison()
                    .iter()
                    .find(|u| u.kind == UnitKind::King && u.hp > 0)?;
                Some(crate::CrownState::Seated {
                    king: king.id,
                    capital: b.id,
                })
            })
    }

    /// Own finished Town Centers and Castles in entity order.
    pub fn domain_seats(&self) -> impl Iterator<Item = Building> {
        self.own_buildings(None).filter(|b| {
            b.complete() && matches!(b.kind(), BuildingKind::TownCenter | BuildingKind::Castle)
        })
    }

    /// Recent outcomes involving this realm, in delivery order.
    pub fn conquests(&self) -> impl Iterator<Item = crate::ConquestEvent> {
        self.diplomacy()
            .into_iter()
            .flat_map(|view| &view.log)
            .filter_map(|entry| match entry.message {
                crate::DiplomacyMessage::Conquest(event) => Some(event),
                _ => None,
            })
    }

    /// Private deals and messages, stances, truces and the viewer's own crown,
    /// across subscriptions.
    /// The met list includes first-hand contacts even with default enemy stance.
    pub fn diplomacy(&self) -> Option<&aoe_protocol::DiplomacyView> {
        // Diplomacy is match-wide. Changing the camera does not reset a stance.
        self.diplomacy.as_ref()
    }

    /// Realms available for diplomacy, in order of first contact.
    pub fn met_realms(&self) -> &[PlayerId] {
        self.diplomacy().map_or(&[], |view| &view.met)
    }

    fn hostile(&self, player: PlayerId) -> bool {
        Some(player) != self.me
            && self.diplomacy().is_none_or(|view| {
                view.stance(player) == aoe_protocol::DiplomaticStance::Enemy
                    && view.truce_seconds(player) == 0
            })
    }

    /// Relics and Monasteries the current subscription can see.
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

    #[inline]
    pub(crate) fn wrap_unit(&self, state: aoe_protocol::GameplayUnitState) -> Unit {
        Unit {
            state,
            mine: Some(state.player) == self.me,
        }
    }

    pub fn unit(&self, id: EntityId) -> Option<Unit> {
        self.units.get(&id).map(|state| self.wrap_unit(*state))
    }

    /// Living units of the slot by id, optionally of one kind. A caller that
    /// keeps records of its own reads them one by one, without a list.
    #[inline]
    pub fn own_units(&self, kind: Option<UnitKind>) -> impl Iterator<Item = Unit> {
        let units = self
            .units
            .values()
            .filter(move |u| Some(u.player) == self.me && kind.is_none_or(|k| u.kind == k))
            .filter(|state| Unit::living(state))
            .map(move |state| self.wrap_unit(*state));
        roster(units, self.units.living_own().filter(|_| kind.is_none()))
    }

    /// `own_units` as a list.
    pub fn my_units(&self, kind: Option<UnitKind>) -> Vec<Unit> {
        // The census includes passengers and sheltered units. Use it only
        // to reserve space, bounded by the roster this slot received.
        let mut capacity = self.units.living_own().unwrap_or_default();
        if let (Some(kind), Some(player)) = (kind, &self.economy) {
            capacity = capacity.min(player.unit_counts[kind as usize] as usize);
        }
        let mut units = Vec::with_capacity(capacity);
        units.extend(self.own_units(kind));
        units
    }

    /// Living own units of `kind` that are doing nothing.
    pub fn idle_units(&self, kind: Option<UnitKind>) -> Vec<Unit> {
        self.my_units(kind).into_iter().filter(Unit::idle).collect()
    }

    /// Hostile units visible right now, by id.
    pub fn enemy_units(&self) -> impl Iterator<Item = Unit> {
        (!self.units.all_own())
            .then(|| self.units.values())
            .into_iter()
            .flatten()
            .filter(move |state| self.hostile(state.player))
            .filter(|state| Unit::living(state))
            .map(move |state| self.wrap_unit(*state))
    }

    /// `enemy_units` as a list.
    pub fn visible_enemies(&self) -> Vec<Unit> {
        self.enemy_units().collect()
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

    #[inline]
    fn wrap_building(&self, state: &crate::world::buildings::Record) -> Building {
        let mine = Some(state.player) == self.me;
        let f = state.footprint;
        let visible = mine
            || (f.min.y..f.max.y)
                .any(|y| (f.min.x..f.max.x).any(|x| self.fog.visible_now(TileCoord::new(x, y))));
        Building {
            state: state.state(),
            mine,
            visible,
        }
    }

    pub fn building(&self, id: EntityId) -> Option<Building> {
        self.buildings.get(&id).map(|b| self.wrap_building(b))
    }

    /// Own buildings by id, foundations included, optionally of one kind.
    #[inline]
    pub fn own_buildings(&self, kind: Option<BuildingKind>) -> impl Iterator<Item = Building> {
        let buildings = self
            .buildings
            .values()
            .filter(move |b| Some(b.player) == self.me && kind.is_none_or(|k| b.kind == k))
            .map(move |b| self.wrap_building(b));
        roster(buildings, kind.is_none().then_some(self.buildings.own()))
    }

    /// `own_buildings` as a list.
    pub fn my_buildings(&self, kind: Option<BuildingKind>) -> Vec<Building> {
        self.own_buildings(kind).collect()
    }

    /// Own buildings that are finished.
    pub fn my_complete_buildings(&self, kind: Option<BuildingKind>) -> Vec<Building> {
        self.my_buildings(kind)
            .into_iter()
            .filter(Building::complete)
            .collect()
    }

    /// Hostile buildings the slot has seen (fog memory, possibly stale), by id.
    pub fn enemy_buildings(&self) -> impl Iterator<Item = Building> {
        (!self.buildings.all_own())
            .then(|| self.buildings.values())
            .into_iter()
            .flatten()
            .filter(move |b| self.hostile(b.player))
            .map(move |b| self.wrap_building(b))
    }

    /// `enemy_buildings` as a list.
    pub fn known_enemy_buildings(&self) -> Vec<Building> {
        self.enemy_buildings().collect()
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
                .bridge_span()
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
