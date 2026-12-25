//! The explicit agenda. Every goal has a deadline and a price; execution reserves an
//! unmet goal's price before any later goal may spend it.
use super::{Ai, Known, Turn, near};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Stockpile, Tech, TileCoord, UnitKind as U,
    distance_squared, rules,
};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Act {
    Villagers,
    Army,
    Age(Tech),
    Build { kind: B, at: TileCoord, reach: i32, hands: usize },
    Field,
    Boat,
    Steward,
    Study(Tech),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Goal {
    pub rank: u8,
    pub due: i64,
    pub act: Act,
    pub cost: Stockpile,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub feudal_at: Option<i64>,
    pub castle_at: Option<i64>,
    pub attack_due: i64,
    pub army_goal: usize,
    pub worker_goal: usize,
    pub threat: usize,
    pub alarm: u64,
    pub kills: u32,
    pub losses: u32,
    pub launches: u32,
    pub muster_bonus: usize,
    late: Vec<String>,
}

impl Plan {
    pub fn describe(&self) -> String {
        format!(
            "agenda F{:?} C{:?} workers<{} army<{} attack@{} threat{} launches{} late {}",
            self.feudal_at, self.castle_at, self.worker_goal, self.army_goal,
            self.attack_due, self.threat, self.launches, self.late.join(",")
        )
    }
}

fn trainer(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Barracks | B::ArcheryRange | B::Stable |
        B::SiegeWorkshop | B::Castle | B::Dock | B::Market | B::Wonder | B::Monastery)
}

impl Ai {
    pub(crate) fn survey(&mut self, turn: &Turn<'_>, eco: &Economy, home: TileCoord,
                         villagers: usize, soldiers: usize) {
        let now = turn.world.seconds() as i64;
        if eco.age() >= Age::Feudal { self.plan.feudal_at.get_or_insert(now); }
        if eco.age() >= Age::Castle { self.plan.castle_at.get_or_insert(now); }
        let enemies = turn.world.visible_enemies();
        self.plan.threat = enemies.iter().filter(|e| e.is_military() && near(e.tile(), home, 38)).count();
        let stable_near = self.known.values().any(|k| k.kind == B::Stable && near(k.at, home, 80));
        let pressed = self.plan.threat >= 3 || turn.now < self.plan.alarm + 20 * turn.hz;
        self.plan.worker_goal = match eco.age() {
            Age::Dark => 23,
            Age::Feudal => if pressed { 40 } else { 60 },
            _ => (150 + 30 * turn.world.my_buildings(Some(B::TownCenter)).len().saturating_sub(2)).min(280),
        };
        let base = match eco.age() {
            Age::Dark => 0,
            Age::Feudal => if pressed { 16 } else { 10 },
            _ => (villagers / 2 + 12).clamp(24, 360),
        };
        self.plan.army_goal = (if stable_near { base + base / 3 } else { base }) + self.plan.muster_bonus;
        if self.plan.attack_due == 0 {
            self.plan.attack_due = now + if eco.age() >= Age::Castle { 40 * 60 } else { 24 * 60 };
        }
        if pressed {
            self.plan.attack_due = self.plan.attack_due.min(now + 10);
        }
        // A lost wave moves the next deadline out and raises its required strength.
        if self.plan.losses > 12 && self.war.wave.is_empty() {
            self.plan.attack_due = now + 90;
            self.plan.muster_bonus += 4;
            self.plan.losses = 0;
        }
    }

