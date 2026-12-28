//! Gatekeeper Tide: the bundled Iron Castle Tide (r3_113) runs the town and the war.
//! This wrapper adds the diplomacy it lacks.
use aoe_ai::levels::{LEVELS, Play};
use aoe_sdk::{
    DealAction, DiplomaticStance, Event, Order, World,
    program::{Orders, Player},
};

const BASE: &str = "r3_113_a_better_early_castle_tide";

struct Gatekeeper {
    base: Box<dyn Player + Send + Sync>,
    last: u64,
}

pub fn new() -> impl Player {
    let make = LEVELS
        .iter()
        .find_map(|entry| match entry.play {
            Play::Player { make, .. } if entry.id == BASE => Some(make),
            _ => None,
        })
        .expect("the bundled base player");
    Gatekeeper {
        base: make(),
        last: 0,
    }
}

impl Player for Gatekeeper {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.envoy(world, orders);
        self.base.decide(world, events, orders);
    }
}

impl Gatekeeper {
    /// A Neutral realm is hidden from the soldiers and towers even while it attacks,
    /// so it is declared an enemy at once. Pure gifts are accepted.
    fn envoy(&mut self, world: &World, orders: &mut Orders) {
        let now = world.tick();
        if now < self.last + 20 {
            return;
        }
        self.last = now;
        let Some(view) = world.diplomacy() else {
            return;
        };
        for seat in &view.seats {
            if seat.player != view.viewer
                && seat.stance == DiplomaticStance::Neutral
                && seat.truce_seconds == 0
            {
                orders.send(Order::Diplomacy {
                    player: seat.player,
                    stance: DiplomaticStance::Enemy,
                });
            }
        }
        for deal in &view.offers {
            let terms = &deal.terms;
            if deal.to == view.viewer
                && terms.want == Default::default()
                && terms.stance.is_none()
                && terms.truce_seconds == 0
            {
                orders.send(Order::Deal {
                    player: deal.from,
                    action: DealAction::Accept { offer: deal.id },
                });
            }
        }
    }
}
