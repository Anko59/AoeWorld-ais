//! Arrow Tithe: a proven town pays for an archer-heavy roster; independent raid cells own the offense.
//! The generic Brain is deliberately denied its own attacks, so its economy and our war plan do not
//! pull the same soldiers in opposite directions.
mod opening;
mod war;

use aoe_ai::{Brain, Config, program::BrainPlayer};
use aoe_sdk::{
    BuildingKind as B, EntityId, Event, Order, TileCoord, UnitKind as U, World,
    program::{Orders, Player},
};
use std::collections::BTreeMap;

/// A small order budget for the custom war layer, after the town has had its share.
pub trait Sink {
    fn send(&mut self, order: Order);
    fn focus(&mut self, tile: TileCoord);
}
impl Sink for Orders {
    fn send(&mut self, order: Order) { let _ = self.send(order); }
    fn focus(&mut self, tile: TileCoord) { self.focus_view(Some(tile)); }
}
struct Limited<'a> { orders: &'a mut Orders, left: usize }
impl Sink for Limited<'_> {
    fn send(&mut self, order: Order) { if self.left > 0 { self.left -= 1; let _ = self.orders.send(order); } }
    fn focus(&mut self, tile: TileCoord) { self.orders.focus_view(Some(tile)); }
}

pub struct Ai {
    brain: BrainPlayer,
    home: Option<TileCoord>,
    known: BTreeMap<EntityId, (u16, B, TileCoord)>,
    war: war::War,
    opening: opening::Opening,
    last_cleanup: u64,
    last_report: u64,
}

