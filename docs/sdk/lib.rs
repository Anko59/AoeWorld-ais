//! Client SDK for AoeWorld AI players.
//!
//! An AI is a separate process that speaks the same gameplay protocol as the
//! browser: it joins one slot of a match with that slot's token, receives only
//! what its fog of war allows, and sends ordinary orders. Nothing here reads
//! simulation state, so a bot cannot cheat.
//!
//! ```no_run
//! # async fn demo() -> Result<(), aoe_sdk::SdkError> {
//! use aoe_sdk::{Client, ConnectOptions, Order, RunLimits, run_bot};
//! let client = Client::connect("http://127.0.0.1:9000", "00ff..", ConnectOptions::default()).await?;
//! let mut bot = |decision: &aoe_sdk::Decision, orders: &mut Vec<Order>| {
//!     for unit in decision.world.idle_units(None) {
//!         orders.push(Order::Stop { unit: unit.id() });
//!     }
//! };
//! let (summary, _) = run_bot(&client, &mut bot, RunLimits::default()).await;
//! println!("{summary:?}");
//! # Ok(()) }
//! ```
mod bot;
mod catalog;
mod client;
mod error;
mod events;
mod fog;
mod http;
mod lobby;
// Beside the socket session it shares its world model and view following with.
#[path = "client/mirror.rs"]
mod mirror;
mod model;
mod orders;
mod query;
pub mod rules;
mod world;

#[cfg(test)]
mod tests;

pub use aoe_protocol::{
    AllianceOffer, AlliedMarket, DiplomacyEntry, DiplomacyMessage, DiplomacyNotice, DiplomacySeat,
    DiplomacyView, DiplomaticStance,
};
pub use aoe_protocol::{CaptainState, CaptainStatus, CombatStance, CompanyKind, CompanyStatus};
pub use aoe_protocol::{
    DealAction, DealClauses, DealOutcome, DealSeat, DealTerms, ListedSeats, OpenDeal,
};
pub use aoe_protocol::{ResearchDiscount, SpiesReport};

/// The diffusion discount of `aoe_simulation::diffused_price`, on wire stockpiles.
pub fn diffused_price(base: aoe_protocol::Stockpile, percent: u8) -> aoe_protocol::Stockpile {
    let price = aoe_simulation::diffused_price(
        aoe_simulation::Stockpile {
            food: base.food,
            wood: base.wood,
            gold: base.gold,
            stone: base.stone,
        },
        percent,
    );
    Stockpile {
        food: price.food,
        wood: price.wood,
        gold: price.gold,
        stone: price.stone,
    }
}
pub use aoe_protocol::{GroundRelic, MonasteryRelics, RelicAction, RelicVictory, RelicView};
pub use aoe_protocol::{ProductionKind, ProductionState};
pub use bot::{Bot, RunLimits, RunSummary, program, run_bot};
pub use catalog::{ResourceCatalog, TerrainObservation};
pub use client::{Client, ConnectOptions, ConnectionStats, Decision, ViewPolicy, parse_token};
pub use error::{Result, SdkError};
pub use events::Event;
pub use fog::FogMemory;
pub use http::Endpoint;
pub use lobby::{MatchInfo, MatchMap, SlotAssignment, SlotKind, start_match};
pub use mirror::{Mirror, Observation, ResourceObservation};
pub use model::{
    Age, Animal, AnimalKind, AnimalTask, Building, BuildingKind, CarriedResource, CommandResult,
    ConstructionState, Economy, GarrisonUnitState, MarketPrices, Projectile, RallyPoint,
    RallyTarget, ResourceKind, ResourceNode, StewardReport, StewardWait, Stockpile, Tech,
    TradeResource, Unit, UnitKind, UnitTask, Visibility, distance_squared,
};
pub use orders::Order;
pub use world::World;

pub use aoe_core::{
    AnimalRole, ConquestEvent, ConquestKind, CrownState, EntityId, Formation, PlayerId, TileCoord,
    TileRect, WorldPosition,
};
#[doc(hidden)]
pub use aoe_core::{define_building_kinds, define_technology_kinds, define_unit_kinds};
