//! Every order the browser can send, as one typed enum.
use crate::model::{BuildingKind, ResourceKind, Tech, TradeResource, UnitKind};
use aoe_core::{EntityId, PlayerId, TileCoord, WorldPosition};

mod wire;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    Relic(aoe_protocol::RelicAction),
    /// Negotiate with another realm, or list the seats in sight.
    Deal {
        player: PlayerId,
        action: crate::DealAction,
    },
    Diplomacy {
        player: PlayerId,
        stance: crate::DiplomaticStance,
    },
    DiplomacyMessage {
        player: PlayerId,
        message: aoe_protocol::DiplomacyMessage,
    },
    Tribute {
        player: PlayerId,
        market: EntityId,
        resource: ResourceKind,
        amount: u32,
    },
    SetStance {
        units: Vec<EntityId>,
        stance: crate::CombatStance,
    },
    Garrison {
        unit: EntityId,
        building: EntityId,
    },
    Ungarrison {
        building: EntityId,
        unit: Option<EntityId>,
    },
    /// Trade Cart or Cog: shuttle between this own Market or Dock and the farthest one
    /// of an ally. There is no trade between two own ones: without an ally's Market
    /// (Dock) that it can reach, more than 12 tiles away, the trader waits and earns nothing.
    Trade {
        unit: EntityId,
        building: EntityId,
    },
    Load {
        units: Vec<EntityId>,
        transport: EntityId,
    },
    Unload {
        transport: EntityId,
        to: TileCoord,
    },
    /// Rearrange immediately, retaining the group's route and queued points.
    SetFormation {
        units: Vec<EntityId>,
        formation: crate::Formation,
    },
    /// Share one route and slowest-member speed; queued points retain the group.
    FormationMove {
        units: Vec<EntityId>,
        formation: crate::Formation,
        to: TileCoord,
        queued: bool,
        attack_move: bool,
    },
    AutoScout {
        unit: EntityId,
        enabled: bool,
    },
    /// Prepay (or cancel and refund) one farm reseed at a completed Mill.
    FarmReseed {
        building: EntityId,
        add: bool,
    },
    /// Set a production building's gather point.
    SetRally {
        building: EntityId,
        target: crate::RallyTarget,
    },
    /// Walk to the centre of `tile` (animals the slot owns are herded).
    Move {
        unit: EntityId,
        to: TileCoord,
    },
    /// Clear the route and destination with this Captain’s companies.
    CaptainPacify {
        unit: EntityId,
        to: WorldPosition,
    },
    /// Give each selected Captain the same objective for his own army.
    CaptainPacifySelection {
        units: Vec<EntityId>,
        to: WorldPosition,
    },
    /// Press (or release) the Captain's Train button.
    CaptainTrain {
        unit: EntityId,
        enabled: bool,
    },
    /// Configure an owned Steward using the ordinary management controls.
    StewardSettings {
        unit: EntityId,
        weights: [u8; 4],
        cap: u8,
        training: bool,
    },
    /// Dismiss idle, unmanaged villagers in an active Steward’s territory.
    StewardDismiss {
        unit: EntityId,
    },
    /// Protect this percentage of each resource peak, or None to keep today's stocks.
    ManagerReserve {
        share: Option<u8>,
    },
    /// Set an owned Vassal's fortification strength, road density and building speed (0–100).
    VassalSettings {
        unit: EntityId,
        settings: [u8; 3],
    },
    /// An Abbot follows a Captain so its monks heal the army; held by the King.
    AbbotAttachCaptain {
        unit: EntityId,
        captain: EntityId,
    },
    /// An Abbot stands in the town at a tile and its monks fetch relics for its Monastery.
    AbbotAttachTown {
        unit: EntityId,
        at: TileCoord,
    },
    /// An Abbot sends its monks for relics around where it stands.
    AbbotCollectRelics {
        unit: EntityId,
    },
    /// Give an Abbot back its own judgement.
    AbbotRelease {
        unit: EntityId,
    },
    /// A Ranger sweeps a place: its scouts walk a ring around it; held by the King.
    RangerSweep {
        unit: EntityId,
        at: TileCoord,
    },
    /// A Ranger watches a place: its scouts stand posts around it; held by the King.
    RangerWatch {
        unit: EntityId,
        at: TileCoord,
    },
    /// Give a Ranger back its own judgement.
    RangerRelease {
        unit: EntityId,
    },
    /// Set the resource mix (food, wood, gold, stone) of a seated Governor's Stewards; held by the King.
    GovernorFocus {
        unit: EntityId,
        weights: [u8; 4],
    },
    /// A seated Governor founds a Town Center near a tile; held by the King until done.
    GovernorFoundTown {
        unit: EntityId,
        near: TileCoord,
    },
    /// A seated Governor trains a Steward at the Town Center at a tile.
    GovernorTrainSteward {
        unit: EntityId,
        at: TileCoord,
    },
    /// Give a seated Governor back its own judgement.
    GovernorRelease {
        unit: EntityId,
    },
    /// Set the Captain's unit-mix sliders, 0..=100 per role (infantry,
    /// archers, cavalry, siege, scouts).
    CaptainMix {
        unit: EntityId,
        mix: [u8; 5],
    },
    /// Walk to an exact fixed-point position.
    MoveTo {
        unit: EntityId,
        to: WorldPosition,
    },
    /// Append a tile-center move to the unit's current movement queue.
    QueueMove {
        unit: EntityId,
        to: TileCoord,
        /// Fight along this leg instead of walking past enemies.
        attack_move: bool,
    },
    Stop {
        unit: EntityId,
    },
    /// Work a resource node by id (see `World::resources`).
    Gather {
        unit: EntityId,
        resource: u64,
    },
    /// Place a foundation with its top-left tile at `origin`; every footprint
    /// tile must be explored, or the server returns `RejectedUnexploredPlacement`.
    /// The builders
    /// start work. The cost is paid when the order is accepted.
    Build {
        builders: Vec<EntityId>,
        kind: BuildingKind,
        origin: TileCoord,
    },
    /// Build a cardinal bridge between two land banks (at most forty water tiles).
    BuildBridge {
        builders: Vec<EntityId>,
        from: TileCoord,
        to: TileCoord,
    },
    /// Lay wall segments (`kind` palisade or stone) along the line `from`..`to`.
    BuildWall {
        builders: Vec<EntityId>,
        kind: BuildingKind,
        from: TileCoord,
        to: TileCoord,
    },
    /// Send villagers to finish an unfinished foundation of the slot.
    Construct {
        builders: Vec<EntityId>,
        building: EntityId,
    },
    CancelConstruction {
        building: EntityId,
    },
    /// Work a completed farm (one farmer per farm).
    Farm {
        unit: EntityId,
        farm: EntityId,
    },
    /// Queue a unit at a building.
    Train {
        building: EntityId,
        kind: UnitKind,
    },
    CancelProduction {
        building: EntityId,
        entry_id: u64,
        batch: bool,
    },
    Research {
        building: EntityId,
        tech: Tech,
    },
    /// Attack a visible foreign unit or building.
    Attack {
        unit: EntityId,
        target: EntityId,
    },
    /// Hunt a visible animal with villagers.
    Hunt {
        units: Vec<EntityId>,
        animal: EntityId,
    },
    /// Buy 100 of a commodity for gold at an owned, completed Market.
    MarketBuy {
        building: EntityId,
        resource: TradeResource,
    },
    /// Sell 100 of a commodity for gold at an owned, completed Market.
    MarketSell {
        building: EntityId,
        resource: TradeResource,
    },
    /// Buy or sell several ordinary lots in one market order.
    MarketTrade {
        building: EntityId,
        resource: TradeResource,
        buy: bool,
        lots: u32,
    },
    /// Destroy own units and complete buildings, or cancel foundations with their refund.
    Delete {
        entities: Vec<EntityId>,
    },
    /// Ring a Town Center's bell: villagers around it take shelter.
    TownBell {
        building: EntityId,
    },
    /// Send the villagers sheltering in a building back to their work.
    BackToWork {
        building: EntityId,
    },
    /// Walk to and fro between here and `to`, fighting what comes near.
    Patrol {
        units: Vec<EntityId>,
        to: WorldPosition,
    },
    /// One click for a mixed selection: soldiers keep the formation, the others go along.
    MoveSelection {
        units: Vec<EntityId>,
        formation: crate::Formation,
        to: WorldPosition,
        queued: bool,
        attack_move: bool,
    },
    AttackSelection {
        units: Vec<EntityId>,
        target: EntityId,
    },
    GatherSelection {
        units: Vec<EntityId>,
        resource: u64,
    },
    GarrisonSelection {
        units: Vec<EntityId>,
        building: EntityId,
    },
    /// Villagers unload at one own drop-off building; those whose load it does not take walk
    /// beside it. Fishing Ships unload only at a Dock.
    DropOffSelection {
        units: Vec<EntityId>,
        building: EntityId,
    },
    /// One unit of `kind` at each building; a building listed twice queues two.
    /// One order takes 1 to 5 entries; any other number is refused unsent.
    TrainBatch {
        buildings: Vec<EntityId>,
        kind: UnitKind,
    },
    /// Trade between the nearest own Market or Dock and the allied one standing at `tile`.
    AlliedTrade {
        unit: EntityId,
        tile: TileCoord,
    },
    /// Agree (or no longer agree) to win together with the allies.
    AlliedVictory {
        enabled: bool,
    },
    /// Show the allies a place on the map.
    AlliedFlare {
        tile: TileCoord,
    },
    Chat {
        audience: aoe_protocol::MatchChatAudience,
        body: aoe_protocol::MatchChatBody,
    },
}

impl Order {
    /// The resource a `Gather` order of this kind would collect (documentation aid).
    pub fn gathers(kind: ResourceKind) -> &'static str {
        match kind {
            ResourceKind::Food => "food",
            ResourceKind::Wood => "wood",
            ResourceKind::Gold => "gold",
            ResourceKind::Stone => "stone",
        }
    }
}