    pub(crate) fn agenda(&mut self, turn: &Turn<'_>, eco: &Economy, home: TileCoord,
                         buildings: &[Building], villagers: usize, soldiers: usize) -> Vec<Goal> {
        let world = turn.world;
        let now = world.seconds() as i64;
        let age = eco.age();
        let dark = age == Age::Dark;
        let feudal = age == Age::Feudal;
        let castle = age >= Age::Castle;
        let stock = eco.stockpile();
        let total = |kind| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let queued_v: usize = buildings.iter().map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count()).sum();
        let studying = |tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
        let can = |kind| world.civilisation().is_none_or(|c| c.building_available(kind));
        let mut goals = Vec::new();
        let mut add = |rank: u8, due: i64, act: Act, cost: Stockpile| goals.push(Goal { rank, due, act, cost });
        let build = |kind: B, at: TileCoord, reach: i32, hands: usize| Act::Build { kind, at, reach, hands };
        let bc = |kind: B| turn.building_cost(kind);
        let threatened = self.plan.threat > 0 || turn.now < self.plan.alarm + 15 * turn.hz;

        // Continuous births are a real dated goal, not an idle-Town-Center side effect.
        if villagers + queued_v < self.plan.worker_goal {
            let saving_age = (dark && villagers >= 16 && stock.food >= 400)
                || (feudal && villagers >= 28 && soldiers >= 12 && stock.food >= 650 && stock.gold >= 350);
            let rank = if saving_age { 48 } else if threatened { 44 } else { 18 };
            add(rank, now, Act::Villagers, turn.unit_cost(U::Villager));
        }

        let open_houses = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        if eco.free_population() as usize + 5 * open_houses < 5 + 2 * done(B::TownCenter) && open_houses < 3 {
            add(if eco.free_population() == 0 { 4 } else { 16 }, now - 20, build(B::House, home, 24, 1), bc(B::House));
        }
        if total(B::TownCenter) == 0 && castle {
            let at = world.my_units(Some(U::Villager)).first().map_or(home, |u| u.tile());
            add(1, now - 1000, build(B::TownCenter, at, 30, 8), bc(B::TownCenter));
        }

        // Opening and recovery camps are owed before fields and optional schools.
        if total(B::LumberCamp) == 0 && villagers >= 4 {
            if let Some(node) = world.nearest_resource(aoe_sdk::ResourceKind::Wood, home) {
                add(8, 45, build(B::LumberCamp, node.tile, 7, if villagers < 7 { 1 } else { 2 }), bc(B::LumberCamp));
            }
        } else if villagers > 24 && stock.wood < 180 && eco.state.recent_deliveries[1] < villagers as u64 * 3
            && total(B::LumberCamp) < 10 && self.due("wood goal", turn.now, 35 * turn.hz)
        {
            if let Some(at) = self.fresh_resource(turn, aoe_sdk::ResourceKind::Wood, home, B::LumberCamp) {
                add(12, now - 30, build(B::LumberCamp, at, 6, 3), bc(B::LumberCamp));
            }
        }
        if total(B::Mill) == 0 && villagers >= 7 {
            add(11, 100, build(B::Mill, home, 14, 1), bc(B::Mill));
        }
        if (total(B::Barracks) == 0 && (villagers >= 13 || !dark)) {
            add(if dark { 10 } else { 22 }, if dark { 420 } else { now }, build(B::Barracks, home, 25, 3), bc(B::Barracks));
        }
        if !dark && total(B::MiningCamp) == 0 {
            if let Some(gold) = world.nearest_resource(aoe_sdk::ResourceKind::Gold, home) {
                if near(gold.tile, home, 55) {
                    add(23, now, build(B::MiningCamp, gold.tile, 6, 2), bc(B::MiningCamp));
                }
            }
        }
        if !dark && total(B::ArcheryRange) == 0 && done(B::Barracks) > 0 {
            add(14, self.plan.feudal_at.unwrap_or(now) + 20, build(B::ArcheryRange, home, 26, 3), bc(B::ArcheryRange));
        } else if feudal && total(B::ArcheryRange) == 1 && done(B::ArcheryRange) > 0 && villagers >= 32 {
            add(26, now, build(B::ArcheryRange, home, 28, 3), bc(B::ArcheryRange));
        }
        let weak_wood = stock.wood < 175 && eco.state.recent_deliveries[1] < 80;
        if !dark && total(B::Market) == 0 && (done(B::ArcheryRange) > 0 || weak_wood) {
            add(if weak_wood { 20 } else { 27 }, now, build(B::Market, home, 27, 3), bc(B::Market));
        }
        if !dark && total(B::Blacksmith) == 0 && done(B::Market) > 0 {
            add(29, now + 30, build(B::Blacksmith, home, 25, 2), bc(B::Blacksmith));
        }