pub fn new() -> impl Player {
    Ai {
        brain: BrainPlayer(Brain::new(Config {
            name: "arrow_tithe".to_owned(),
            decision_hz: 2.0,
            orders_per_decision: 26,
            base_villagers: 60,
            feudal_villagers: 16,
            castle_villagers: 36,
            imperial_villagers: 65,
            castle_army_min: 18,
            imperial_army_min: 35,
            army_min_villagers: 16,
            town_center_queue: 2,
            farm_target: 50,
            farm_reseed_queue: 5,
            dark_shares: [0.58, 0.32, 0.10, 0.0],
            feudal_shares: [0.43, 0.37, 0.20, 0.0],
            castle_shares: [0.42, 0.38, 0.20, 0.0],
            army_mix: vec![(U::Spearman, 0.15), (U::Archer, 10.0)],
            army_line_weight: 0.0,
            army_counter_weight: 0.0,
            civilisation_army_bias: 0.0,
            civilisation_min_advantage: 1.0,
            civilisation_unique_weight: 0.0,
            civilisation_alternate_site_research_weight: 0.0,
            civilisation_castle_opening_units: 0,
            civilisation_specialist_producers: 0,
            army_training_queue: 4,
            army_train_orders: 6,
            max_barracks: 1,
            max_ranges: 8,
            wood_reserve: 175,
            optional_research_wood_float: 175,
            // The custom controller, not the generic army manager, chooses every campaign.
            attack_army_size: 10_000,
            counter_min_soldiers: 10_000,
            combat_group_min: 4,
            defend_radius: 28,
            retreat_fraction: 0.35,
            fortifications: false,
            fishing_ships: 0,
            warships: 0,
            dock_search_radius: 0,
            naval_settle_seconds: u64::MAX,
            landing_min_soldiers: usize::MAX,
            landing_min_villagers: usize::MAX,
            town_centers: 4,
            expand_villagers: 34,
            workers_per_center: 70,
            castles: 2,
            generals: 0,
            vassals: 0,
            save_for_management: false,
            ..Config::default()
        })),
        home: None,
        known: BTreeMap::new(),
        war: war::War::default(),
        opening: opening::Opening::default(),
        last_cleanup: 0,
        last_report: 0,
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        if let Some(tc) = world.town_center() { self.home = Some(tc.center()); }
        else if self.home.is_none() { self.home = world.my_units(None).first().map(|u| u.tile()); }
        for event in events {
            if let Event::BuildingDestroyed { id, mine: false, .. } = *event { self.known.remove(&id); }
        }
        for b in world.known_enemy_buildings() {
            if b.complete() || is_military_site(b.kind()) || is_economic_site(b.kind()) {
                self.known.insert(b.id(), (b.owner().0 as u16, b.kind(), b.center()));
            }
        }
        let all = world.my_buildings(None);
        let ranges = all.iter().filter(|b| b.kind() == B::ArcheryRange).count();
        // Keep a small ordinary float: a reserve equal to a building's price can prevent that
        // building forever. Military construction has its own place in the Brain's build order.
        self.brain.0.config.wood_reserve = 50;
        self.brain.0.config.optional_research_wood_float = if ranges < 3 { 175 } else { 75 };
        let Some(home) = self.home else { return };
        // Direct military payments go first; the server therefore charges them before any
        // stale-world orders from the generic town.
        self.opening.run(world, orders, events, home);
        self.brain.decide(world, events, orders);
        if world.tick() >= self.last_cleanup + 50 {
            self.last_cleanup = world.tick();
            // A seated Steward's own training switch can otherwise fill a coast with boats and
            // spend Villager food behind our back. The Brain trains workers explicitly.
            for tc in all.iter().filter(|b| b.kind()==B::TownCenter && b.complete()) {
                for g in tc.garrison() {
                    if let Some(r)=g.steward && r.training {
                        orders.send(Order::StewardSettings{unit:g.id,weights:r.weights,cap:r.cap,training:false});
                    }
                }
            }
            let mut ships:Vec<_>=world.my_units(Some(U::FishingShip));ships.sort_by_key(|u|u.id());
            let mut delete:Vec<EntityId>=ships.iter().skip(2).map(|u|u.id()).collect();
            let mut docks:Vec<_>=all.iter().filter(|b|b.kind()==B::Dock).collect();docks.sort_by_key(|b|b.id());
            delete.extend(docks.iter().skip(1).map(|b|b.id()));
            delete.extend(all.iter().filter(|b|b.kind()==B::FishTrap).map(|b|b.id()));
            if !delete.is_empty(){orders.send(Order::Delete{entities:delete});}
        }

        let army: Vec<_> = world.my_units(None).into_iter().filter(|u| soldier(u.kind())).collect();
        let mut limited = Limited { orders, left: 22 };
        self.war.command(world, &mut limited, events, home, &army, &self.known, &all);
        if world.tick() >= self.last_report + 3000 {
            self.last_report = world.tick();
            let s = eco.stockpile();
            eprintln!("{}m {:?} v{} army{} f{} w{} g{} ranges{} known{} {}", world.seconds()/60, eco.age(),
                world.my_units(Some(U::Villager)).len(), army.len(), s.food, s.wood, s.gold, ranges, self.known.len(), self.war.describe());
        }
    }
}

fn soldier(k: U) -> bool {
    let p = aoe_sdk::rules::unit_profile(k);
    p.armed && !p.naval && !matches!(k, U::Villager | U::Scout | U::Steward | U::TradeCart | U::TradeCog)
}
fn ranged(k: U) -> bool { let p = aoe_sdk::rules::unit_profile(k); p.armed && p.range >= 3 && !p.siege && !p.naval }
fn is_military_site(k: B) -> bool { matches!(k, B::TownCenter|B::Barracks|B::ArcheryRange|B::Stable|B::SiegeWorkshop|B::Castle|B::Dock|B::Monastery) }
fn is_economic_site(k: B) -> bool { matches!(k, B::LumberCamp|B::MiningCamp|B::Mill|B::Farm) }
fn near(a: TileCoord, b: TileCoord, r: i32) -> bool { aoe_sdk::distance_squared(a,b) <= i64::from(r)*i64::from(r) }
fn centre(units: &[aoe_sdk::Unit], fallback: TileCoord) -> TileCoord {
    if units.is_empty() { return fallback; }
    let (x,y)=units.iter().fold((0_i64,0_i64),|(x,y),u|(x+i64::from(u.tile().x),y+i64::from(u.tile().y)));
    TileCoord::new((x/units.len() as i64) as i32,(y/units.len() as i64) as i32)
}
