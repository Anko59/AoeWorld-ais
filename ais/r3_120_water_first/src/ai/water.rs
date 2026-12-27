//! Coastal production. The survey is deliberately separate from production: an unexplored
//! ocean is not a reason to spend wood, and a dry map never emits a naval order.
use aoe_sdk::{
    Age, BuildingKind as B, CommandResult, EntityId, Event, Order, ResourceKind as R, Stockpile,
    TileCoord, TileRect, UnitKind as U, World, distance_squared, rules,
    program::Orders,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Water {
    pub found: bool,
    next_survey: u64,
    next_fish: u64,
    next_train: u64,
    asked_nodes: BTreeMap<u64, u64>,
    bad_nodes: BTreeMap<u64, u64>,
}

impl Water {
    pub fn survey_due(&self, world: &World) -> bool {
        world.tick() >= self.next_survey
    }

    /// Fish are positive proof. The ring search also finds fishless coasts, but only explored
    /// tiles count; unknown map edges never turn a land game into a naval one.
    pub fn survey(&mut self, world: &World) {
        let hz = u64::from(world.tick_hz().max(1));
        self.next_survey = world.tick() + 5 * hz;
        if self.found { return; }
        let towns: Vec<_> = world.my_complete_buildings(Some(B::TownCenter));
        let homes: Vec<TileCoord> = if towns.is_empty() {
            home(world).into_iter().collect()
        } else {
            towns.iter().take(6).map(|t| t.center()).collect()
        };
        for home in homes {
            if world.resources_in(Some(R::Food), around(home, 72)).into_iter()
                .any(|n| world.known_water(n.tile))
            {
                self.found = true;
                return;
            }
            'rings: for radius in (6..=42).step_by(6) {
                for k in 0..16 {
                    let angle = f64::from(k) * std::f64::consts::TAU / 16.0;
                    let at = TileCoord::new(
                        home.x + (f64::from(radius) * angle.cos()).round() as i32,
                        home.y + (f64::from(radius) * angle.sin()).round() as i32,
                    );
                    if world.known_water(at) {
                        self.found = true;
                        break 'rings;
                    }
                }
            }
            if self.found { return; }
        }
    }

    pub fn learn(&mut self, events: &[Event], now: u64) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(node) = self.asked_nodes.remove(sequence)
                && *result != CommandResult::Accepted
            {
                self.bad_nodes.insert(node, now + 450);
            }
        }
        self.bad_nodes.retain(|_, until| *until > now);
    }

    /// Run after the land AI: it gets first claim on food, wood and a transport, while these
    /// floors keep routine fleets from eating the age price or the last barracks' timber.
    pub fn produce_and_fish(
        &mut self,
        world: &World,
        orders: &mut Orders,
        already_trained: &std::collections::BTreeSet<EntityId>,
        stock: Stockpile,
    ) {
        if !self.found { return; }
        let Some(eco) = world.economy() else { return };
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        let researched: Vec<_> = eco.researched().collect();
        let docks: Vec<_> = world.my_complete_buildings(Some(B::Dock));
        let boats = world.my_units(Some(U::FishingShip));
        let units = world.my_units(None);
        let warships = units.iter().filter(|u| warship(u.kind())).count()
            + docks.iter().flat_map(|d| d.state.queued_units())
                .filter(|k| warship(*k)).count();
        let queued_boats = docks.iter().flat_map(|d| d.state.queued_units())
            .filter(|k| *k == U::FishingShip).count();
        let fish = world.resources_in(Some(R::Food), around(home(world).unwrap_or(TileCoord::new(0, 0)), 80));
        let has_fish = fish.iter().any(|n| world.known_water(n.tile));

        // One producer per decision is enough at 2 Hz and avoids a stale-stock spending spree.
        if now >= self.next_train && eco.free_population() > 1 {
            self.next_train = now + hz;
            for dock in docks.iter()
                .filter(|d| d.idle() && !already_trained.contains(&d.id()))
                .take(1)
            {
                let options = training_options(world, B::Dock, eco.age(), &researched);
                let boat_goal = if has_fish { 6 } else { 0 };
                let boat = boats.len() + queued_boats < boat_goal
                    && options.contains(&U::FishingShip)
                    && affordable_reserve(stock, unit_cost(world, &researched, U::FishingShip), 40, 60, 20);
                let fleet_goal = if eco.age() == Age::Feudal { 5 } else { 12 };
                let ship = if eco.age() != Age::Dark && warships < fleet_goal
                    && (eco.age() != Age::Feudal || stock.wood >= 450)
                {
                    options.into_iter().filter(|k| warship(*k)).filter(|k| {
                        affordable_reserve(stock, unit_cost(world, &researched, *k), 120, 120, 60)
                    }).max_by_key(|k| {
                        let c = unit_cost(world, &researched, *k);
                        (rules::unit_profile(*k).range, c.food + c.wood + c.gold)
                    })
                } else { None };
                let kind = if boat { Some(U::FishingShip) } else { ship };
                if let Some(kind) = kind {
                    orders.send(Order::Train { building: dock.id(), kind });
                    break;
                }
            }
        }

        if now < self.next_fish { return; }
        self.next_fish = now + 3 * hz;
        for boat in boats.iter().filter(|b| b.idle()).take(6) {
            let node = world.resources_in(Some(R::Food), around(boat.tile(), 70)).into_iter()
                .filter(|n| world.known_water(n.tile) && !self.bad_nodes.contains_key(&n.id))
                .min_by_key(|n| (distance_squared(n.tile, boat.tile()), n.id));
            if let Some(node) = node {
                let sequence = orders.send(Order::Gather { unit: boat.id(), resource: node.id });
                self.asked_nodes.insert(sequence, node.id);
            }
        }
    }
}

fn home(world: &World) -> Option<TileCoord> {
    world.town_center().map(|t| t.center())
        .or_else(|| world.my_units(None).first().map(|u| u.tile()))
}

fn training_options(world: &World, building: B, age: Age, researched: &[aoe_sdk::Tech]) -> Vec<U> {
    world.civilisation().map_or_else(
        || rules::training_options(building, age, researched),
        |c| c.training_options(building, age, researched),
    )
}

fn unit_cost(world: &World, researched: &[aoe_sdk::Tech], kind: U) -> Stockpile {
    world.civilisation().map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, researched))
}

fn affordable_reserve(stock: Stockpile, cost: Stockpile, food: u32, wood: u32, gold: u32) -> bool {
    stock.food >= cost.food.saturating_add(food)
        && stock.wood >= cost.wood.saturating_add(wood)
        && stock.gold >= cost.gold.saturating_add(gold)
}

fn warship(kind: U) -> bool {
    let p = rules::unit_profile(kind);
    p.naval && p.armed
}

fn around(at: TileCoord, radius: i32) -> TileRect {
    TileRect::new(
        TileCoord::new(at.x - radius, at.y - radius),
        TileCoord::new(at.x + radius + 1, at.y + radius + 1),
    )
}
