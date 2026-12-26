//! The realm: Stewards, Town Centers, ages, buildings, research, training, shelter, hunting.
//! Fields come up to a floor for each stage, then the one owed building, then everything else.
//! The economy is that of Harvest Ledger, Iron Harvest and Gatehouse Guard (r2_024, r3_043, r3_096);
//! schools, recruits and upgrades follow the counters of the ledger.
use super::{
    Ai, Ask, Turn, around,
    counter::{SCHOOLS, stat},
    gap, near, toward,
};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech,
    TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 26;

type Busy = BTreeSet<EntityId>;

/// Every Town Center feeds Villagers for itself, without an end.
fn crowd(towns: usize) -> usize {
    (170 + 44 * towns.saturating_sub(2)).min(470)
}

/// What serves the town: technology, fewest Villagers, fewest soldiers.
const STUDIES: [(Tech, usize, usize); 13] = [
    (Tech::DoubleBitAxe, 19, 0),
    (Tech::HorseCollar, 22, 0),
    (Tech::Wheelbarrow, 32, 4),
    (Tech::GoldMining, 34, 0),
    (Tech::BowSaw, 40, 6),
    (Tech::HeavyPlow, 42, 8),
    (Tech::HandCart, 60, 14),
    (Tech::Masonry, 80, 30),
    (Tech::GoldShaftMining, 70, 20),
    (Tech::CropRotation, 70, 20),
    (Tech::TwoManSaw, 80, 20),
    (Tech::MurderHoles, 90, 45),
    (Tech::GuardTower, 100, 50),
];

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + hidden;
        let rider = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        let soldiers =
            world.my_units(None).iter().filter(|u| u.is_military() && u.kind() != rider).count();
        let studying =
            |tech: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
        let age = eco.age();
        let dark = age == Age::Dark;
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let can = |kind: B| world.civilisation().is_none_or(|c| c.building_available(kind));
        let stock = eco.stockpile();
        let farmless = !can(B::Farm);
        let mut busy: Busy = BTreeSet::new();

        // --- The pulse: what really arrived in the last minute.
        let [fed, logs, ore] = [0, 1, 2].map(|i| eco.state.recent_deliveries[i] as usize);
        let clock = world.seconds();
        self.starving = clock > 170 && stock.food < 120 && fed < 8 + count;
        self.lean = clock > 150 && stock.food < 150 && fed < count * 14;
        self.woodless = count >= 14 && clock > 480 && stock.wood < 130 && logs * 2 < count * 3;
        // On a treeless plain whoever founds a Market by minute 14 lives.
        self.tight =
            can(B::Market) && total(B::Market) == 0 && clock > 240 && self.start.wood < 1300;
        self.dry = done(B::Market) > 0 && self.start.wood < 700 && logs < count * 2;
        // A hungry army strikes at half speed and nobody new is trained.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(300));

        let ageing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        self.survey(turn, home, count, ageing);
        self.watch_gate(turn, home, &villagers, &buildings, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
        if !dark {
            self.muster(turn, age, home, &buildings);
        }
        let shares: Vec<f64> = SCHOOLS.iter().map(|s| self.school_share(turn, age, *s)).collect();
        let most = (0..3).max_by(|a, b| shares[*a].total_cmp(&shares[*b])).map_or(B::Barracks, |i| SCHOOLS[i]);
        let alarm = self.guard.alarm(turn);
        let emergency = alarm >= 4 && alarm + 4 >= soldiers / 2;
        let danger = self.guard.peak(turn);
        let raided = alarm > 1 || self.start.under_threat(turn.now, turn.hz);
        let crowded = self.start.foe.is_some_and(|d| d < 72);
        let levy = if castle {
            (count * 2 / 3).min(180).max(danger.min(200) * 5 / 4)
        } else {
            (if crowded { 12 } else { 8 }).max((danger + 3).min(count))
        };
        let bare = soldiers < levy;
        let defend = !dark && emergency && bare;
        // Villagers without soldiers are the winner's food: 88 of them beside 41 soldiers at minute
        // 46 were all dead at 68. Below nine soldiers for twenty Villagers the army eats first.
        let short = castle && count >= 45 && soldiers * 100 < count * 45;
        if defend || short {
            self.train(turn, eco, &buildings, soldiers, count, true, levy);
        }

        // --- The next age, saved for only when it is near.
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT || (self.boxed && stock.food >= 550) => {
                Some((Tech::FeudalAge, 2.5))
            }
            Age::Feudal if count >= CASTLE_AT || (count >= 20 && stock.food >= 650) => {
                Some((Tech::CastleAge, if count >= 40 { 2.6 } else { 1.9 }))
            }
            Age::Castle if count >= 75 && soldiers >= 30 => Some((Tech::ImperialAge, 1.8)),
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some_and(|(tech, reach)| {
            let price = turn.tech_cost(tech);
            (!emergency || turn.has(price)) && self.start.save_for(price, eco, reach, turn.now, turn.hz)
        });
        if !saving && !emergency && castle && next_age.is_some() && ore >= 175 && soldiers >= 44 {
            turn.bank.gold = turn.bank.gold.saturating_sub(turn.tech_cost(Tech::ImperialAge).gold);
        }
        if self.due("slots", turn.now, 10 * turn.hz) {
            let camps: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.complete() && matches!(b.kind(), B::MiningCamp | B::TownCenter))
                .map(Building::center)
                .collect();
            self.gold_room = 5 * world
                .resources_in(Some(R::Gold), around(home, 90))
                .iter()
                .filter(|n| camps.iter().any(|c| near(*c, n.tile, 9)))
                .count();
        }
        self.stewards(turn, eco, &buildings, saving, count, soldiers, emergency || short);
        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
        }

        // --- Villagers without a pause.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match age {
            Age::Dark => FEUDAL_AT + 6,
            Age::Feudal => 60,
            _ => crowd(done(B::TownCenter)),
        };
        let mut aged = false;
        for (at, town) in
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).enumerate()
        {
            let queue = town.state.production_queue.len();
            if dark
                && (10..FEUDAL_AT).contains(&count)
                && queue <= 1
                && !eco.has_researched(Tech::Loom)
                && !studying(Tech::Loom)
                && !self.bad_techs.contains_key(&(Tech::Loom as u8))
                && !self.lacks(turn, Tech::Loom)
                && turn.bank.food >= 100
                && turn.pay(turn.tech_cost(Tech::Loom))
            {
                let order = Order::Research { building: town.id(), tech: Tech::Loom };
                self.send(turn, order, Ask::Study(Tech::Loom));
                continue;
            }
            if saving
                && !aged
                && let Some((tech, _)) = next_age
            {
                aged = true;
                let cost = turn.tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    eprintln!("{clock}s {tech:?} with {count} Villagers, {soldiers} soldiers");
                    let order = Order::Research { building: town.id(), tech };
                    self.send(turn, order, Ask::Study(tech));
                    continue;
                }
                turn.save(cost);
                if turn.bank.food < 50 || queue > 0 {
                    continue;
                }
            }
            // The first town never stops; the others wait for the army.
            if at > 0 && short && turn.bank.food < 400 {
                continue;
            }
            if at > 0
                && (emergency || (castle && soldiers * 4 < count && count >= 70 && at > 1))
                && (alarm >= 5 || turn.bank.food < 130)
            {
                continue;
            }
            if queue < 1 + usize::from(turn.bank.food > 200)
                && count + queued < cap
                && turn.pay(turn.unit_cost(U::Villager))
            {
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other("villager"));
            }
        }

        // --- What the town cannot live without.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        let towns = total(B::TownCenter);
        if towns == 0 {
            let at = villagers.first().map_or(home, Unit::tile);
            self.build(turn, B::TownCenter, at, 30, 8, &villagers, &mut busy);
        }
        self.coast(turn, home, fed, &villagers, &buildings, &mut busy);
        if self.starving && fed == 0 {
            self.rescue(turn, &villagers, &mut busy);
        }
        self.break_out(turn, eco, home, &villagers, &buildings, &mut busy);
        if total(B::LumberCamp) == 0
            && let Some(tree) = world.nearest_resource(R::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, tree.tile, 6, hands, &villagers, &mut busy);
        }
        if self.tight && done(B::Mill) > 0 && (count >= 15 || !dark) {
            if dark {
                let cost = turn.building_cost(B::Market);
                turn.save(cost);
            } else {
                self.build(turn, B::Market, home, 24, 4, &villagers, &mut busy);
            }
        }
        // Before the Houses: they ate each plank for ten minutes while one camp stood in stumps.
        if (done(B::Mill) > 0 || !dark) && !(self.tight && total(B::LumberCamp) >= 2) && !self.dry {
            self.wood_line(turn, logs, home, count, stock.wood, &villagers, &buildings, &mut busy);
        }
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let full = eco.free_population() == 0 && open_house == 0;
        if full {
            self.build(turn, B::House, home, 20, 2, &villagers, &mut busy);
        }
        if !full || clock < 200 || stock.wood < 40 || count > 60 {
            self.boxed_since = turn.now;
        }
        self.boxed = turn.now > self.boxed_since + 45 * turn.hz;
        if self.boxed {
            self.open_up(turn, home, &villagers, &buildings, &mut busy);
        }
        // A Mill whose foundation nobody can walk to is none: the next one stands by the town.
        let again = done(B::Mill) == 0
            && self.starving
            && total(B::Mill) < 4
            && self.due("mill again", turn.now, 45 * turn.hz);
        if ((count >= 8 || (count >= 6 && stock.food < 60)) && total(B::Mill) == 0) || again {
            let at = world
                .resources_in(Some(R::Food), around(home, 16))
                .into_iter()
                .filter(|n| !self.starving && !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, &villagers, &mut busy);
        }
        if !dark && (total(B::Barracks) > 0 || emergency) && !self.tight {
            self.fortify(turn, home, count, castle, &villagers, &buildings, &mut busy);
        }

        // --- Fields up to the floor of this stage.
        let farms = total(B::Farm);
        let barracks = total(B::Barracks);
        let schools: usize = SCHOOLS.iter().map(|s| total(*s)).sum();
        self.farm_goal =
            if farmless { 0 } else { self.farms_wanted(turn, home, count, age, saving || ageing) };
        let floor = if self.tight {
            2
        } else if dark {
            if self.lean { 5 } else { 3 }
        } else if barracks == 0 {
            2
        } else if total(B::Blacksmith) == 0 {
            6
        } else if total(B::Market) == 0 {
            9
        } else if !castle {
            18
        } else {
            // Fields for a new town, but never so many that no plank is left for a school.
            (18 + 9 * towns.saturating_sub(1)).min(12 + 8 * schools)
        };
        let sowing = farms < self.farm_goal.min(floor) && (stock.food < 700 || farms < 6);
        if sowing {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }

        // --- The one thing the town owes itself.
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        let feudal = !dark || studying(Tech::FeudalAge) || stranded;
        let gold = world.nearest_resource(R::Gold, home).filter(|g| near(g.tile, home, 45));
        // Little timber, or gold beside no wood: the Market turns the one into the other.
        let barter = farmless || self.start.wood < 1500 || (stock.gold > 500 && logs < count * 3);
        let town_goal = match count {
            0..=27 => 1,
            28..=44 => 2,
            45..=74 => 3,
            75..=109 => 4,
            110..=159 => 5,
            160..=214 => 6,
            _ => 7,
        };
        let price = turn.building_cost(B::TownCenter);
        let settle = castle
            && towns > 0
            && towns < town_goal
            && towns == done(B::TownCenter)
            && soldiers >= if towns >= 3 { count / 4 } else { 3 }
            && !emergency;
        // Every counter needs its own school: as many of each kind as its men are worth.
        let rich = stock.food > 1200 && stock.wood > 400;
        let all = (count / 9).clamp(4, 24) + if rich { 6 } else { 0 };
        let wanted: Vec<usize> = shares
            .iter()
            .map(|s| if *s < 0.04 { 0 } else { ((all as f64 * s).round() as usize).max(1) })
            .collect();
        let lacking = (0..3)
            .filter(|i| {
                castle && total(SCHOOLS[*i]) < wanted[*i] && !self.rests(&buildings, SCHOOLS[*i])
            })
            .max_by(|a, b| {
                let gap = |i: usize| wanted[i] as f64 / (total(SCHOOLS[i]) as f64 + 0.3);
                gap(*a).total_cmp(&gap(*b))
            })
            .map(|i| SCHOOLS[i]);
        let settled = towns >= town_goal.min(3);
        let open = |kind: B| {
            can(kind) && self.no_site.get(&kind).is_none_or(|until| *until <= turn.now)
        };
        // A people without a Smith or a Market needs another Feudal building for the Castle Age.
        let spare_school = !dark && !castle && !(can(B::Blacksmith) && can(B::Market));
        let mut ladder: Vec<(B, bool)> = vec![
            (B::Market, !dark && barter && total(B::Market) == 0 && done(B::Mill) > 0),
            // With gold in reach but no trees the mine pays for every later plank.
            (B::MiningCamp, self.dry && total(B::MiningCamp) == 0 && gold.is_some()),
            (B::Barracks, feudal && barracks == 0 && (!self.tight || stranded)),
            (
                B::MiningCamp,
                feudal && total(B::MiningCamp) == 0 && gold.is_some() && !self.tight,
            ),
            // Arrows answer the first raids; a Range also counts for the Castle Age.
            (
                B::ArcheryRange,
                !dark && done(B::Barracks) > 0 && total(B::ArcheryRange) == 0 && shares[1] > 0.1,
            ),
            (B::Blacksmith, !dark && total(B::Blacksmith) == 0),
            (B::Market, !dark && total(B::Market) == 0 && done(B::Mill) > 0),
            (B::Stable, spare_school && total(B::Stable) == 0),
            (B::TownCenter, settle && towns < 3 && stock.stone >= price.stone),
        ];
        if let Some(kind) = lacking {
            ladder.push((kind, schools < 4));
        }
        let resting = buildings.iter().filter(|b| SCHOOLS.contains(&b.kind()) && b.idle()).count();
        ladder.push((
            B::SiegeWorkshop,
            settled && castle && count >= 45 && total(B::SiegeWorkshop) == 0,
        ));
        ladder.push((B::TownCenter, settle && stock.stone >= price.stone));
        if let Some(kind) = lacking {
            // Idle schools mean that money is short, not room.
            ladder.push((kind, resting < 3));
        }
        ladder.push((B::University, castle && count >= 72 && total(B::University) + done(B::Castle) == 0));
        ladder.push((B::Monastery, castle && count >= 72 && !can(B::University) && total(B::Monastery) == 0));
        let ladder: Vec<(B, bool)> =
            ladder.into_iter().map(|(kind, missing)| (kind, missing && open(kind))).collect();
        if sowing && stock.wood < 60 {
            self.start.owed = None;
        } else if let Some(kind) = self.start.owe(&ladder, turn.now, turn.hz) {
            let (at, reach, hands) = match kind {
                B::MiningCamp => (gold.map_or(home, |g| g.tile), 5, 3),
                B::TownCenter => (self.homestead(turn, home, &buildings), 14, 7),
                B::Barracks | B::ArcheryRange | B::Stable => (self.gate(home), 20, 3),
                _ => (home, 24, 4),
            };
            self.build(turn, kind, at, reach, hands, &villagers, &mut busy);
        }
        if settle
            && stock.stone < price.stone
            && let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete())
        {
            // The Market takes about a third more than the quote.
            let gold = u32::from(eco.market_prices().stone) * 4 / 3 + 5;
            if turn.bank.gold >= gold && self.due("stone", turn.now, turn.hz) {
                let order =
                    Order::MarketBuy { building: market.id(), resource: TradeResource::Stone };
                self.send(turn, order, Ask::Other("stone"));
            }
            turn.bank.gold = turn.bank.gold.saturating_sub(gold);
        }

        let makers = SCHOOLS.iter().map(|s| done(*s)).sum::<usize>()
            + done(B::SiegeWorkshop)
            + done(B::TownCenter);
        let margin = 3 + 2 * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 + schools / 5 {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }

        if soldiers >= 3 || count >= 24 {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        let first = !defend && !dark && (bare || raided);
        if first {
            self.train(turn, eco, &buildings, soldiers, count, raided, levy);
        }
        if count >= 30 && !dark && stock.stone < (if castle { 795 } else { 250 }) {
            self.quarry(turn, home, &villagers, &buildings, &mut busy);
        }
        if castle && !emergency {
            self.gold_line(turn, stock.gold, ore, home, count, &villagers, &buildings, &mut busy);
        }

        // --- Everything else: what, how many in all, how many builders.
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        if castle {
            if soldiers >= 10 {
                plans.push((B::SiegeWorkshop, 1, 4));
            }
            if let Some(kind) = lacking
                && resting < 3
            {
                plans.push((kind, 30, 3));
            }
            if count >= 80 {
                plans.push((B::SiegeWorkshop, 2, 3));
                plans.push((B::Blacksmith, 2, 2));
            }
            if count >= 76 {
                plans.push((B::University, 1, 3));
                // A mixed army needs all three: the enemy changes his mind too.
                plans.push((B::Stable, 1, 3));
                plans.push((B::ArcheryRange, 1, 3));
            }
        } else if !dark && count >= 30 && stock.wood >= 260 {
            plans.push((most, 2, 2));
        }
        for (kind, wanted, hands) in plans {
            let blocked = self.no_site.get(&kind).is_some_and(|until| *until > turn.now);
            if total(kind) >= wanted || !can(kind) || blocked {
                continue;
            }
            let at = if SCHOOLS.contains(&kind) { self.gate(home) } else { home };
            self.build(turn, kind, at, 30, hands, &villagers, &mut busy);
            break;
        }
        if castle {
            self.develop(turn, home, lacking.unwrap_or(most), &villagers, &buildings, &mut busy);
        }
        if !sowing && !self.tight && farms < self.farm_goal {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }

        self.trade(turn, eco, &buildings, saving, farmless, towns, castle);
        // In the Feudal Age this is what is left after the price of the Castle Age was put aside.
        if !defend && !first && !short && !dark {
            self.train(turn, eco, &buildings, soldiers, count, raided, levy);
        }
        if stock.food < 500 && !farmless {
            self.reap(turn, &villagers, &buildings, &mut busy);
        }
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// The side of the town that looks at the enemy: the schools stand there.
    fn gate(&self, home: TileCoord) -> TileCoord {
        self.known
            .values()
            .map(super::Known::center)
            .min_by_key(|k| (distance_squared(*k, home), *k))
            .map_or(home, |foe| toward(home, foe, 10))
    }

    /// Give the first Castle its own crew: the Steward normally has no drop-off on stone.
    fn quarry(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("quarry", turn.now, 8 * turn.hz) {
            return;
        }
        let world = turn.world;
        let miners = villagers.iter().filter(|v| v.state.gathering == Some(R::Stone)).count();
        let wanted = (villagers.len() / 10).clamp(3, 10);
        if miners >= wanted {
            return;
        }
        let depots: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::TownCenter | B::MiningCamp))
            .map(Building::center)
            .collect();
        let mut nodes = world.resources_in(Some(R::Stone), around(home, 42));
        nodes.retain(|n| {
            !self.bad_nodes.contains_key(&n.id)
                && !self.known.values().any(|k| near(n.tile, k.center(), 16))
                && approach(turn, home, n.tile)
        });
        nodes.sort_by_key(|n| {
            let d = depots.iter().map(|b| distance_squared(*b, n.tile)).min().unwrap_or(1000);
            (d > 49, distance_squared(n.tile, home) + d * 2, n.id)
        });
        let Some(node) = nodes.first() else { return };
        if !depots.iter().any(|b| near(*b, node.tile, 7)) && turn.bank.wood >= 125 {
            self.build(turn, B::MiningCamp, node.tile, 4, 3, villagers, busy);
            return;
        }
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && (v.idle() || v.state.gathering == Some(R::Wood))
                    && v.state.carried.is_none_or(|c| c.amount < 4)
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
            })
            .collect();
        hands.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), node.tile), v.id()));
        for (i, v) in hands.into_iter().take((wanted - miners).min(2)).enumerate() {
            let n = &nodes[i % nodes.len()];
            busy.insert(v.id());
            self.send(turn, Order::Gather { unit: v.id(), resource: n.id }, Ask::Node(n.id));
        }
    }

    /// Every Town Center gets a Steward; he spreads Villagers over the resources and trains them.
    #[allow(clippy::too_many_arguments)]
    fn stewards(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
        count: usize,
        soldiers: usize,
        bare: bool,
    ) {
        let s = eco.stockpile();
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let fed = eco.state.recent_deliveries[0];
        let has = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let advancing = buildings
            .iter()
            .any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        // He plants a field with every plank he finds, unless wood is what he lacks most.
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let mut weights: [u8; 4] = match age {
            // Each felled tree is ground for a House.
            _ if self.boxed && s.food > 300 => [5, 95, 0, 0],
            // He plants fields with the wood of the Market unless wood is all he is asked for.
            _ if self.tight && (advancing || age != Age::Dark) => [4, 92, 4, 0],
            _ if self.dry && s.food > 1500 => [25, 4, 71, 0],
            _ if self.dry => [50, 4, 46, 0],
            Age::Dark if advancing => [24, 60, 16, 0],
            Age::Dark if self.starving && fed == 0 => [5, 95, 0, 0],
            Age::Dark if saving => [72, 28, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            // Not at the price of the larder: a debt of wood must not empty the fields.
            _ if debt && (s.food > 260 || fed > count as u64 * 6) => {
                [12, 80, if s.gold > 200 { 0 } else { 8 }, 0]
            }
            _ if farmless => [23, 36, 41, 0],
            _ if self.woodless && s.food > 150 => [16, 78, 6, 0],
            // Nobody can farm fields that are not there: hunger is a lack of wood then.
            _ if s.wood < 150 && has(B::Farm) * 2 < self.farm_goal => {
                [30, 66, if s.gold > 400 { 0 } else { 4 }, 0]
            }
            _ if s.food < 200 && s.gold > 400 => [72, 26, 2, 0],
            Age::Feudal if s.food > 700 && s.wood < 300 => [30, 52, 18, 0],
            Age::Feudal if saving => [60, 24, 16, 0],
            Age::Feudal => [52, 34, 14, 0],
            _ if s.food > 4000 => [16, if s.wood > 2000 { 4 } else { 40 }, 42, 2],
            _ if s.wood > 900 => [58, 6, 34, 2],
            _ if s.gold > 1200 && s.food < 800 => [72, 22, 4, 2],
            _ if s.food > 1500 && s.gold < 400 => [30, 26, 42, 2],
            _ => [52, 24, 22, 2],
        };
        if castle && self.gold_room > 0 {
            // Five miners fill a gold tile; whoever is sent beyond that stands in line.
            let most = (self.gold_room * 100 / count.max(1) + 2).min(100) as u8;
            let over = weights[2].saturating_sub(most);
            weights[2] -= over;
            let wood = if s.wood > 700 { 0 } else { over / 3 };
            weights[1] += wood;
            weights[0] += over - wood;
        }
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        // A Castle beside each town is stone, and two hands in a hundred never bring 650 of it.
        if castle && count >= 44 && s.stone < 700 && has(B::Castle) < towns.len() {
            let extra = weights[0].min(5);
            weights[0] -= extra;
            weights[3] += extra;
        }
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && !bare && count < crowd(towns.len()) - 5;
                    if (report.weights != weights
                        || report.training != training
                        || report.cap != 100)
                        && self.due("steward", turn.now, turn.hz)
                    {
                        let order =
                            Order::StewardSettings { unit: seat.id, weights, cap: 100, training };
                        self.send(turn, order, Ask::Other("steward"));
                    }
                }
            }
        }
        let empty: Vec<&&Building> = towns
            .iter()
            .filter(|t| !t.garrison().iter().any(|g| g.kind == U::Steward))
            .collect();
        if empty.is_empty() {
            return;
        }
        let roaming = turn.world.my_units(Some(U::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle())
            && self.due("seat", turn.now, 6 * turn.hz)
        {
            let at = steward.tile();
            if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), at)) {
                let order = Order::Garrison { unit: steward.id(), building: town.id() };
                self.send(turn, order, Ask::Other("seat"));
            }
        }
        let queued = buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if castle && roaming.is_empty() && !queued && !saving && !bare && count >= 115 && soldiers >= 60 {
            let cost = turn.unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 150
                    && turn.world.seconds() % 180 < 75
                    && eco.age() == Age::Imperial
                    && s.food > 650
                    && s.gold > 500
                    && self.home_hit + 60 * turn.hz < turn.now
                {
                    // The whole price is put aside: a part of it never grows into the rest.
                    turn.save(cost);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn trade(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
        farmless: bool,
        towns: usize,
        forting: bool,
    ) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = turn.bank;
        let prices = eco.market_prices();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let building = market.id();
        let buy = |resource| Some(Order::MarketBuy { building, resource });
        let sell = |resource| Some(Order::MarketSell { building, resource });
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
        let (wood, food, stone) = (cost(prices.wood), cost(prices.food), cost(prices.stone));
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        let reserve = if saving { 200 } else { 60 };
        let keep = if castle || forting {
            800
        } else if towns < 3 {
            200
        } else {
            100
        };
        let hungry = s.food < if castle { 370 } else { 160 };
        let mineless = !buildings.iter().any(|b| b.kind() == B::MiningCamp);
        let order = if self.dry && s.wood < 400 && s.gold >= wood + 20 && !(saving && s.wood > 120) {
            buy(TradeResource::Wood)
        } else if self.dry && mineless && s.stone >= 100 {
            // The first stone pays the planks of the mine.
            sell(TradeResource::Stone)
        } else if debt && s.gold >= wood + reserve {
            buy(TradeResource::Wood)
        } else if debt && s.gold < 400 && s.food > if saving { 900 } else { 500 } {
            sell(TradeResource::Food)
        } else if s.stone >= keep + 100 && prices.stone > 40 {
            sell(TradeResource::Stone)
        } else if s.wood > 900 && prices.wood > 30 {
            sell(TradeResource::Wood)
        } else if s.wood < 150
            && s.gold >= wood + reserve + 60
            && (wood < 300 || s.gold > 900 || s.wood < 60)
        {
            buy(TradeResource::Wood)
        } else if hungry
            && s.gold >= food + if farmless { 60 } else { reserve + 100 }
            && (food < 350 || s.gold > 900 || s.food < 60)
            || (!saving && s.gold > 1200 && s.food < 700)
        {
            buy(TradeResource::Food)
        } else if forting && s.stone < 650 && s.gold > 900 && stone < 380 {
            buy(TradeResource::Stone)
        } else if !saving
            && prices.food > 25
            && ((s.food > 2000 && s.gold < 500) || (s.food > 1000 && (s.gold < 80 || s.wood < 100)))
        {
            sell(TradeResource::Food)
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other("trade"));
        }
        // Mountains of food and wood beside no gold: any price is a good price.
        if castle && s.gold < 600 {
            let lots = |have: u32, keep: u32| (have.saturating_sub(keep) / 400).min(4);
            let food_lots = if saving { 0 } else { lots(s.food, 2600) };
            for (resource, n) in
                [(TradeResource::Food, food_lots), (TradeResource::Wood, lots(s.wood, 1300))]
            {
                for _ in 0..n {
                    let order = Order::MarketSell { building, resource };
                    self.send(turn, order, Ask::Other("trade"));
                }
            }
        }
        // A people without fields eats from the Market.
        if farmless && castle && s.food < 600 {
            let fed = (s.gold.saturating_sub(120) / food.max(1)).min(4);
            for _ in 0..fed {
                let order = Order::MarketBuy { building, resource: TradeResource::Food };
                self.send(turn, order, Ask::Other("trade"));
            }
            if s.gold < 700 {
                for _ in 0..(s.wood.saturating_sub(400) / 200).min(3) {
                    let order = Order::MarketSell { building, resource: TradeResource::Wood };
                    self.send(turn, order, Ask::Other("trade"));
                }
            }
        }
    }

    /// Every school trains the line of which the army lacks most against what the ledger holds;
    /// what nobody needs is trained only from full stores. A few rams open the Castles.
    #[allow(clippy::too_many_arguments)]
    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
        count: usize,
        raided: bool,
        levy: usize,
    ) {
        let age = eco.age();
        if age == Age::Dark || eco.state.food_upkeep_shortage {
            return;
        }
        let ram = {
            let siege = match turn.world.civilisation() {
                Some(c) => c.training_options(B::SiegeWorkshop, age, &turn.research),
                None => rules::training_options(B::SiegeWorkshop, age, &turn.research),
            };
            siege.iter().copied().find(|k| self.profile(*k).line == U::BatteringRam).or_else(|| {
                siege.iter().copied().find(|k| rules::unit_profile(*k).range <= 2)
            })
        };
        let mut options: BTreeMap<B, Vec<(U, U)>> = BTreeMap::new();
        for school in SCHOOLS {
            let list = self.fighters(turn, age, school);
            let list = list.into_iter().filter(|k| *k != U::Scout || raided && soldiers < 4);
            let list = list.map(|k| (k, self.profile(k).line)).collect();
            options.insert(school, list);
        }
        let mut have = self.ledger.have.clone();
        let rams = have.get(&U::BatteringRam).copied().unwrap_or(0.) / 235.;
        let mut rams = rams.round() as usize;
        let mut army: f64 = have.values().sum();
        let mut pending = soldiers
            + buildings
                .iter()
                .flat_map(|b| b.state.queued_units())
                .filter(|k| !matches!(k, U::Villager | U::Steward | U::FishingShip))
                .count();
        let bank = turn.bank;
        let limit = if age == Age::Feudal {
            levy.max(if raided { count } else { count * 6 / 10 })
        } else {
            (60 + count * 4).max(levy).max(if bank.food > 900 { 1800 } else { 0 })
        };
        let deep = if bank.food > 1400 && bank.wood + bank.gold > 900 {
            4
        } else if bank.food > 350 {
            2
        } else {
            1
        };
        let rich = bank.food > 900 && (bank.wood > 500 || bank.gold > 500);
        let thin = soldiers * 3 < count || raided;
        let mut batches: BTreeMap<U, Vec<EntityId>> = BTreeMap::new();
        let mut yards: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.complete() && (SCHOOLS.contains(&b.kind()) || b.kind() == B::SiegeWorkshop))
            .collect();
        yards.sort_by_key(|b| (b.state.production_queue.len(), b.id()));
        yards.retain(|b| b.state.production_queue.len() < deep);
        if let Some(ram) = ram {
            for b in yards.iter().filter(|b| b.kind() == B::SiegeWorkshop && b.idle()) {
                let few = rams < (soldiers / 28 + 1).min(16);
                if soldiers >= 24 && few && (rams < 2 || turn.bank.wood > 300) && turn.pay(turn.unit_cost(ram)) {
                    rams += 1;
                    batches.entry(ram).or_default().push(b.id());
                }
            }
        }
        yards.retain(|b| b.kind() != B::SiegeWorkshop);
        // The school whose men are missed most is served first.
        while !yards.is_empty() && pending < limit {
            let lack = |line: U, have: &BTreeMap<U, f64>| {
                let share = self.ledger.want.get(&line).copied().unwrap_or(0.);
                share * (army + 400.) - have.get(&line).copied().unwrap_or(0.)
            };
            let mut best: Option<(f64, usize, U, U)> = None;
            let mut tried: Vec<B> = Vec::new();
            for (at, yard) in yards.iter().enumerate() {
                if tried.contains(&yard.kind()) {
                    continue;
                }
                tried.push(yard.kind());
                for (kind, line) in &options[&yard.kind()] {
                    let miss = lack(*line, &have);
                    // A school that would only make what beats nobody here waits for money's sake.
                    let use_it = miss > 0. || rich || (thin && miss > -army * 0.1 - 200.);
                    if use_it
                        && turn.has(turn.unit_cost(*kind))
                        && best.is_none_or(|(m, _, _, _)| miss > m)
                    {
                        best = Some((miss, at, *kind, *line));
                    }
                }
            }
            let Some((_, at, kind, line)) = best else { break };
            turn.pay(turn.unit_cost(kind));
            let price = stat(kind).price;
            *have.entry(line).or_default() += price;
            army += price;
            pending += 1;
            let yard = yards.remove(at);
            batches.entry(kind).or_default().push(yard.id());
        }
        for (kind, ids) in batches {
            // More than five buildings in one batch break the wire and lose the game at once.
            for part in ids.chunks(5) {
                let order = Order::TrainBatch { buildings: part.to_vec(), kind };
                self.send(turn, order, Ask::Other("levy"));
            }
        }
    }

    fn study(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        count: usize,
        soldiers: usize,
    ) {
        if eco.age() == Age::Dark {
            return;
        }
        let table = rules::technologies();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        let mut list: Vec<(Tech, bool)> = STUDIES
            .iter()
            .filter(|(_, v, s)| count >= *v && soldiers >= *s)
            .map(|(t, _, _)| (*t, false))
            .collect();
        list.extend(self.orders_of_the_smith(count, soldiers));
        // One thing at a time is saved for, or everything is saved for and nobody is trained.
        let mut held = false;
        let feudal = eco.age() == Age::Feudal;
        for (tech, hold) in list {
            let basic = matches!(
                tech,
                Tech::HorseCollar | Tech::DoubleBitAxe | Tech::ManAtArms | Tech::Fletching | Tech::ScaleMailArmor
            );
            if (feudal
                && !basic
                && turn.bank.food < 950
                && !self.start.under_threat(turn.now, turn.hz))
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
                || self.lacks(turn, tech)
            {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else { continue };
            if row.age > eco.age() || row.prerequisite.is_some_and(|p| !eco.has_researched(p)) {
                continue;
            }
            let Some(place) = buildings
                .iter()
                .filter(|b| b.kind() == row.building && b.complete() && !used.contains(&b.id()))
                .min_by_key(|b| (b.state.production_queue.len(), b.id()))
            else {
                continue;
            };
            if place.state.production_queue.len() > 2 {
                continue;
            }
            let cost = turn.tech_cost(tech);
            if turn.pay(cost) {
                used.insert(place.id());
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
            } else if hold && !held && !feudal && self.guard.alarm(turn) < 4 {
                held = true;
                turn.save(cost);
            }
        }
    }

    fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }

    /// A coast with little to eat on land: a Dock and boats feed the town.
    fn coast(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        fed: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let world = turn.world;
        let has = |kind: B| buildings.iter().any(|b| b.kind() == kind);
        if world.seconds() > 2400 || !has(B::House) {
            return;
        }
        let (land, sea) = self.wild_food(turn, home);
        if sea < 300 || (land >= 700 && !self.starving) {
            return;
        }
        if !has(B::Dock) {
            if !has(B::Mill) && !self.starving || (fed > villagers.len() * 10 && !self.lean) {
                return;
            }
            let fish = world
                .resources_in(Some(R::Food), around(home, 32))
                .into_iter()
                .filter(|n| world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(fish) = fish {
                self.build(turn, B::Dock, fish.tile, 9, 3, villagers, busy);
            }
            return;
        }
        let boats = world.my_units(Some(U::FishingShip)).len();
        let fleet = if self.woodless || !has(B::ArcheryRange) { 3 } else { 6 };
        for dock in buildings.iter().filter(|b| b.kind() == B::Dock && b.idle()) {
            if boats < fleet {
                let cost = turn.unit_cost(U::FishingShip);
                if turn.pay(cost) {
                    let order = Order::Train { building: dock.id(), kind: U::FishingShip };
                    self.send(turn, order, Ask::Other("boat"));
                } else if boats < 3 {
                    turn.save(cost);
                }
            }
        }
    }

    /// Nothing eaten for a minute: whoever walks after food he never reaches cuts wood instead.
    fn rescue(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], busy: &mut Busy) {
        if !self.due("rescue", turn.now, 30 * turn.hz) {
            return;
        }
        for v in villagers.iter().filter(|v| {
            v.state.task == UnitTask::Moving
                && v.state.gathering == Some(R::Food)
                && v.state.hunt_target.is_none()
        }) {
            let mut trees = turn.world.resources_in(Some(R::Wood), around(v.tile(), 14));
            trees.retain(|n| !self.bad_nodes.contains_key(&n.id));
            if let Some(tree) =
                trees.iter().min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id))
            {
                busy.insert(v.id());
                let order = Order::Gather { unit: v.id(), resource: tree.id };
                self.send(turn, order, Ask::Node(tree.id));
            }
        }
    }

    /// Nothing at all comes in for a minute: the town has built itself in. Away with foundations
    /// nobody reaches, then with a House, and every hand to another tree: a felled one opens a way.
    fn break_out(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let world = turn.world;
        let earned = eco.state.recent_deliveries.iter().map(|d| *d as usize).sum::<usize>();
        if world.seconds() < 200 || earned > 0 || villagers.is_empty() {
            self.barren_since = turn.now;
            return;
        }
        if turn.now < self.barren_since + 60 * turn.hz
            || !self.due("break out", turn.now, 40 * turn.hz)
        {
            return;
        }
        let from = villagers[0].tile();
        self.escapes += 1;
        let mut gone: Vec<EntityId> =
            buildings.iter().filter(|b| !b.complete()).map(Building::id).collect();
        if gone.is_empty() && self.escapes <= 5 {
            gone = buildings
                .iter()
                .filter(|b| b.kind() == B::House)
                .min_by_key(|b| (distance_squared(b.center(), from), b.id()))
                .map(|b| vec![b.id()])
                .unwrap_or_default();
        }
        eprintln!("{}s nothing comes in at {home:?}, {} make way", world.seconds(), gone.len());
        if !gone.is_empty() {
            self.send(turn, Order::Delete { entities: gone }, Ask::Other("make way"));
        }
        for v in villagers {
            let mut trees = world.resources_in(Some(R::Wood), around(v.tile(), 12));
            trees.retain(|n| !self.bad_nodes.contains_key(&n.id));
            let tree = trees.iter().min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id));
            if let Some(tree) = tree {
                busy.insert(v.id());
                let order = Order::Gather { unit: v.id(), resource: tree.id };
                self.send(turn, order, Ask::Node(tree.id));
                self.bad_nodes.insert(tree.id, turn.now + 90 * turn.hz);
            }
        }
    }

    /// A town on an islet or a shelf: the shortest bridge to ground nobody can walk to is laid as
    /// soon as no House finds a place.
    fn open_up(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let bridges = buildings.iter().filter(|b| b.kind() == B::Bridge);
        if bridges.clone().any(|b| !b.complete())
            || bridges.count() >= 4
            || !self.due("open up", turn.now, 12 * turn.hz)
        {
            return;
        }
        let world = turn.world;
        let mut spans: Vec<(i32, TileCoord, TileCoord)> = Vec::new();
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for side in (-24..=24).step_by(3) {
                // From home outward along one line: every bank with water behind it.
                for step in 1..36 {
                    let bank = TileCoord::new(
                        home.x + dx * step + dy * side,
                        home.y + dy * step + dx * side,
                    );
                    let next = TileCoord::new(bank.x + dx, bank.y + dy);
                    if world.passable(bank) != Some(true)
                        || !world.known_water(next)
                        || !world.land_reachable(home, bank)
                    {
                        continue;
                    }
                    let goal = TileCoord::new(bank.x + dx * 40, bank.y + dy * 40);
                    let (w, h) = world.map_size();
                    let goal = TileCoord::new(goal.x.clamp(1, w - 2), goal.y.clamp(1, h - 2));
                    if let Some((from, to)) = world.find_bridge_site(bank, goal)
                        && !world.land_reachable(home, to)
                    {
                        spans.push(((from.x - to.x).abs() + (from.y - to.y).abs(), from, to));
                    }
                }
            }
        }
        spans.sort_unstable();
        spans.dedup();
        eprintln!("{}s boxed in, {} Villagers, {} spans", world.seconds(), villagers.len(), spans.len());
        if spans.is_empty() {
            return;
        }
        // The next one after a refusal, short ones first.
        let (_, from, to) = spans[self.spans % spans.len().min(12)];
        self.spans += 1;
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && (!world.land_known(v.tile()) || world.land_reachable(v.tile(), from))
            })
            .collect();
        hands.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(4).map(|v| v.id()).collect();
        if !builders.is_empty() {
            busy.extend(builders.iter().copied());
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
        }
    }

    /// How many fields: the hands that food needs, less those whom reachable wild food feeds.
    fn farms_wanted(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        age: Age,
        saving: bool,
    ) -> usize {
        if self.starving {
            return (count * 2 / 3).max(2);
        }
        if (count < 12 && !(self.lean && count >= 8)) || turn.bank.food > 5000 {
            return 0;
        }
        let (wild, _) = self.wild_food(turn, home);
        let fed = (wild / if self.lean { 350 } else { 90 }).min(14) as usize;
        let share = match age {
            Age::Dark => 50,
            Age::Feudal if turn.bank.food > 700 && !saving => 36,
            Age::Feudal if saving => 52,
            Age::Feudal => 47,
            _ if turn.bank.food > 2000 => 28,
            _ => 50,
        };
        (count * share / 100).saturating_sub(fed).max(if self.lean { 5 } else { 0 })
    }

    /// One more field beside a Mill or Town Center with room, or a Mill when all are full.
    fn field(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let open = buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        if open >= 3 || !buildings.iter().any(|b| b.kind() == B::Mill && b.complete()) {
            return;
        }
        let mut drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .collect();
        drops.sort_by_key(|d| (distance_squared(*d, home), *d));
        let plots: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::Farm).map(Building::center).collect();
        let place = drops
            .iter()
            .find(|d| {
                plots.iter().filter(|p| near(**p, **d, 8)).count() < 8
                    && !self.bad_goals.contains_key(*d)
            })
            .copied();
        if let Some(at) = place {
            let before = self.no_site.get(&B::Farm).copied().unwrap_or(0);
            if !self.build(turn, B::Farm, at, 7, 1, villagers, busy)
                && before <= turn.now
                && self.no_site.get(&B::Farm).is_some_and(|t| *t > turn.now + 5 * turn.hz)
            {
                // No room here for a while: look beside the next one.
                self.bad_goals.insert(at, turn.now + 90 * turn.hz);
                self.no_site.remove(&B::Farm);
            }
            return;
        }
        let mills = buildings.iter().filter(|b| b.kind() == B::Mill).count();
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if mills < 6 + 5 * towns.len()
            && !buildings.iter().any(|b| b.kind() == B::Mill && !b.complete())
        {
            const RING: [(i32, i32); 8] =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let tick = (turn.now / (6 * turn.hz)) as usize;
            let d = RING[tick % RING.len()];
            let town = towns.get(tick / RING.len() % towns.len().max(1)).copied().unwrap_or(home);
            let at = TileCoord::new(town.x + d.0, town.y + d.1);
            self.build(turn, B::Mill, at, 8, 1, villagers, busy);
        }
    }

    /// When little wood comes in, the next Lumber Camp is paid first, at a real forest away from
    /// the enemy, in every decision until it stands.
    #[allow(clippy::too_many_arguments)]
    fn wood_line(
        &mut self,
        turn: &mut Turn<'_>,
        income: usize,
        home: TileCoord,
        count: usize,
        stock: u32,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
        // One foundation nobody reaches must not forbid all other camps.
        let open = camps.iter().filter(|b| !b.complete()).count();
        if count < 13
            || camps.is_empty()
            || open > count / 45
            || income >= count * 3
            || stock > 400
        {
            return;
        }
        if self.due("grove", turn.now, 4 * turn.hz) {
            self.grove = self.next_grove(turn, home, count, &camps, buildings);
        }
        if let Some(at) = self.grove
            && self.build(turn, B::LumberCamp, at, 5, 4, villagers, busy)
        {
            self.grove = None;
        }
    }

    /// The best forest without a camp, seen from ANY of our towns.
    fn next_grove(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        camps: &[&Building],
        buildings: &[Building],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let mut towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if towns.is_empty() {
            towns.push(home);
        }
        let dry = self.woodless || self.start.wood < 600;
        let reach = if self.woodless && count > 40 {
            100
        } else if dry {
            64
        } else {
            42
        };
        // Each tree once, however many towns see it.
        let mut trees: BTreeMap<u64, (TileCoord, u32)> = BTreeMap::new();
        for town in towns.iter().take(6) {
            for t in world.resources_in(Some(R::Wood), around(*town, reach)) {
                trees.insert(t.id, (t.tile, u32::from(t.remaining)));
            }
        }
        let mut cells: BTreeMap<(i32, i32), (usize, u32, TileCoord, i64)> = BTreeMap::new();
        let mut stands = vec![0_usize; camps.len()];
        for (tile, left) in trees.values() {
            for (n, camp) in camps.iter().enumerate() {
                stands[n] += usize::from(near(camp.center(), *tile, 7));
            }
            let away = towns.iter().map(|t| distance_squared(*t, *tile)).min().unwrap_or(0);
            let cell = (tile.x.div_euclid(7), tile.y.div_euclid(7));
            let entry = cells.entry(cell).or_insert((0, 0, *tile, away));
            entry.0 += 1;
            entry.1 += left;
            if (away, *tile) < (entry.3, entry.2) {
                (entry.2, entry.3) = (*tile, away);
            }
        }
        // A camp that still has its forest needs hands, not a neighbour.
        let rich = stands.iter().filter(|n| **n >= 6).count();
        let thin = self.start.wood < 2600 && camps.len() < 2 && count >= 18;
        if (rich * 14 > count.min(130) || (rich * 9 > count && !self.woodless)) && !thin {
            return None;
        }
        let few = if dry { 2 } else { 6 };
        let apart = if dry { 6 } else { 9 };
        let shy = if dry { 20 } else { 24 };
        let mut spots: Vec<(i64, TileCoord)> = cells
            .into_values()
            .filter(|(size, _, at, away)| {
                *size >= few
                    // The corner of the square is no place to walk to.
                    && *away <= i64::from(reach) * i64::from(reach)
                    && !camps.iter().any(|c| near(c.center(), *at, apart))
                    && !self.known.values().any(|k| near(k.center(), *at, shy))
            })
            // A big forest is worth a walk of some tiles more.
            .map(|(_, left, at, away)| (away - i64::from(left.min(3000)) / 12, at))
            .collect();
        spots.sort_unstable();
        // One must be able to stand somewhere beside it; a single tile says little in a forest.
        spots.into_iter().take(24).map(|(_, at)| at).find(|at| approach(turn, home, *at))
    }

    /// Gold income grows with the number of fields we hold, not with miners: the next Mining
    /// Camp is paid before the rest of the army's buildings.
    #[allow(clippy::too_many_arguments)]
    fn gold_line(
        &mut self,
        turn: &mut Turn<'_>,
        stock: u32,
        income: usize,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::MiningCamp).collect();
        if count < 40
            || stock > 900
            || income > count * 6
            || camps.iter().filter(|b| !b.complete()).count() > count / 90
            || camps.len() >= (count / 13).clamp(2, 14)
        {
            return;
        }
        let world = turn.world;
        if self.due("lode", turn.now, 8 * turn.hz) {
            let towns: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.kind() == B::TownCenter && b.complete())
                .map(Building::center)
                .collect();
            let far = |tile: TileCoord| {
                towns.iter().map(|t| distance_squared(*t, tile)).min().unwrap_or(0)
            };
            self.lode = world
                .resources_in(Some(R::Gold), around(home, 85))
                .into_iter()
                .filter(|n| {
                    !camps.iter().any(|b| near(b.center(), n.tile, 8))
                        && !self.known.values().any(|k| near(k.center(), n.tile, 22))
                        && !self.bad_sites.iter().any(|(t, _)| near(*t, n.tile, 3))
                        && approach(turn, home, n.tile)
                })
                .min_by_key(|n| (far(n.tile), n.id))
                .map(|n| n.tile);
        }
        if let Some(at) = self.lode {
            self.build(turn, B::MiningCamp, at, 4, 5, villagers, busy);
        }
    }

    /// A field without a farmer is 60 wood thrown away: with little food in store, two hands at a
    /// time go to empty fields.
    fn reap(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("reap", turn.now, 4 * turn.hz) {
            return;
        }
        let fields: Vec<(EntityId, TileCoord)> = buildings
            .iter()
            .filter(|b| b.kind() == B::Farm && b.complete() && !self.bad_targets.contains_key(&b.id()))
            .map(|b| (b.id(), b.center()))
            .collect();
        let farmers: Vec<TileCoord> = villagers
            .iter()
            .filter(|v| {
                v.state.task == UnitTask::Farming
                    || (v.state.gathering == Some(R::Food)
                        && v.state.hunt_target.is_none()
                        && fields.iter().any(|(_, t)| near(*t, v.tile(), 5)))
            })
            .map(Unit::tile)
            .collect();
        let hewers = villagers.iter().filter(|v| v.state.gathering == Some(R::Wood)).count();
        let mut spare = hewers.saturating_sub(villagers.len() / 4);
        // Farmers on their way to the Mill count for some field: only the surplus is empty.
        let empty = fields.len().saturating_sub(farmers.len());
        let lonely: Vec<(EntityId, TileCoord)> = fields
            .into_iter()
            .filter(|(_, at)| !farmers.iter().any(|f| near(*f, *at, 2)))
            .take(empty.min(2))
            .collect();
        for (farm, at) in lonely {
            let hand = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && (v.idle() || spare > 0 && v.state.gathering == Some(R::Wood))
                        && v.state.carried.is_none_or(|c| c.amount <= 3)
                        && near(v.tile(), at, 30)
                })
                .min_by_key(|v| (!v.idle(), distance_squared(v.tile(), at), v.id()));
            let Some(v) = hand else { continue };
            spare = spare.saturating_sub(usize::from(!v.idle()));
            busy.insert(v.id());
            // Nobody else is sent there while he walks; a refusal blocks it for longer.
            self.bad_targets.insert(farm, turn.now + 20 * turn.hz);
            self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Animal(farm));
        }
    }

    /// The Steward moves busy workers only under extreme imbalance. Count actual jobs, then take
    /// unloaded hands from a surplus crew to the nearest working drop-off with a free tile.
    fn crews(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let n = villagers.len();
        if n < 7 || !self.due("crew", turn.now, 4 * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let dark = eco.age() == Age::Dark;
        let castle = eco.age() >= Age::Castle;
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        let jobs = |r| villagers.iter().filter(|v| v.state.gathering == Some(r)).count();
        let wood = jobs(R::Wood);
        let gold = jobs(R::Gold);
        let timber = if s.wood > 800 {
            n / 6
        } else if dark {
            n / 3
        } else if debt || s.wood < 230 {
            n * 42 / 100
        } else {
            n / 3
        };
        let ore = if dark || s.gold > 1000 {
            0
        } else if s.gold > 430 {
            n / 9
        } else if castle {
            (n * 28 / 100).min(self.gold_room.max(5))
        } else {
            (n / 5).min(self.gold_room.max(5))
        };
        let logs = eco.state.recent_deliveries[1] as usize;
        let pinch = s.wood < 200 && logs < n * 4;
        let (kind, short) = if wood < timber && (pinch || wood + 2 < timber || gold >= ore) {
            (R::Wood, timber - wood)
        } else if gold < ore {
            (R::Gold, ore - gold)
        } else {
            return;
        };
        let (camp, room) = if kind == R::Wood { (B::LumberCamp, 2) } else { (B::MiningCamp, 5) };
        let world = turn.world;
        let crowd = |tile: TileCoord| {
            villagers
                .iter()
                .filter(|v| v.state.gathering == Some(kind) && near(v.tile(), tile, 2))
                .count()
        };
        let open = |tile: TileCoord, from: TileCoord| {
            !world.land_known(from)
                || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                    let beside = TileCoord::new(tile.x + d.0, tile.y + d.1);
                    world.passable(beside) == Some(true) && world.land_reachable(from, beside)
                })
        };
        let Some(home) = self.home else { return };
        let mut spots = Vec::new();
        for b in buildings
            .iter()
            .filter(|b| b.complete() && (b.kind() == camp || b.kind() == B::TownCenter))
            .rev()
            .take(24)
        {
            let at = b.center();
            let mut nodes = world.resources_in(Some(kind), around(at, 9));
            nodes.retain(|r| !self.bad_nodes.contains_key(&r.id));
            nodes.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
            let free =
                nodes.into_iter().take(24).filter(|r| crowd(r.tile) < room && open(r.tile, home));
            for r in free.take(3) {
                spots.push((r, distance_squared(at, r.tile)));
            }
        }
        if (spots.is_empty() || pinch && logs < 30) && (pinch || kind == R::Gold && s.gold < 100) {
            // With less than a camp's cost in stock, bring in the first loads from farther away.
            let mut nodes = world.resources_in(Some(kind), around(home, 45));
            nodes.retain(|node| !self.bad_nodes.contains_key(&node.id));
            nodes.sort_by_key(|r| (distance_squared(home, r.tile), r.id));
            for r in nodes.into_iter().take(64) {
                if open(r.tile, home) {
                    spots.push((r, 0));
                    if spots.len() >= 12 {
                        break;
                    }
                }
            }
        }
        if spots.is_empty() {
            return;
        }
        let glut = s.gold > 1000 && s.wood < 200;
        for _ in 0..short.min(4) {
            let candidate = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && (v.state.hunt_target.is_none() || pinch && s.food > 320)
                        && v.state.carried.is_none_or(|c| c.amount <= 3)
                        && (v.idle()
                            || (v.state.task != UnitTask::Farming
                                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                                && match v.state.gathering {
                                    Some(R::Gold) => kind != R::Gold && (gold > ore + 1 || glut),
                                    Some(R::Wood) => kind != R::Wood && wood > timber + 1,
                                    Some(R::Food) => s.food > 350 || (pinch && wood < n / 4),
                                    Some(R::Stone) => s.stone >= 100,
                                    _ => false,
                                }))
                })
                .flat_map(|v| {
                    spots.iter().map(move |(r, d)| {
                        let idle = if v.idle() { 0 } else { 100 };
                        (distance_squared(v.tile(), r.tile) + 3 * d + idle, v.id(), r.id)
                    })
                })
                .min();
            let Some((score, unit, resource)) = candidate else { break };
            if score > 1600 && !pinch {
                break;
            }
            busy.insert(unit);
            self.send(turn, Order::Gather { unit, resource }, Ask::Node(resource));
        }
        if kind == R::Wood {
            // The next pair gets another tree, also while this one is still on the way.
            for (r, _) in spots.iter().take(2) {
                self.bad_nodes.insert(r.id, turn.now + 25 * turn.hz);
            }
        }
    }

    /// Somebody goes back to every foundation that made no progress for a while.
    fn finish_foundations(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("foundations", turn.now, 12 * turn.hz) {
            return;
        }
        let mut progress = BTreeMap::new();
        for b in buildings.iter().filter(|b| !b.complete() && b.kind() != B::FishTrap) {
            let at = b.state.progress_permille;
            progress.insert(b.id(), at);
            if self.progress.get(&b.id()) != Some(&at) {
                continue;
            }
            let hands = if matches!(b.kind(), B::TownCenter | B::Castle) { 3 } else { 1 };
            let mut builders = Vec::new();
            for _ in 0..hands {
                if let Some(v) = free_hand(villagers, b.center(), busy) {
                    busy.insert(v.id());
                    builders.push(v.id());
                }
            }
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: b.id() };
                self.send(turn, order, Ask::Other("construct"));
            }
        }
        self.progress = progress;
    }

    /// The nearest free site a Villager can walk to; mountains need a wide search.
    fn site(
        &mut self,
        turn: &Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        villagers: &[Unit],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let layers = match kind {
            // A camp far from its trees, or a field far from its Mill, is worth nothing.
            B::LumberCamp | B::MiningCamp => [(radius, 0), (radius + 2, 0), (radius + 5, 0)],
            B::Farm if self.starving => [(radius, 0), (radius + 4, 0), (radius + 10, 0)],
            B::Farm => [(radius, 0), (radius + 2, 0), (radius + 7, 0)],
            B::Castle | B::WatchTower => [(radius, 0), (radius + 2, 0), (radius + 4, 0)],
            B::Dock => [(radius, 0), (radius + 8, 0), (radius + 16, 0)],
            _ => [(radius, 1), (radius + 12, 0), (60, 0)],
        };
        let walker = villagers
            .iter()
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?
            .tile();
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        let tries = if self.boxed || kind == B::House && villagers.len() < 10 { 22 } else { 5 };
        for (reach, space) in layers {
            for _ in 0..tries {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                if !world.land_known(walker)
                    || beside(kind, site).iter().any(|t| world.land_reachable(walker, *t))
                {
                    return Some(site);
                }
                avoid.push(site);
                self.bad_sites.push((site, turn.now + 120 * turn.hz));
            }
        }
        None
    }

    /// The Steward prepays up to two Farm reseeds per Mill. Borrow only enough of that wood to
    /// place a critical foundation on this very turn.
    fn reclaim_wood(&mut self, turn: &mut Turn<'_>, needed: u32) {
        let amount = turn.building_cost(B::Farm).wood;
        if amount == 0 || turn.refunded || turn.sent >= 39 {
            return;
        }
        let count = needed.div_ceil(amount) as usize;
        let mills = turn.world.my_complete_buildings(Some(B::Mill));
        let refunds: Vec<_> = mills
            .iter()
            .flat_map(|m| std::iter::repeat_n(m.id(), usize::from(m.state.farm_reseeds)))
            .take(count)
            .collect();
        if refunds.len() < count {
            return;
        }
        for building in refunds {
            self.send(turn, Order::FarmReseed { building, add: false }, Ask::Other("refund"));
            turn.bank.wood += amount;
        }
        turn.refunded = true;
    }

    /// Places a building near a tile, or saves for it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut Busy,
    ) -> bool {
        // What cannot be placed must not hold back the wood for everything else.
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
        {
            return false;
        }
        let cost = turn.building_cost(kind);
        let owed = self.start.owed.is_some_and(|(k, _)| k == kind) || kind == B::LumberCamp;
        if turn.bank.wood < cost.wood && owed {
            self.reclaim_wood(turn, cost.wood - turn.bank.wood);
        }
        if !turn.pay(cost) {
            turn.save(cost);
            return false;
        }
        // The verdict and the foundation arrive a decision later.
        self.no_site.insert(kind, turn.now + 3 * turn.hz);
        let Some(origin) = self.site(turn, kind, at, radius, villagers) else {
            *self.refusals.entry(format!("no site {kind:?}")).or_insert(0) += 1;
            self.no_site.insert(kind, turn.now + 10 * turn.hz);
            return false;
        };
        // Only hands that can walk there: a far colony's Villager stands for ever at a river.
        let world = turn.world;
        let sides = beside(kind, origin);
        let able: Vec<Unit> = villagers
            .iter()
            .filter(|v| {
                !world.land_known(v.tile())
                    || sides.iter().any(|t| world.land_reachable(v.tile(), *t))
            })
            .copied()
            .collect();
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(&able, origin, busy) {
                busy.insert(v.id());
                builders.push(v.id());
            }
        }
        if builders.is_empty() {
            return false;
        }
        self.send(turn, Order::Build { builders, kind, origin }, Ask::Site(kind, origin));
        true
    }

    /// Early sheep, and work for whoever the Stewards leave standing.
    fn hands(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        dark: bool,
        busy: &mut Busy,
    ) {
        let world = turn.world;
        let me = world.me();
        // Our sheep wherever they are: walked home, they are eaten under the Town Center.
        if dark && self.due("herd", turn.now, 8 * turn.hz) {
            for a in world.animals() {
                if a.kind == AnimalKind::Sheep
                    && a.hp > 0
                    && me.is_some()
                    && a.owner == me
                    && !near(a.position.tile_floor(), home, 6)
                    && !self.bad_target(a.id)
                {
                    let to = self.standable(world, toward(home, a.position.tile_floor(), 3));
                    self.send(turn, Order::Move { unit: a.id, to }, Ask::Animal(a.id));
                }
            }
        }
        let mut flock = 0;
        if dark && self.due("sheep", turn.now, 2 * turn.hz) {
            let herd: Vec<_> = world
                .animals()
                .into_iter()
                .filter(|a| {
                    let at = a.position.tile_floor();
                    let mine = a.owner.is_none() || a.owner == me;
                    a.food_remaining > 0
                        && !self.bad_target(a.id)
                        && !self.boxed
                        && (!world.land_known(home) || world.land_reachable(home, at))
                        && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 14))
                            || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
                })
                .collect();
            flock = herd.len();
            let shepherds = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
            let wanted = if villagers.len() < 5 { 2 } else { 6 }.min(herd.len() * 5);
            if shepherds < wanted {
                let mut free: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| {
                        v.state.hunt_target.is_none()
                            && !busy.contains(&v.id())
                            && v.state.carried.is_none_or(|c| c.amount < 3)
                            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                            && v.state.gathering != Some(R::Wood)
                            && near(v.tile(), home, 20)
                    })
                    .collect();
                free.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), home), v.id()));
                for v in free.into_iter().take(wanted - shepherds) {
                    let best = herd.iter().min_by_key(|a| {
                        let alive = i64::from(a.hp > 0) * 60;
                        (distance_squared(a.position.tile_floor(), v.tile()) + alive, a.id)
                    });
                    if let Some(a) = best {
                        busy.insert(v.id());
                        let order = Order::Hunt { units: vec![v.id()], animal: a.id };
                        self.send(turn, order, Ask::Animal(a.id));
                    }
                }
            }
        }
        // Sheep at the door come before far deer.
        if flock < 2 || villagers.len() >= 14 {
            self.big_game(turn, home, villagers, busy);
        }
        // The Steward gives idle Villagers work within seconds; the rest gather.
        if !self.due("idle", turn.now, 10 * turn.hz) {
            return;
        }
        // A manual order takes a Villager away from the Steward: with a Steward seated, only
        // those who stay idle far longer than he needs get one.
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let now = turn.now;
        for v in villagers {
            if v.idle() {
                self.idle_since.entry(v.id()).or_insert(now);
            } else {
                self.idle_since.remove(&v.id());
            }
        }
        let patience = if seated && villagers.len() < 90 { 14 * turn.hz } else { 0 };
        let idle: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.idle()
                    && !busy.contains(&v.id())
                    && self.idle_since.get(&v.id()).is_some_and(|t| now >= t + patience)
            })
            .collect();
        for (at, v) in idle.into_iter().take(12).enumerate() {
            let kind = match at % 3 {
                0 => R::Food,
                2 if turn.bank.gold < 600 => R::Gold,
                _ => R::Wood,
            };
            let from = v.tile();
            let node = [kind, R::Wood].into_iter().find_map(|kind| {
                let mut nodes = world.resources_in(Some(kind), around(from, 45));
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes
                    .into_iter()
                    .filter(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile))
                    .take(32)
                    .filter(|n| world.land_reachable(from, toward(n.tile, from, 2)))
                    .nth(at / 3)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// One wolf can kill a whole logging camp. Send a volley before it gets there.
    fn wildlife_guard(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], busy: &mut Busy) {
        if turn.world.seconds() > 2700 || !self.due("wildlife", turn.now, turn.hz) {
            return;
        }
        for a in turn.world.animals() {
            if a.hp == 0
                || !matches!(a.kind, AnimalKind::Wolf | AnimalKind::Boar)
                || self.bad_target(a.id)
            {
                continue;
            }
            let at = a.position.tile_floor();
            if !a.target.is_some_and(|id| villagers.iter().any(|v| v.id() == id))
                && !(a.kind == AnimalKind::Wolf && villagers.iter().any(|v| near(v.tile(), at, 7)))
            {
                continue;
            }
            let mut defenders: Vec<_> = villagers
                .iter()
                .filter(|v| !busy.contains(&v.id()) && near(v.tile(), at, 14))
                .collect();
            defenders.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            let mut units = Vec::new();
            for v in defenders.into_iter().take(8) {
                busy.insert(v.id());
                if v.state.hunt_target != Some(a.id) {
                    units.push(v.id());
                }
            }
            if !units.is_empty() {
                self.send(turn, Order::Hunt { units, animal: a.id }, Ask::Animal(a.id));
            }
            break;
        }
    }

    /// The Steward never hunts. A party takes one boar or deer at a time, and only Villagers who
    /// arrive together: a boar kills those who come one by one.
    fn big_game(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut Busy,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        if villagers.len() < if self.lean { 6 } else { 9 }
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 5 * turn.hz)
        {
            return;
        }
        let reach = if self.lean { 28 } else { 18 };
        let world = turn.world;
        let game: Vec<_> = world
            .animals()
            .into_iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && !self.bad_target(a.id)
                    && near(at, home, reach)
                    && (!world.land_known(home) || world.land_reachable(home, at))
            })
            .collect();
        let hunting = villagers
            .iter()
            .filter(|v| game.iter().any(|a| v.state.hunt_target == Some(a.id)))
            .count();
        if hunting >= 3 {
            return;
        }
        let Some(prey) = game.iter().min_by_key(|a| {
            // An open carcass rots, so it comes first.
            let alive = i64::from(a.hp > 0) * 400;
            (distance_squared(a.position.tile_floor(), home) + alive, a.id)
        }) else {
            return;
        };
        let at = prey.position.tile_floor();
        let fierce = prey.kind == AnimalKind::Boar && prey.hp > 0;
        let size = if fierce {
            8
        } else if self.lean {
            3
        } else {
            4
        };
        if fierce && villagers.len() < 13 {
            return;
        }
        let mut party: Vec<(f64, EntityId)> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 7)
                    && !matches!(
                        v.state.task,
                        UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                    )
                    && v.state.hunt_target.is_none()
                    && near(v.tile(), home, 24)
            })
            .map(|v| (gap(v.tile(), at), v.id()))
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        // Those whose ways are the most alike.
        let spread = |w: &[(f64, EntityId)]| w[w.len() - 1].0 - w[0].0;
        let Some(best) = party.windows(size).min_by(|a, b| spread(a).total_cmp(&spread(b))) else {
            return;
        };
        if fierce && spread(best) > 3.5 {
            return;
        }
        let chosen = if fierce { best } else { &party[..size] };
        let units: Vec<EntityId> = chosen.iter().map(|(_, id)| *id).collect();
        busy.extend(units.iter().copied());
        self.send(turn, Order::Hunt { units, animal: prey.id }, Ask::Animal(prey.id));
    }
}

