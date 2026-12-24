//! The realm: Stewards, Town Centers, ages, buildings, farms, research, training, shelter, hunts.
//! Archers cost no food, so all food becomes Villagers and ages; wood for the next farm is put
//! aside before any soldier or Range is paid.
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 28;

/// Who needs a study: everybody, Knights, or swordsmen who stand in for rams.
#[derive(Clone, Copy, PartialEq)]
enum For {
    All,
    Lance,
    Sword,
}

/// Research in the order it is wanted: fewest Villagers, fewest soldiers, for whom.
const STUDIES: [(Tech, usize, usize, For); 41] = [
    (Tech::Fletching, 0, 4, For::All),
    (Tech::HorseCollar, 22, 0, For::All),
    (Tech::DoubleBitAxe, 20, 0, For::All),
    (Tech::Wheelbarrow, 34, 8, For::All),
    (Tech::Crossbowman, 0, 8, For::All),
    (Tech::GoldMining, 30, 0, For::All),
    (Tech::Bloodlines, 0, 14, For::Lance),
    (Tech::BodkinArrow, 0, 12, For::All),
    (Tech::BowSaw, 40, 6, For::All),
    (Tech::ScaleBardingArmor, 0, 20, For::Lance),
    (Tech::Forging, 0, 20, For::Lance),
    (Tech::HeavyPlow, 45, 10, For::All),
    (Tech::Husbandry, 0, 24, For::Lance),
    (Tech::IronCasting, 0, 28, For::Lance),
    (Tech::ChainBardingArmor, 0, 28, For::Lance),
    (Tech::PaddedArcherArmor, 25, 20, For::All),
    (Tech::Cavalier, 0, 14, For::Lance),
    (Tech::Arbalester, 0, 15, For::All),
    (Tech::HandCart, 60, 10, For::All),
    (Tech::GoldShaftMining, 50, 20, For::All),
    (Tech::LightCavalry, 80, 24, For::Lance),
    (Tech::CappedRam, 0, 20, For::All),
    (Tech::PlateBardingArmor, 0, 30, For::Lance),
    (Tech::BlastFurnace, 0, 30, For::Lance),
    (Tech::LeatherArcherArmor, 30, 26, For::All),
    (Tech::Bracer, 0, 25, For::All),
    (Tech::Hussar, 120, 60, For::Lance),
    (Tech::Paladin, 0, 40, For::Lance),
    (Tech::RingArcherArmor, 30, 40, For::All),
    (Tech::TwoManSaw, 80, 20, For::All),
    (Tech::CropRotation, 70, 20, For::All),
    (Tech::EliteSkirmisher, 40, 30, For::All),
    (Tech::SiegeRam, 60, 40, For::All),
    (Tech::Pikeman, 40, 30, For::All),
    (Tech::Halberdier, 70, 50, For::All),
    (Tech::Chemistry, 60, 50, For::All),
    (Tech::Ballistics, 50, 40, For::All),
    (Tech::ManAtArms, 50, 20, For::Sword),
    (Tech::LongSwordsman, 60, 30, For::Sword),
    (Tech::TwoHandedSwordsman, 80, 50, For::Sword),
    (Tech::Champion, 90, 60, For::Sword),
];

/// Up to this many Town Centers the Market buys the stone for the next.
const TOWNS_WITH_STONE: usize = 10;

