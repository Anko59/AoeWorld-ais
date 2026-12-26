//! The realm's plan: Stewards, ages, buildings, research, training and the Market. Archers cost no
//! food, so all food becomes Villagers and ages, and the first wood after the Barracks becomes
//! Ranges. A town with too few soldiers trains before it builds: nobody may live beside us in peace
//! and nobody may walk in. (After Flood Tide, r2_032; ages are saved for as in r2_024.)
use super::{Ai, Ask, Turn, around, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 30;

/// Who needs a study: everybody, Knights, or swordsmen who stand in for rams.
#[derive(Clone, Copy, PartialEq)]
enum For {
    All,
    Lance,
    Sword,
}

/// Research in the order it is wanted: fewest Villagers, fewest soldiers, for whom. The bow's own
/// line comes before everything else.
const STUDIES: [(Tech, usize, usize, For); 41] = [
    (Tech::Fletching, 0, 4, For::All),
    (Tech::Crossbowman, 0, 6, For::All),
    (Tech::HorseCollar, 22, 0, For::All),
    (Tech::DoubleBitAxe, 20, 0, For::All),
    (Tech::BodkinArrow, 0, 10, For::All),
    (Tech::Wheelbarrow, 34, 8, For::All),
    (Tech::GoldMining, 30, 0, For::All),
    (Tech::Arbalester, 0, 15, For::All),
    (Tech::PaddedArcherArmor, 25, 14, For::All),
    (Tech::Bracer, 0, 25, For::All),
    (Tech::BowSaw, 40, 6, For::All),
    (Tech::Bloodlines, 0, 14, For::Lance),
    (Tech::ScaleBardingArmor, 0, 20, For::Lance),
    (Tech::Forging, 0, 24, For::Lance),
    (Tech::HeavyPlow, 45, 10, For::All),
    (Tech::Cavalier, 0, 14, For::Lance),
    (Tech::Husbandry, 0, 24, For::Lance),
    (Tech::LeatherArcherArmor, 30, 26, For::All),
    (Tech::IronCasting, 0, 28, For::Lance),
    (Tech::ChainBardingArmor, 0, 28, For::Lance),
    (Tech::HandCart, 60, 10, For::All),
    (Tech::GoldShaftMining, 50, 20, For::All),
    (Tech::LightCavalry, 80, 24, For::Lance),
    (Tech::CappedRam, 0, 20, For::All),
    (Tech::Ballistics, 50, 40, For::All),
    (Tech::Chemistry, 60, 50, For::All),
    (Tech::RingArcherArmor, 30, 40, For::All),
    (Tech::PlateBardingArmor, 0, 30, For::Lance),
    (Tech::BlastFurnace, 0, 30, For::Lance),
    (Tech::Hussar, 120, 60, For::Lance),
    (Tech::Paladin, 0, 40, For::Lance),
    (Tech::TwoManSaw, 80, 20, For::All),
    (Tech::CropRotation, 70, 20, For::All),
    (Tech::EliteSkirmisher, 40, 30, For::All),
    (Tech::SiegeRam, 60, 40, For::All),
    (Tech::Pikeman, 40, 30, For::All),
    (Tech::Halberdier, 70, 50, For::All),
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

/// What the plans of one decision share.
struct State {
    count: usize,
    soldiers: usize,
    /// An age is being saved for, and its price is near.
    saving: bool,
    raided: bool,
    /// Knights beside the bows.
    lance: bool,
    /// Rich, and hardly guarded.
    bare: bool,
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
        // Knights in front of them, the only good use for the food that is left over.
        let lance = riders && castle && (count >= 60 || stock.food > 900);
        // A hungry army strikes at half speed and nobody new is trained: its bread is not for sale.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(300));
        // Who was sent somewhere a moment ago gets there, whatever else comes up.
        let mut busy: BTreeSet<EntityId> = self.jobs.keys().copied().collect();
        // A larder kept empty by training is healthy; only no deliveries at all are a famine.
        let fed = eco.state.recent_deliveries[0] as usize;
        let hewn = eco.state.recent_deliveries[1] as usize;
        if fed >= 20 || stock.food >= 120 || world.seconds() < 150 {
            self.fed_at = turn.now;
        }
        self.starving = turn.now > self.fed_at + 20 * turn.hz;
        // Farms, Houses and reseeds eat each plank, and the 100 for a camp never come together.
        self.woodless = count >= 14
            && world.seconds() > 480
            && stock.wood < 130
            && hewn < count * 3 / 2;

        self.refuge(turn, &villagers, &buildings, &mut busy);
        self.beasts(turn, home, &villagers, &mut busy);

        // --- The next age.
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT => Some(Tech::FeudalAge),
            Age::Feudal if count >= CASTLE_AT || (count >= 25 && stock.food >= 650) => {
                Some(Tech::CastleAge)
            }
            Age::Castle if count >= 80 && soldiers >= 36 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|t| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = match next_age {
            None => false,
            Some(Tech::FeudalAge) => true,
            Some(tech) => {
                let price = turn.tech_cost(tech);
                turn.has(price)
                    || (!raided && self.land.save_for(price, eco, 2.5, turn.now, turn.hz))
            }
        };
        let state = State {
            count,
            soldiers,
            saving,
            raided,
            lance,
            // A rich town with a small army is a gift to its neighbours.
            bare: castle && count >= 50 && soldiers * 5 < count * 2,
        };
        let bare = state.bare;

        // The plank trap: with no Lumber Camp standing, the hundred wood of the next one is set aside
        // before the Steward, the Villagers, soldiers or houses are paid. Once the forests near home
        // are gone every other plan waits for the wood that the wood line needs.
        if count >= 8 && world.seconds() > 120 && total(B::LumberCamp) == 0 {
            let at = world.nearest_resource(ResourceKind::Wood, home).map_or(home, |t| t.tile);
            let hands = if count < 20 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, at, 6, hands, &villagers, &mut busy);
        }

        self.stewards(turn, eco, &buildings, &state);
        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
        }
        self.villagers(turn, eco, &buildings, &state, next_age);

        // --- What the town cannot live without.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        let towns = total(B::TownCenter);
        if towns == 0 {
            let at = villagers.first().map_or(home, Unit::tile);
            self.build(turn, B::TownCenter, at, 30, 8, &villagers, &mut busy);
        }
        // Gold lies about and there is no wood for fields, camps or Ranges: a Market turns the one
        // into the other, so its price is put aside before anything else is built. Where hardly a
        // tree stands it comes even before the Ranges.
        let treeless = self.land.timber < 1300 && world.seconds() > 240;
        if !dark
            && total(B::Market) == 0
            && can(B::Market)
            && (treeless || (stock.gold > 450 && done(B::Barracks) > 0 && hewn < count * 3))
        {
            self.build(turn, B::Market, home, 26, 3, &villagers, &mut busy);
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
        // The Castle Age asks for a second kind of Feudal building. Where wood is scarce, Houses
        // and fields ate its price for ten minutes while sixty Villagers waited.
        if age == Age::Feudal
            && count >= CASTLE_AT - 5
            && !raided
            && done(B::ArcheryRange) > 0
            && total(B::Market) + total(B::Blacksmith) == 0
        {
            let kind = if stock.gold > 450 && can(B::Market) { B::Market } else { B::Blacksmith };
            self.build(turn, kind, home, 26, 3, &villagers, &mut busy);
        }
        self.coast(turn, home, &state, dark, &villagers, &buildings, &mut busy);

        // --- Soldiers before what can wait, when a bigger army was seen or the town is bare.
        let threat = self.foe_strength(None) > 0.9 * soldiers as f64 && soldiers < 120;
        let first = !dark
            && (soldiers < 9 && total(B::ArcheryRange) > 0
                || (raided && soldiers < 24)
                || threat
                || bare);
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        if first && (eco.free_population() > 3 || open_house > 0) {
            if soldiers >= 6 {
                self.study(turn, eco, &buildings, &state);
            }
            self.train(turn, eco, &buildings, &state);
        }

        let makers =
            done(B::ArcheryRange) + done(B::Stable) + done(B::Barracks) + done(B::TownCenter);
        let flush = stock.food > 1500 && stock.gold > 1000;
        let margin = 2 + if flush { 5 } else { 2 } * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin
            && open_house < if flush { 9 } else { 4 }
        {
            // Every base houses its own: one place alone runs out of ground.
            let bases = &self.war.bases;
            let at = if castle && bases.len() > 1 {
                bases[(turn.now / turn.hz) as usize % bases.len()]
            } else {
                home
            };
            self.build(turn, B::House, at, 20, 1, &villagers, &mut busy);
        }
        // Closed ground: no room for a House for a minute. A bridge is the way out.
        if self.land.boxed > 0
            && turn.now > self.land.boxed + 60 * turn.hz
            && eco.free_population() < 2
            && self.due("open up", turn.now, 15 * turn.hz)
        {
            const WAYS: [(i32, i32); 8] =
                [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (-1, -1), (1, -1)];
            let d = WAYS[(turn.now / (15 * turn.hz)) as usize % 8];
            let goal = TileCoord::new(home.x + d.0 * 60, home.y + d.1 * 60);
            self.bridge(turn, home, goal);
        }
        // Berries are five to ten tiles away: with an empty larder the Mill cannot wait. A Mill
        // whose foundation nobody reaches is none: then the next stands beside the Town Center.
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

        // --- Barracks and mine during the research, so that Ranges rise on its first day.
        let advancing = dark && studying(Tech::FeudalAge);
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        if advancing || !dark || stranded {
            if total(B::Barracks) == 0 {
                self.build(turn, B::Barracks, home, 20, 3, &villagers, &mut busy);
            }
            self.gold_line(turn, eco, home, count, &villagers, &buildings, &mut busy);
        }

        // Two farms come before the first Range, five before the second, ten before the rest.
        let farms = total(B::Farm);
        self.farm_goal =
            if farmless { 0 } else { self.farms_wanted(turn, home, count, age, saving).min(100) };
        let arming = (!dark || advancing) && total(B::ArcheryRange) < 2;
        let first_farms = match total(B::ArcheryRange) {
            0 if arming => 2,
            1 if arming && stock.food > 60 => 5,
            // Once the first siege and Stables stand, fields come before more schools: a school
            // without income stands idle.
            _ if castle
                && soldiers >= 10
                && total(B::SiegeWorkshop) > 0
                && (!lance || total(B::Stable) >= 2)
                && (towns >= 3 || stock.stone < 100) =>
            {
                (self.farm_goal * 3 / 4).max(10)
            }
            _ => 10,
        };
        if farms < self.farm_goal.min(first_farms) {
            self.farms(turn, home, &villagers, &buildings, &mut busy);
        }
        if !dark {
            self.towers(turn, stock.stone, &villagers, &buildings, &mut busy);
        }

        // --- Buildings. Each plan: what, how many of it near home, how far, how many builders.
        // What is not to be had, or has no site, never stands in the way of the next.
        let nearby = |kind: B| {
            buildings.iter().filter(|b| b.kind() == kind && near(b.center(), home, 48)).count()
        };
        let mut plans: Vec<(B, usize, i32, usize)> = Vec::new();
        if !dark && done(B::Barracks) > 0 {
            plans.push((B::ArcheryRange, 1, 24, 4));
            if farmless {
                plans.push((B::Market, 1, 26, 3));
            }
            plans.push((B::ArcheryRange, 2, 24, 3));
            plans.push((B::Blacksmith, 1, 24, 2));
            // The storm: Archers without a pause from three Ranges, while the gold holds.
            if stock.gold > 120 && soldiers >= 4 {
                plans.push((B::ArcheryRange, 3, 24, 2));
            }
            plans.push((B::Market, 1, 26, 2));
            if !castle && count >= 34 && stock.wood >= 260 && stock.gold > 250 {
                plans.push((B::ArcheryRange, 4, 24, 2));
            }
        }
        if castle {
            // The second and third Town Center come first: whoever has them at minute 35 is twice
            // as big at 45. Only with the stone in hand, or the wood waits for nothing.
            let more = if count >= 90 { 4 } else { 3 };
            let town_price = turn.building_cost(B::TownCenter);
            if towns < more
                && self.trek.is_none()
                && towns == done(B::TownCenter)
                && soldiers >= 8
                && !raided
                && stock.stone >= town_price.stone
            {
                let at = self.expansion(turn, home, &buildings);
                self.build(turn, B::TownCenter, at, 16, 6, &villagers, &mut busy);
            }
            // Whatever lies about unused becomes schools, and the schools never rest.
            let spare = stock.food.min(stock.gold);
            let extra = if stock.wood > 400 { (spare / 1000).min(14) as usize } else { 0 };
            // Where one stands idle the next one is wood thrown away.
            let more = |kind: B, wanted: usize| {
                if self.rests(&buildings, kind) { wanted.min(3) } else { wanted }
            };
            let stables = if lance { more(B::Stable, (count / 16).clamp(2, 9) + extra) } else { 0 };
            let ranges = if lance {
                more(B::ArcheryRange, (count / 14).clamp(4, 12) + extra / 2)
            } else {
                more(B::ArcheryRange, (count / 11).clamp(4, 14) + extra)
            };
            if soldiers >= 10 {
                plans.push((B::SiegeWorkshop, 1, 28, 4));
            }
            plans.push((B::ArcheryRange, 4, 30, 2));
            if lance {
                plans.push((B::Stable, 2, 28, 3));
            }
            plans.push((B::ArcheryRange, ranges, 34, 2));
            plans.push((B::Stable, stables, 34, 3));
            if count >= 60 {
                plans.push((B::University, 1, 30, 3));
                plans.push((B::Barracks, if riders { 2 } else { 4 }, 30, 2));
            }
            if count >= 90 {
                plans.push((B::SiegeWorkshop, 2, 30, 3));
                plans.push((B::Blacksmith, 2, 30, 2));
            }
            self.forts(turn, home, count, spare > 1500, &villagers, &buildings, &mut busy);
            self.develop(turn, home, lance, &villagers, &buildings, &mut busy);
        }
        for (kind, wanted, reach, hands) in plans {
            let blocked = self.no_site.get(&kind).is_some_and(|until| *until > turn.now);
            if nearby(kind) >= wanted || !can(kind) || blocked {
                continue;
            }
            self.build(turn, kind, home, reach, hands, &villagers, &mut busy);
            break;
        }
        if farms >= first_farms && farms < self.farm_goal {
            self.farms(turn, home, &villagers, &buildings, &mut busy);
        }

        self.trade(turn, eco, &buildings, &state, farmless, towns, total(B::Castle));
        if !first {
            self.study(turn, eco, &buildings, &state);
            self.train(turn, eco, &buildings, &state);
        }
        self.reap(turn, stock, &villagers, &buildings, &mut busy);
        self.miners(turn, eco, home, &villagers, &buildings, advancing, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// Villagers without a pause: by hand until the Stewards take over in the Castle Age.
    fn villagers(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        state: &State,
        next_age: Option<Tech>,
    ) {
        let stock = eco.stockpile();
        let dark = eco.age() == Age::Dark;
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        let cap = match eco.age() {
            Age::Dark => FEUDAL_AT + 6,
            Age::Feudal => 64,
            _ => crowd(towns.len()),
        };
        let mut aged = false;
        for (at, town) in towns.into_iter().enumerate() {
            let queue = town.state.production_queue.len();
            if let Some(tech) = next_age
                && !aged
                && state.saving
            {
                aged = true;
                let cost = turn.tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    eprintln!(
                        "{}s {tech:?} with {} Villagers, {} soldiers",
                        turn.world.seconds(),
                        state.count,
                        state.soldiers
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
                let paid = turn.has(cost);
                turn.save(cost);
                // While the price is far off a Villager pays for itself.
                if paid || turn.bank.food < 50 || queue > 0 {
                    continue;
                }
            }
            if state.bare && at > 0 {
                continue;
            }
            if queue < 1 + usize::from(turn.bank.food > 200)
                && state.count + queued < cap
                && turn.pay(turn.unit_cost(U::Villager))
            {
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other("villager"));
            }
        }
    }

    /// A coast with little to eat on land: a Dock and boats feed the town, as nothing else can.
    #[allow(clippy::too_many_arguments)]
    fn coast(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        state: &State,
        dark: bool,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let world = turn.world;
        let (land_food, sea_food) = self.wild_food(turn, home);
        let coast = sea_food > 300 && land_food < 700;
        let houses = buildings.iter().any(|b| b.kind() == B::House);
        let docks: Vec<&Building> = buildings.iter().filter(|b| b.kind() == B::Dock).collect();
        if dark && coast && houses && docks.is_empty() {
            let fish = world
                .resources_in(Some(ResourceKind::Food), around(home, 28))
                .into_iter()
                .filter(|n| world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(fish) = fish {
                self.build(turn, B::Dock, fish.tile, 9, 3, villagers, busy);
            }
        }
        // The first Range is worth more than the fourth boat.
        let ranged = buildings.iter().any(|b| b.kind() == B::ArcheryRange);
        let most = if dark || ranged { 6 } else { 2 };
        if (coast || self.starving) && !state.raided {
            let boats = world.my_units(Some(U::FishingShip)).len();
            for dock in docks.iter().filter(|b| b.complete()) {
                if boats < most && dock.state.production_queue.is_empty() && sea_food > 0 {
                    let cost = turn.unit_cost(U::FishingShip);
                    if turn.pay(cost) {
                        let order = Order::Train { building: dock.id(), kind: U::FishingShip };
                        self.send(turn, order, Ask::Other("boat"));
                    } else if boats < 2 {
                        turn.save(cost);
                    }
                }
            }
        }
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
        if count < 65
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
        let at = foe.map_or(town, |f| toward(town, f, 8));
        self.build(turn, B::Castle, at, 12, 8, villagers, busy);
    }

    /// Where the next Town Center goes: a gold or wood field away from the other towns.
    fn expansion(&self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) -> TileCoord {
        let world = turn.world;
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let wood = if self.land.timber < 1500 { 46 } else { 32 };
        world
            .resources_in(Some(ResourceKind::Gold), around(home, 48))
            .into_iter()
            .chain(world.resources_in(Some(ResourceKind::Wood), around(home, wood)))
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
    fn stewards(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        state: &State,
    ) {
        let State { count, soldiers, saving, lance, bare, .. } = *state;
        let s = eco.stockpile();
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let advancing =
            buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        let has = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let ranges = has(B::ArcheryRange);
        let stoneless = s.stone < 100 && (has(B::TownCenter) < 3 || count > 110);
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let weights: [u8; 4] = match age {
            // Mine, Barracks and two Ranges cost 625 wood: that decides when the first Archer
            // stands.
            Age::Dark if advancing => [22, 62, 16, 0],
            Age::Dark if saving => [70, 30, 0, 0],
            Age::Feudal if ranges < 2 && s.food > 60 => [26, 56, 18, 0],
            // He would send them after food that nobody can reach.
            Age::Dark if self.starving && eco.state.recent_deliveries[0] == 0 => [5, 95, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            _ if farmless => [23, 36, 41, 0],
            // Gold and no planks, not even a Market: he must not plant until it stands.
            _ if s.gold > 700 && s.wood < 175 && has(B::Market) == 0 => [4, 92, 4, 0],
            _ if self.woodless && s.food > 150 => [14, 78, 8, 0],
            // Nobody can farm fields that are not there: hunger is a lack of wood then.
            _ if s.wood < 150 && has(B::Farm) * 2 < self.farm_goal => {
                [24, 70, if s.gold > 600 { 0 } else { 6 }, 0]
            }
            _ if s.food < 200 && s.gold > 600 => [72, 26, 2, 0],
            // Ranges, Blacksmith and Market wait for wood while food lies about.
            Age::Feudal if s.food > 550 && s.wood < 300 => [28, 46, 26, 0],
            Age::Feudal if saving => [54, 24, 22, 0],
            Age::Feudal => [38, 36, 26, 0],
            _ if s.food > 4000 => [4, if s.wood > 2000 { 4 } else { 30 }, 64, 2],
            _ if s.wood > 900 => [46, 8, 44, 2],
            _ if s.gold > 1500 && s.food < 600 => [65, 27, 6, 2],
            _ if s.food > 1300 && s.gold < 500 => [18, if s.wood < 200 { 32 } else { 24 }, 50, 2],
            _ if stoneless => [42, 22, 28, 8],
            _ if lance => [44, 22, 32, 2],
            _ => [40, 27, 31, 2],
        };
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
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

    #[allow(clippy::too_many_arguments)]
    fn trade(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        state: &State,
        farmless: bool,
        towns: usize,
        castles: usize,
    ) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let saving = state.saving;
        let prices = eco.market_prices();
        let building = market.id();
        let hungry = s.food < if saving { 850 } else { 200 };
        let spare = if farmless { 130 } else { 380 };
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        // Stone is for Town Centers first and Castles after them.
        let stones = castle && towns >= 3 && state.count >= 75 && castles < towns;
        let keep = if stones { 700 } else { 200 };
        let settling = castle && towns < TOWNS_WITH_STONE && s.stone < 100;
        let hewn = eco.state.recent_deliveries[1];
        let sell = |resource| Some(Order::MarketSell { building, resource });
        let buy = |resource| Some(Order::MarketBuy { building, resource });
        let order = if towns == 0 && s.stone < 100 {
            if s.wood > 400 && s.gold < 200 {
                sell(TradeResource::Wood)
            } else {
                buy(TradeResource::Stone)
            }
        } else if s.wood < 60 && s.gold < 150 && hewn < 40 && s.stone >= 100 {
            // The plank trap: without the hundred for a camp nothing ever moves again.
            sell(TradeResource::Stone)
        } else if s.stone >= keep + 100 && prices.stone > 40 {
            sell(TradeResource::Stone)
        } else if s.wood > 900 && prices.wood > 30 {
            sell(TradeResource::Wood)
        } else if !saving
            && prices.food > 30
            && ((s.food > 1800 && s.gold < 1200) || (castle && s.food > 900 && s.gold < 250))
        {
            sell(TradeResource::Food)
        } else if settling && s.gold > if towns < 3 { 400 } else { 900 } && prices.stone < 300 {
            buy(TradeResource::Stone)
        } else if stones && s.stone < 660 && s.gold > 800 && prices.stone < 300 {
            // The stones of the next Castle.
            buy(TradeResource::Stone)
        } else if s.wood < 120
            && (s.gold > 900 || s.gold > 220 && hewn < 60)
            && u32::from(prices.wood) * 3 / 2 < s.gold
        {
            // Gold never runs out: a high price is better than Ranges that stand still.
            buy(TradeResource::Wood)
        } else if (s.gold > spare && hungry && u32::from(prices.food) * 2 < s.gold)
            || (s.gold > 2000 && s.food < 1200)
        {
            buy(TradeResource::Food)
        } else if s.gold > 600 && s.wood < 150 && prices.wood < 200 {
            buy(TradeResource::Wood)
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

    fn train(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], state: &State) {
        let State { count, soldiers, raided, lance, .. } = *state;
        let world = turn.world;
        let known: Vec<Tech> = eco.researched().collect();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let options = |building: B| match world.civilisation() {
            Some(c) => c.training_options(building, eco.age(), &known),
            None => rules::training_options(building, eco.age(), &known),
        };
        let pick = |building: B, line: U| {
            let options = options(building);
            let found = options.iter().find(|k| rules::unit_profile(**k).line == line);
            // Some civilisations break walls with something else than rams.
            let other = || {
                options.iter().find(|k| {
                    let p = rules::unit_profile(**k);
                    line == U::BatteringRam && p.siege && p.range <= 2
                })
            };
            found.or_else(other).copied()
        };
        let army = world.my_units(None);
        let mut lines: BTreeMap<u16, usize> = BTreeMap::new();
        let mut rams = 0;
        for u in army.iter().filter(|u| u.is_military()) {
            let p = self.profile(u.kind());
            *lines.entry(p.line as u16).or_insert(0) += 1;
            rams += usize::from(p.siege);
        }
        let of_line = |line: U| lines.get(&(line as u16)).copied().unwrap_or(0);
        let foe_riders = self.riders_seen();
        let bowmen = self.bows_seen();
        let spears = of_line(U::Spearman);
        let swords = of_line(U::Militia);
        let skirms = of_line(U::Skirmisher);
        // Neither rams nor Knights: swords must hack the Town Centers down, or masses of bows
        // die under them.
        let hackers = castle
            && self.riders == Some(false)
            && count >= 45
            && pick(B::SiegeWorkshop, U::BatteringRam).is_none();
        let swords_wanted = if hackers { (soldiers / 3).max(12) } else { soldiers / 6 };
        // A thin screen always; more of them against riders, fewer once our own Knights stand.
        let screen = if soldiers >= 8 { (soldiers / 7).min(8) } else { 0 };
        let against = if lance { foe_riders / 3 } else { foe_riders + 2 * usize::from(foe_riders > 1) };
        let spears_wanted = screen.max(against).min(40);
        // Who is trained next to the enemy fights five minutes earlier.
        let field = self.known.values().filter(|k| super::army::trains(k.kind));
        let field: Vec<TileCoord> = field.map(super::Known::center).collect();
        let mut makers: Vec<(usize, usize, i64, EntityId, &Building)> = buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(b.kind(), B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop)
            })
            .map(|b| {
                let rank = match b.kind() {
                    // Spearmen before Archers while more riders were seen than we have spears.
                    B::Barracks if foe_riders >= 2 && spears < spears_wanted => 0,
                    B::Barracks if hackers && swords < swords_wanted => 0,
                    B::SiegeWorkshop => 0,
                    B::ArcheryRange => 1,
                    B::Stable => 2,
                    _ => 3,
                };
                let road =
                    field.iter().map(|f| distance_squared(*f, b.center())).min().unwrap_or(0);
                (rank, b.state.production_queue.len(), road, b.id(), b)
            })
            .collect();
        // Bows and Knights share the gold: whoever is rarer among them goes first.
        let knights = of_line(U::Knight);
        let bows = of_line(U::Archer);
        if lance && knights * 5 < bows * 4 {
            for m in &mut makers {
                m.0 = match m.0 {
                    1 => 2,
                    2 => 1,
                    other => other,
                };
            }
        }
        makers.sort_by_key(|m| (m.0, m.1, m.2, m.3));
        // Whoever stops at a number dies beside full stores.
        let flush = turn.bank.food > 1500 && turn.bank.gold > 1000;
        let limit = match eco.age() {
            Age::Dark => 4,
            Age::Feudal => 16 + count * 3 / 4,
            _ if flush => 1400,
            _ => (20 + count * 5 / 2).min(800),
        };
        let deep = if flush { 5 } else { 2 };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        // Three rams for each host.
        let rams_wanted = if soldiers >= 50 { 7 + soldiers / 45 } else { 4 };
        let knight = if lance { pick(B::Stable, U::Knight) } else { None };
        // Fields give more than the gold mines: Light Cavalry is an army of food alone. A mere
        // Scout is no soldier.
        let light = if lance {
            options(B::Stable)
                .into_iter()
                .find(|k| matches!(*k, U::Hussar | U::LightCavalry))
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
                    if (skirms < bowmen.min(soldiers / if lance { 5 } else { 3 }) || broke)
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
                    if (queue == 0 && !crowded) || (foe_riders >= 2 && spears < spears_wanted) =>
                {
                    if spears < spears_wanted {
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
            } else if b.kind() == B::SiegeWorkshop
                || (matches!(b.kind(), B::Stable | B::ArcheryRange) && !held)
            {
                // The price of the next one is not for whoever comes after him in the list.
                held = true;
                turn.save(cost);
            }
        }
    }

    fn study(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], state: &State) {
        if eco.age() == Age::Dark {
            return;
        }
        let table = rules::technologies();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        for (tech, villagers, army, whom) in STUDIES {
            if state.count < villagers
                || state.soldiers < army
                || (whom == For::Lance && !state.lance)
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
            } else if !state.raided
                && matches!(
                    tech,
                    Tech::Fletching
                        | Tech::Crossbowman
                        | Tech::BodkinArrow
                        | Tech::Arbalester
                        | Tech::Cavalier
                )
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
}