        // A poor food start on water buys time with boats, but only after the opening camp,
        // Mill and Barracks have their timber. On dry land this goal is impossible and reserves nothing.
        if dark && villagers >= 6 && total(B::Barracks) > 0 && done(B::Mill) > 0 && total(B::Dock) == 0
            && (stock.food < 300 || eco.state.recent_deliveries[0] < villagers as u64 * 5)
        {
            let fish = world.resources_in(Some(aoe_sdk::ResourceKind::Food), super::economy::area(home, 50))
                .into_iter().find(|n| world.known_water(n.tile)).map(|n| n.tile);
            if let Some(at) = fish {
                add(13, now, build(B::Dock, at, 8, 3), bc(B::Dock));
            }
        }
        if done(B::Dock) > 0 && (stock.food < 650 || total(B::Farm) < villagers / 3) {
            let fleet = world.my_units(Some(U::FishingShip)).len() + buildings.iter()
                .map(|b| b.state.queued_units().filter(|k| *k == U::FishingShip).count()).sum::<usize>();
            let boat_goal = if dark { 4 } else if total(B::ArcheryRange) == 0 { 0 } else if castle { 8 } else { 5 };
            if fleet < boat_goal {
                add(17, now, Act::Boat, turn.unit_cost(U::FishingShip));
            }
        }

        // Fields are sized from the worker plan and the food still standing nearby.
        let farms = total(B::Farm);
        let farm_cap = if castle { (villagers * 2 / 5).min(70) } else { (villagers / 3).min(24) };
        let berries: u32 = world.resources_in(Some(aoe_sdk::ResourceKind::Food), super::economy::area(home, 18))
            .iter().map(|n| u32::from(n.remaining)).sum();
        let farm_goal = farm_cap.saturating_sub((berries / 180) as usize);
        let dark_recovery = dark && villagers >= 12 && total(B::Barracks) > 0 && done(B::Mill) > 0 && farms < (villagers / 4).min(6)
            && (stock.food < 260 || eco.state.recent_deliveries[0] < villagers as u64 * 4);
        if (dark_recovery || !dark && done(B::Mill) > 0 && farms < farm_goal && can(B::Farm))
            && (stock.food < 1200 || farms < villagers / 5 || dark_recovery)
        {
            add(if stock.food < 160 || dark_recovery { 14 } else { 34 }, now, Act::Field, bc(B::Farm));
        }

        // Ages wait for an empty queue, never for a permanently full Villager queue.
        if dark && (villagers >= 20 || villagers >= 16 && stock.food >= 450) && !studying(Tech::FeudalAge) && ready(world, buildings, Tech::FeudalAge) {
            add(20, 9 * 60, Act::Age(Tech::FeudalAge), turn.tech_cost(Tech::FeudalAge));
        }
        if feudal && villagers >= 28 && soldiers >= 12 && stock.food >= 650 && stock.gold >= 350 && !studying(Tech::CastleAge)
            && done(B::ArcheryRange) > 0 && done(B::Market) > 0 && done(B::Blacksmith) > 0
            && ready(world, buildings, Tech::CastleAge)
        {
            add(21, self.plan.feudal_at.unwrap_or(now) + 8 * 60, Act::Age(Tech::CastleAge), turn.tech_cost(Tech::CastleAge));
        }
        if castle && age == Age::Castle && villagers >= 80 && soldiers >= 40
            && stock.food >= 700 && stock.gold >= 250
            && !studying(Tech::ImperialAge) && ready(world, buildings, Tech::ImperialAge)
        {
            add(40, self.plan.castle_at.unwrap_or(now) + 18 * 60, Act::Age(Tech::ImperialAge), turn.tech_cost(Tech::ImperialAge));
        }

