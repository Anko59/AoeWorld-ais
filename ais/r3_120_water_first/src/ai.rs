//! Tide and Temple: a protected land opening, then a sea campaign only when sight proves a coast.
//! The old AI supplies the economy, battles and transport expeditions. Explicit order accounting
//! lets the opening and fleet supplement its orders without spending the same stock twice.
mod opening;
mod water;

use aoe_ai::{
    Brain, Config, Seat,
    sdk_view::{DecisionView, QueryLimitExceeded},
};
use aoe_sdk::{
    Age, EntityId, Event, Order, Stockpile, Tech, TileCoord, World,
    program::{Orders, Player}, rules,
};
use std::{
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
};

pub struct Ai {
    brain: Brain,
    opening: opening::Opening,
    sea: water::Water,
}

/// BrainPlayer's query-limit boundary, plus same-decision producer and stock information that a
/// stale World cannot provide.
struct Channel<'a> {
    orders: &'a mut Orders,
    world: &'a World,
    researched: &'a [Tech],
    trained: BTreeSet<EntityId>,
    spent: Stockpile,
}

impl Channel<'_> {
    fn add(&mut self, cost: Stockpile) {
        self.spent.food = self.spent.food.saturating_add(cost.food);
        self.spent.wood = self.spent.wood.saturating_add(cost.wood);
        self.spent.gold = self.spent.gold.saturating_add(cost.gold);
        self.spent.stone = self.spent.stone.saturating_add(cost.stone);
    }
}

impl Seat for Channel<'_> {
    fn focus_view(&mut self, tile: Option<(i32, i32)>) {
        self.orders.focus_view(tile.map(|(x, y)| TileCoord::new(x, y)));
    }

    fn send(&mut self, order: Order) -> u64 {
        match &order {
            Order::Train { building, kind } => {
                self.trained.insert(*building);
                self.add(unit_cost(self.world, self.researched, *kind));
            }
            Order::Build { kind, .. } => {
                self.add(self.world.civilisation().map_or_else(
                    || rules::building_cost(*kind),
                    |c| c.building_cost(*kind, self.researched),
                ));
            }
            Order::Research { tech, .. } => {
                self.add(self.world.civilisation().map_or_else(
                    || rules::tech_cost(*tech),
                    |c| c.tech_cost(*tech, self.researched),
                ));
            }
            Order::FarmReseed { add: true, .. } => {
                self.add(self.world.civilisation().map_or_else(
                    || rules::building_cost(aoe_sdk::BuildingKind::Farm),
                    |c| c.building_cost(aoe_sdk::BuildingKind::Farm, self.researched),
                ));
            }
            _ => {}
        }
        self.orders.send(order)
    }
}

pub fn new() -> impl Player {
    Ai {
        brain: Brain::new(Config {
            name: "tide_and_temple".to_owned(),
            castle_villagers: 32,
            imperial_villagers: 65,
            castle_army_min: 18,
            imperial_army_min: 35,
            castle_first: true,
            attack_army_size: 18,
            army_training_queue: 3,
            town_center_queue: 1,
            orders_per_decision: 36,
            max_barracks: 6,
            max_ranges: 3,
            town_centers: 4,
            castles: 2,
            generals: 0,
            vassals: 0,
            save_for_management: false,
            fortifications: false,
            fishing_ships: 0,
            warships: 0,
            landing_min_soldiers: usize::MAX,
            landing_min_villagers: usize::MAX,
            landing_review_seconds: 8,
            landing_attack_seconds: 60,
            ..Config::default()
        }),
        opening: opening::Opening::default(),
        sea: water::Water::default(),
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let now = world.tick();
        self.opening.learn(events, now);
        self.sea.learn(events, now);
        if self.sea.survey_due(world) { self.sea.survey(world); }
        let expedition = self.sea.found && matches!(eco.age(), Age::Castle | Age::Imperial);
        self.brain.config.landing_min_soldiers = if expedition { 10 } else { usize::MAX };
        self.brain.config.landing_min_villagers = if expedition { 35 } else { usize::MAX };
        self.brain.config.wood_reserve = 50;

        let researched: Vec<Tech> = eco.researched().collect();
        let mut bank = eco.stockpile();
        // This order goes first so available starting timber can become a Barracks before the
        // generic constructor spends it. If no legal site exists, the normal economy continues.
        if let Some(cost) = self.opening.build(world, orders) { charge(&mut bank, cost); }
        // No generic Dark-Age recruiter competes for this food; in later ages we run after the
        // Brain and use its producer set to avoid duplicate orders.
        if eco.age() == Age::Dark {
            self.opening.train(world, orders, &BTreeSet::new(), &mut bank);
        }

        let mut channel = Channel {
            orders,
            world,
            researched: &researched,
            trained: BTreeSet::new(),
            spent: Stockpile::default(),
        };
        let decided = catch_unwind(AssertUnwindSafe(|| {
            self.brain.decide(&DecisionView::new(world), events, &mut channel);
        }));
        if let Err(payload) = decided
            && !payload.is::<QueryLimitExceeded>()
        {
            resume_unwind(payload);
        }
        let trained = channel.trained.clone();
        let spent = channel.spent;
        drop(channel);
        charge(&mut bank, spent);

        self.opening.town(world, orders, &trained, &mut bank);
        if eco.age() != Age::Dark {
            self.opening.train(world, orders, &trained, &mut bank);
        }
        self.opening.release(world, orders);
        self.sea.produce_and_fish(world, orders, &trained, bank);
    }
}

fn unit_cost(world: &World, researched: &[Tech], kind: aoe_sdk::UnitKind) -> Stockpile {
    world.civilisation().map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, researched))
}

fn charge(bank: &mut Stockpile, cost: Stockpile) {
    bank.food = bank.food.saturating_sub(cost.food);
    bank.wood = bank.wood.saturating_sub(cost.wood);
    bank.gold = bank.gold.saturating_sub(cost.gold);
    bank.stone = bank.stone.saturating_sub(cost.stone);
}
