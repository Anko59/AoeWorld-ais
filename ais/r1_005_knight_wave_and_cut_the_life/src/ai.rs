//! Break the gates. Feed a mobile field army and give the rams their own objectives.
mod army;
mod eco;

use aoe_sdk::{
    Age, BuildingKind, CommandResult, Event, Order, Stockpile, TileCoord, World,
    program::{Orders as WireOrders, Player},
};
use std::collections::BTreeMap;

pub fn new() -> impl Player {
    Ai::default()
}

/// What an order was about, so that a refusal can be learnt from.
#[derive(Clone, Copy)]
pub enum Asked {
    Site(BuildingKind, TileCoord),
    Node(u64),
    Animal(aoe_sdk::EntityId),
    Attack(aoe_sdk::EntityId),
}

#[derive(Default)]
pub struct Ai {
    pub asked: BTreeMap<u64, Asked>,
    report: u64,
    refusals: BTreeMap<String,usize>,
    pub eco: eco::Eco,
    pub army: army::Army,
}

pub fn age_rank(age: Age) -> u8 {
    match age {
        Age::Dark => 0,
        Age::Feudal => 1,
        Age::Castle => 2,
        Age::Imperial => 3,
    }
}

/// The part of the stockpile not yet promised to anything in this decision.
#[derive(Clone, Copy)]
pub struct Wallet(pub Stockpile);

impl Wallet {
    pub fn has(&self, c: Stockpile) -> bool {
        let s = self.0;
        (c.food == 0 || s.food >= c.food)
            && (c.wood == 0 || s.wood >= c.wood)
            && (c.gold == 0 || s.gold >= c.gold)
            && (c.stone == 0 || s.stone >= c.stone)
    }
    /// Put money aside, whether or not it is there yet.
    pub fn reserve(&mut self, c: Stockpile) {
        self.0.food = self.0.food.saturating_sub(c.food);
        self.0.wood = self.0.wood.saturating_sub(c.wood);
        self.0.gold = self.0.gold.saturating_sub(c.gold);
        self.0.stone = self.0.stone.saturating_sub(c.stone);
    }
    pub fn take(&mut self, c: Stockpile) -> bool {
        let ok = self.has(c);
        if ok {
            self.reserve(c);
        }
        ok
    }
}

// Two decisions per second. Keep large fights and simultaneous construction
// from exceeding the server's command allowance.
pub struct Orders<'a> {
    wire: &'a mut WireOrders,
    left: usize,
}

impl Orders<'_> {
    pub fn send(&mut self, order: Order) -> Option<u64> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        Some(self.wire.send(order))
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], wire: &mut WireOrders) {
        let orders = &mut Orders {wire, left: 50};
        for event in events {
            let Event::OrderResult {sequence, result} = event else { continue };
            let what = self.asked.remove(sequence);
            if *result == CommandResult::Accepted {
                continue;
            }
            let key = match what {
                Some(Asked::Site(k, _)) => format!("{k:?}"),
                Some(Asked::Node(_)) => "node".into(),
                Some(Asked::Attack(_)) => "attack".into(),
                Some(Asked::Animal(_)) => "hunt".into(),
                None => "other".into(),
            };
            *self.refusals.entry(format!("{key}/{result:?}")).or_default() += 1;
            match what {
                Some(Asked::Site(kind, tile)) => self.eco.refused_site(kind, tile, *result),
                Some(Asked::Node(node)) => self.eco.refused_node(node, world.tick()),
                Some(Asked::Animal(animal)) => self.eco.refused_animal(animal),
                Some(Asked::Attack(target)) => self.army.refused_target(target, world.tick()),
                None => {}
            }
        }
        let Some(economy) = world.economy() else {
            return;
        };
        let mut wallet = Wallet(economy.stockpile());
        let threats = self.army.look(world);
        self.eco.run(world, &economy, &mut wallet, &threats, &mut self.asked, orders);
        self.army.run(world, &mut self.asked, orders);
        if world.seconds() >= self.report {
            self.report = world.seconds() + 300;
            let vs=world.my_units(Some(aoe_sdk::UnitKind::Villager));
            let s=economy.stockpile();
            eprintln!("m{} F{} W{} G{} S{} idle {}/{} targets {} refusals {:?}", world.seconds()/60,s.food,s.wood,s.gold,s.stone,vs.iter().filter(|v|v.idle()).count(),vs.len(),world.known_enemy_buildings().len(),self.refusals);
            self.refusals.clear();
        }
    }
}

/// Send one order and remember what it was about.
pub fn ask(orders: &mut Orders, asked: &mut BTreeMap<u64, Asked>, order: Order, about: Asked) {
    if let Some(sequence) = orders.send(order) {
        asked.insert(sequence, about);
    }
}
