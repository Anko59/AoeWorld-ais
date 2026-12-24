use aoe_ai::{Brain, Config, program::BrainPlayer};
use aoe_sdk::{AnimalKind, Event, Order, World, distance_squared, program::{Orders, Player}, UnitKind};
use std::collections::BTreeMap;

struct Ai { brain: BrainPlayer, assigned: BTreeMap<aoe_sdk::EntityId, u64> }
pub fn new() -> impl Player {
    Ai { brain: BrainPlayer(Brain::new(Config::default())), assigned: BTreeMap::new() }
}
impl Player for Ai {
    fn decide(&mut self, w: &World, events: &[Event], orders: &mut Orders) {
        self.brain.decide(w, events, orders);
        if w.seconds() > 480 { return; }
        let Some(tc) = w.town_center() else { return };
        let home = tc.center();
        let villagers = w.my_units(Some(UnitKind::Villager));
        let animals = w.animals();
        let target = animals.iter().filter(|a| a.food_remaining > 0 && match a.kind {
            AnimalKind::Sheep => a.owner == w.me() && distance_squared(home, a.position.tile_floor()) < 144,
            AnimalKind::Deer => distance_squared(home, a.position.tile_floor()) < 225,
            _ => false,
        }).min_by_key(|a| (a.kind != AnimalKind::Sheep, distance_squared(home, a.position.tile_floor())));
        let Some(animal) = target else { return };
        let now = w.seconds();
        let mut active = self.assigned.values().filter(|&&t| now < t + 90).count();
        for v in villagers.iter().filter(|v| v.idle()) {
            if active >= 4 { break; }
            if self.assigned.get(&v.id()).is_some_and(|&t| now < t + 90) { continue; }
            orders.send(Order::Hunt { units: vec![v.id()], animal: animal.id });
            self.assigned.insert(v.id(), now);
            active += 1;
        }
    }
}
