//! The realm (from Warden of Bad Ground, r2_036, and Bell and Lance, r1_018): Stewards, Town
//! Centers, ages, buildings, farms, research, training, shelter, hunts. New here is what it lives
//! for: horse archers cost wood and gold and no food, so the fields feed Villagers, and what food is
//! left over becomes the lancers and light riders who go in front of the bows.
use super::{Ai, Ask, Turn, around, near, toward};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 28;

/// Whom a technology serves.
#[derive(Clone, Copy, PartialEq)]
enum For {
    All,
    /// Lancers.
    Lance,
    /// Horse archers.
    Steppe,
    /// Whoever sits on a horse.
    Horse,
    /// Bowmen on foot, where there are no horse archers.
    Foot,
}

/// Research in the order it is wanted: fewest Villagers, fewest soldiers, for whom.
const STUDIES: [(Tech, usize, usize, For); 42] = [
    (Tech::Fletching, 0, 5, For::All),
    (Tech::HorseCollar, 22, 0, For::All),
    (Tech::DoubleBitAxe, 20, 0, For::All),
    (Tech::Bloodlines, 0, 10, For::Horse),
    (Tech::Wheelbarrow, 34, 8, For::All),
    (Tech::GoldMining, 28, 0, For::All),
    (Tech::Crossbowman, 0, 12, For::Foot),
    (Tech::BodkinArrow, 0, 12, For::All),
    (Tech::Husbandry, 0, 14, For::Horse),
    (Tech::ThumbRing, 40, 16, For::Steppe),
    (Tech::BowSaw, 40, 8, For::All),
    (Tech::PaddedArcherArmor, 25, 16, For::All),
    (Tech::HeavyPlow, 45, 10, For::All),
    (Tech::LightCavalry, 36, 6, For::All),
    (Tech::LeatherArcherArmor, 40, 24, For::All),
    (Tech::HeavyCavalryArcher, 0, 20, For::Steppe),
    (Tech::Bracer, 0, 25, For::All),
    (Tech::ScaleBardingArmor, 0, 22, For::Lance),
    (Tech::Forging, 0, 22, For::Lance),
    (Tech::IronCasting, 0, 30, For::Lance),
    (Tech::ChainBardingArmor, 0, 30, For::Lance),
    (Tech::Cavalier, 0, 25, For::Lance),
    (Tech::Arbalester, 0, 15, For::Foot),
    (Tech::HandCart, 60, 14, For::All),
    (Tech::GoldShaftMining, 50, 20, For::All),
    (Tech::CappedRam, 0, 20, For::All),
    (Tech::RingArcherArmor, 30, 40, For::All),
    (Tech::ParthianTactics, 60, 40, For::Steppe),
    (Tech::PlateBardingArmor, 0, 40, For::Lance),
    (Tech::BlastFurnace, 0, 40, For::Lance),
    (Tech::Paladin, 0, 60, For::Lance),
    (Tech::TwoManSaw, 80, 20, For::All),
    (Tech::CropRotation, 70, 20, For::All),
    (Tech::EliteSkirmisher, 60, 40, For::All),
    (Tech::SiegeRam, 60, 40, For::All),
    (Tech::Pikeman, 40, 30, For::All),
    (Tech::Halberdier, 70, 50, For::All),
    (Tech::Chemistry, 60, 50, For::All),
    (Tech::Ballistics, 50, 40, For::All),
    (Tech::Hussar, 90, 50, For::Horse),
    (Tech::ManAtArms, 60, 40, For::Foot),
    (Tech::LongSwordsman, 75, 40, For::Foot),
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
        let roofed = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind != U::Villager && g.kind != U::Steward)
            .count();
        let soldiers = roofed
            + world
                .my_units(None)
                .iter()
                .filter(|u| u.is_military() && Some(u.id()) != self.war.spy && u.kind() != U::Scout)
                .count();
        let studying =
            |tech: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
        let age = eco.age();
        let dark = age == Age::Dark;
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let can = |kind: B| world.civilisation().is_none_or(|c| c.building_available(kind));
        let stock = eco.stockpile();
        let raided = self.home_hit > 0 && turn.now < self.home_hit + 20 * turn.hz;
        let farmless = !can(B::Farm);
        let offers = |site: B, line: U| {
            can(site)
                && world.civilisation().is_none_or(|c| {
                    c.training_options(site, Age::Castle, &[])
                        .iter()
                        .any(|k| rules::unit_profile(*k).line == line)
                })
        };
        let riders = *self.riders.get_or_insert_with(|| offers(B::Stable, U::Knight));
        let steppe =
            *self.steppe.get_or_insert_with(|| offers(B::ArcheryRange, U::CavalryArcher));
        // Lancers are what becomes of spare food; without horse archers they carry the war.
        let lance = riders
            && castle
            && if steppe {
                count >= 55 && soldiers >= 16 || stock.food > 1000
            } else {
                count >= 65 || stock.food > 1000
            };
        // A hungry army strikes at half speed and nobody new is trained: its bread is not for sale.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(200));
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();
        let fed = eco.state.recent_deliveries[0] as usize;
        self.starving = world.seconds() > 170 && stock.food < 120 && fed < 8 + count;
        // The Town Center stands for want of food: berries and deer on the map are no excuse.
        self.lean = world.seconds() > 150 && stock.food < 150 && fed < count * 14;
        // Farms, Houses and reseeds eat each plank, and the 100 for a camp never come together.
        self.woodless = count >= 14
            && world.seconds() > 480
            && stock.wood < 130
            && (eco.state.recent_deliveries[1] as usize) < count * 3 / 2;

        self.survey(turn, home, count);
        self.shelter(turn, home, &buildings);
        self.refuge(turn, home, &villagers, &buildings, &mut busy);
        self.beasts(turn, home, &villagers, &mut busy);
        let hard = self.start.hard();
        if !dark {
            self.towers(turn, home, stock.stone, &villagers, &buildings, &mut busy);
        }

        // --- The next age.
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT => Some((Tech::FeudalAge, 2.5)),
            Age::Feudal
                if count >= CASTLE_AT
                    || (count >= 20 && stock.food >= 650)
                    || (hard && count >= 18 && stock.food >= 800 && stock.gold >= 200) =>
            {
                // Twenty-three minutes and still Feudal: soldiers eat the price faster than it
                // grows, and the wait costs more than a Town Center that rests.
                let late = world.seconds() > 1380;
                Some((Tech::CastleAge, if late { 5.0 } else if count >= 40 { 3.5 } else { 2.2 }))
            }
            Age::Castle if count >= 75 && soldiers >= 30 => Some((Tech::ImperialAge, 3.0)),
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some_and(|(tech, reach)| {
            let price = turn.tech_cost(tech);
            self.start.save_for(price, eco, reach, turn.now, turn.hz)
        });
        // How many soldiers a town of this size owes itself by the clock: the lost games of twenty
        // realms had 3 to 28 soldiers at minute 35 and were eaten from then on.
        let clock = world.seconds();
        let share = match clock {
            0..=1079 => 0,
            1080..=1379 => 22,
            1380..=1679 => 30,
            1680..=2699 => 42,
            _ => 60,
        };
        let feared = self.foe_strength(None).min(90.0) as usize * 4 / 5;
        let own = count * share / 100;
        let quota = if dark { 0 } else { own.max(feared.min(own * 3 / 2)).min(150) };
        let bare = !dark && soldiers < quota;
        let naked = soldiers * 5 < quota * 3;
        // Five miners fill a gold tile: whoever is sent beyond that stands in line all day.
        if self.due("slots", turn.now, 10 * turn.hz) {
            let camps: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.complete() && matches!(b.kind(), B::MiningCamp | B::TownCenter))
                .map(Building::center)
                .collect();
            // Every camp counts, also the ones beside a far colony.
            let mut slots = BTreeSet::new();
            for camp in &camps {
                for n in world.resources_in(Some(ResourceKind::Gold), around(*camp, 9)) {
                    if near(*camp, n.tile, 9) {
                        slots.insert(n.id);
                    }
                }
            }
            self.gold_room = 5 * slots.len();
        }

        self.stewards(turn, eco, &buildings, saving, count, soldiers, lance, naked);
        let emergency = raided && soldiers < 24;
        let gate = world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military() && e.kind() != U::Scout && near(e.tile(), home, 36))
            .take(60)
            .count();
        let defend = !dark && (emergency || (gate > 1 && soldiers < gate));
        if defend {
            self.train(turn, eco, &buildings, soldiers, count, true, lance);
        }

        if !dark && !defend && !saving {
            self.planks(turn, eco, count, &buildings);
        }

        // --- Villagers without a pause: by hand until the Stewards take over in the Castle Age.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match age {
            Age::Dark => FEUDAL_AT + 6,
            Age::Feudal => 60,
            // Each colony feeds its own people.
            _ => 230 + 35 * done(B::TownCenter).saturating_sub(5),
        };
        let mut aged = false;
        for (at, town) in
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).enumerate()
        {
            let queue = town.state.production_queue.len();
            // Dressed before the first boar: a wolf or a boar kills ten in their shirts.
            if dark
                && (11..FEUDAL_AT).contains(&count)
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
            if naked && at > 0 {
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
        // A coast with little to eat on land: a Dock and boats feed the town.
        let (land_food, sea_food) = self.wild_food(turn, home);
        let coast = sea_food > 300 && (land_food < 700 || self.starving);
        if (dark || self.starving)
            && coast
            && (total(B::Mill) > 0 || self.starving)
            && total(B::House) > 0
            && total(B::Dock) == 0
        {
            let fish = world
                .resources_in(Some(ResourceKind::Food), around(home, 36))
                .into_iter()
                .filter(|n| world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(fish) = fish {
                self.build(turn, B::Dock, fish.tile, 9, 3, &villagers, &mut busy);
            }
        }
        if coast || self.starving {
            let boats = world.my_units(Some(U::FishingShip)).len();
            for dock in buildings.iter().filter(|b| b.kind() == B::Dock && b.complete()) {
                // Each boat is 75 wood: a fleet waits until the Range stands.
                let fleet = if self.woodless || total(B::ArcheryRange) == 0 { 3 } else { 7 };
                if boats < fleet && dock.state.production_queue.is_empty() && sea_food > 0 {
                    let cost = rules::unit_cost(U::FishingShip);
                    if turn.pay(cost) {
                        let order = Order::Train { building: dock.id(), kind: U::FishingShip };
                        self.send(turn, order, Ask::Other("boat"));
                    } else if boats < 3 {
                        turn.save(cost);
                    }
                }
            }
        }
        // Nothing eaten for a minute: whoever walks after food he never reaches cuts wood
        // instead, and the wood becomes fields.
        if self.starving
            && fed == 0
            && world.seconds() > 170
            && self.due("rescue", turn.now, 30 * turn.hz)
        {
            let lost: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    v.state.task == UnitTask::Moving
                        && v.state.gathering == Some(ResourceKind::Food)
                        && v.state.hunt_target.is_none()
                })
                .collect();
            for v in lost {
                let mut trees = world.resources_in(Some(ResourceKind::Wood), around(v.tile(), 14));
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
        self.break_out(turn, eco, home, &villagers, &buildings, &mut busy);
        if total(B::LumberCamp) == 0
            && let Some(tree) = world.nearest_resource(ResourceKind::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, tree.tile, 6, hands, &villagers, &mut busy);
        }
        self.wood_line(turn, eco, home, count, &villagers, &buildings, &mut busy);
        if castle && !raided {
            self.gold_line(turn, eco, home, count, &villagers, &buildings, &mut busy);
        }
        // Gold in store and hardly any wood or food: nothing else is built before the Market,
        // the one way out of a closed valley.
        if !dark
            && total(B::Market) == 0
            && can(B::Market)
            && stock.gold > 800
            && stock.wood < 250
            && stock.food < 400
        {
            self.build(turn, B::Market, home, 26, 3, &villagers, &mut busy);
            turn.bank.wood = 0;
        }
        // --- Fields up to the floor of this stage.
        let farms = total(B::Farm);
        let ranges = total(B::ArcheryRange);
        self.farm_goal = self.farms_wanted(turn, home, count, age, saving);
        let floor = if dark {
            if self.lean { 5 } else { 3 }
        } else if total(B::Barracks) == 0 {
            2
        } else if ranges == 0 {
            4
        } else if total(B::Market) == 0 {
            6
        } else if !castle {
            if total(B::Blacksmith) == 0 { 8 } else { 14 }
        } else {
            // Fields for a new town, but never so many that no plank is left for a school.
            (14 + 8 * towns.saturating_sub(1)).min(10 + 6 * (ranges + total(B::Stable)))
        };
        let sowing = !farmless && farms < self.farm_goal.min(floor);
        if sowing {
            self.farms(turn, home, &villagers, &buildings, &mut busy);
        }

        // --- The one thing the town owes itself (from Fort and Lance). The next Town Center comes
        // before everything but the first schools: one makes 70 Villagers by minute 45, four make
        // 160, and whoever has 160 comes and takes the 70 (from Steppe Wind).
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        let feudal = !dark || studying(Tech::FeudalAge) || stranded;
        let gold = world
            .nearest_resource(ResourceKind::Gold, home)
            .filter(|g| near(g.tile, home, 45));
        let logs = eco.state.recent_deliveries[1] as usize;
        let barter = farmless || self.start.wood < 1500 || (stock.gold > 500 && logs < count * 3);
        let town_goal = match count {
            0..=27 => 1,
            28..=44 => 2,
            45..=74 => 3,
            75..=129 => 4,
            _ => 5,
        };
        let price = turn.building_cost(B::TownCenter);
        let foe_riders = self.foes_seen().0;
        // An army bigger than ours was seen: soldiers before everything that can wait.
        let threat = self.foe_strength(None) > 0.9 * soldiers as f64 && soldiers < 40;
        let settle = castle
            && towns > 0
            && towns < town_goal
            && towns == done(B::TownCenter)
            && soldiers >= if towns >= 3 { count / 6 } else { 5 }
            && !(emergency && threat);
        let school = if lance && !steppe { B::Stable } else { B::ArcheryRange };
        let schools = ranges + total(B::Stable);
        let short = castle && schools < (count / 14).min(10);
        let open = |kind: B| {
            can(kind) && self.no_site.get(&kind).is_none_or(|until| *until <= turn.now)
        };
        let ladder: Vec<(B, bool)> = [
            (B::Market, !dark && barter && total(B::Market) == 0 && done(B::Mill) > 0),
            (B::Barracks, feudal && total(B::Barracks) == 0),
            (B::MiningCamp, feudal && total(B::MiningCamp) == 0 && gold.is_some()),
            (B::ArcheryRange, !dark && done(B::Barracks) > 0 && ranges == 0),
            (B::Market, !dark && total(B::Market) == 0 && done(B::Mill) > 0),
            (B::Blacksmith, age == Age::Feudal && count >= 22 && total(B::Blacksmith) == 0),
            (B::TownCenter, settle && towns < 3 && stock.stone >= price.stone),
            // Pikes are the only answer to a hundred Knights that needs no gold.
            (B::Barracks, castle && foe_riders >= 10 && total(B::Barracks) < 2 + foe_riders / 20),
            (B::Stable, castle && (riders || steppe) && count >= 40 && total(B::Stable) == 0),
            (school, short && schools < 4),
            (B::TownCenter, settle && stock.stone >= price.stone),
            (B::SiegeWorkshop, castle && count >= 55 && total(B::SiegeWorkshop) == 0),
            (B::University, castle && count >= 85 && total(B::University) == 0),
            (school, short),
            (B::Blacksmith, !dark && total(B::Blacksmith) == 0 && ranges > 0),
            (B::ArcheryRange, !dark && done(B::Barracks) > 0 && ranges == 1),
        ]
        .into_iter()
        .map(|(kind, missing)| (kind, missing && open(kind)))
        .collect();
        // Four men at the gate come before any debt.
        let early = !dark && !defend && (soldiers < 4 || naked) && done(B::Barracks) > 0;
        if early {
            self.train(turn, eco, &buildings, soldiers, count, raided, lance);
        }
        if sowing && stock.wood < 60 {
            self.start.owed = None;
        } else if let Some(kind) = self.start.owe(&ladder, turn.now, turn.hz) {
            let (at, reach, hands) = match kind {
                B::MiningCamp => (gold.map_or(home, |g| g.tile), 5, 3),
                B::TownCenter => {
                    let at = if hard { self.homestead(turn, home, &buildings) } else { None };
                    (at.unwrap_or_else(|| self.expansion(turn, home, &buildings)), 14, 7)
                }
                B::Barracks => (home, 20, 3),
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
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let makers =
            done(B::ArcheryRange) + done(B::Stable) + done(B::Barracks) + done(B::TownCenter);
        let margin = 2 + 2 * makers as u32;
        let sites = if count >= 60 { 8 } else { 4 };
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < sites {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }
        // Berries are five to ten tiles away: with an empty larder the Mill cannot wait. A Mill
        // whose foundation nobody can walk to is none: then the next one stands beside the town.
        let again = done(B::Mill) == 0
            && self.starving
            && total(B::Mill) < 4
            && self.due("mill again", turn.now, 45 * turn.hz);
        if ((count >= 8 || (count >= 6 && stock.food < 60)) && total(B::Mill) == 0) || again {
            let at = world
                .resources_in(Some(ResourceKind::Food), around(home, 16))
                .into_iter()
                .filter(|n| !self.starving && !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, &villagers, &mut busy);
        }
        // --- The guard this town owes itself, and its upgrades.
        let early_guard = !dark && !defend && !early && (soldiers < 8 || threat || bare);
        if early_guard {
            self.train(turn, eco, &buildings, soldiers, count, raided, lance);
        }
        if soldiers >= 6 || count >= 24 {
            self.study(turn, eco, &buildings, count, soldiers, lance, steppe && castle);
        }

        // Each plan: what, how many of it in all, how far from home, how many builders. What is
        // not to be had, or has no site, never stands in the way of the next.
        let mut plans: Vec<(B, usize, i32, usize)> = Vec::new();
        if !castle && !dark && count >= 36 && stock.wood >= 260 {
            plans.push((B::ArcheryRange, 4, 24, 2));
        }
        if castle {
            let rich = stock.food > 1200
                && (stock.gold > 1200 && stock.wood > 400 || stock.wood > 2000);
            // Stock counts for nothing when the game stops: every 700 unspent is one more school.
            let idle = (stock.food + stock.wood + stock.gold) as usize;
            let glut = if count >= 60 && stock.wood > 250 {
                (idle.saturating_sub(2500) / 700).min(14)
            } else {
                0
            };
            let extra = if rich { 5 } else { 0 }.max(glut);
            // Light riders cost food alone, and food is what a grown town has too much of.
            let fat = if stock.food > 900 { 3 } else { 0 }.max(glut);
            let (stables, ranges) = if steppe {
                // The Range is the school of the horde; one Stable breeds better horses.
                let stables = if lance { (count / 18).clamp(2, 9) + fat } else { 1 };
                (stables, (count / 14).clamp(4, 10) + extra)
            } else if lance {
                ((count / 14).clamp(2, 10) + fat, (count / 16).clamp(4, 9) + extra / 2)
            } else {
                (usize::from(count >= 38) * 2, (count / 12).clamp(3, 12) + extra)
            };
            if steppe {
                plans.push((B::ArcheryRange, 3, 30, 3));
                plans.push((B::Stable, 1, 28, 3));
            }
            if soldiers >= 10 {
                plans.push((B::SiegeWorkshop, 1, 28, 4));
            }
            plans.push((B::ArcheryRange, 4, 30, 2));
            if lance && !steppe {
                plans.push((B::Stable, 3, 28, 3));
            }
            plans.push((B::ArcheryRange, ranges, 32, 2));
            plans.push((B::Stable, stables, 32, 3));
            if count >= 60 {
                plans.push((B::University, 1, 30, 3));
                plans.push((B::Barracks, 2, 30, 2));
            }
            if count >= 90 {
                plans.push((B::SiegeWorkshop, 2, 30, 3));
                plans.push((B::Blacksmith, 2, 30, 2));
            }
            if foe_riders >= 8 {
                plans.push((B::Barracks, 3, 30, 2));
            }
            if rich {
                plans.push((B::Barracks, 5 + glut / 2, 30, 2));
            }
            if count >= 43 && total(B::Castle) < towns && can(B::Castle) && stock.stone < 700 {
                self.quarry(turn, home, &villagers, &buildings, &mut busy);
            }
            self.forts(turn, home, count, &villagers, &buildings, &mut busy);
            if !naked && !emergency {
                self.colonise(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
                self.develop(turn, home, school, &villagers, &buildings, &mut busy);
            }
        }
        for (kind, wanted, reach, hands) in plans {
            let blocked = self.no_site.get(&kind).is_some_and(|until| *until > turn.now);
            if total(kind) >= wanted || !can(kind) || blocked {
                continue;
            }
            self.build(turn, kind, home, reach, hands, &villagers, &mut busy);
            break;
        }
        if !sowing && !farmless && farms < self.farm_goal {
            self.farms(turn, home, &villagers, &buildings, &mut busy);
        }

        let forting = castle
            && can(B::Castle)
            && count >= 60
            && towns >= town_goal.min(3)
            && total(B::Castle) < towns + count / 80;
        self.trade(turn, eco, &buildings, saving, farmless, towns, forting);
        // With the first guard on duty the gold for the Castle Age is not for more Archers, or its
        // price never comes near and nobody ever saves for it.
        let hold = age == Age::Feudal && next_age.is_some() && !emergency && stock.gold < 260;
        if !defend && !early && !early_guard && !hold {
            self.train(turn, eco, &buildings, soldiers, count, raided, lance);
        }
        self.miners(turn, eco, &villagers, &buildings, count, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// A Castle beside each town, on the enemy's side: the riders are away most of the time
    /// (idea and numbers from Three Lances, r2_029).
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
        if count < 46
            || castles.len() >= towns.len().max(1) + count / 80
            || castles.iter().any(|b| !b.complete())
            || !turn.has(turn.building_cost(B::Castle))
        {
            return;
        }
        let town = towns
            .iter()
            .find(|t| !castles.iter().any(|b| near(b.center(), **t, 16)))
            .or_else(|| towns.get(castles.len() % towns.len().max(1)))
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

    /// The first Castle gets its own stone crew: the Steward has no drop-off on stone, and bought
    /// stone is the gold of our riders (from Fort and Lance, r3_051).
    fn quarry(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("quarry", turn.now, 8 * turn.hz) {
            return;
        }
        let world = turn.world;
        let miners =
            villagers.iter().filter(|v| v.state.gathering == Some(ResourceKind::Stone)).count();
        let wanted = if villagers.len() < 65 { 4 } else { 8 };
        if miners >= wanted {
            return;
        }
        let depots: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::TownCenter | B::MiningCamp))
            .map(Building::center)
            .collect();
        let mut nodes = world.resources_in(Some(ResourceKind::Stone), around(home, 42));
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
        if !depots.iter().any(|b| near(*b, node.tile, 7)) {
            if turn.bank.wood >= 125 {
                self.build(turn, B::MiningCamp, node.tile, 4, 3, villagers, busy);
            }
            return;
        }
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && (v.idle() || v.state.gathering == Some(ResourceKind::Wood))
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

    /// Nothing at all comes in for minutes: the town has built itself in. Away with foundations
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
        eprintln!(
            "{}s nothing comes in, home {home:?}, {} buildings make way",
            world.seconds(),
            gone.len()
        );
        if !gone.is_empty() {
            self.send(turn, Order::Delete { entities: gone }, Ask::Other("make way"));
        }
        for v in villagers {
            let mut trees = world.resources_in(Some(ResourceKind::Wood), around(v.tile(), 12));
            trees.retain(|n| !self.bad_nodes.contains_key(&n.id));
            trees.sort_by_key(|n| (distance_squared(n.tile, v.tile()), n.id));
            if let Some(tree) = trees.first() {
                busy.insert(v.id());
                let order = Order::Gather { unit: v.id(), resource: tree.id };
                self.send(turn, order, Ask::Node(tree.id));
                // The next one tries another tree.
                self.bad_nodes.insert(tree.id, turn.now + 90 * turn.hz);
            }
        }
    }

    /// Where the next Town Center goes: a gold or wood field away from the other towns.
    fn expansion(&mut self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) -> TileCoord {
        let world = turn.world;
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        world
            .resources_in(Some(ResourceKind::Gold), around(home, 45))
            .into_iter()
            .chain(world.resources_in(Some(ResourceKind::Wood), around(home, 32)))
            .filter(|n| {
                towns.iter().all(|t| !near(*t, n.tile, 18))
                    && !self.known.values().any(|k| near(k.center(), n.tile, 30))
                    && (!world.land_known(home)
                        || world.land_reachable(home, toward(n.tile, home, 2)))
            })
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map_or(home, |n| n.tile)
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
        let steppe = self.steppe == Some(true);
        let advancing = buildings
            .iter()
            .any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        let has = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let ranges = has(B::ArcheryRange);
        let towns_wanted = has(B::TownCenter) < 3 && s.stone < 100;
        // He plants a field with every plank he finds, unless wood is what he lacks most.
        let fed = eco.state.recent_deliveries[0];
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let weights: [u8; 4] = match age {
            // Mine, Barracks and two Ranges cost 625 wood: that decides when the first Archer
            // stands.
            Age::Dark if advancing => [22, 62, 16, 0],
            Age::Dark if saving => [70, 30, 0, 0],
            // Not at the price of the larder: a debt of wood must not empty the fields.
            Age::Feudal | Age::Castle | Age::Imperial
                if debt && (s.food > 260 || fed > count as u64 * 6) =>
            {
                [8, 82, if s.gold > 250 { 0 } else { 10 }, 0]
            }
            Age::Feudal | Age::Castle | Age::Imperial if farmless => [23, 36, 41, 0],
            Age::Feudal if ranges < 1 && s.food > 60 => [26, 56, 18, 0],
            // He would send them after food that nobody can reach.
            Age::Dark if self.starving && eco.state.recent_deliveries[0] == 0 => [5, 95, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            // Gold and no wood for a Market: he would plant every plank. No food hands for a
            // moment, so the 175 come together, and from then on the gold buys everything.
            _ if has(B::Market) == 0 && s.wood < 175 && s.gold > 800 && s.food < 400 => {
                [4, 92, 4, 0]
            }
            _ if self.woodless && s.food > 150 => [14, 78, 8, 0],
            // Nobody can farm fields that are not there: hunger is a lack of wood then.
            _ if s.wood < 150 && has(B::Farm) * 2 < self.farm_goal => {
                [24, 70, if s.gold > 600 { 0 } else { 6 }, 0]
            }
            _ if s.food < 200 && s.gold > 600 => [72, 26, 2, 0],
            // Blacksmith, Stable and Market wait for wood while food lies about.
            Age::Feudal if s.food > 550 && s.wood < 300 => [28, 50, 22, 0],
            Age::Feudal if saving => [56, 20, 24, 0],
            Age::Feudal => [44, 36, 20, 0],
            _ if s.food > 4000 => [12, if s.wood > 2000 { 4 } else { 40 }, 46, 2],
            _ if s.wood > 900 => [48, 6, 44, 2],
            _ if s.gold > 1500 && s.food < 600 => [68, 24, 6, 2],
            _ if s.food > 1300 && s.gold < 500 => [26, 24, 48, 2],
            _ if towns_wanted => [42, 24, 28, 6],
            // Horse archers eat wood and gold.
            _ if steppe && s.food > 900 => [32, 30, 36, 2],
            _ if steppe => [42, 26, 30, 2],
            _ if lance => [46, 20, 32, 2],
            _ => [42, 26, 30, 2],
        };
        let mut weights = weights;
        if castle && self.gold_room > 0 {
            let most = (self.gold_room * 100 / count.max(1) + 2).min(100) as u8;
            let over = weights[2].saturating_sub(most);
            weights[2] -= over;
            // Food makes Villagers, light riders and pikes; wood makes the fields for it.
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
        let most = 225 + 35 * towns.len().saturating_sub(5);
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && !bare && count < most;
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
        if castle && roaming.is_empty() && !queued && !saving && !bare && count >= 60 {
            let cost = turn.unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 80
                    && soldiers >= 40
                    && self.home_hit + 60 * turn.hz < turn.now
                {
                    // One Steward leads a hundred Villagers at most: the whole price is put
                    // aside, a part of it would never grow into the rest.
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
        let blades: Vec<TileCoord> = turn
            .world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military())
            .map(Unit::tile)
            .take(80)
            .collect();
        let raiders = blades.iter().filter(|b| near(**b, home, 16)).count();
        let guards = turn
            .world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && near(u.tile(), home, 24))
            .count();
        let hit = self.home_hit > 0 && turn.now < self.home_hit + 6 * turn.hz;
        // Villagers at far camps run for the Town Center when blades come close.
        if !self.belled && self.due("flee", turn.now, 2 * turn.hz) {
            if blades.len() > 1 {
                let mut room = 15usize.saturating_sub(town.garrison().len());
                for v in turn.world.my_units(Some(U::Villager)) {
                    if room == 0 {
                        break;
                    }
                    if near(v.tile(), town.center(), 24)
                        && blades.iter().any(|b| near(*b, v.tile(), 5))
                    {
                        room -= 1;
                        let order = Order::Garrison { unit: v.id(), building: town.id() };
                        self.send(turn, order, Ask::Other("flee"));
                    }
                }
            }
            if raiders == 0
                && town.garrison().iter().any(|g| g.kind == U::Villager)
                && self.due("work", turn.now, 4 * turn.hz)
            {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            }
        }
        if !self.belled {
            if hit && raiders >= 2 && guards < raiders && self.due("bell", turn.now, 6 * turn.hz) {
                self.belled = true;
                let order = Order::TownBell { building: town.id() };
                self.send(turn, order, Ask::Other("bell"));
            }
        } else if (raiders < 2 || guards > raiders + 2) && self.due("work", turn.now, 4 * turn.hz) {
            if town.garrison().iter().any(|g| g.kind == U::Villager) {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            } else {
                self.belled = false;
            }
        }
    }

    /// The way out of a town without trees: no wood for the camp that would bring wood. Ninety
    /// Villagers stood half an hour beside 6 wood, 340 gold and 670 stone and were eaten. The
    /// Market sells the planks for the next camp before any soldier gets the gold.
    fn planks(&mut self, turn: &mut Turn<'_>, eco: &Economy, count: usize, buildings: &[Building]) {
        let s = eco.stockpile();
        if s.wood >= 130 || eco.state.recent_deliveries[1] as usize >= count {
            return;
        }
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let building = market.id();
        let prices = eco.market_prices();
        // The Market takes about a third more than the quote.
        let plank = u32::from(prices.wood) * 4 / 3 + 5;
        // With a forest in sight the camp is worth all we have; without one, soldiers eat too.
        let need = if self.grove.is_some() { plank } else { plank * 2 };
        if s.gold >= need {
            if self.due("planks", turn.now, turn.hz) {
                let order = Order::MarketBuy { building, resource: TradeResource::Wood };
                self.send(turn, order, Ask::Other("planks"));
            }
            turn.bank.gold = turn.bank.gold.saturating_sub(plank);
            return;
        }
        if s.stone >= 100 && prices.stone > 20 {
            if self.due("planks", turn.now, turn.hz) {
                let order = Order::MarketSell { building, resource: TradeResource::Stone };
                self.send(turn, order, Ask::Other("planks"));
            }
            turn.bank.stone = turn.bank.stone.saturating_sub(100);
        }
        // Soldiers wait until the camp's planks are paid, but not with raiders among our people.
        if self.grove.is_some() && !self.start.under_threat(turn.now, turn.hz) {
            turn.bank.gold = 0;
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
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let building = market.id();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let hungry = s.food < if saving { 850 } else { 200 };
        let spare = if farmless { 130 } else { 380 };
        let keep = if castle || forting { 800 } else if towns < 3 { 200 } else { 100 };
        let buy = |resource| Some(Order::MarketBuy { building, resource });
        let sell = |resource| Some(Order::MarketSell { building, resource });
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        // The Market takes about a third more than the quote.
        let plank = u32::from(prices.wood) * 4 / 3 + 5;
        let reserve = if saving { 200 } else { 60 };
        let order = if debt && s.gold >= plank + reserve {
            buy(TradeResource::Wood)
        } else if debt && s.gold < 400 && s.food > if saving { 900 } else { 450 } {
            sell(TradeResource::Food)
        } else if s.stone >= keep + 100 && prices.stone > 40 {
            sell(TradeResource::Stone)
        } else if s.wood > 900 && prices.wood > 30 {
            sell(TradeResource::Wood)
        } else if !saving
            && prices.food > 30
            && ((s.food > 1800 && s.gold < 1200) || (castle && s.food > 900 && s.gold < 250))
        {
            sell(TradeResource::Food)
        } else if s.wood < 120
            && (s.gold > 900 || s.gold > 350 && eco.state.recent_deliveries[1] < 60)
            && u32::from(prices.wood) * 3 < s.gold
        {
            // Gold never runs out: a high price is better than Ranges that stand still.
            buy(TradeResource::Wood)
        } else if (s.gold > spare && hungry && u32::from(prices.food) * 2 < s.gold)
            || (s.gold > 1200 && s.food < 700)
        {
            buy(TradeResource::Food)
        } else if castle
            && towns < 3
            && s.stone < 100
            && (s.gold > 500 || (towns < 2 && s.gold > 250))
            && prices.stone < 250
        {
            buy(TradeResource::Stone)
        } else if forting && s.stone < 650 && s.gold > 600 && prices.stone < 260 {
            buy(TradeResource::Stone)
        } else if s.gold > 600 && s.wood < 150 && prices.wood < 200 {
            buy(TradeResource::Wood)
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
        // A people without fields eats from the Market.
        if farmless && castle && s.food < 600 {
            let price = u32::from(prices.food) * 4 / 3 + 5;
            for _ in 0..(s.gold.saturating_sub(120) / price).min(4) {
                let order = Order::MarketBuy { building, resource: TradeResource::Food };
                self.send(turn, order, Ask::Other("trade"));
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
        let pick = |building: B, line: U| {
            let options = match world.civilisation() {
                Some(c) => c.training_options(building, eco.age(), &known),
                None => rules::training_options(building, eco.age(), &known),
            };
            let found = options.iter().find(|k| rules::unit_profile(**k).line == line);
            // Some civilisations break walls with something else than rams.
            let other = || {
                options.iter().find(|k| {
                    let p = rules::unit_profile(**k);
                    line == U::BatteringRam && building == B::SiegeWorkshop && p.range <= 2
                })
            };
            found.or_else(other).copied()
        };
        // The people's own horse archers and other fine soldiers come from the Castle.
        let noble = world.civilisation().and_then(|c| {
            c.training_options(B::Castle, eco.age(), &known).into_iter().find(|k| {
                c.is_castle_unit(*k)
                    && c.unit_profile(*k).is_some_and(|p| p.armed && !p.siege && !p.naval)
            })
        });
        let army = world.my_units(None);
        let mut lines: BTreeMap<u16, usize> = BTreeMap::new();
        for u in army.iter().filter(|u| u.is_military()) {
            *lines.entry(self.profile(u.kind()).line as u16).or_insert(0) += 1;
        }
        let of_line = |line: U| lines.get(&(line as u16)).copied().unwrap_or(0);
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let (foe_riders, foe_bows, foe_blades) = self.foes_seen();
        // Horse archers shoot down whoever walks with a blade; Skirmishers and massed bows shoot
        // down horse archers, and lancers and light riders ride those over.
        let bowed = foe_bows >= 8 && foe_bows > foe_riders + foe_blades;
        let lanced = foe_riders >= 6 && foe_riders > foe_bows;
        let spears = of_line(U::Spearman);
        let swords = of_line(U::Militia);
        let skirms = of_line(U::Skirmisher);
        let light = of_line(U::Scout);
        let mut rams = 0;
        for u in &army {
            rams += usize::from(self.profile(u.kind()).siege);
        }
        let horse = if castle { pick(B::ArcheryRange, U::CavalryArcher) } else { None };
        let knight = if lance { pick(B::Stable, U::Knight) } else { None };
        // Before the first upgrade he is a Scout, whom no army counts.
        let hussar = pick(B::Stable, U::Scout).filter(|k| *k != U::Scout && castle);
        // Our own riders answer riders too: fewer spears then.
        // Pikes cost no gold, and a third of the army is enough of them.
        let spears_wanted = if lanced && castle {
            foe_riders.min(soldiers / 3 + 6)
        } else if (lance || horse.is_some()) && castle {
            foe_riders / 3
        } else {
            foe_riders + 2
        }
        .min(60);
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete()).collect();
        makers.sort_by_key(|b| {
            let rank = match b.kind() {
                B::Barracks if foe_riders >= 2 && spears < spears_wanted => 0,
                B::SiegeWorkshop => 0,
                B::ArcheryRange if horse.is_some() && !(bowed && knight.is_some()) => 1,
                B::Stable => 2,
                B::ArcheryRange => 3,
                _ => 4,
            };
            (rank, b.state.production_queue.len(), b.id())
        });
        let limit = match eco.age() {
            Age::Dark => 4,
            Age::Feudal if raided || self.start.under_threat(turn.now, turn.hz) => 14 + count,
            Age::Feudal => 12 + count / 2,
            // No ceiling beside full stores.
            _ if turn.bank.food > 1500 && turn.bank.wood > 1200 => 1000,
            _ => (20 + count * 5 / 2).min(700),
        };
        // Food and wood without gold: pikes behind the Skirmishers, a mass that costs no gold.
        let pikes = castle
            && turn.bank.gold < 90
            && turn.bank.food > 700
            && turn.bank.wood > 500
            && spears * 4 < soldiers;
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        let rams_wanted = if soldiers >= 80 {
            10
        } else if soldiers >= 50 {
            7
        } else {
            4
        };
        let mut held = false;
        for b in makers {
            let queue = b.state.production_queue.len();
            let deep = match b.kind() {
                B::Stable if turn.bank.food > 1500 => 4,
                _ if turn.bank.gold > 1500 && turn.bank.wood > 600 => 4,
                _ => 2,
            };
            let kind = match b.kind() {
                B::SiegeWorkshop if rams < rams_wanted && queue == 0 && soldiers >= 12 => {
                    pick(B::SiegeWorkshop, U::BatteringRam)
                }
                _ if queue >= deep => None,
                B::Castle if !crowded && turn.bank.gold > 200 => noble,
                B::Stable if !crowded => {
                    // Gold is for the bows first. Lancers while it lies about, and light riders,
                    // who cost food alone, as long as there is a bow behind every second one.
                    let spare = if bowed { 74 } else if horse.is_some() { 300 } else { 110 };
                    let most = if lanced { soldiers / 4 + 4 } else { soldiers * 3 / 5 + 4 };
                    if turn.bank.gold > spare
                        && knight.is_some_and(|k| turn.has(turn.unit_cost(k)))
                    {
                        knight
                    } else if turn.bank.food > 220 && (light < most || turn.bank.food > 900) {
                        hussar
                    } else {
                        None
                    }
                }
                B::ArcheryRange if !crowded || (raided && soldiers < limit + 10) => {
                    let broke = turn.bank.gold < 45 && (skirms * 3 < soldiers || soldiers < 12);
                    // Under an enemy's bows at home, Skirmishers are the cheap answer.
                    let part = if self.start.under_threat(turn.now, turn.hz) && foe_bows > foe_riders
                    {
                        2
                    } else if (lance || horse.is_some()) && castle {
                        8
                    } else {
                        3
                    };
                    if (skirms < foe_bows.min(soldiers / part + usize::from(part == 2) * 3)
                        || broke)
                        && turn.bank.food > 100
                        && turn.bank.wood > 60
                    {
                        pick(B::ArcheryRange, U::Skirmisher)
                    } else {
                        horse
                            .or_else(|| pick(B::ArcheryRange, U::Archer))
                            .or_else(|| pick(B::ArcheryRange, U::Skirmisher))
                    }
                }
                B::Barracks if eco.age() == Age::Dark => {
                    if raided && soldiers < 4 { pick(B::Barracks, U::Militia) } else { None }
                }
                B::Barracks if (queue == 0 && !crowded) || spears < spears_wanted => {
                    // The first gate needs no gold and no Range.
                    if (foe_riders > 0 && spears < spears_wanted) || pikes || soldiers < 2 {
                        pick(B::Barracks, U::Spearman)
                    } else if (raided && soldiers < 10)
                        || (turn.bank.wood < 25
                            && swords < 6
                            && turn.bank.gold > 300
                            && turn.bank.food > 200)
                        || (!lance
                            && horse.is_none()
                            && swords < soldiers / 6
                            && turn.bank.food > 400
                            && count >= 45)
                    {
                        pick(B::Barracks, U::Militia)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some(kind) = kind else { continue };
            // A second unit in the queue only when money lies about.
            let cost = match world.civilisation() {
                Some(c) => c.unit_cost(kind, &known),
                None => rules::unit_cost(kind),
            };
            if queue > 0
                && (turn.bank.gold < 250 && cost.gold > 0
                    || turn.bank.food < 200 && horse.is_none()
                    || turn.bank.food < 400 && cost.food > 0)
            {
                continue;
            }
            let main = if horse.is_some() && !(bowed && knight.is_some()) {
                B::ArcheryRange
            } else {
                B::Stable
            };
            if turn.pay(cost) {
                let order = Order::Train { building: b.id(), kind };
                self.send(turn, order, Ask::Other("soldier"));
            } else if b.kind() == B::SiegeWorkshop || (b.kind() == main && !held && castle) {
                // The gold of the next horse archer is not for anybody else.
                held = b.kind() == main;
                turn.save(cost);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn study(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        count: usize,
        soldiers: usize,
        lance: bool,
        horse: bool,
    ) {
        if eco.age() == Age::Dark {
            return;
        }
        let table = rules::technologies();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        for (tech, villagers, army, whom) in STUDIES {
            let serves = match whom {
                For::All => true,
                For::Lance => lance,
                For::Steppe => horse,
                For::Horse => horse || lance,
                For::Foot => self.steppe != Some(true),
            };
            if count < villagers
                || soldiers < army
                || !serves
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
                .min_by_key(|b| b.state.production_queue.len())
            else {
                continue;
            };
            if place.state.production_queue.len() > 1 {
                continue;
            }
            let cost = turn.tech_cost(tech);
            if turn.pay(cost) {
                used.insert(place.id());
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
            } else if (tech == Tech::Bloodlines && eco.age() != Age::Feudal)
                || matches!(tech, Tech::HeavyCavalryArcher | Tech::BodkinArrow)
                || (tech == Tech::Cavalier && !horse)
                || (!lance && !horse && matches!(tech, Tech::Crossbowman | Tech::Arbalester))
            {
                turn.save(cost);
            }
        }
    }

    fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }

    /// Without wood there are no Archers, no farms and no camps to get wood with. When little of
    /// it comes in, the next Lumber Camp is paid first, at a real forest away from the enemy.
    #[allow(clippy::too_many_arguments)]
    fn wood_line(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let income = eco.state.recent_deliveries[1] as usize;
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
        // One foundation nobody reaches must not forbid all other camps.
        let open = camps.iter().filter(|b| !b.complete()).count();
        // The next camp is paid from the last trees of the old forest: once they are gone there is
        // no plank for a camp, nor for the Market that would sell planks.
        let ending = self.start.wood < 900;
        if count < 13
            || camps.is_empty()
            || open > count / 45
            || (income >= count * 3 && !ending)
            || eco.stockpile().wood > 400
        {
            return;
        }
        if self.due("grove", turn.now, 4 * turn.hz) {
            let dry = self.woodless || ending;
            let reach = if dry { 64 } else { 48 };
            self.grove = self.next_grove(turn, home, count, &camps, buildings, reach);
            // The last tree near home is gone: others cut forests a hundred tiles away.
            if self.grove.is_none() && dry && self.due("far grove", turn.now, 20 * turn.hz) {
                self.grove = self.next_grove(turn, home, count, &camps, buildings, 120);
            }
        }
        if let Some(at) = self.grove
            && self.build(turn, B::LumberCamp, at, 5, 4, villagers, busy)
        {
            self.grove = None;
        }
    }

    /// The best forest without a camp, seen from ANY of our towns: the woods round the first one
    /// are gone by minute 25 (after Harvest Ledger, r2_024).
    fn next_grove(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        camps: &[&Building],
        buildings: &[Building],
        reach: i32,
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
        let dry = reach > 48;
        let seats = if reach > 100 { 1 } else { 6 };
        let mut trees: BTreeMap<u64, (TileCoord, u32)> = BTreeMap::new();
        for town in towns.iter().take(seats) {
            for t in world.resources_in(Some(ResourceKind::Wood), around(*town, reach)) {
                trees.insert(t.id, (t.tile, u32::from(t.remaining)));
            }
        }
        let mut cells: BTreeMap<(i32, i32), (usize, u32, TileCoord, i64)> = BTreeMap::new();
        let mut stands = vec![0_u32; camps.len()];
        for (tile, left) in trees.values() {
            for (n, camp) in camps.iter().enumerate() {
                if near(camp.center(), *tile, 7) {
                    stands[n] += *left;
                }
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
        // A camp that still has its forest needs hands, not a neighbour. Six trees nearly felled
        // are no forest: what counts is the wood left in them.
        let rich = stands.iter().filter(|left| **left >= 500).count();
        let thin = self.start.wood < 2600 && camps.len() < 2 && count >= 18;
        if (rich * 14 > count.min(130) || (rich * 9 > count && !self.woodless)) && !thin {
            return None;
        }
        let (few, apart, shy) = if dry { (2, 6, 20) } else { (6, 9, 24) };
        let mut spots: Vec<(i64, TileCoord)> = cells
            .into_values()
            .filter(|(size, left, at, _)| {
                // Ten camps at stands of two trees cost more planks than they brought.
                *size >= few
                    && *left >= 400
                    && !camps.iter().any(|c| near(c.center(), *at, apart))
                    && !self.known.values().any(|k| near(k.center(), *at, shy))
            })
            // A big forest is worth a walk of some tiles more.
            .map(|(_, left, at, away)| (away - i64::from(left.min(3000)) / 12, at))
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(24).map(|(_, at)| at).find(|at| approach(turn, home, *at))
    }

    /// A gold tile never runs out, holds five miners and gives about 110 a minute: income grows
    /// with the number of fields we hold, not with miners. The next camp is paid before fields.
    #[allow(clippy::too_many_arguments)]
    fn gold_line(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let camps: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::MiningCamp).collect();
        if count < 40
            || eco.stockpile().gold > 900
            || (eco.state.recent_deliveries[2] as usize) > count * 6
            || camps.iter().filter(|b| !b.complete()).count() > count / 90
            || camps.len() >= (count / 13).clamp(2, 20)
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
            // From every town, and only what shoots or trains makes a field forbidden.
            let mut fields: BTreeMap<u64, TileCoord> = BTreeMap::new();
            for town in towns.iter().take(8) {
                for n in world.resources_in(Some(ResourceKind::Gold), around(*town, 60)) {
                    fields.insert(n.id, n.tile);
                }
            }
            self.lode = fields
                .into_iter()
                .filter(|(_, tile)| {
                    !camps.iter().any(|b| near(b.center(), *tile, 8))
                        && !self
                            .known
                            .values()
                            .any(|k| super::war::trains(k.kind) && near(k.center(), *tile, 24))
                        && !self.bad_sites.iter().any(|(t, _)| near(*t, *tile, 3))
                        && approach(turn, home, *tile)
                })
                .min_by_key(|(id, tile)| (far(*tile), *id))
                .map(|(_, tile)| tile);
        }
        if let Some(at) = self.lode {
            self.build(turn, B::MiningCamp, at, 4, 5, villagers, busy);
        }
    }

    /// Food near home that nobody planted: on land (berries, sheep, carcasses) and in the water.
    fn wild_food(&self, turn: &Turn<'_>, home: TileCoord) -> (u32, u32) {
        let world = turn.world;
        let (mut land, mut sea) = (0, 0);
        let reach = if self.starving { 36 } else { 28 };
        for n in world.resources_in(Some(ResourceKind::Food), around(home, reach)) {
            if world.known_water(n.tile) {
                sea += u32::from(n.remaining);
            } else if near(n.tile, home, 18)
                && (!world.land_known(home)
                    || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                        let beside = TileCoord::new(n.tile.x + d.0, n.tile.y + d.1);
                        world.land_reachable(home, beside)
                    }))
            {
                land += u32::from(n.remaining);
            }
        }
        for a in world.animals() {
            if near(a.position.tile_floor(), home, 14) && (a.kind == AnimalKind::Sheep || a.hp == 0)
            {
                land += u32::from(a.food_remaining);
            }
        }
        (land, sea)
    }

    /// How many farms the town should have: the hands that food needs, less those whom berries
    /// and animals still feed. The Steward starts too late, when the wood is already spent.
    fn farms_wanted(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        count: usize,
        age: Age,
        saving: bool,
    ) -> usize {
        // Some starts have only fish and berries behind water: no food comes in and none is left.
        // Fields are the only way out then, however few we are.
        if self.starving {
            return (count * 2 / 3).max(2);
        }
        if (count < 12 && !(self.lean && count >= 8)) || turn.bank.food > 5000 {
            return 0;
        }
        let (wild, _) = self.wild_food(turn, home);
        let fed = (wild / if self.lean { 350 } else { 90 }).min(14) as usize;
        let steppe = self.steppe == Some(true);
        let share = match age {
            Age::Dark => 50,
            Age::Feudal if turn.bank.food > 600 => 34,
            Age::Feudal if saving => 52,
            Age::Feudal => 46,
            _ if turn.bank.food > 2000 => 25,
            _ if steppe => 47,
            _ => 50,
        };
        (count * share / 100).saturating_sub(fed).max(if self.lean { 5 } else { 0 })
    }

    /// One more farm beside a Mill or Town Center; its builder farms it and the Steward keeps it.
    /// Without the wood for it, the wood is put aside.
    fn farms(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let open = buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        let mut drops: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .collect();
        if open >= 3 || !buildings.iter().any(|b| b.kind() == B::Mill && b.complete()) {
            return;
        }
        drops.sort_by_key(|d| (distance_squared(*d, home), *d));
        let plots: Vec<TileCoord> =
            buildings.iter().filter(|b| b.kind() == B::Farm).map(Building::center).collect();
        // Eight plots fit around a drop-off; the first one with room gets the next.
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
            // Rings of fields round every town, not only the first one.
            let ring =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let step = (turn.now / (6 * turn.hz)) as usize;
            let d = ring[step % ring.len()];
            let town =
                towns.get(step / ring.len() % towns.len().max(1)).copied().unwrap_or(home);
            let at = TileCoord::new(town.x + d.0, town.y + d.1);
            self.build(turn, B::Mill, at, 8, 1, villagers, busy);
        }
    }

    /// Soldiers are paid in gold; the Steward is slow to send anyone, so send them.
    fn miners(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        villagers: &[Unit],
        buildings: &[Building],
        count: usize,
        busy: &mut BTreeSet<EntityId>,
    ) {
        let s = eco.stockpile();
        let advancing = eco.age() == Age::Dark
            && buildings
                .iter()
                .any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        if (eco.age() == Age::Dark && !advancing) || !self.due("miners", turn.now, 5 * turn.hz) {
            return;
        }
        let on = |r| villagers.iter().filter(|v| v.state.gathering == Some(r)).count();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        // The Town Center trains nobody during the research: food can wait, Barracks cannot.
        // And a town whose wood has run dry is helped by hand, whatever the Steward does.
        let dry = s.wood < 100 && eco.state.recent_deliveries[1] < 40;
        // Counting miners is not enough: too many at full tiles stand in line. Count the gold.
        let mines = buildings.iter().filter(|b| b.kind() == B::MiningCamp).count();
        let thin = castle
            && s.gold < 500
            && (eco.state.recent_deliveries[2] as usize) < count * 5
            && mines < (count / 12).clamp(2, 10)
            && self.due("thin", turn.now, 20 * turn.hz);
        if thin {
            self.full_nodes = self.full_nodes.max(6);
        }
        // The Steward leaves busy miners where they are, however much gold lies about.
        let glut = s.gold > 1000 && s.wood < 200;
        let need = if glut && on(ResourceKind::Wood) * 5 < count * 2 {
            ResourceKind::Wood
        } else if thin && !dry {
            ResourceKind::Gold
        } else if (advancing || dry) && on(ResourceKind::Wood) * 5 < count * 2 {
            ResourceKind::Wood
        } else if (!castle || on(ResourceKind::Gold) < self.gold_room.max(5))
            && ((castle && s.gold < 700 && on(ResourceKind::Gold) * 10 < count * 3)
                || (s.gold < 300 && on(ResourceKind::Gold) * 5 < count))
        {
            ResourceKind::Gold
        } else if s.wood < 120 && on(ResourceKind::Wood) * 4 < count {
            ResourceKind::Wood
        } else {
            return;
        };
        let Some(home) = self.home else { return };
        let drop = if need == ResourceKind::Gold { B::MiningCamp } else { B::LumberCamp };
        let camps: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == drop && b.complete())
            .map(Building::center)
            .collect();
        let from: Vec<TileCoord> = if camps.is_empty() { vec![home] } else { camps };
        // Five miners fill a gold tile and two a tree: look for one with room, beside any camp.
        let room = if need == ResourceKind::Gold { 5 } else { 2 };
        let busy_at = |tile: TileCoord| {
            villagers
                .iter()
                .filter(|v| v.state.gathering == Some(need) && near(v.tile(), tile, 2))
                .count()
        };
        // One must be able to stand beside it: most trees on hills and banks fail this.
        let world = turn.world;
        let open = |tile: TileCoord| {
            !world.land_known(home)
                || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                    let beside = TileCoord::new(tile.x + d.0, tile.y + d.1);
                    world.passable(beside) == Some(true) && world.land_reachable(home, beside)
                })
        };
        let mut best: Option<(i64, u64, TileCoord)> = None;
        // Gold far from its camp is half a day's walk: another camp instead.
        let walk = if need == ResourceKind::Gold && castle { 9 } else { 11 };
        let mut places: Vec<(TileCoord, i32)> =
            from.iter().take(12).map(|c| (*c, walk)).collect();
        if need == ResourceKind::Wood {
            // The Town Center takes wood as well: with the camps' forests gone, any tree will do.
            places.push((home, 30));
        }
        for (camp, reach) in &places {
            if best.is_some() && *reach > 11 {
                break;
            }
            let mut nodes = world.resources_in(Some(need), around(*camp, *reach));
            nodes.retain(|n| !self.bad_nodes.contains_key(&n.id));
            nodes.sort_by_key(|n| (distance_squared(n.tile, *camp), n.id));
            for n in nodes.iter().take(40) {
                if busy_at(n.tile) < room && open(n.tile) {
                    let key = (distance_squared(n.tile, *camp), n.id, n.tile);
                    if best.is_none_or(|b| (key.0, key.1) < (b.0, b.1)) {
                        best = Some(key);
                    }
                    break;
                }
            }
        }
        // The server knows better than our count which tiles are full.
        if need == ResourceKind::Gold && self.full_nodes >= 6 {
            best = None;
        }
        let Some((_, node_id, node_tile)) = best else {
            // Every gold tile we hold is full: a camp at the next one. Gold never runs out.
            if need == ResourceKind::Gold && buildings.iter().all(|b| b.kind() != drop || b.complete())
            {
                let next = world
                    .resources_in(Some(need), around(home, 70))
                    .into_iter()
                    .filter(|n| {
                        !buildings.iter().any(|b| b.kind() == drop && near(b.center(), n.tile, 7))
                            && !self.known.values().any(|k| near(k.center(), n.tile, 26))
                            && (!world.land_known(home)
                                || world.land_reachable(home, toward(n.tile, home, 2)))
                    })
                    .min_by_key(|n| (distance_squared(n.tile, home), n.id));
                let placed = next
                    .is_some_and(|gold| self.build(turn, drop, gold.tile, 5, 4, villagers, busy));
                if placed || next.is_none() {
                    self.full_nodes = 0;
                }
            }
            return;
        };
        let mut hands: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && v.state.gathering != Some(need)
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && v.state.carried.is_none_or(|c| c.amount < 6)
                    && (v.idle()
                        || glut && v.state.gathering == Some(ResourceKind::Gold)
                        || v.state.gathering == Some(ResourceKind::Food)
                            && (s.food > if castle { 500 } else { 400 } || advancing)
                        || v.state.gathering == Some(ResourceKind::Wood) && s.wood > 250)
            })
            .collect();
        hands.sort_by_key(|v| {
            // A field without its farmer is wasted wood, as long as food is needed at all.
            let farmer = v.state.task == UnitTask::Farming && s.food < 2500;
            (!v.idle(), farmer, distance_squared(v.tile(), node_tile), v.id())
        });
        if need == ResourceKind::Wood {
            // The next pair gets another tree, also while this one is still on the way.
            self.bad_nodes.insert(node_id, turn.now + 40 * turn.hz);
        }
        for v in hands.into_iter().take(room.min(4)) {
            busy.insert(v.id());
            let order = Order::Gather { unit: v.id(), resource: node_id };
            self.send(turn, order, Ask::Node(node_id));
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
        // Fish traps are the business of boats.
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
            B::LumberCamp | B::MiningCamp => [(radius, 0), (radius + 4, 0), (radius + 8, 0)],
            B::Farm if self.starving => [(radius, 0), (radius + 4, 0), (radius + 10, 0)],
            B::Farm => [(radius, 0), (radius + 1, 0), (radius + 3, 0)],
            B::Dock => [(radius, 0), (radius + 8, 0), (radius + 16, 0)],
            _ => [(radius, 1), (radius + 12, 0), (60, 0)],
        };
        let walker = villagers
            .iter()
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?
            .tile();
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        for (reach, space) in layers {
            for _ in 0..3 {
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
        // Our sheep wherever they are: walked home, they are eaten under the Town Center's arrows.
        if dark && self.due("herd", turn.now, 8 * turn.hz) {
            let me = world.me();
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
        if dark && self.due("sheep", turn.now, 2 * turn.hz) {
            let me = world.me();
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
            let shepherds = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
            let wanted = if villagers.len() < 5 { 3 } else { 6 }.min(herd.len() * 5);
            if shepherds < wanted {
                let mut free: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| {
                        v.state.hunt_target.is_none()
                            && !busy.contains(&v.id())
                            && v.state.carried.is_none_or(|c| c.amount < 3)
                            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                            && v.state.gathering != Some(ResourceKind::Wood)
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
        self.big_game(turn, home, villagers, busy);
        // The Steward gives idle Villagers work within seconds; the rest gather.
        if !self.due("idle", turn.now, 10 * turn.hz) {
            return;
        }
        // A manual order takes a Villager away from the Steward for good: with a Steward seated,
        // only those who stay idle far longer than he needs get one.
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let now = turn.now;
        for v in villagers {
            if v.idle() {
                self.idle_since.entry(v.id()).or_insert(now);
            } else {
                self.idle_since.remove(&v.id());
            }
        }
        let patience = if seated { 30 * turn.hz } else { 0 };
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
                0 => ResourceKind::Food,
                2 if turn.bank.gold < 600 => ResourceKind::Gold,
                _ => ResourceKind::Wood,
            };
            let from = v.tile();
            let node = [kind, ResourceKind::Wood].into_iter().find_map(|kind| {
                let mut nodes = world.resources_in(Some(kind), around(from, 30));
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes
                    .into_iter()
                    .filter(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile))
                    .nth(at / 2)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// One wolf eats ten Villagers one by one, and hunters whose deer is gone go for a boar
    /// alone. Whoever is near stands together at once: a boar killed like that is food as well.
    fn beasts(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if turn.world.seconds() > 2400 || !self.due("beasts", turn.now, turn.hz) {
            return;
        }
        for a in turn.world.animals() {
            let at = a.position.tile_floor();
            let wolf = a.kind == AnimalKind::Wolf;
            let angry = a.kind == AnimalKind::Boar && a.target.is_some();
            if a.hp == 0
                || !(wolf || angry)
                || self.bad_target(a.id)
                || !near(at, home, 30)
                || (wolf && !villagers.iter().any(|v| near(v.tile(), at, 8)))
            {
                continue;
            }
            let on_it = |v: &Unit| {
                v.state.attack_target == Some(a.id) || v.state.hunt_target == Some(a.id)
            };
            let already = villagers.iter().filter(|v| on_it(v)).count();
            let wanted = if wolf { 6 } else { 8 };
            let mut party: Vec<&Unit> = villagers
                .iter()
                .filter(|v| !on_it(v) && !busy.contains(&v.id()) && near(v.tile(), at, 15))
                .collect();
            party.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            party.truncate(wanted - already.min(wanted));
            if party.is_empty() || party.len() + already < 3 {
                continue;
            }
            let units: Vec<EntityId> = party.iter().map(|v| v.id()).collect();
            busy.extend(units.iter().copied());
            let order = if wolf {
                Order::AttackSelection { units, target: a.id }
            } else {
                Order::Hunt { units, animal: a.id }
            };
            self.send(turn, order, Ask::Animal(a.id));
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
        if villagers.len() < if self.lean { 6 } else { 9 }
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 5 * turn.hz)
        {
            return;
        }
        let game: Vec<_> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && !self.bad_target(a.id)
                    && near(a.position.tile_floor(), home, if self.lean { 28 } else { 18 })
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
        let size = if fierce { 8 } else if self.lean { 3 } else { 4 };
        if fierce && villagers.len() < 13 {
            return;
        }
        let mut party: Vec<(f64, &Unit)> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 7)
                    && !matches!(
                        v.state.task,
                        UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                    )
                    && near(v.tile(), home, 24)
            })
            .map(|v| (super::gap(v.tile(), at), v))
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id().cmp(&b.1.id())));
        // Those whose ways are the most alike.
        let Some(best) = party
            .windows(size)
            .min_by(|a, b| (a[size - 1].0 - a[0].0).total_cmp(&(b[size - 1].0 - b[0].0)))
        else {
            return;
        };
        if fierce && best[size - 1].0 - best[0].0 > 3.5 {
            return;
        }
        let chosen = if fierce { best } else { &party[..size] };
        let units: Vec<EntityId> = chosen.iter().map(|(_, v)| v.id()).collect();
        busy.extend(units.iter().copied());
        let order = Order::Hunt { units, animal: prey.id };
        self.send(turn, order, Ask::Animal(prey.id));
    }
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
                500
            } else if v.state.gathering == Some(ResourceKind::Wood) {
                60
            } else {
                140
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}
