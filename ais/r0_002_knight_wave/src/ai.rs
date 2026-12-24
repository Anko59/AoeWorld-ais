//! Knight wave: no early fighting, a straight road to the Castle Age, then heavy cavalry in
//! waves against whichever enemy base looks weakest.
mod army;
mod eco;

use aoe_sdk::{
    Age, BuildingKind, CommandResult, Event, Order, Stockpile, TileCoord, World,
    program::{Orders, Player},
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

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(asked) = self.asked.remove(sequence)
                && *result != CommandResult::Accepted
            {
                match asked {
                    Asked::Site(kind, tile) => self.eco.refused_site(kind, tile, *result),
                    Asked::Node(node) => self.eco.refused_node(node, world.tick()),
                    Asked::Animal(animal) => self.eco.refused_animal(animal),
                    Asked::Attack(target) => self.army.refused_target(target, world.tick()),
                }
            }
        }
        let Some(economy) = world.economy() else {
            return;
        };
        let mut wallet = Wallet(economy.stockpile());
        let threats = self.army.look(world);
        self.eco.run(world, &economy, &mut wallet, &threats, &mut self.asked, orders);
        self.army.run(world, &mut self.asked, orders);
    }
}

/// Send one order and remember what it was about.
pub fn ask(orders: &mut Orders, asked: &mut BTreeMap<u64, Asked>, order: Order, about: Asked) {
    let sequence = orders.send(order);
    asked.insert(sequence, about);
}
