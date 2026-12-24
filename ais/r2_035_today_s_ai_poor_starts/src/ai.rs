//! Hardscrabble: today's AI (`aoe_ai::Brain`) with a warden on top of it. The Brain still scouts,
//! defends, researches, trains and fishes. The warden reads the ground of the start, sees from the
//! deliveries what the realm lacks, sets the Brain's plan accordingly, pays first for what the town
//! cannot live without, founds the next towns where the missing resource lies, and leads the army.
mod ground;
mod hunt;
mod realm;
mod rescue;
mod war;

use aoe_ai::{
    Brain, Candidate, Config, Reference,
    candidate::Decision,
    context::Context,
    play::combat::march::Purpose,
    program::BrainPlayer,
    view::{Tile, Unit},
};
use aoe_sdk::{
    BuildingKind, Event, TileCoord, UnitKind, World,
    program::{Orders, Player},
};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What the warden remembers. The Brain keeps its own blackboard.
#[derive(Debug, Default)]
pub struct Mind {
    /// Food, wood, gold and stone brought home in the last minute.
    pub income: [u32; 4],
    pub seconds: u64,
    pub ground: ground::Ground,
    pub hunt: hunt::Hunt,
    pub rescue: rescue::Rescue,
    pub realm: realm::Realm,
    pub war: war::War,
}

#[derive(Debug, Default)]
struct Warden(Mutex<Mind>);

impl Warden {
    /// The Brain may leave a decision early by unwinding; what was learnt until then still holds.
    fn mind(&self) -> MutexGuard<'_, Mind> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Candidate for Warden {
    fn name(&self) -> &'static str {
        "hardscrabble"
    }

    /// The first manager of a decision: what is reserved here nobody else can spend.
    fn landing(&self, ctx: &mut Context<'_>) -> Decision {
        let limit = ctx.order_limit;
        {
            let mind = &mut *self.mind();
            war::begin(ctx, mind);
            ctx.order_limit = ctx.orders + 8;
            let _ = realm::first_needs(ctx, mind);
        }
        ctx.order_limit = limit.max(ctx.orders + 1);
        Reference.landing(ctx)
    }

    fn commit_army(&self, ctx: &mut Context<'_>, army: &[Unit]) -> Decision {
        war::campaign(ctx, &mut self.mind(), army)
    }

    /// A raid calls everybody home. The host abroad comes only when home cannot hold.
    fn march(
        &self,
        ctx: &mut Context<'_>,
        army: &[Unit],
        middle: Tile,
        goal: Tile,
        purpose: Purpose,
    ) -> Decision {
        if purpose != Purpose::Recall {
            return Reference.march(ctx, army, middle, goal, purpose);
        }
        // The lock is free here: a recall never starts inside a campaign.
        let mut mind = self.mind();
        let (field, rest): (Vec<Unit>, Vec<Unit>) =
            army.iter().cloned().partition(|u| mind.war.field.contains(&u.id));
        if field.is_empty() || war::come_home(ctx, &mut mind, &field, goal) {
            drop(mind);
            return Reference.march(ctx, army, middle, goal, purpose);
        }
        Reference.march(ctx, &rest, middle, goal, purpose)?;
        war::campaign(ctx, &mut mind, &field)
    }
}

pub struct Ai {
    brain: BrainPlayer,
    warden: &'static Warden,
    next_report: u64,
}

pub fn new() -> impl Player {
    // One small allocation for the whole game: the Brain wants its strategy to live for ever.
    let warden: &'static Warden = Box::leak(Box::default());
    Ai {
        brain: BrainPlayer(Brain::new(Config {
            strategy: warden,
            name: "hardscrabble".to_owned(),
            ..realm::doctrine()
        })),
        warden,
        next_report: 300,
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(economy) = world.economy() else { return };
        {
            let mind = &mut *self.warden.mind();
            mind.seconds = world.seconds();
            for (slot, amount) in mind.income.iter_mut().zip(economy.state.recent_deliveries) {
                *slot = amount as u32;
            }
            mind.war.learn(events);
            let brain = &mut self.brain.0;
            realm::tune(&mut brain.config, &brain.board, world, mind);
        }
        self.brain.decide(world, events, orders);
        let home = world
            .my_buildings(Some(BuildingKind::TownCenter))
            .iter()
            .min_by_key(|b| b.id())
            .map(|b| b.center());
        if let Some(home) = home {
            let mind = &mut *self.warden.mind();
            let board = &self.brain.0.board;
            mind.hunt.step(world, board, home, orders);
            // The last word on where the view goes: what it does not cover nobody ever sees.
            let raided = board.raid_until > world.tick() as i64;
            if let Some((x, y)) = mind.war.look(world, (home.x, home.y), raided) {
                orders.focus_view(Some(TileCoord::new(x, y)));
            }
        }
        if world.seconds() >= self.next_report {
            self.next_report = world.seconds() + 300;
            self.report(world);
        }
    }
}

impl Ai {
    fn report(&self, world: &World) {
        let Some(economy) = world.economy() else { return };
        let mind = &*self.warden.mind();
        let s = economy.stockpile();
        let mut kinds = std::collections::BTreeMap::new();
        for b in world.my_buildings(None) {
            *kinds.entry(format!("{:?}", b.kind())).or_insert(0) += 1;
        }
        let refused: Vec<String> = self
            .brain
            .0
            .board
            .stats
            .iter()
            .filter(|(k, n)| k.matches(':').count() == 2 && k.starts_with("rejected") && **n > 9)
            .map(|(k, n)| format!("{} {n}", &k[9..]))
            .collect();
        eprintln!(
            "{}m {:?} v{} pop {}/{} f{} w{} g{} s{} in {:?} | {} | {} | {} | {kinds:?} | {}",
            world.seconds() / 60,
            economy.age(),
            world.my_units(Some(UnitKind::Villager)).len(),
            economy.population(),
            economy.population_cap(),
            s.food,
            s.wood,
            s.gold,
            s.stone,
            mind.income,
            mind.ground.describe(),
            mind.realm.describe(),
            mind.war.describe(),
            refused.join(", ")
        );
    }
}
