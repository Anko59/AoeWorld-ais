use aoe_ai::{Brain, Config, program::BrainPlayer};
use aoe_sdk::{
    Event, Formation, Order, TileCoord, World, distance_squared,
    program::{Orders, Player},
};

/// Today's economy and tactics, plus a persistent finishing order for the army.
pub struct Ai {
    brain: BrainPlayer,
    home: Option<TileCoord>,
    next_march: u64,
    target: Option<TileCoord>,
}

pub fn new() -> impl Player {
    Ai {
        brain: BrainPlayer(Brain::new(Config::default())),
        home: None,
        next_march: 0,
        target: None,
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.brain.decide(world, events, orders);

        if let Some(town) = world.town_center() {
            self.home = Some(town.center());
        }
        let army: Vec<_> = world
            .my_units(None)
            .into_iter()
            .filter(|unit| unit.alive() && unit.is_military())
            .map(|unit| unit.id())
            .collect();
        if army.is_empty() || world.tick() < self.next_march {
            return;
        }

        // Remember the last quarry even after fog hides it. Reissuing an attack-move
        // prevents a victorious or scattered army from waiting at home forever.
        let origin = self.home.unwrap_or_else(|| world.my_units(None)[0].tile());
        let target = world
            .known_enemy_buildings()
            .into_iter()
            .filter(|building| building.kind() != aoe_sdk::BuildingKind::Road)
            .min_by_key(|building| {
                (
                    self.target != Some(building.center()),
                    distance_squared(building.center(), origin),
                )
            })
            .map(|building| building.center())
            .or(self.target);
        if let Some(target) = target {
            self.target = Some(target);
            self.next_march = world.tick() + 20 * u64::from(world.tick_hz());
            for group in army.chunks(80) {
                orders.send(Order::FormationMove {
                    units: group.to_vec(),
                    formation: Formation::Box,
                    to: target,
                    queued: false,
                    attack_move: true,
                });
            }
        }
    }
}