/// Every Town Center feeds Villagers for itself, without an end.
fn crowd(towns: usize) -> usize {
    (170 + 35 * towns.saturating_sub(4)).min(420)
}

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
        let soldiers = world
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
        let stock = eco.stockpile();
        let raided = self.home_hit > 0 && turn.now < self.home_hit + 20 * turn.hz;
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let can = |kind: B| world.civilisation().is_none_or(|c| c.building_available(kind));
        let riders = *self.riders.get_or_insert_with(|| {
            can(B::Stable)
                && world.civilisation().is_none_or(|c| {
                    c.training_options(B::Stable, Age::Castle, &[]).contains(&U::Knight)
                })
        });
        // Bows until the town is rich: they eat only upkeep, so the food becomes Villagers. Then
        // the Knights, who are the only good use for the food that is left over.
        let lance = riders && castle && (count >= 60 || stock.food > 900);
        // A hungry army strikes at half speed and nobody new is trained: its bread is not for sale.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(200));
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();
        let [fed, logs, ore] = [0, 1, 2].map(|i| eco.state.recent_deliveries[i] as usize);
        let clock = world.seconds();
        self.starving = clock > 170 && stock.food < 120 && fed < 8 + count;
        self.lean = clock > 150 && stock.food < 150 && fed < count * 14;
        // Farms, Houses and reseeds eat each plank, and the 100 for a camp never come together.
        self.woodless = count >= 14
            && clock > 480
            && stock.wood < 130
            && logs * 2 < count * 3;

        let ageing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        self.survey(turn, home, count, ageing);
        self.shelter(turn, home, &buildings);
        self.refuge(turn, home, &villagers, &buildings, &mut busy);
        self.beasts(turn, home, &villagers, &mut busy);
        if !dark {
            self.towers(turn, home, stock.stone, &villagers, &buildings, &mut busy);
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
                Some((Tech::CastleAge, if count >= 40 { 3.5 } else { 2.2 }))
            }
            Age::Castle if count >= 75 && soldiers >= 30 => Some((Tech::ImperialAge, 3.5)),
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some_and(|(tech, reach)| {
            let price = turn.tech_cost(tech);
            self.start.save_for(price, eco, reach, turn.now, turn.hz)
        });
        // A rich town with a small army is a gift to its neighbours.
        let bare = castle && count >= 60 && soldiers * 5 < count * 2 && soldiers < 140;

        if self.due("slots", turn.now, 10 * turn.hz) {
            let camps: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.complete() && matches!(b.kind(), B::MiningCamp | B::TownCenter))
                .map(Building::center)
                .collect();
            self.gold_room = 5 * world
                .resources_in(Some(ResourceKind::Gold), around(home, 90))
                .iter()
                .filter(|n| camps.iter().any(|c| near(*c, n.tile, 9)))
                .count();
        }
        self.stewards(turn, eco, &buildings, saving, count, soldiers, lance, bare);
        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
        }

        // --- Villagers without a pause: by hand until the Stewards take over in the Castle Age.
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
            if let Some((tech, _)) = next_age
                && !aged
            {
                aged = true;
                let cost = turn.tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    eprintln!(
                        "{}s {tech:?} with {count} Villagers, {soldiers} soldiers",
                        world.seconds()
                    );
                    let order = Order::Research { building: town.id(), tech };
                    self.send(turn, order, Ask::Study(tech));
                    continue;
                }
                // The wait for Feudal is just long enough to dress the Villagers.
                if dark
                    && queue == 0
                    && stock.food < 400
                    && !eco.has_researched(Tech::Loom)
                    && !self.bad_techs.contains_key(&(Tech::Loom as u8))
                    && turn.pay(turn.tech_cost(Tech::Loom))
                {
                    let order = Order::Research { building: town.id(), tech: Tech::Loom };
                    self.send(turn, order, Ask::Study(Tech::Loom));
                    turn.save(cost);
                    continue;
                }
                turn.save(cost);
                // While the price is far off a Villager pays for itself.
                if turn.bank.food < 50 || queue > 0 {
                    continue;
                }
            }
            if bare && at > 0 {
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
        // Gold lies about and there is no wood for fields, camps or Ranges: a Market turns the one
        // into the other, so its price is put aside before anything else is built.
        if !dark
            && stock.gold > 450
            && done(B::Barracks) > 0
            && total(B::Market) == 0
            && (eco.state.recent_deliveries[1] as usize) < count * 3
        {
            self.build(turn, B::Market, home, 26, 3, &villagers, &mut busy);
        }
        // A coast with little to eat on land: a Dock and boats feed the town, as nothing else can.
        let (land_food, sea_food) = self.wild_food(turn, home);
        let coast = sea_food > 300 && land_food < 700;
        if dark && coast && total(B::House) > 0 && total(B::Dock) == 0 {
            let fish = world
                .resources_in(Some(ResourceKind::Food), around(home, 28))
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
                if boats < 7 && dock.state.production_queue.is_empty() && sea_food > 0 {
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
        // Nothing eaten for a minute: whoever walks after food he never reaches cuts wood.
        if self.starving && fed == 0 && clock > 170 && self.due("rescue", turn.now, 30 * turn.hz) {
            let lost: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    v.state.task == UnitTask::Moving
                        && v.state.gathering == Some(ResourceKind::Food)
                        && v.state.hunt_target.is_none()
                })
                .collect();
            for v in lost {
                if let Some(tree) = world.nearest_resource(ResourceKind::Wood, v.tile()) {
                    busy.insert(v.id());
                    let order = Order::Gather { unit: v.id(), resource: tree.id };
                    self.send(turn, order, Ask::Node(tree.id));
                }
            }
        }
        if total(B::LumberCamp) == 0
            && let Some(tree) = world.nearest_resource(ResourceKind::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, tree.tile, 6, hands, &villagers, &mut busy);
        }
        self.wood_line(turn, eco, home, count, &villagers, &buildings, &mut busy);
        // A Mill whose foundation nobody reaches is none: the next stands beside the town.
        let again = done(B::Mill) == 0
            && self.starving
            && total(B::Mill) < 4
            && self.due("mill again", turn.now, 45 * turn.hz);
        if ((count >= 8 || (count >= 6 && stock.food < 60)) && total(B::Mill) == 0) || again {
            let at = world
                .resources_in(Some(ResourceKind::Food), around(home, 16))
                .into_iter()
                .filter(|n| !again && !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, &villagers, &mut busy);
        }
        // --- Fields up to the floor of this stage (Harvest Ledger).
        let farms = total(B::Farm);
        let ranges_now = total(B::ArcheryRange);
        self.farm_goal =
            if farmless { 0 } else { self.farms_wanted(turn, home, count, age, saving || ageing) };
        let floor = if dark {
            if self.lean { 5 } else { 3 }
        } else if total(B::Barracks) == 0 {
            2
        } else if ranges_now == 0 {
            4
        } else if total(B::Market) == 0 {
            6
        } else if !castle {
            if total(B::Blacksmith) == 0 { 8 } else { 14 }
        } else {
            (14 + 8 * towns.saturating_sub(1)).min(10 + 6 * (ranges_now + total(B::Stable)))
        };
        let sowing = farms < self.farm_goal.min(floor);
        if sowing {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }

        // --- The one thing the town owes itself.
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        let feudal = !dark || studying(Tech::FeudalAge) || stranded;
        let gold = world.nearest_resource(ResourceKind::Gold, home).filter(|g| near(g.tile, home, 45));
        let barter = farmless || self.start.wood < 1500 || (stock.gold > 500 && logs < count * 3);
        let town_goal = match count {
            0..=27 => 1,
            28..=44 => 2,
            45..=74 => 3,
            75..=129 => 4,
            _ => 5,
        };
        let price = turn.building_cost(B::TownCenter);
        let settle = castle
            && towns > 0
            && towns < town_goal
            && towns == done(B::TownCenter)
            && soldiers >= if towns >= 3 { count / 5 } else { 5 }
            && !raided;
        let schools = ranges_now + total(B::Stable);
        let short = castle && schools < (count / 16).min(9);
        let settled = towns >= town_goal.min(3);
        let foe_riders = self.riders_seen();
        let open = |kind: B| {
            can(kind) && self.no_site.get(&kind).is_none_or(|until| *until <= turn.now)
        };
        let ladder: Vec<(B, bool)> = [
            (B::Market, !dark && barter && total(B::Market) == 0 && done(B::Mill) > 0),
            (B::Barracks, feudal && total(B::Barracks) == 0),
            (B::MiningCamp, feudal && total(B::MiningCamp) == 0 && gold.is_some()),
            (B::ArcheryRange, !dark && done(B::Barracks) > 0 && ranges_now == 0),
            (B::Market, !dark && total(B::Market) == 0 && done(B::Mill) > 0),
            (B::Barracks, castle && foe_riders >= 10 && total(B::Barracks) < 2 + foe_riders / 20),
            (B::Stable, settled && short && lance && total(B::Stable) == 0),
            (B::SiegeWorkshop, settled && castle && count >= 60 && total(B::SiegeWorkshop) == 0),
            (B::ArcheryRange, settled && short && ranges_now < 3),
            (B::University, castle && !lance && count >= 80 && total(B::University) == 0),
            (B::TownCenter, settle && stock.stone >= price.stone),
            (B::Stable, short && lance),
            (B::ArcheryRange, short && !lance),
            (B::Blacksmith, !dark && total(B::Blacksmith) == 0 && ranges_now > 0),
            (B::ArcheryRange, !dark && done(B::Barracks) > 0 && ranges_now == 1),
        ]
        .into_iter()
        .map(|(kind, missing)| (kind, missing && open(kind)))
        .collect();
        // An army bigger than ours was seen: soldiers before everything that can wait.
        let alarm = world
            .visible_enemies()
            .iter()
            .filter(|e| super::dangerous(world, e) && near(e.tile(), home, 36))
            .take(24)
            .count();
        let threat = self.foe_strength(None) > 0.9 * soldiers as f64 && soldiers < 40;
        let defend = !dark && (raided || soldiers < alarm.min(20));
        if defend {
            self.train(turn, eco, &buildings, soldiers, count, true, lance);
        }
        if !dark && !defend && soldiers < 4 && done(B::Barracks) > 0 {
            self.train(turn, eco, &buildings, soldiers, count, raided, lance);
        }
        if sowing && stock.wood < 60 {
            self.start.owed = None;
        } else if let Some(kind) = self.start.owe(&ladder, turn.now, turn.hz) {
            let (at, reach, hands) = match kind {
                B::MiningCamp => (gold.map_or(home, |g| g.tile), 5, 3),
                B::TownCenter => (self.homestead(turn, home, &buildings), 14, 7),
                B::Barracks => (home, 20, 3),
                _ => (home, 24, 4),
            };
            self.build(turn, kind, at, reach, hands, &villagers, &mut busy);
        }
        // Houses wait while a more important building is owed its wood.
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let makers =
            done(B::ArcheryRange) + done(B::Stable) + done(B::Barracks) + done(B::TownCenter);
        let margin = 2 + 2 * makers as u32;
        if self.start.owed.is_none()
            && eco.free_population() + 5 * (open_house as u32) < margin
            && open_house < 4
        {
            let bases = &self.war.bases;
            let at = if castle && bases.len() > 1 {
                bases[(turn.now / turn.hz) as usize % bases.len()]
            } else {
                home
            };
            self.build(turn, B::House, at, 20, 1, &villagers, &mut busy);
        }
        if settle
            && stock.stone < price.stone
            && let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete())
        {
            let gold_cost = u32::from(eco.market_prices().stone) * 4 / 3 + 5;
            if turn.bank.gold >= gold_cost && self.due("stone", turn.now, turn.hz) {
                let order = Order::MarketBuy {
                    building: market.id(),
                    resource: TradeResource::Stone,
                };
                self.send(turn, order, Ask::Other("stone"));
            }
            turn.bank.gold = turn.bank.gold.saturating_sub(gold_cost);
        }
        let early_guard = !dark && !defend && (soldiers < 8 || threat || bare);
        if early_guard {
            self.train(turn, eco, &buildings, soldiers, count, raided, lance);
        }
        if soldiers >= 5 || count >= 24 {
            self.study(turn, eco, &buildings, count, soldiers, lance);
        }
        if castle {
            self.gold_line(turn, stock.gold, ore, home, count, &villagers, &buildings, &mut busy);
        }

        // --- Everything else: what, how many near home, how far, how many builders.
        let nearby = |kind: B| {
            buildings.iter().filter(|b| b.kind() == kind && near(b.center(), home, 48)).count()
        };
        let mut plans: Vec<(B, usize, i32, usize)> = Vec::new();
        if castle {
            let rich = stock.food > 1200
                && (stock.gold > 1200 && stock.wood > 400 || stock.wood > 2000);
            let extra = if rich { 5 } else { 0 };
            let fat = if stock.food > 900 { 3 } else { 0 };
            plans.push((B::ArcheryRange, 3, 30, 2));
            if soldiers >= 7 {
                plans.push((B::SiegeWorkshop, 1, 28, 4));
            }
            if lance {
                plans.push((B::Stable, 2, 30, 3));
            }
            let bows = if lance { (count / 18).clamp(3, 9) } else { (count / 11).clamp(3, 15) };
            plans.push((B::ArcheryRange, bows + extra, 34, 2));
            if lance {
                plans.push((B::Stable, (count / 14).clamp(2, 11) + fat, 34, 3));
            }
            if count >= 60 {
                plans.push((B::University, 1, 30, 3));
                plans.push((B::Barracks, if rich { 5 } else { 2 }, 30, 2));
            }
            if count >= 80 {
                plans.push((B::SiegeWorkshop, 2, 30, 3));
                plans.push((B::Blacksmith, 2, 30, 2));
            }
            self.forts(turn, home, count, stock.food.min(stock.gold) > 1500, &villagers, &buildings, &mut busy);
            self.develop(turn, home, lance, &villagers, &buildings, &mut busy);
        } else if !dark && count >= 36 && stock.wood >= 260 {
            plans.push((B::ArcheryRange, 4, 24, 2));
        }
        for (kind, wanted, reach, hands) in plans {
            let blocked = self.no_site.get(&kind).is_some_and(|until| *until > turn.now);
            if nearby(kind) >= wanted || !can(kind) || blocked {
                continue;
            }
            self.build(turn, kind, home, reach, hands, &villagers, &mut busy);
            break;
        }
        if !sowing && farms < self.farm_goal {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }

        let stones = castle && towns >= 3 && count >= 85 && total(B::Castle) < towns;
        self.trade(turn, eco, &buildings, saving, farmless, towns, stones);
        let hold = age == Age::Feudal && next_age.is_some() && !raided && stock.gold < 260;
        if !defend && !early_guard && !hold {
            self.train(turn, eco, &buildings, soldiers, count, raided, lance);
        }
        if stock.food < 400 && !farmless {
            self.reap(turn, &villagers, &buildings, &mut busy);
        }
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// Two schools of this kind have nothing to do: money is short, not room.
    pub fn rests(&self, buildings: &[Building], kind: B) -> bool {
        let idle = |b: &&Building| {
            b.kind() == kind && b.complete() && b.state.production_queue.is_empty()
        };
        buildings.iter().filter(idle).count() >= 2
    }

    /// A Castle over each town, on the enemy's side: it kills far more raiders than it costs,
    /// trains, and holds the realm in the game when everything else has burnt down.
    #[allow(clippy::too_many_arguments)]
    fn forts(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        count: usize,
        rich: bool,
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
            || castles.len() >= towns.len().max(1) + 2 * usize::from(rich)
            || castles.iter().any(|b| !b.complete())
            || !turn.has(turn.building_cost(B::Castle))
        {
            return;
        }
        let town = towns
            .iter()
            .find(|t| !castles.iter().any(|b| near(b.center(), **t, 18)))
            .copied()
            .unwrap_or(home);
        let foe = self
            .known
            .values()
            .map(super::Known::center)
            .min_by_key(|k| (distance_squared(*k, town), *k));
        let at = foe.map_or(town, |f| super::toward(town, f, 8));
        self.build(turn, B::Castle, at, 12, 8, villagers, busy);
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
            .resources_in(Some(ResourceKind::Gold), around(home, 48))
            .into_iter()
            .chain(world.resources_in(Some(ResourceKind::Wood), around(home, 32)))
            .filter(|n| {
                towns.iter().all(|t| !near(*t, n.tile, 18))
                    && !self.known.values().any(|k| near(k.center(), n.tile, 30))
                    && (!world.land_known(home)
                        || world.land_reachable(home, super::toward(n.tile, home, 2)))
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
        let fed = eco.state.recent_deliveries[0];
        let has = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let advancing = buildings
            .iter()
            .any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let mut weights: [u8; 4] = match age {
            _ if self.boxed && s.food > 300 => [5, 95, 0, 0],
            Age::Dark if advancing => [22, 60, 18, 0],
            Age::Dark if self.starving && fed == 0 => [5, 95, 0, 0],
            Age::Dark if saving => [72, 28, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            _ if debt && (s.food > 260 || fed > count as u64 * 6) => {
                [8, 82, if s.gold > 250 { 0 } else { 10 }, 0]
            }
            _ if farmless => [23, 36, 41, 0],
            _ if self.woodless && s.food > 150 => [14, 78, 8, 0],
            _ if s.wood < 150 && has(B::Farm) * 2 < self.farm_goal => {
                [26, 68, if s.gold > 600 { 0 } else { 6 }, 0]
            }
            _ if s.food < 200 && s.gold > 600 => [70, 28, 2, 0],
            Age::Feudal if s.food > 700 && s.wood < 300 => [28, 50, 22, 0],
            Age::Feudal if saving => [56, 24, 20, 0],
            Age::Feudal => [46, 34, 20, 0],
            _ if s.food > 4000 => [12, if s.wood > 2000 { 4 } else { 40 }, 46, 2],
            _ if s.wood > 900 => [50, 6, 42, 2],
            _ if s.gold > 1500 && s.food < 600 => [68, 24, 6, 2],
            _ if s.food > 1300 && s.gold < 500 => [26, 26, 46, 2],
            _ if lance => [46, 22, 30, 2],
            _ => [42, 27, 29, 2],
        };
        if castle && self.gold_room > 0 {
            let most = (self.gold_room * 100 / count.max(1) + 2).min(100) as u8;
            let over = weights[2].saturating_sub(most);
            weights[2] -= over;
            let wood = if s.wood > 700 { 0 } else { over / 3 };
            weights[1] += wood;
            weights[0] += over - wood;
        }
        let towns_len = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .count();
        if castle && count >= 80 && towns_len >= 3 && s.stone < 700 && has(B::Castle) < towns_len {
            let extra = weights[0].min(5);
            weights[0] -= extra;
            weights[3] += extra;
        }
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && !bare && count < 225;
                    if (report.weights != weights
                        || report.training != training
                        || report.cap != 100)
                        && self.due("steward", turn.now, 2 * turn.hz)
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

    #[allow(clippy::too_many_arguments)]
    fn trade(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
        farmless: bool,
        towns: usize,
        stones: bool,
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
        let hungry = s.food < if saving { 850 } else { 200 };
        let spare = if farmless { 130 } else { 380 };
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        // Stone is for Town Centers first and Castles after them.
        let keep = if stones { 700 } else { 200 };
        let settling = castle && towns < TOWNS_WITH_STONE && s.stone < 100;
        let order = if towns == 0 && s.stone < 100 {
            if s.wood > 400 && s.gold < 200 {
                Some(Order::MarketSell { building, resource: TradeResource::Wood })
            } else {
                Some(Order::MarketBuy { building, resource: TradeResource::Stone })
            }
        } else if s.stone >= keep + 100 && prices.stone > 40 {
            Some(Order::MarketSell { building, resource: TradeResource::Stone })
        } else if s.wood > 900 && prices.wood > 30 {
            Some(Order::MarketSell { building, resource: TradeResource::Wood })
        } else if !saving
            && prices.food > 30
            && ((s.food > 1800 && s.gold < 1200) || (castle && s.food > 900 && s.gold < 250))
        {
            Some(Order::MarketSell { building, resource: TradeResource::Food })
        } else if settling && s.gold > if towns < 3 { 400 } else { 900 } && prices.stone < 300 {
            Some(Order::MarketBuy { building, resource: TradeResource::Stone })
        } else if stones && s.stone < 660 && s.gold > 900 && prices.stone < 300 {
            // The stones of the next Castle.
            Some(Order::MarketBuy { building, resource: TradeResource::Stone })
        } else if s.wood < 120
            && (s.gold > 900 || s.gold > 350 && eco.state.recent_deliveries[1] < 60)
            && u32::from(prices.wood) * 3 < s.gold
        {
            // Gold never runs out: a high price is better than Ranges that stand still.
            Some(Order::MarketBuy { building, resource: TradeResource::Wood })
        } else if (s.gold > spare && hungry && u32::from(prices.food) * 2 < s.gold)
            || (s.gold > 2000 && s.food < 1200)
        {
            Some(Order::MarketBuy { building, resource: TradeResource::Food })
        } else if s.gold > 600 && s.wood < 150 && prices.wood < 200 {
            Some(Order::MarketBuy { building, resource: TradeResource::Wood })
        } else {
            None
        };
        let quiet = order.is_none();
        if let Some(order) = order {
            self.send(turn, order, Ask::Other("trade"));
        }
        // Mountains of food and wood beside no gold: any price is a good price.
        if castle && !saving && s.gold < 1500 {
            if s.food > 2600 {
                let order = Order::MarketSell { building, resource: TradeResource::Food };
                self.send(turn, order, Ask::Other("trade"));
            }
            if s.wood > 1800 && quiet {
                let order = Order::MarketSell { building, resource: TradeResource::Wood };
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
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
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
                    line == U::BatteringRam && p.siege && p.range == 0
                })
            };
            found.or_else(other).copied()
        };
        let army = world.my_units(None);
        let mut lines: BTreeMap<u16, usize> = BTreeMap::new();
        for u in army.iter().filter(|u| u.is_military()) {
            *lines.entry(self.profile(u.kind()).line as u16).or_insert(0) += 1;
        }
        let of_line = |line: U| lines.get(&(line as u16)).copied().unwrap_or(0);
        let foe_riders = self.riders_seen();
        let bowmen = self.bows_seen();
        let spears = of_line(U::Spearman);
        let swords = of_line(U::Militia);
        let skirms = of_line(U::Skirmisher);
        let mut rams = 0;
        for u in &army {
            rams += usize::from(self.profile(u.kind()).siege);
        }
        // Neither rams nor Knights: swords must hack the Town Centers down, or masses of bows
        // die under them.
        let hackers = castle
            && self.riders == Some(false)
            && count >= 45
            && pick(B::SiegeWorkshop, U::BatteringRam).is_none();
        let swords_wanted = if hackers { (soldiers / 3).max(12) } else { soldiers / 6 };
        // Our own Knights answer riders too: fewer spears then.
        let riders = if lance { foe_riders / 3 } else { foe_riders };
        // Who is trained next to the enemy fights five minutes earlier.
        let field = self.known.values().filter(|k| super::army::trains(k.kind));
        let field: Vec<TileCoord> = field.map(super::Known::center).collect();
        let mut makers: Vec<(usize, usize, i64, EntityId, &Building)> = buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(
                        b.kind(),
                        B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop
                    )
            })
            .map(|b| {
                let rank = match b.kind() {
                    // Spearmen before Archers while more riders were seen than we have spears.
                    B::Barracks if riders >= 2 && spears < riders + 2 => 0,
                    B::Barracks if hackers && swords < swords_wanted => 0,
                    B::SiegeWorkshop => 0,
                    B::Stable => 1,
                    B::ArcheryRange => 2,
                    _ => 3,
                };
                let road =
                    field.iter().map(|f| distance_squared(*f, b.center())).min().unwrap_or(0);
                (rank, b.state.production_queue.len(), road, b.id(), b)
            })
            .collect();
        makers.sort_by_key(|m| (m.0, m.1, m.2, m.3));
        // Whoever stops at a number dies beside full stores.
        let flush = turn.bank.food > 1500 && turn.bank.gold > 1000;
        let limit = match eco.age() {
            Age::Dark => 4,
            Age::Feudal => 12 + count * 2 / 3,
            _ if flush => 1400,
            _ => (20 + count * 5 / 2).min(700),
        };
        let deep = if flush { 5 } else { 2 };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        // Three rams for each host.
        let rams_wanted = if soldiers >= 50 { 7 + soldiers / 45 } else { 4 };
        let knight = if lance { pick(B::Stable, U::Knight) } else { None };
        // Fields give more than the gold mines: Light Cavalry is an army of food alone. A mere
        // Scout is no soldier.
        let light = if lance {
            let options = match world.civilisation() {
                Some(c) => c.training_options(B::Stable, eco.age(), &known),
                None => rules::training_options(B::Stable, eco.age(), &known),
            };
            options.iter().find(|k| matches!(**k, U::Hussar | U::LightCavalry)).copied()
        } else {
            None
        };
        let mut held = false;
        for (_, queue, _, _, b) in makers {
            let kind = match b.kind() {
                B::SiegeWorkshop if rams < rams_wanted && queue == 0 && soldiers >= 8 => {
                    pick(B::SiegeWorkshop, U::BatteringRam)
                }
                _ if queue >= deep => None,
                B::Stable if !crowded && turn.bank.food > 700 && turn.bank.gold < 160 => {
                    light.or(knight)
                }
                B::Stable if !crowded => knight,
                B::ArcheryRange if !crowded || (raided && soldiers < limit + 10) => {
                    let broke = turn.bank.gold < 45 && (skirms * 3 < soldiers || soldiers < 12);
                    // Skirmishers cost no gold and win against bows, whatever else we train.
                    if (skirms < bowmen.min(soldiers / if lance { 4 } else { 2 }) || broke)
                        && turn.bank.food > 100
                        && turn.bank.wood > 60
                    {
                        pick(B::ArcheryRange, U::Skirmisher)
                    } else {
                        pick(B::ArcheryRange, U::Archer)
                            .or_else(|| pick(B::ArcheryRange, U::Skirmisher))
                    }
                }
                B::Barracks if eco.age() == Age::Dark => {
                    if raided && soldiers < 4 { pick(B::Barracks, U::Militia) } else { None }
                }
                B::Barracks
                    if (queue == 0 && !crowded) || (riders >= 2 && spears < riders + 2) =>
                {
                    if riders > 0 && spears < (riders + 2).min(40) {
                        pick(B::Barracks, U::Spearman)
                    } else if (raided && soldiers < 10)
                        || (turn.bank.wood < 25 && turn.bank.gold > 300 && turn.bank.food > 200)
                    {
                        pick(B::Barracks, U::Militia)
                    } else if !lance
                        && swords < swords_wanted
                        && turn.bank.food > if hackers { 150 } else { 400 }
                        && count >= 45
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
            let cheap = Some(kind) == light;
            if queue > 0 && (turn.bank.food < 200 || (turn.bank.gold < 250 && !cheap)) {
                continue;
            }
            let cost = turn.unit_cost(kind);
            if turn.pay(cost) {
                let order = Order::Train { building: b.id(), kind };
                self.send(turn, order, Ask::Other("soldier"));
            } else if b.kind() == B::SiegeWorkshop || (b.kind() == B::Stable && !held) {
                // The gold of the next Knight is not for Archers.
                held = b.kind() == B::Stable;
                turn.save(cost);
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
        let table = rules::technologies();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        for (tech, villagers, army, whom) in STUDIES {
            if count < villagers
                || soldiers < army
                || (whom == For::Lance && !lance)
                || (whom == For::Sword && self.riders != Some(false))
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
            } else if matches!(tech, Tech::Bloodlines | Tech::Cavalier)
                || (!lance
                    && matches!(tech, Tech::Crossbowman | Tech::BodkinArrow | Tech::Arbalester))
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

    /// When little wood comes in, the next Lumber Camp is paid first, at a real forest away from
    /// the enemy, in every decision until it stands. Searches from every Town Center (r2_024).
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
        let open = camps.iter().filter(|b| !b.complete()).count();
        if count < 13
            || camps.is_empty()
            || open > count / 45
            || income >= count * 3
            || eco.stockpile().wood > 400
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
        let reach = if dry { 64 } else { 48 };
        let mut trees: BTreeMap<u64, (TileCoord, u32)> = BTreeMap::new();
        for town in towns.iter().take(6) {
            for t in world.resources_in(Some(ResourceKind::Wood), around(*town, reach)) {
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
            .filter(|(size, _, at, _)| {
                *size >= few
                    && !camps.iter().any(|c| near(c.center(), *at, apart))
                    && !self.known.values().any(|k| near(k.center(), *at, shy))
            })
            .map(|(_, left, at, away)| (away - i64::from(left.min(3000)) / 12, at))
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(24).map(|(_, at)| at).find(|at| approach(turn, home, *at))
    }

    /// Gold income grows with the fields we hold, not with miners.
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
            let towns: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.kind() == B::TownCenter && b.complete())
                .map(Building::center)
                .collect();
            let far = |tile: TileCoord| {
                towns.iter().map(|t| distance_squared(*t, tile)).min().unwrap_or(0)
            };
            self.lode = world
                .resources_in(Some(ResourceKind::Gold), around(home, 85))
                .into_iter()
                .filter(|n| {
                    !camps.iter().any(|b| near(b.center(), n.tile, 8))
                        && !self.known.values().any(|k| near(k.center(), n.tile, 22))
                        && approach(turn, home, n.tile)
                })
                .min_by_key(|n| (far(n.tile), n.id))
                .map(|n| n.tile);
        }
        if let Some(at) = self.lode {
            self.build(turn, B::MiningCamp, at, 4, 5, villagers, busy);
        }
    }

    /// A field without a farmer is 60 wood thrown away.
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
            .filter(|b| b.kind() == B::Farm && b.complete() && !self.bad_targets.contains_key(&b.id()))
            .map(|b| (b.id(), b.center()))
            .collect();
        let farmers: Vec<TileCoord> = villagers
            .iter()
            .filter(|v| {
                v.state.task == UnitTask::Farming
                    || (v.state.gathering == Some(ResourceKind::Food) && v.state.hunt_target.is_none())
            })
            .map(Unit::tile)
            .collect();
        let hewers = villagers.iter().filter(|v| v.state.gathering == Some(ResourceKind::Wood)).count();
        let mut spare = hewers.saturating_sub(villagers.len() / 4);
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
                        && (v.idle() || spare > 0 && v.state.gathering == Some(ResourceKind::Wood))
                        && v.state.carried.is_none_or(|c| c.amount <= 3)
                        && near(v.tile(), at, 30)
                })
                .min_by_key(|v| (!v.idle(), distance_squared(v.tile(), at), v.id()));
            let Some(v) = hand else { continue };
            spare = spare.saturating_sub(usize::from(!v.idle()));
            busy.insert(v.id());
            self.bad_targets.insert(farm, turn.now + 20 * turn.hz);
            self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Animal(farm));
        }
    }

    /// Take unloaded hands from a surplus crew to the nearest working drop-off with a free tile.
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
        let wood = jobs(ResourceKind::Wood);
        let gold = jobs(ResourceKind::Gold);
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
            (ResourceKind::Wood, timber - wood)
        } else if gold < ore {
            (ResourceKind::Gold, ore - gold)
        } else {
            return;
        };
        let (camp, room) =
            if kind == ResourceKind::Wood { (B::LumberCamp, 2) } else { (B::MiningCamp, 5) };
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
        if (spots.is_empty() || pinch && logs < 30) && (pinch || kind == ResourceKind::Gold && s.gold < 100) {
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
                                    Some(ResourceKind::Gold) => kind != ResourceKind::Gold && (gold > ore + 1 || glut),
                                    Some(ResourceKind::Wood) => kind != ResourceKind::Wood && wood > timber + 1,
                                    Some(ResourceKind::Food) => s.food > 350 || (pinch && wood < n / 4),
                                    Some(ResourceKind::Stone) => s.stone >= 100,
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
        if kind == ResourceKind::Wood {
            for (r, _) in spots.iter().take(2) {
                self.bad_nodes.insert(r.id, turn.now + 25 * turn.hz);
            }
        }
    }

    /// Food near home that nobody planted: on land (berries, sheep, carcasses) and in the water.
    fn wild_food(&self, turn: &Turn<'_>, home: TileCoord) -> (u32, u32) {
        let world = turn.world;
        let (mut land, mut sea) = (0, 0);
        for n in world.resources_in(Some(ResourceKind::Food), around(home, 28)) {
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
        busy: &mut BTreeSet<EntityId>,
    ) {
        let open = buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        if open >= 3 || !buildings.iter().any(|b| b.kind() == B::Mill && b.complete()) {
            return;
        }
        if let Some((kind, _)) = self.start.owed
            && turn.bank.wood < turn.building_cost(kind).wood
        {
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
        if mills < 9 && !buildings.iter().any(|b| b.kind() == B::Mill && !b.complete()) {
            let ring =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let d = ring[(turn.now / (6 * turn.hz)) as usize % ring.len()];
            let at = TileCoord::new(home.x + d.0, home.y + d.1);
            self.build(turn, B::Mill, at, 8, 1, villagers, busy);
        }
    }

    /// Bows are paid in gold and wood; the Steward is slow to send anyone, so send them.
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
            && s.gold < 700
            && (eco.state.recent_deliveries[2] as usize) < count * 5
            && mines < (count / 12).clamp(2, 12)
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
        } else if (castle && s.gold < 700 && on(ResourceKind::Gold) * 10 < count * 3)
            || (s.gold < 300 && on(ResourceKind::Gold) * 5 < count)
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
        let mut places: Vec<(TileCoord, i32)> = from.iter().take(8).map(|c| (*c, 11)).collect();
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
                self.full_nodes = 0;
                let world = turn.world;
                let next = world
                    .resources_in(Some(need), around(home, 70))
                    .into_iter()
                    .filter(|n| {
                        !buildings.iter().any(|b| b.kind() == drop && near(b.center(), n.tile, 7))
                            && !self.known.values().any(|k| near(k.center(), n.tile, 26))
                            && (!world.land_known(home)
                                || world.land_reachable(home, super::toward(n.tile, home, 2)))
                    })
                    .min_by_key(|n| (distance_squared(n.tile, home), n.id));
                if let Some(gold) = next {
                    self.build(turn, drop, gold.tile, 5, 3, villagers, busy);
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
                            && (s.food > if castle { 600 } else { 400 } || advancing)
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
        // Only boats build fish traps.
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
            // A colony belongs where it was planned, or nobody finds its foundation again.
            // The second one at home may stand anywhere: on slopes there is no choice.
            B::TownCenter if radius <= 14 => [(radius, 1), (radius, 0), (radius + 8, 0)],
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
                let beside = [
                    TileCoord::new(site.x - 1, site.y),
                    TileCoord::new(site.x + kind.side(), site.y),
                    TileCoord::new(site.x, site.y - 1),
                    TileCoord::new(site.x, site.y + kind.depth()),
                ];
                if !world.land_known(walker)
                    || beside.iter().any(|t| world.land_reachable(walker, *t))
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
    pub fn build(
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
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(villagers, origin, busy) {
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
        if villagers.len() < 9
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
                    && near(a.position.tile_floor(), home, 18)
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
        let size = if fierce { 8 } else { 4 };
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
        // The seven whose ways are the most alike.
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