        // Starting stone pays for an emergency tower before optional expansion.
        let contested = self.known.values().any(|k| trainer(k.kind) && near(k.at, home, 70));
        if !dark && (self.plan.threat > 0 || contested && soldiers < 20) && total(B::WatchTower) + total(B::GuardTower) == 0 {
            let raid = world.visible_enemies().iter().filter(|e| e.is_military())
                .min_by_key(|e| distance_squared(e.tile(), home)).map(|e| e.tile());
            let at = raid.map_or(home, |e| super::toward(home, e, 8));
            add(3, now - 100, build(B::WatchTower, at, 7, 3), bc(B::WatchTower));
        }

        // The army has first claim whenever the screen or home guard is below plan.
        let school = done(B::ArcheryRange) + done(B::Stable) + done(B::Barracks) + done(B::SiegeWorkshop);
        if school > 0 && !dark {
            let urgent = soldiers < if castle { 20 } else { 12 } || threatened && soldiers < self.plan.threat + 5;
            add(if urgent { 15 } else { 45 }, now + if urgent { 0 } else { 20 }, Act::Army, turn.unit_cost(U::Archer));
        }
        if castle && total(B::Stable) == 0 && can(B::Stable) {
            add(13, self.plan.castle_at.unwrap_or(now) + 30, build(B::Stable, home, 28, 3), bc(B::Stable));
        }
        if castle && total(B::Stable) == 1 && done(B::Stable) > 0 && soldiers >= 16 && can(B::Stable) {
            add(22, now, build(B::Stable, home, 30, 3), bc(B::Stable));
        }
        if castle && done(B::Stable) + done(B::ArcheryRange) > 0 && total(B::SiegeWorkshop) == 0 && soldiers >= 24 {
            add(37, now + 60, build(B::SiegeWorkshop, home, 28, 3), bc(B::SiegeWorkshop));
        }
        if castle && done(B::SiegeWorkshop) > 0 && total(B::University) == 0 && villagers >= 45 {
            add(38, now + 200, build(B::University, home, 27, 3), bc(B::University));
        }

        // Additional production follows measured income, rather than a fixed build order.
        if castle && stock.food > 700 && stock.wood > 300 {
            let ranges = total(B::ArcheryRange);
            let stables = total(B::Stable);
            if ranges + stables < (villagers / 18).clamp(2, 12) {
                let kind = if stables <= ranges && can(B::Stable) { B::Stable } else { B::ArcheryRange };
                add(25, now, build(kind, home, 32, 3), bc(kind));
            }
            if stock.food > 2200 && total(B::Barracks) < 4 {
                add(54, now, build(B::Barracks, home, 30, 3), bc(B::Barracks));
            }
        }

        // Expansion is a dated goal, but scouting can veto it while home is threatened.
        let towns = total(B::TownCenter);
        let town_goal = if villagers >= 145 { 5 } else if villagers >= 95 { 4 } else if villagers >= 55 { 3 } else if villagers >= 28 { 2 } else { 1 };
        if castle && towns < town_goal && towns < 5 && towns == done(B::TownCenter)
            && (soldiers * 2 >= villagers || towns == 1 && soldiers >= 16) && !threatened && self.war.wave.len() < villagers / 3
        {
            let at = self.expansion_site(turn, home, towns);
            add(50, self.plan.castle_at.unwrap_or(now) + 300 * towns as i64,
                build(B::TownCenter, at, 18, 7), bc(B::TownCenter));
        }
        if castle && towns >= 2 && villagers >= 65 && total(B::Castle) < towns.min(3) {
            let at = self.known.values().filter(|k| k.kind == B::TownCenter)
                .min_by_key(|k| aoe_sdk::distance_squared(k.at, home)).map_or(home, |k| super::toward(home, k.at, 15));
            add(56, now + 300, build(B::Castle, at, 14, 6), bc(B::Castle));
        }
        let empty_seat = buildings.iter().any(|b| b.kind() == B::TownCenter && b.complete()
            && !b.garrison().iter().any(|g| g.kind == U::Steward));
        if castle && empty_seat && villagers >= 85 && stock.food > 850 && stock.gold > 750 {
            add(42, now, Act::Steward, turn.unit_cost(U::Steward));
        }

