mod assault;
mod opening;

use aoe_ai::{Brain, Config, blackboard::Tracked, program::BrainPlayer};
use aoe_sdk::{
    CommandResult, Event, Order, World,
    program::{Orders, Player},
};

struct Ai {
    brain: BrainPlayer,
    next_report: u64,
    refused_strikes: u64,
}

pub fn new() -> impl Player {
    Ai {
        brain: BrainPlayer(Brain::new(Config {
            strategy: &assault::Assault,
            ..Config::default()
        })),
        next_report: 300,
        refused_strikes: 0,
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let board = &mut self.brain.0.board;
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && *result != CommandResult::Accepted
                && let Some(Tracked {
                    order: Order::AttackSelection { units, target },
                    ..
                }) = board.tracked.get(sequence)
            {
                self.refused_strikes += 1;
                if matches!(
                    result,
                    CommandResult::RejectedUnreachable
                        | CommandResult::RejectedInvalidTarget
                        | CommandResult::RejectedPathBudgetExceeded
                ) {
                    let target = target.0;
                    for unit in units.clone() {
                        board.cool(
                            &format!("attack:{}:{target}", unit.0),
                            world.tick(),
                            12 * u64::from(world.tick_hz()),
                        );
                    }
                }
            }
        }
        self.brain.decide(world, events, orders);
        if world.seconds() >= self.next_report {
            self.next_report = world.seconds() + 600;
            let board = &self.brain.0.board;
            let stat = |key| board.stats.get(key).copied().unwrap_or_default();
            eprintln!(
                "minute {}: {} opening houses, {} opening recruits, {} recovery farms, {} reseeds, {} launches, {} producer targets, {} group attacks, {} refused",
                world.seconds() / 60,
                stat("opening_houses"),
                stat("opening_recruits"),
                stat("food_recovery_farms"),
                stat("order:food_reseed"),
                stat("attacks_launched"),
                stat("assault_objectives"),
                stat("order:assault_selection"),
                self.refused_strikes,
            );
        }
    }
}