/// Whether somebody from home can stand somewhere beside this place.
fn approach(turn: &Turn<'_>, home: TileCoord, at: TileCoord) -> bool {
    const SIDES: [(i32, i32); 8] =
        [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)];
    !turn.world.land_known(home)
        || (1..=3).any(|d| {
            SIDES.iter().any(|(x, y)| {
                turn.world.land_reachable(home, TileCoord::new(at.x + x * d, at.y + y * d))
            })
        })
}

/// One tile on each side of a building: somebody must be able to stand there.
fn beside(kind: B, site: TileCoord) -> [TileCoord; 4] {
    [
        TileCoord::new(site.x - 1, site.y),
        TileCoord::new(site.x + kind.side(), site.y),
        TileCoord::new(site.x, site.y - 1),
        TileCoord::new(site.x, site.y + kind.depth()),
    ]
}

/// The best Villager to call away: idle or on wood, near, not already building.
fn free_hand<'a>(villagers: &'a [Unit], at: TileCoord, busy: &Busy) -> Option<&'a Unit> {
    villagers
        .iter()
        .filter(|v| {
            !busy.contains(&v.id())
                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
        })
        .min_by_key(|v| {
            let extra = if v.idle() {
                0
            } else if v.state.task == UnitTask::Farming {
                900
            } else if v.state.gathering == Some(R::Gold) {
                80
            } else {
                110
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}