        // A small, explicit technology tail; urgent army and ages always come first.
        if !dark && stock.food > 900 && stock.gold > 500 {
            for tech in [Tech::Fletching, Tech::DoubleBitAxe, Tech::HorseCollar, Tech::Crossbowman,
                         Tech::GoldMining, Tech::BowSaw, Tech::Bloodlines, Tech::Forging, Tech::Cavalier] {
                if eco.has_researched(tech) || studying(tech) || !tech_available(world, buildings, eco, tech) { continue; }
                add(70, now + 120, Act::Study(tech), turn.tech_cost(tech));
                break;
            }
        }
        goals.sort_by_key(|g| (g.rank, g.due));
        self.plan.late = goals.iter().filter(|g| g.due < now - 60).take(4).map(|g| format!("{:?}", g.act)).collect();
        goals
    }

    fn fresh_resource(&self, turn: &Turn<'_>, kind: aoe_sdk::ResourceKind, home: TileCoord, camp: B) -> Option<TileCoord> {
        let camps = turn.world.my_buildings(Some(camp));
        turn.world.resources(Some(kind)).into_iter()
            .filter(|n| !self.bad_nodes.contains_key(&n.id) && camps.iter().all(|b| !near(b.center(), n.tile, 10)))
            .min_by_key(|n| (aoe_sdk::distance_squared(n.tile, home), n.id)).map(|n| n.tile)
    }

    fn expansion_site(&self, turn: &Turn<'_>, home: TileCoord, towns: usize) -> TileCoord {
        let world = turn.world;
        let own = world.my_buildings(Some(B::TownCenter));
        world.resources(Some(aoe_sdk::ResourceKind::Gold)).into_iter()
            .filter(|n| aoe_sdk::distance_squared(n.tile, home) > 22 * 22
                && own.iter().all(|b| !near(b.center(), n.tile, 18))
                && self.known.values().all(|k| !near(k.at, n.tile, 24)))
            .min_by_key(|n| (aoe_sdk::distance_squared(n.tile, home), n.id)).map(|n| n.tile)
            .unwrap_or_else(|| TileCoord::new(home.x + if towns % 2 == 1 { 20 } else { -20 }, home.y + if towns > 2 { 16 } else { 0 }))
    }
}

fn tech_available(world: &aoe_sdk::World, buildings: &[Building], eco: &Economy, tech: Tech) -> bool {
    let row = rules::technologies().into_iter().find(|r| r.tech == tech);
    row.is_some_and(|r| r.age <= eco.age()
        && r.prerequisite.is_none_or(|p| eco.has_researched(p))
        && buildings.iter().any(|b| b.complete() && b.kind() == r.building)
        && world.civilisation().is_none_or(|c| c.technologies().iter().any(|t| t.tech == tech)))
}

fn ready(world: &aoe_sdk::World, buildings: &[Building], tech: Tech) -> bool {
    let table = world.civilisation().map_or_else(rules::technologies, |c| c.technologies().to_vec());
    table.iter().find(|r| r.tech == tech).is_some_and(|r| {
        r.building_kinds.iter().filter(|kind| buildings.iter().any(|b| b.complete() && b.kind() == **kind)).count()
            >= r.building_count
    })
}
