//! The realm: Stewards, Town Centers, ages, buildings, research, training, shelter, hunting.
//! Fields come up to a floor for each stage, then the one owed building, then everything else.
use super::{Ai, Ask, Turn, around, dangerous, gap, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech,
    TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 26;

/// Every Town Center feeds Villagers for itself, without an end.
fn crowd(towns: usize) -> usize {
    (145 + 42 * towns.saturating_sub(2)).min(460)
}

/// Army research spends first when the next tier can change a battle.
const STUDIES: &[(Tech, usize, usize, bool)] = &[
    (Tech::ManAtArms, 0, 3, false),
    (Tech::DoubleBitAxe, 19, 0, false),
    (Tech::HorseCollar, 20, 0, false),
    (Tech::LongSwordsman, 0, 6, false),
    (Tech::TwoHandedSwordsman, 0, 20, false),
    (Tech::Champion, 0, 30, false),
    (Tech::ScaleMailArmor, 28, 8, false),
    (Tech::Forging, 28, 9, false),
    (Tech::Wheelbarrow, 38, 6, false),
    (Tech::BowSaw, 40, 6, false),
    (Tech::HeavyPlow, 40, 8, false),
    (Tech::ChainMailArmor, 40, 12, false),
    (Tech::Arson, 40, 15, false),
    (Tech::Squires, 40, 18, false),
    (Tech::IronCasting, 40, 16, false),
    (Tech::Gambesons, 45, 16, false),
    (Tech::Pikeman, 40, 15, false),
    (Tech::PlateMailArmor, 0, 32, false),
    (Tech::BlastFurnace, 0, 35, false),
    (Tech::GoldMining, 40, 10, false),
    (Tech::HandCart, 65, 20, false),
    (Tech::Cavalier, 70, 32, true),
    (Tech::Bloodlines, 65, 22, true),
    (Tech::ScaleBardingArmor, 70, 32, true),
    (Tech::ChainBardingArmor, 70, 40, true),
    (Tech::CappedRam, 60, 38, false),
    (Tech::Halberdier, 70, 46, false),
    (Tech::Conscription, 90, 50, false),
    (Tech::CropRotation, 75, 38, false),
    (Tech::TwoManSaw, 75, 38, false),
    (Tech::LightCavalry, 70, 35, false),
    (Tech::PlateBardingArmor, 80, 60, true),
    (Tech::Husbandry, 80, 45, true),
    (Tech::Paladin, 120, 90, true),
    (Tech::SiegeRam, 100, 65, false),
    (Tech::GoldShaftMining, 75, 45, false),
    (Tech::Hussar, 100, 65, false),
    (Tech::Fletching, 55, 30, false),
    (Tech::BodkinArrow, 65, 40, false),
    (Tech::Crossbowman, 65, 35, false),
    (Tech::Arbalester, 100, 60, false),
    (Tech::Bracer, 90, 60, false),
    (Tech::EliteSkirmisher, 90, 60, false),
    (Tech::Masonry, 95, 55, false),
];

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        self.saving_logs = false;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + hidden;
        let soldiers = world.my_units(None).iter().filter(|u| {
            u.id() != world.primary_unit_id() && (u.is_military() || u.kind() == U::Scout)
        }).count();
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
        let riders = *self.riders.get_or_insert_with(|| {
            can(B::Stable)
                && world.civilisation().is_none_or(|c| {
                    c.training_options(B::Stable, Age::Castle, &[])
                        .iter()
                        .any(|k| rules::unit_profile(*k).line == U::Knight)
                })
        });
        let lance = riders && castle && (count >= 55 || stock.food > 850);
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();

        // --- The pulse: what really arrived in the last minute.
        let [fed, logs, ore] =
            [0, 1, 2].map(|i| eco.state.recent_deliveries[i] as usize);
        let clock = world.seconds();
        self.starving = clock > 170 && stock.food < 120 && fed < 8 + count;
        self.lean = clock > 150 && stock.food < 150 && fed < count * 14;
        self.woodless = count >= 14 && clock > 480 && stock.wood < 130 && logs * 2 < count * 3;
        // A hungry army strikes at half speed and nobody new is trained.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(200));

        let ageing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        self.survey(turn, home, count, ageing);
        // An hour-long logging trip loses more to riders than the wood buys.
        // On this start, replace missing loggers with a home mining crew.
        self.import_wood = !dark && done(B::Market) > 0 && self.start.gold > 1100
            && self.start.wood < 1000 && logs < count * 3 && stock.wood < 400
            && count < 145;
        self.open_exit(turn, &buildings, &villagers, count, &mut busy);
        self.shelter(turn, home, &buildings);
        self.refuge(turn, home, &villagers, &buildings, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
        self.approaching.retain(|_,until| *until > turn.now);
        for v in &villagers {
            if v.state.task == UnitTask::Moving && self.approaching.contains_key(&v.id()) {
                busy.insert(v.id());
            } else {
                self.approaching.remove(&v.id());
            }
        }
        // Six woodcutters and a starving town cannot finance a Mill AND a Dock.
        // On a fish coast spend the first 150 on a Dock, and get boats working
        // before filling the timber yard. Hunt before choosing builders.
        let fishing = dark && count < 14 && {
            let (land, sea) = self.wild_food(turn, home);
            (sea >= 550 && land < 500 && world.seconds() < 260 || total(B::Dock) > 0)
                && world.my_units(Some(U::FishingShip)).len() < 3
        };
        if dark && self.lean && count >= 5 {
            self.big_game(turn, home, &villagers, &mut busy);
        }
        if !dark {
            self.towers(turn, home, stock.stone, &villagers, &buildings, &mut busy);
        }

        // --- The next age, saved for only when it is near.
        let generic = if world.civilisation().is_none() { rules::technologies() } else { Vec::new() };
        let table = world.civilisation().map_or(generic.as_slice(), |c| c.technologies());
        let ready = |tech: Tech| {
            table.iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT || (self.boxed && stock.food >= 550) => {
                Some((Tech::FeudalAge, 2.5))
            }
            Age::Feudal if count >= CASTLE_AT || (count >= 20 && stock.food >= 650) => {
                Some((Tech::CastleAge, if count >= 35 { 3.2 } else { 2.4 }))
            }
            Age::Castle if count >= 82 && soldiers >= 32 => Some((Tech::ImperialAge, 1.65)),
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some_and(|(tech, reach)| {
            let price = turn.tech_cost(tech);
            self.start.save_for(price, eco, reach, turn.now, turn.hz)
        });
        // Avoid spending every trickle of gold on men when we need a tech transition.
        if !saving && next_age.is_some() && stock.food > 380
            && (!castle || stock.gold > 430 || ore > 410)
            && (soldiers > 12 || age == Age::Feudal && soldiers >= 6)
            && ore >= 60 && !self.start.under_threat(turn.now, turn.hz)
        {
            let reserve = if castle { 800 } else { 200 };
            turn.bank.gold = turn.bank.gold.saturating_sub(reserve);
        }
        // A rich town with a small army is a gift to its neighbours.
        let bare = castle && count >= 60 && soldiers * 5 < count * 2 && soldiers < 140;
        let foe_riders = self.foes_seen().0;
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
        let trapped = dark && count <= 4 && total(B::House) == 0 && clock >= 95;
        if trapped {
            self.try_other_exit(turn, &buildings, &villagers, &mut busy);
        } else {
            self.stewards(turn, eco, &buildings, saving, count, soldiers, lance, bare);
        }
        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
        }

        let raided = self.home_hit > 0 && turn.now < self.home_hit + 20 * turn.hz;
        let emergency =
            self.home_hit > 0 && turn.now < self.home_hit + 30 * turn.hz && soldiers < 40;
        let alarm = world
            .visible_enemies()
            .iter()
            .filter(|e| {
                dangerous(world, e)
                    && (near(e.tile(), home, 42)
                        || buildings.iter().any(|b| b.kind() == B::TownCenter && near(e.tile(), b.center(), 20)))
            })
            .take(30)
            .count();
        // An army bigger than ours was seen: soldiers before everything that can wait.
        let threat = self.foe_strength(None) > 0.9 * soldiers as f64 && soldiers < 60;
        let defend = !dark && (emergency || soldiers < alarm.min(24));
        if defend && soldiers < 9 {
            self.train(turn, eco, &buildings, soldiers, count, true, lance);
        }

        // --- Villagers without a pause.
        let queued: usize =
            buildings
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
                if queue <= 1 && turn.pay(cost) {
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
            if bare && at > 0 && raided && turn.bank.food < 240 {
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

        if defend && soldiers >= 9 {
            self.study(turn, eco, &buildings, count, soldiers, lance);
            self.train(turn, eco, &buildings, soldiers, count, true, lance);
        }
        // --- What the town cannot live without.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        let towns = total(B::TownCenter);
        if towns == 0 {
            let at = villagers.first().map_or(home, Unit::tile);
            self.build(turn, B::TownCenter, at, 30, 8, &villagers, &mut busy);
        }
        if (self.lean || done(B::Market) > 0 || count < 15) && !(castle && total(B::TownCenter) < 3) {
            self.coast(turn, home, fed, &villagers, &buildings, &mut busy);
        }
        if self.starving && fed == 0 {
            self.rescue(turn, &villagers, &mut busy);
        }
        self.break_out(turn, eco, home, &villagers, &buildings, &mut busy);
        if total(B::LumberCamp) == 0 && !self.import_wood && (!fishing || clock > 175)
            && let Some(tree) = world.nearest_resource(R::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, tree.tile, 6, hands, &villagers, &mut busy);
        }
        // Before the Houses: they ate each plank for ten minutes while one camp stood in stumps.
        if (done(B::Mill) > 0 || !dark) && !self.import_wood
            && !(castle && total(B::TownCenter) < 3 && logs > 40) && (self.woodless || total(B::LumberCamp) < 2 || total(B::Market) > 0) {
            self.wood_line(turn, logs, home, count, stock.wood, &villagers, &buildings, &mut busy);
        }
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let full = eco.free_population() == 0 && open_house == 0;
        if full {
            if trapped && !villagers.is_empty() {
                // Builders can be on opposite sides of a cliff. Probe each separately.
                let at = (clock / 3) as usize % villagers.len();
                self.build(turn, B::House, villagers[at].tile(), 14, 1, &villagers[at..=at], &mut busy);
            } else {
                self.build(turn, B::House, home, 20, 2, &villagers, &mut busy);
            }
        }
        if !full || clock < 200 || stock.wood < 40 || count > 60 {
            self.boxed_since = turn.now;
        }
        self.boxed = turn.now > self.boxed_since + 45 * turn.hz;
        if self.boxed && !dark {
            self.open_up(turn, home, &villagers, &buildings, &mut busy);
        }
        // A Mill whose foundation nobody can walk to is none: the next one stands by the town.
        let again = done(B::Mill) == 0
            && self.starving
            && total(B::Mill) < 4
            && self.due("mill again", turn.now, 45 * turn.hz);
        if (((count >= 8 || (count >= 6 && stock.food < 60)) && total(B::Mill) == 0) || again)
            && (!fishing || clock >= 390) {
            let at = world
                .resources_in(Some(R::Food), around(home, 16))
                .into_iter()
                .filter(|n| !self.starving && !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, &villagers, &mut busy);
        }
        // --- Fields up to the floor of this stage.
        let farms = total(B::Farm);
        let barracks = total(B::Barracks);
        let stables = total(B::Stable);
        let tight = self.start.wood < 1450 && total(B::Market) == 0 && count >= 12;
        let idle = |kind| buildings.iter().filter(|b| b.kind() == kind && b.idle()).count();
        let press = castle && stock.food > 550 && idle(B::Barracks) < 2;
        self.farm_goal = if farmless { 0 } else {
            self.farms_wanted(turn, home, count, age, saving || ageing)
        };
        let floor = if tight { 2 } else if dark || barracks == 0 {
            if self.lean { 5 } else { 3 }
        } else if total(B::Market) == 0 { 5 }
        else if total(B::Blacksmith) == 0 { 7 }
        else if !castle { 13 }
        else { (14 + 8 * towns.saturating_sub(1)).min(10 + 5 * barracks) };
        let essential = !dark && (barracks == 0 || total(B::Market) == 0 || total(B::Blacksmith) == 0);
        let need_center = castle && towns < 3 && soldiers >= 4
            && stock.stone >= turn.building_cost(B::TownCenter).stone;
        let need_shop = castle && soldiers >= 22 && total(B::SiegeWorkshop) == 0;
        let sowing = farms < self.farm_goal.min(floor) && !press && !tight && !need_center && !need_shop
            && (!essential || farms < 3 || stock.food < 90 && farms < 5);
        if sowing {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        let feudal = !dark || studying(Tech::FeudalAge) || stranded;
        let gold = world.nearest_resource(R::Gold, home).filter(|g| near(g.tile, home, 48));
        let barter = farmless || tight || (stock.gold > 500 && logs < count * 3);
        let town_goal = match count {
            0..=27 => 1,
            28..=39 => 2,
            40..=57 => 3,
            58..=79 => 4,
            80..=114 => 5,
            115..=154 => 6,
            155..=209 => 7,
            _ => 8,
        };
        let price = turn.building_cost(B::TownCenter);
        let settle = castle
            && towns > 0
            && towns < town_goal
            && towns == done(B::TownCenter)
            && soldiers >= if towns >= 4 { count / 3 } else { 4 }
            && !(emergency && threat);
        // Build enough queues to turn a minute of food into soldiers every minute.
        // Idle Barracks veto further expansion until the existing ones find work.
        let rate = fed.saturating_sub(100 * towns.min(4)).max(count * 6);
        let goal = (rate / 125 + 2 + usize::from(press) * 3).clamp(3, 32);
        let short = castle && barracks < goal && (idle(B::Barracks) < 2 || barracks < 4)
            && barracks.saturating_sub(done(B::Barracks)) < 3;
        let imperial_sites = age == Age::Castle && count >= 70 && soldiers >= 20
            && !ready(Tech::ImperialAge) && total(B::Castle) == 0;
        let open = |kind: B| {
            can(kind) && self.no_site.get(&kind).is_none_or(|until| *until <= turn.now)
        };
        let ladder: Vec<(B, bool)> = [
            (B::Market, !dark && barter && total(B::Market) == 0 && done(B::Mill) > 0),
            (B::Barracks, feudal && barracks == 0 && (!tight || stranded)),
            (B::MiningCamp, feudal && total(B::MiningCamp) == 0 && gold.is_some() && !tight),
            (B::Market, !dark && total(B::Market) == 0 && done(B::Mill) > 0),
            (B::Blacksmith, !dark && total(B::Blacksmith) == 0),
            (B::TownCenter, settle && towns < 3 && stock.stone >= price.stone),
            (B::SiegeWorkshop, need_shop && done(B::Blacksmith) > 0),
            (B::Barracks, !dark && barracks < 2),
            (B::Barracks, castle && barracks < 4 && (foe_riders > 5 || count >= 55)),
            (B::SiegeWorkshop, castle && count >= 57 && soldiers >= 16 && total(B::SiegeWorkshop) == 0),
            (B::Stable, lance && stables == 0 && done(B::Barracks) > 0),
            (B::University, imperial_sites && total(B::University) == 0),
            (B::Monastery, imperial_sites && !can(B::University) && total(B::Monastery) == 0),
            (B::Barracks, short && (barracks < count / 17 || press)),
            (B::TownCenter, settle && stock.stone >= price.stone),
            (B::Stable, lance && stables < (count / 32).min(9) && idle(B::Stable) < 2),
            (B::Barracks, short),
            (B::ArcheryRange, !dark && done(B::Barracks) > 0 && total(B::ArcheryRange) == 0
                && (!can(B::Blacksmith) || count >= 55 && stock.gold > 350)),
        ]
        .into_iter()
        .map(|(kind, missing)| (kind, missing && open(kind)))
        .collect();
        // Four men at the gate come before any debt: the ladder used to eat their wood, and the
        // town stood without one soldier until minute 27.
        if !dark && !defend && soldiers < 4 && done(B::Barracks) > 0 {
            self.train(turn, eco, &buildings, soldiers, count, emergency, lance);
        }
        if sowing && stock.wood < 60 {
            self.start.owed = None;
        } else if let Some(kind) = self.start.owe(&ladder, turn.now, turn.hz) {
            let (at, reach, hands) = match kind {
                B::MiningCamp => (gold.map_or(home, |g| g.tile), 5, 3),
                B::TownCenter => {
                    if self.settlement_site.is_none() || self.due("homestead site", turn.now, 9 * turn.hz) {
                        self.settlement_site = Some(self.homestead(turn, home, &buildings));
                    }
                    (self.settlement_site.unwrap_or(home), 14, 7)
                }
                B::Barracks => (home, 20, 3),
                _ => (home, 24, 4),
            };
            if self.build(turn, kind, at, reach, hands, &villagers, &mut busy)
                && kind == B::TownCenter
            {
                self.settlement_site = None;
            }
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

        let makers =
            done(B::ArcheryRange) + done(B::Stable) + done(B::Barracks) + done(B::TownCenter);
        let margin = 2 + 2 * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }

        // --- The first guard.
        let early_guard = !dark && !defend && (soldiers < 10 || raided || threat || bare);
        if !defend && (soldiers >= 3 || count >= 24) {
            self.study(turn, eco, &buildings, count, soldiers, lance);
        }
        if early_guard && soldiers >= 4 {
            self.train(turn, eco, &buildings, soldiers, count, emergency || raided, lance);
        }

        if castle && !emergency && !self.saving_logs {
            self.gold_line(turn, stock.gold, ore, home, count, &villagers, &buildings, &mut busy);
        }

        // --- Everything else: what, how many in all, how many builders.
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        if castle && !self.saving_logs {
            if short { plans.push((B::Barracks, goal, 3)); }
            if soldiers >= 20 && count >= 60 {
                plans.push((B::SiegeWorkshop, if soldiers >= 100 { 2 } else { 1 }, 4));
            }
            if count > 70 {
                if idle(B::Stable) < 2 && (lance || stock.food >= 700) {
                    plans.push((B::Stable, (count / 23).clamp(2, 12), 3));
                }
                plans.push((B::Blacksmith, 2, 2));
                if stock.gold > 300 && stock.wood > 200 && idle(B::ArcheryRange) < 2 {
                    plans.push((B::ArcheryRange, (count / 45).clamp(2, 6), 2));
                }
            }
            self.forts(turn, home, count, &villagers, &buildings, &mut busy);
        } else if !dark && count >= 36 && stock.wood >= 260 {
            plans.push((B::Barracks, 3, 2));
        }
        for (kind, wanted, hands) in plans {
            let blocked = self.no_site.get(&kind).is_some_and(|until| *until > turn.now);
            if total(kind) >= wanted || !can(kind) || blocked {
                continue;
            }
            self.build(turn, kind, home, 30, hands, &villagers, &mut busy);
            break;
        }
        if castle {
            self.develop(turn, home, lance, &villagers, &buildings, &mut busy);
        }
        if !sowing && !self.saving_logs && farms < self.farm_goal && (!tight || self.starving) {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }

        self.trade(turn, eco, &buildings, saving, farmless, towns, castle && count >= 80);
        // While the age is saved for the Town Center queue pays for the click; nothing else
        // may stop the army: the Feudal archers are what stands between the town and a raid.
        if !defend && !early_guard {
            self.train(turn, eco, &buildings, soldiers, count, emergency || raided, lance);
        }
        if !farmless && (stock.food < 400 || fed < count * 6 && stock.food < 700) {
            self.reap(turn, &villagers, &buildings, &mut busy);
        }
        if self.import_wood {
            self.local_work(turn, home, &villagers, &buildings, &mut busy);
        }
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// A Castle beside each town, on the enemy's side (from Three Lances, r2_029).
    fn forts(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let castles: Vec<&Building> = buildings.iter().filter(|b| b.kind() == B::Castle).collect();
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if count < 75
            || castles.len() >= towns.len().max(1)
            || castles.iter().any(|b| !b.complete())
            || !turn.has(turn.building_cost(B::Castle))
        {
            return;
        }
        let town = towns
            .iter()
            .find(|t| !castles.iter().any(|b| near(b.center(), **t, 16)))
            .copied()
            .unwrap_or(home);
        let foe = self
            .known
            .values()
            .map(super::Known::center)
            .min_by_key(|k| (distance_squared(*k, town), *k));
        let at = foe.map_or(town, |f| toward(town, f, 8));
        self.build(turn, B::Castle, at, 12, 8, villagers, busy);
    }

    /// A coast with little to eat on land: a Dock and boats feed the town.
    fn coast(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        fed: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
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
            if !has(B::Mill) && !self.starving && (land > 450 || sea < 550)
                || (fed > villagers.len() * 10 && !self.lean) {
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
        let fleet = if self.woodless { 3 } else if has(B::Market) { 7 }
            else if land < 350 && sea > 700 { 5 } else { 3 };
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

    /// Nothing eaten for a minute: whoever walks after food he never reaches cuts wood instead,
    /// and the wood becomes fields.
    fn rescue(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], busy: &mut BTreeSet<EntityId>) {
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

    // A TC on a narrow pass can separate all three starters from every
    // legal House site. Garrison exits use the first vacant perimeter tiles
    // in row order. Occupy the first ones with the scout and the Steward
    // before letting the villagers out, to give one a chance on the far side.
    fn try_other_exit(&mut self, turn: &mut Turn<'_>, buildings: &[Building],
        villagers: &[Unit], busy: &mut BTreeSet<EntityId>)
    {
        let w = turn.world;
        let Some(town) = buildings.iter().find(|b| b.kind() == B::TownCenter && b.complete()) else {
            return;
        };
        let sec = w.seconds() % 50;
        if sec > 14 || !self.due("other exit",turn.now,2*turn.hz) { return; }
        let building = town.id();
        let f = town.footprint();
        if sec <= 2 {
            let at = TileCoord::new(f.min.x-1, f.min.y-1);
            if let Some(u) = w.unit(w.primary_unit_id()).filter(|u| near(u.tile(), at, 8)) {
                let to = self.standable(w, at);
                self.send(turn, Order::Move { unit: u.id(), to }, Ask::Goal(to));
            }
        } else if sec <= 5 && villagers.iter().all(|v| near(v.tile(), town.center(), 6)) {
            let units: Vec<_> = villagers.iter().map(Unit::id).collect();
            if !units.is_empty() {
                busy.extend(units.iter().copied());
                self.send(turn, Order::GarrisonSelection { units, building }, Ask::Other("change exit"));
            }
            if let Some(g) = town.garrison().iter().find(|g| g.kind == U::Steward) {
                self.send(turn, Order::Ungarrison { building, unit:Some(g.id) }, Ask::Other("hold exit"));
            }
        } else if sec >= 7 && town.garrison().iter().any(|g| g.kind == U::Villager) {
            self.send(turn, Order::Ungarrison { building, unit: None }, Ask::Other("new exit"));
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
        busy: &mut BTreeSet<EntityId>,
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

    /// A town on an islet or a shelf has food for a hundred and room for ten: it stood two hours
    /// with 5,000 in store. Once Feudal, the shortest span to ground
    /// nobody can walk to is laid as soon as no House finds a place.
    fn open_up(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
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
        eprintln!(
            "{}s boxed in with {} Villagers, {} spans",
            world.seconds(),
            villagers.len(),
            spans.len()
        );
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
            eprintln!("{}s way out from {from:?} to {to:?}", world.seconds());
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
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
        lance: bool,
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
            Age::Dark if advancing && self.start.wood < 1450 => [4, 92, 4, 0],
            Age::Dark if advancing => [24, 58, 18, 0],
            Age::Dark if self.starving && fed == 0 && has(B::Mill) == 0 => [33, 67, 0, 0],
            Age::Dark if self.lean => [73, 27, 0, 0],
            Age::Dark if saving => [72, 28, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            // Not at the price of the larder: a debt of wood must not empty the fields.
            _ if debt && (s.food > 260 || fed > count as u64 * 6) => {
                [8, 82, if s.gold > 250 { 0 } else { 10 }, 0]
            }
            _ if farmless => [23, 36, 41, 0],
            _ if self.woodless && s.food > 150 => [14, 78, 8, 0],
            // Nobody can farm fields that are not there: hunger is a lack of wood then.
            _ if s.wood < 150 && has(B::Farm) * 2 < self.farm_goal => {
                [26, 68, if s.gold > 600 { 0 } else { 6 }, 0]
            }
            _ if s.food < 200 && s.gold > 600 => [70, 28, 2, 0],
            Age::Feudal if s.food > 700 && s.wood < 300 => [28, 50, 22, 0],
            Age::Feudal if saving => [56, 24, 20, 0],
            Age::Feudal => [46, 34, 20, 0],
            _ if s.food > 4000 => [12, if s.wood > 2000 { 4 } else { 40 }, 46, 2],
            _ if s.wood > 900 => [64, 6, 26, 4],
            _ if s.gold > 1500 && s.food < 600 => [68, 24, 6, 2],
            _ if s.food > 1300 && s.gold < 500 => [26, 26, 46, 2],
            _ if lance => [54, 22, 20, 4],
            _ => [54, 25, 17, 4],
        };
        if self.import_wood {
            weights = if s.food < 140 { [62, 0, 38, 0] } else { [40, 0, 60, 0] };
        }
        // The Steward must not eat the first 100-wood lots with new fields and traps.
        if debt && castle && (s.food > 100 || fed > 130) {
            weights = if self.import_wood { [5, 35, 60, 0] } else { [7, 76, 17, 0] };
        }
        if castle && self.gold_room > 0 {
            // Five miners fill a gold tile; whoever is sent beyond that stands in line.
            let most = (self.gold_room * 100 / count.max(1) + 2).min(100) as u8;
            let over = weights[2].saturating_sub(most);
            weights[2] -= over;
            let wood = if s.wood > 700 || self.import_wood { 0 } else { over / 3 };
            weights[1] += wood;
            weights[0] += over - wood;
        }
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        let raid = self.start.under_threat(turn.now, turn.hz);
        let first_fort = raid && has(B::Castle) == 0 && s.food >= 140 && s.wood >= 80;
        // A Castle beside each town is stone, and the first one can shelter a retreating guard.
        if castle && s.stone < 700 && has(B::Castle) < towns.len()
            && (count >= 80 && towns.len() >= 3 || count >= 52 && first_fort)
        {
            let extra = weights[0].min(if first_fort { 12 } else { 5 });
            weights[0] -= extra;
            weights[3] += extra;
        }
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let rationing = bare && self.start.under_threat(turn.now, turn.hz) && s.food < 240;
                    let training = castle && !saving && !rationing && count < crowd(towns.len()) - 5;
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
        if castle && roaming.is_empty() && !queued && !saving && (!bare || count > 88) && count >= 56
            && count + 15 < crowd(towns.len())
        {
            let cost = turn.unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 85
                    && soldiers >= 40
                    && self.home_hit + 60 * turn.hz < turn.now
                {
                    // The whole price is put aside: a part of it never grows into the rest.
                    turn.save(cost);
                }
            }
        }
    }

    /// The bell for real raids, back to work as soon as it is quiet.
    fn shelter(&mut self, turn: &mut Turn<'_>, home: TileCoord, buildings: &[Building]) {
        let Some(town) = buildings
            .iter()
            .find(|b| b.kind() == B::TownCenter && b.complete() && near(b.center(), home, 4))
        else {
            return;
        };
        let raiders = turn
            .world
            .visible_enemies()
            .iter()
            .filter(|e| dangerous(turn.world, e) && near(e.tile(), home, 16))
            .count();
        let guards = turn
            .world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && near(u.tile(), home, 24))
            .count();
        let hidden = town.garrison().iter().any(|g| g.kind == U::Villager);
        let hit = self.home_hit > 0 && turn.now < self.home_hit + 6 * turn.hz;
        if !self.belled {
            if hit && raiders >= 2 && guards < raiders && self.due("bell", turn.now, 6 * turn.hz) {
                self.belled = true;
                self.send(turn, Order::TownBell { building: town.id() }, Ask::Other("bell"));
            } else if raiders == 0 && hidden && self.watching(home)
                && self.quiet_ground(turn, home) && self.due("work", turn.now, 4 * turn.hz)
            {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            }
        } else if (raiders < 2 && self.watching(home) && self.quiet_ground(turn, home)
                || guards > raiders + 2 && self.watching(home))
            && self.due("work", turn.now, 4 * turn.hz)
        {
            if hidden {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            } else {
                self.belled = false;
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
        if self.saving_logs || !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let building = market.id();
        let buy = |resource| Some(Order::MarketBuy { building, resource });
        let sell = |resource| Some(Order::MarketSell { building, resource });
        let cost = |price: u32| price * 4 / 3 + 5;
        let (wood, food, stone) = (
            cost(u32::from(prices.wood)),
            cost(u32::from(prices.food)),
            cost(u32::from(prices.stone)),
        );
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        let reserve = if saving && castle { 800 } else if saving { 200 } else { 60 };
        let keep = if forting { 800 } else if towns < 3 { 200 } else { 100 };
        let hungry = s.food < if saving { 805 } else if castle { 470 } else { 180 };
        let order = if self.import_wood && s.wood < 225 && s.gold >= wood + reserve
            && (wood <= 380 || s.gold > 600 || s.wood < 60 && !saving)
        {
            buy(TradeResource::Wood)
        } else if debt && s.gold >= wood + reserve {
            buy(TradeResource::Wood)
        } else if debt && s.gold < 400 && s.food > if saving { 900 } else { 450 } {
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
            || (s.gold > 1500 && s.food < 700)
        {
            buy(TradeResource::Food)
        } else if forting && s.stone < 650 && s.gold > 900 && stone < 380 {
            buy(TradeResource::Stone)
        } else if !saving
            && prices.food > 25
            && ((s.food > 1800 && s.gold < 1200) || (s.food > 900 && (s.gold < 250 || s.wood < 150)))
        {
            sell(TradeResource::Food)
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other("trade"));
        }
        // Mountains of food and wood beside no gold: any price is a good price.
        if castle && s.gold < 1500 {
            let lots = |have: u32, keep: u32| (have.saturating_sub(keep) / 400).min(4);
            let food_lots = if saving { 0 } else { lots(s.food, 2200) };
            for (resource, n) in
                [(TradeResource::Food, food_lots), (TradeResource::Wood, lots(s.wood, 1300))]
            {
                for _ in 0..n {
                    let order = Order::MarketSell { building, resource };
                    self.send(turn, order, Ask::Other("trade"));
                }
            }
        }
        // A people without fields eats from the Market: one lot a second fed nobody, and sixty
        // hungry soldiers beside 1,600 wood strike like thirty.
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

    #[allow(clippy::too_many_arguments)]
    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
        count: usize,
        raided: bool,
        lance: bool,
    ) {
        let world = turn.world;
        let known: Vec<Tech> = eco.researched().collect();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let pick = |building: B, line: U| {
            let options = match world.civilisation() {
                Some(c) => c.training_options(building, eco.age(), &known),
                None => rules::training_options(building, eco.age(), &known),
            };
            let profile = |kind| world.civilisation().and_then(|c| c.unit_profile(kind))
                .unwrap_or_else(|| rules::unit_profile(kind));
            let exact = options.iter().find(|&&kind| profile(kind).line == line);
            exact.or_else(|| options.iter().find(|&&kind| {
                let p = profile(kind);
                let gold = world.civilisation().map_or_else(
                    || rules::unit_cost(kind), |c| c.unit_cost(kind, &known)).gold;
                p.armed && !p.naval && match (building, line) {
                    (B::SiegeWorkshop, U::BatteringRam) => p.range <= 2,
                    (B::ArcheryRange, U::Archer) => p.range >= 3,
                    (B::ArcheryRange, U::Skirmisher) => p.range >= 3 && gold == 0,
                    _ => false,
                }
            })).copied()
        };
        // A command buys the same kind at multiple buildings. Recompute the deficit
        // after every purchase, including troops still in their training queues.
        let sword = pick(B::Barracks, U::Militia).or_else(|| {
            let foot = world.civilisation()?.training_options(B::Barracks, eco.age(), &known);
            foot.into_iter().find(|&k| {
                let p = rules::unit_profile(k);
                p.armed && p.line != U::Spearman && !p.siege
            })
        });
        let spear = pick(B::Barracks, U::Spearman);
        let ram = pick(B::SiegeWorkshop, U::BatteringRam);
        let knight = if lance { pick(B::Stable, U::Knight) } else { None };
        let scout = pick(B::Stable, U::Scout);
        let bow = pick(B::ArcheryRange, U::Archer);
        let skirm = pick(B::ArcheryRange, U::Skirmisher);
        let mut pikes = 0;
        let mut horse = 0;
        let mut siege = 0;
        let mut archers = 0;
        for kind in world.my_units(None).iter().filter(|u| u.is_military()).map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            let p = self.profile(kind);
            pikes += usize::from(p.line == U::Spearman);
            horse += usize::from(p.rider);
            siege += usize::from(p.siege || Some(kind) == ram);
            archers += usize::from(p.ranged && !p.siege);
        }
        let (cavalry, bows, _) = self.foes_seen();
        let warning = self.known.values().any(|k| k.kind == B::Stable);
        let pike_goal = (cavalry + usize::from(warning) * (soldiers / 10 + 3))
            .min(soldiers / 2 + 3).min(210);
        let horse_goal = if turn.bank.gold > 400 { soldiers / 3 + 6 }
            else { soldiers / 6 + 2 + bows.min(soldiers / 6) };
        let siege_goal = (2 + soldiers / 26).min(18);
        let cap = if !castle && !raided { 7 + count / 8 }
            else if turn.bank.food > 900 { 1700 } else { (count * 4 + 30).min(1350) };
        if soldiers >= cap || eco.state.food_upkeep_shortage { return; }
        let mut makers: Vec<_> = buildings.iter().filter(|b| b.complete()
            && matches!(b.kind(), B::Barracks | B::Stable | B::SiegeWorkshop | B::ArcheryRange))
            .collect();
        let front = self.war.front();
        makers.sort_unstable_by_key(|b| {
            let rank = match b.kind() {
                B::SiegeWorkshop => 0,
                B::Stable if horse < horse_goal && pikes >= pike_goal / 2 => 1,
                B::Barracks => 2,
                B::Stable => 3,
                _ => 4,
            };
            (b.state.production_queue.len(), rank, front.map_or(0, |f| distance_squared(b.center(), f)), b.id())
        });
        let mut batches: BTreeMap<U, Vec<EntityId>> = BTreeMap::new();
        for b in makers {
            let queue = b.state.production_queue.len();
            if queue > 0 && (turn.bank.food < 350 || queue >= if turn.bank.food > 1300 { 3 } else { 2 }) {
                continue;
            }
            let afford = |u: Option<U>| u.filter(|&k| turn.has(turn.unit_cost(k)));
            let choice = match b.kind() {
                B::SiegeWorkshop if siege < siege_goal && queue == 0 && soldiers >= 22 => {
                    if siege < 2 && soldiers >= 36 && !raided && afford(ram).is_none()
                        && let Some(r) = ram
                    {
                        turn.save(turn.unit_cost(r));
                        continue;
                    }
                    afford(ram)
                }
                B::Barracks => {
                    if pikes < pike_goal && afford(spear).is_some() { spear }
                    else { afford(sword).or_else(|| afford(spear).filter(|_| raided
                        || turn.bank.wood > 280 || turn.bank.gold < 20 && castle
                        && pikes < soldiers / 3 + 3 && eco.free_population() > 5)) }
                }
                B::Stable if castle => {
                    if horse < horse_goal || turn.bank.gold > 320 {
                        afford(knight).or_else(|| afford(scout).filter(|_| turn.bank.food > 230 || raided))
                    } else { afford(scout).filter(|_| turn.bank.food > 400 && turn.bank.gold < 110) }
                }
                B::ArcheryRange if archers < soldiers / 5 || turn.bank.gold > 400 || turn.bank.food < 100 => {
                    afford(bow).or_else(|| afford(skirm).filter(|_| turn.bank.wood > 120 || raided))
                }
                _ => None,
            };
            if let Some(k) = choice && turn.pay(turn.unit_cost(k)) {
                if Some(k) == spear { pikes += 1; }
                match b.kind() {
                    B::SiegeWorkshop => siege += 1,
                    B::Stable => horse += 1,
                    B::ArcheryRange => archers += 1,
                    _ => {}
                }
                batches.entry(k).or_default().push(b.id());
            }
        }
        for (kind, buildings) in batches {
            // The wire decoder rejects the entire answer above MAX_TRAIN_BATCH.
            for group in buildings.chunks(5) {
                let order = Order::TrainBatch { buildings: group.to_vec(), kind };
                self.send(turn, order, Ask::Other("recruit"));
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
        lance: bool,
    ) {
        if eco.age() == Age::Dark {
            return;
        }
        let generic = if turn.world.civilisation().is_none() { rules::technologies() } else { Vec::new() };
        let table = turn.world.civilisation().map_or(generic.as_slice(), |c| c.technologies());
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        for &(tech, villagers, army, mounted) in STUDIES {
            if count < villagers
                || soldiers < army
                || (mounted && !lance)
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
                || self.lacks(turn, tech)
            {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else { continue };
            if row.age > eco.age() || !turn.world.civilisation().map_or_else(
                || row.prerequisite.is_none_or(|p| eco.has_researched(p)),
                |c| c.meets_technology_prerequisite(row, &turn.research)) {
                continue;
            }
            let Some(place) = buildings
                .iter()
                .filter(|b| b.kind() == row.building && b.complete() && !used.contains(&b.id()))
                .min_by_key(|b| b.state.production_queue.len())
            else {
                continue;
            };
            if place.state.production_queue.len() > 3 {
                continue;
            }
            let cost = turn.tech_cost(tech);
            if turn.pay(cost) {
                used.insert(place.id());
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
            } else if matches!(tech, Tech::ManAtArms | Tech::LongSwordsman | Tech::TwoHandedSwordsman | Tech::Champion | Tech::ScaleMailArmor | Tech::ChainMailArmor) {
                turn.save(cost);
            }
        }
    }

    fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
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
            _ => 56,
        };
        let stalled = turn.world.economy().is_some_and(|eco| {
            let delivered = eco.state.recent_deliveries[0] as usize;
            eco.stockpile().food < 700 && delivered < count * 6 && turn.world.seconds() > 270
        });
        let floor = if stalled && turn.bank.wood >= 95 {
            (count / 4).clamp(3, 10)
        } else if self.lean {
            5
        } else {
            0
        };
        (count * share / 100).saturating_sub(fed).max(floor)
    }

    /// One more field beside a Mill or Town Center with room, or a Mill when all are full.
    fn field(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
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
            self.build(turn, B::Mill, TileCoord::new(town.x + d.0, town.y + d.1), 8, 1, villagers, busy);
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
        busy: &mut BTreeSet<EntityId>,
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

    /// The best forest without a camp, seen from ANY of our towns: the woods around the first
    /// one are gone by minute 25, and a search from there alone finds nothing for the rest of
    /// the game.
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
        let reach = if count < 55 && self.start.gold > 1500 { 44 }
            else if self.woodless { 125 } else if dry { 62 } else { 42 };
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
        // A camp that still has its forest needs hands. When deliveries are near zero,
        // those standing trees may be across a cliff, or inside a rival's arrows.
        let rich = stands.iter().filter(|n| **n >= 6).count();
        let thin = self.start.wood < 2600 && camps.len() < 2 && count >= 18;
        if !self.woodless && (rich * 14 > count.min(130) || rich * 9 > count) && !thin {
            return None;
        }
        let few = if dry { 2 } else { 6 };
        let apart = if dry { 6 } else { 9 };
        let shy = if dry { 20 } else { 24 };
        let mut spots: Vec<(i64, TileCoord)> = cells
            .into_values()
            .filter(|(size, _, at, _)| {
                *size >= few
                    && !camps.iter().any(|c| near(c.center(), *at, apart))
                    && !self.known.values().any(|k| {
                        matches!(k.kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
                            && near(k.center(), *at, shy)
                    })
            })
            // A big forest is worth a walk of some tiles more.
            .map(|(_, left, at, away)| (away - i64::from(left.min(3000)) / 12, at))
            .collect();
        spots.sort_unstable();
        // One must be able to stand somewhere beside it; a single tile says little in a forest.
        spots.into_iter().take(24).map(|(_, at)| at).find(|at| {
            self.quiet_ground(turn, *at) && towns.iter().any(|town| approach(turn, *town, *at))
        })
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
        busy: &mut BTreeSet<EntityId>,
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
            let mut towns: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.kind() == B::TownCenter && b.complete())
                .map(Building::center)
                .collect();
            if towns.is_empty() {
                towns.push(home);
            }
            let far = |tile: TileCoord| {
                towns.iter().map(|t| distance_squared(*t, tile)).min().unwrap_or(0)
            };
            let mut deposits = BTreeMap::new();
            for &at in towns.iter().take(8) {
                for node in world.resources_in(Some(R::Gold), around(at, 52)) {
                    deposits.insert(node.id, node);
                }
            }
            self.lode = deposits.into_values()
                .filter(|n| {
                    !camps.iter().any(|b| near(b.center(), n.tile, 8))
                        && !self.known.values().any(|k| {
                            matches!(k.kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
                                && near(k.center(), n.tile, 19)
                        })
                        && !self.bad_sites.iter().any(|(t, _)| near(*t, n.tile, 3))
                })
                .filter(|n| towns.iter().any(|&at| approach(turn, at, n.tile))
                    && self.quiet_ground(turn, n.tile))
                .min_by_key(|n| (far(n.tile), n.id))
                .map(|n| n.tile);
        }
        if let Some(at) = self.lode {
            self.build(turn, B::MiningCamp, at, 4, 5, villagers, busy);
        }
    }

    /// A field without a farmer is 60 wood thrown away, and the Steward leaves busy woodcutters
    /// where they are: with little food in store, two of them at a time go to empty fields.
    fn reap(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("reap", turn.now, 4 * turn.hz) {
            return;
        }
        let fields: Vec<(EntityId, TileCoord)> = buildings
            .iter()
            .filter(|b| b.kind() == B::Farm && b.complete()
                && b.state.food_remaining.is_some_and(|food| food > 0)
                && !self.bad_targets.contains_key(&b.id()))
            .map(|b| (b.id(), b.center()))
            .collect();
        let farmers: Vec<TileCoord> = villagers
            .iter()
            .filter(|v| v.state.task == UnitTask::Farming)
            .map(Unit::tile)
            .collect();
        let hewers = villagers.iter().filter(|v| v.state.gathering == Some(R::Wood)).count();
        let mut spare = hewers.saturating_sub(villagers.len() / 4);
        // A berry picker anywhere in the town tells us nothing about who works this plot.
        // Assign at most two at a time because a returning farmer may still have a claim.
        let lonely: Vec<(EntityId, TileCoord)> = fields
            .into_iter()
            .filter(|(_, at)| !farmers.iter().any(|f| near(*f, *at, 2)))
            .take(2)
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

    /// Redirect outward trips, never a productive worker already cutting wood.
    /// Use the nearest mine at most five times per node. The same worker must
    /// be allowed to complete his walk before trying him again.
    fn local_work(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit],
        buildings: &[Building], busy: &mut BTreeSet<EntityId>)
    {
        if !self.due("local",turn.now,4 * turn.hz) { return; }
        let world = turn.world;
        let towns: Vec<_> = buildings.iter().filter(|b| b.kind() == B::TownCenter)
            .map(Building::center).collect();
        let pits: Vec<_> = buildings.iter().filter(|b| b.complete()
            && matches!(b.kind(), B::TownCenter | B::MiningCamp)).map(Building::center).collect();
        let mut mines: Vec<_> = world.resources_in(Some(R::Gold), around(home,34)).into_iter()
            .filter(|n| pits.iter().any(|&p| near(n.tile,p,8))
                && !self.bad_nodes.contains_key(&n.id) && approach(turn, home, n.tile))
            .map(|n| {
                let miners = villagers.iter().filter(|v| v.state.gathering == Some(R::Gold)
                    && near(v.tile(),n.tile,2)).count();
                (miners,n)
            }).collect();
        let mut left = 5;
        for v in villagers {
            if left == 0 { break; }
            if busy.contains(&v.id()) || v.state.carried.is_some_and(|c| c.amount>0)
                || v.state.hunt_target.is_some() || !matches!(v.state.task,UnitTask::Moving | UnitTask::Idle)
                || (!v.idle() && towns.iter().any(|&t| near(t,v.tile(),24)))
                || v.state.gathering == Some(R::Gold) || !self.due_unit(v.id(), turn.now, 40*turn.hz)
            { continue; }
            let Some((n,node)) = mines.iter_mut().filter(|(n,_)| *n < 5)
                .min_by_key(|(n,r)| (distance_squared(v.tile(),r.tile) + *n as i64 * 8,r.id)) else { break };
            *n += 1;
            busy.insert(v.id());
            self.send(turn, Order::Gather { unit:v.id(), resource:node.id }, Ask::Node(node.id));
            left -= 1;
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
        busy: &mut BTreeSet<EntityId>,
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
        let timber = if self.import_wood { 0 } else if s.wood > 800 {
            n / 6
        } else if dark {
            n / 3
        } else if debt || s.wood < 230 {
            n * 42 / 100
        } else {
            n / 3
        };
        let ore = if self.import_wood && s.gold < 750 {
            (n / 2).min(self.gold_room.max(8))
        } else if dark || s.gold > 1000 {
            0
        } else if s.gold > 430 {
            n / 9
        } else if castle {
            (n * 20 / 100).min(self.gold_room.max(5))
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
        let (camp, room) =
            if kind == R::Wood { (B::LumberCamp, 2) } else { (B::MiningCamp, 5) };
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
        busy: &mut BTreeSet<EntityId>,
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
            let sides = beside(b.kind(), b.footprint().min);
            let able: Vec<Unit> = villagers.iter().copied().filter(|v| {
                sides.iter().any(|&to| turn.world.land_reachable(v.tile(), to))
                    || !turn.world.land_known(v.tile())
            }).collect();
            for _ in 0..hands {
                if let Some(v) = free_hand(&able, b.center(), busy) {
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
        // Use the whole settlement to spread houses and barracks. Closest
        // origins at the original TC can remain unbuildable on steep ground.
        let at = if villagers.len() > 54 && self.home.is_some_and(|h| near(h,at,4))
            && matches!(kind,B::House | B::Barracks | B::Stable | B::ArcheryRange | B::University | B::SiegeWorkshop) {
            let towns = world.my_complete_buildings(Some(B::TownCenter));
            let slot = (world.seconds()/3) as usize % towns.len().max(1);
            towns.get(slot).map_or(at, Building::center)
        } else { at };
        let layers = match kind {
            // A camp far from its trees, or a field far from its Mill, is worth nothing.
            B::LumberCamp | B::MiningCamp => [(radius, 0), (radius + 2, 0), (radius + 5, 0)],
            B::Farm if self.starving => [(radius, 0), (radius + 4, 0), (radius + 10, 0)],
            B::Farm => [(radius, 0), (radius + 2, 0), (radius + 7, 0)],
            B::Dock => [(radius, 0), (radius + 8, 0), (radius + 16, 0)],
            _ => [(radius, 1), (radius + 12, 0), (60, 0)],
        };
        let walker = villagers
            .iter()
            .filter(|v| self.door.access(v.tile()))
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?
            .tile();
        let occupied: Vec<_> = turn.world.my_units(None).iter().map(Unit::tile)
            .chain(turn.world.visible_enemies().iter().map(Unit::tile)).collect();
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        for t in occupied.into_iter().filter(|t| near(*t, at, 92)) {
            for dy in 0..kind.depth() {
                for dx in 0..kind.side() {
                    avoid.push(TileCoord::new(t.x - dx, t.y - dy));
                }
            }
        }
        let tries = if kind == B::House && villagers.len() < 12 { 26 } else if self.boxed { 18 } else { 5 };
        for (reach, space) in layers {
            for _ in 0..tries {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                if !world.land_known(walker)
                    || beside(kind, site).iter().any(|t| self.door.access(*t) && world.land_reachable(walker, *t))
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
        busy: &mut BTreeSet<EntityId>,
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
        // Finance the whole foundation in one decision, ahead of autonomous
        // spending. Preserve gold until enough lots can be bought together.
        if owed && turn.bank.wood < cost.wood && turn.bank.stone >= cost.stone
            && matches!(kind,B::TownCenter | B::Barracks | B::SiegeWorkshop | B::Blacksmith | B::Stable | B::University)
            && let Some(market) = turn.world.my_complete_buildings(Some(B::Market)).first()
            && let Some(eco) = turn.world.economy()
        {
            let lots = (cost.wood - turn.bank.wood).div_ceil(100);
            let quote = eco.market_prices().wood;
            let price: u32 = (0..lots).map(|i| rules::market_quote(
                quote.saturating_add(i as u16 * rules::MARKET_PRICE_STEP),true)).sum();
            if turn.bank.gold >= price + cost.gold && turn.sent + 1 < turn.limit {
                self.saving_logs = true;
                self.send(turn, Order::MarketTrade { building:market.id(),
                    resource:TradeResource::Wood, buy:true, lots }, Ask::Other("fund building"));
                turn.bank.gold -= price;
                turn.bank.wood += lots * 100;
            } else if (self.import_wood || eco.state.recent_deliveries[1] < 130)
                && eco.state.recent_deliveries[2] > 45
                && (self.home_hit == 0 || turn.now > self.home_hit + 8 * turn.hz)
                && eco.age() >= Age::Castle && eco.stockpile().food >= 50
            {
                self.saving_logs = true;
                turn.bank.gold = turn.bank.gold.saturating_sub(price);
            }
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
                self.door.access(v.tile()) && (!world.land_known(v.tile())
                    || sides.iter().any(|t| world.land_reachable(v.tile(), *t)))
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
        let order = Order::Build { builders, kind, origin };
        self.send(turn, order, Ask::Site(kind, origin));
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
        busy: &mut BTreeSet<EntityId>,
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
        if dark && self.due("sheep", turn.now, 4 * turn.hz) {
            let herd: Vec<_> = world
                .animals()
                .into_iter()
                .filter(|a| {
                    let at = a.position.tile_floor();
                    let mine = a.owner.is_none() || a.owner == me;
                    a.food_remaining > 0
                        && !self.bad_target(a.id)
                        && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 14))
                            || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
                })
                .collect();
            flock = herd.len();
            let shepherds = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
            let wanted = villagers.len().saturating_sub(2).clamp(2, 6).min(herd.len() * 5);
            if shepherds < wanted {
                let mut free: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| {
                        v.state.hunt_target.is_none()
                            && !busy.contains(&v.id())
                            && v.state.carried.is_none_or(|c| c.amount < 3)
                            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                            && !self.hunted.contains_key(&v.id())
                            && self.door.access(v.tile())
                            && (v.state.gathering != Some(R::Wood) || self.lean || villagers.len() < 7)
                            && v.state.task != UnitTask::Farming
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
        let patience = if seated { 24 * turn.hz } else { 0 };
        let idle: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.idle()
                    && !busy.contains(&v.id())
                    && self.door.access(v.tile())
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

    /// One wolf can kill a whole logging camp. A live wolf accepts a Hunt order even though it
    /// has zero food. Send a volley before it gets there.
    fn wildlife_guard(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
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
        busy: &mut BTreeSet<EntityId>,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        if villagers.len() < if self.lean { 5 } else { 9 }
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 5 * turn.hz)
        {
            return;
        }
        let reach = if self.lean { 28 } else { 18 };
        let game: Vec<_> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && !self.bad_target(a.id)
                    && near(a.position.tile_floor(), home, reach)
                    && (a.kind != AnimalKind::Boar || a.hp == 0 || villagers.len() >= 13)
                    && approach(turn, home, a.position.tile_floor())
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
        let size = if fierce { 8 } else if villagers.len() < 8 { 2 } else if self.lean { 3 } else { 4 };
        if fierce && villagers.len() < 13 {
            return;
        }
        let mut party: Vec<(f64, EntityId)> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && self.door.access(v.tile())
                    && !self.hunted.contains_key(&v.id())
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
        let Some(best) =
            party.windows(size).min_by(|a, b| spread(a).total_cmp(&spread(b)))
        else {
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

/// Whether somebody from home can stand somewhere beside this place. Asking for one tile only
/// strikes out whole forests and mines on broken ground.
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
fn free_hand<'a>(
    villagers: &'a [Unit],
    at: TileCoord,
    busy: &BTreeSet<EntityId>,
) -> Option<&'a Unit> {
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
