//! The realm's plan: Stewards, ages, buildings, research, training and the Market. Archers cost no
//! food, so all food becomes Villagers and ages, and the first wood after the Barracks becomes
//! Ranges. A town with too few soldiers trains before it builds: nobody may live beside us in peace
//! and nobody may walk in. (After Flood Tide, r2_032; ages are saved for as in r2_024.)
use super::{Ai, Ask, Turn, around, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::BTreeSet;

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 26;

/// Research in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is
/// put aside. The bow's own line first, then the swords who stand in front of it.
const STUDIES: [(Tech, usize, usize, bool); 42] = [
    (Tech::Fletching, 0, 4, true),
    (Tech::Crossbowman, 0, 6, true),
    (Tech::HorseCollar, 22, 0, false),
    (Tech::DoubleBitAxe, 20, 0, false),
    (Tech::ManAtArms, 34, 8, false),
    (Tech::LongSwordsman, 0, 12, true),
    (Tech::BodkinArrow, 0, 12, true),
    (Tech::Wheelbarrow, 34, 8, false),
    (Tech::GoldMining, 30, 0, false),
    (Tech::Arbalester, 0, 15, true),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Pikeman, 40, 20, false),
    (Tech::ScaleMailArmor, 34, 16, false),
    (Tech::Forging, 34, 16, false),
    (Tech::PaddedArcherArmor, 30, 16, false),
    (Tech::BowSaw, 40, 6, false),
    (Tech::HeavyPlow, 45, 10, false),
    (Tech::Champion, 0, 30, true),
    (Tech::Bracer, 0, 25, true),
    (Tech::ChainMailArmor, 45, 24, false),
    (Tech::IronCasting, 45, 24, false),
    (Tech::Squires, 45, 24, false),
    (Tech::HandCart, 60, 10, false),
    (Tech::GoldShaftMining, 50, 20, false),
    (Tech::CappedRam, 0, 30, false),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::LeatherArcherArmor, 50, 36, false),
    (Tech::Arson, 60, 40, false),
    (Tech::Gambesons, 60, 40, false),
    (Tech::Ballistics, 60, 40, false),
    (Tech::TwoManSaw, 80, 20, false),
    (Tech::CropRotation, 70, 20, false),
    (Tech::Halberdier, 70, 50, false),
    (Tech::EliteSkirmisher, 60, 40, false),
    (Tech::Chemistry, 80, 60, false),
    (Tech::RingArcherArmor, 80, 60, false),
    (Tech::SiegeRam, 90, 60, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::Masonry, 130, 90, false),
    (Tech::Guilds, 130, 90, false),
    (Tech::Hoardings, 160, 130, false),
];

/// Up to this many Town Centers the Market buys the stone for the next.
const TOWNS_WITH_STONE: usize = 10;

/// Every Town Center feeds Villagers for itself, without an end.
fn crowd(towns: usize) -> usize {
    (190 + 40 * towns.saturating_sub(3)).min(460)
}

/// What the plans of one decision share.
struct State {
    count: usize,
    soldiers: usize,
    /// An age is being saved for, and its price is near.
    saving: bool,
    raided: bool,
    /// Raided, or enemies about, in the last minutes.
    pressed: bool,
    /// Swords from many Barracks stand in front of the bows.
    wall: bool,
    /// Rich, and hardly guarded.
    bare: bool,
}

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        self.walls =
            buildings.iter().filter(|b| b.kind() != B::Bridge).map(Building::footprint).collect();
        let villagers: Vec<Unit> =
            turn.units.iter().filter(|u| u.kind() == U::Villager).copied().collect();
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + hidden;
        let soldiers = turn
            .units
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
        // Bows until the Castle Age: they eat only upkeep, so the food becomes Villagers. Then
        // swords in front of them. Gold is capped by its tiles for everybody and a swordsman takes
        // 20 of it: both arms together turn every kind of income into soldiers.
        let wall = castle && can(B::Barracks);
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
        self.ledger(turn, eco, count, &buildings);

        self.refuge(turn, &villagers, &buildings, &mut busy);
        self.beasts(turn, home, &villagers, &mut busy);

        // A pack that raided us a minute ago comes back: its answer is trained in between.
        let about: f64 =
            self.pack.foes.values().filter(|f| near(f.tile, home, 45)).map(|f| f.worth).sum();
        let pressed = raided
            || about > 3.0
            || (self.home_hit > 0 && turn.now < self.home_hit + 150 * turn.hz && soldiers < 20);

        // --- The next age.
        let ready = |tech: Tech| {
            rules::technology(tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT => Some(Tech::FeudalAge),
            Age::Feudal if count >= CASTLE_AT || (count >= 25 && stock.food >= 650) => {
                Some(Tech::CastleAge)
            }
            Age::Castle if count >= 75 && soldiers >= 28 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|t| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = match next_age {
            None => false,
            // Far from its price a town that only saves stands at 18 Villagers for ten minutes.
            Some(Tech::FeudalAge) => {
                let price = turn.tech_cost(Tech::FeudalAge);
                turn.has(price)
                    || count >= FEUDAL_AT + 6
                    || self.land.save_for(price, eco, 2.0, turn.now, turn.hz)
            }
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
            pressed,
            wall,
            // A rich town with a small army is a gift to its neighbours.
            bare: castle && count >= 50 && soldiers * 5 < count * 2,
        };
        let bare = state.bare;

        self.stewards(turn, eco, &buildings, &state);
        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
            self.vanguard(turn, soldiers, &villagers, &buildings, &mut busy);
        }
        // The army eats the gold of the Imperial Age for ever unless that gold is put aside; food
        // and wood go on into Villagers, pikes and Skirmishers.
        if next_age == Some(Tech::ImperialAge) && !saving && !raided && soldiers >= 40 {
            let gold = turn.tech_cost(Tech::ImperialAge).gold;
            turn.bank.gold = turn.bank.gold.saturating_sub(gold);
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
        // On a shelf without room the Town Center takes the wood, and the first place is a House.
        if total(B::LumberCamp) == 0
            && !(self.land.boxed > 0 && count < 10)
            && let Some(tree) = world.nearest_resource(ResourceKind::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, tree.tile, 6, hands, &villagers, &mut busy);
        }
        self.wood_line(turn, eco, home, count, &villagers, &buildings, &mut busy);
        // The camp and the second town have their own places in this list.
        if let Some((kind @ (B::Market | B::Barracks | B::Blacksmith), _)) = self.owed {
            self.build(turn, kind, home, 26, 4, &villagers, &mut busy);
        }
        // Towns before fields, schools and most soldiers. In one game we were in the Castle Age at
        // minute 24 and had the second town at 43, Infantry Tide at 31 and 32: it had twice our
        // Villagers and soldiers at minute 50 and won.
        let town_goal = match count {
            0..=44 => 2,
            45..=69 => 3,
            70..=119 => 4,
            _ => 5,
        };
        if castle
            && towns > 0
            && towns < town_goal
            && towns == done(B::TownCenter)
            && self.trek.is_none()
            // A pinprick is no reason to spend the wood of the second town on something else.
            && (!raided || (towns == 1 && soldiers as f64 > about * 1.2))
            && soldiers >= if towns >= 3 { count / 5 } else { 5 }
        {
            let price = turn.building_cost(B::TownCenter);
            if stock.stone >= price.stone {
                let at = self.expansion(turn, home, &buildings);
                self.build(turn, B::TownCenter, at, 16, 7, &villagers, &mut busy);
            } else if let Some(market) =
                buildings.iter().find(|b| b.kind() == B::Market && b.complete())
            {
                // The Market takes about a third more than the quote.
                let gold = u32::from(eco.market_prices().stone) * 4 / 3 + 5;
                if turn.bank.gold >= gold && self.due("stone", turn.now, 2 * turn.hz) {
                    let order =
                        Order::MarketBuy { building: market.id(), resource: TradeResource::Stone };
                    self.send(turn, order, Ask::Other("stone"));
                }
                turn.bank.gold = turn.bank.gold.saturating_sub(gold);
            }
        }
        // The Castle Age asks for a second kind of Feudal building. Where wood is scarce, Houses
        // and fields ate its price for ten minutes while sixty Villagers waited.
        // Shieldwall Tide had both of them at minute 14 and its second town at 30; we had the
        // Blacksmith at 28 and that town at 41.
        if age == Age::Feudal
            && !raided
            && total(B::ArcheryRange) + total(B::Barracks) > 1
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
                || (pressed && soldiers < 24)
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
            done(B::ArcheryRange) + done(B::Barracks) + done(B::TownCenter);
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

        // A full larder and Barracks that all work: the next Barracks is an army, the next field is
        // not. With 1,100 gold a minute and 2,000 food idle we once had three of them, for the
        // fields took each plank.
        if wall
            && stock.food > 700
            && stock.gold > 60
            && total(B::Barracks) < (count / 7).clamp(3, 28)
            && buildings.iter().filter(|b| b.kind() == B::Barracks && !b.complete()).count()
                <= count / 60
            && !self.rests(&buildings, B::Barracks)
        {
            self.build(turn, B::Barracks, home, 36, 4, &villagers, &mut busy);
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
                && (!wall || total(B::Barracks) >= 3)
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
            // The starting stone is the second town, not a tower.
            let spare = if towns < 3 { stock.stone.saturating_sub(100) } else { stock.stone };
            self.towers(turn, spare, &villagers, &buildings, &mut busy);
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
            plans.push((B::Blacksmith, 1, 24, 2));
            // The second Range is 175 wood: it is for the Castle Age, or for enemies at the door.
            if castle || pressed || stock.wood > 350 {
                plans.push((B::ArcheryRange, 2, 24, 3));
            }
            // The storm: Archers without a pause from three Ranges, while the gold holds.
            if stock.gold > 250 && soldiers >= 4 && !castle {
                plans.push((B::ArcheryRange, 3, 24, 2));
            }
            plans.push((B::Market, 1, 26, 2));
            if !castle && count >= 34 && stock.wood >= 260 && stock.gold > 250 {
                plans.push((B::Barracks, 2, 24, 2));
            }
        }
        if castle {
            // Whatever lies about unused becomes schools, and the schools never rest.
            let spare = stock.food.min(stock.gold);
            let extra = if stock.wood > 400 { (spare / 1000).min(14) as usize } else { 0 };
            // Where one stands idle the next one is wood thrown away.
            let more = |kind: B, wanted: usize| {
                if self.rests(&buildings, kind) { wanted.min(3) } else { wanted }
            };
            // Food is the glut of every big town, so Barracks may outnumber Ranges two to one.
            let hungry = if stock.food > 1200 && stock.wood > 400 { 5 } else { 0 };
            let barracks = more(B::Barracks, (count / 12).clamp(3, 20) + extra + hungry);
            let ranges = more(B::ArcheryRange, (count / 24).clamp(2, 9) + extra / 2);
            plans.push((B::Barracks, 2, 28, 3));
            if soldiers >= 10 {
                plans.push((B::SiegeWorkshop, 1, 28, 4));
            }
            plans.push((B::Barracks, 3, 28, 3));
            if count >= 80 {
                plans.push((B::University, 1, 30, 3));
            }
            plans.push((B::Barracks, barracks, 36, 3));
            plans.push((B::ArcheryRange, ranges, 36, 2));
            if count >= 90 {
                plans.push((B::SiegeWorkshop, 2, 30, 3));
                plans.push((B::Blacksmith, 2, 30, 2));
            }
            self.forts(turn, home, count, spare > 1500, &villagers, &buildings, &mut busy);
            self.develop(turn, home, &villagers, &buildings, &mut busy);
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
        // Near the roof the Steward puts up the next House, with the wood for what is owed.
        let orders: usize = buildings.iter().map(|b| b.state.queued_units().count()).sum();
        let roofless = self.debt(turn, eco)
            && eco.population() as usize + orders + 4 > eco.population_cap() as usize;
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
            if roofless || state.bare && at > 0 {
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
        let (land_food, sea_food) = self.wild(turn, home, state.count);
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
        // The forest that feeds us lies far from every roof: the next town goes there. Its arrows
        // guard the crews, its fields and its Steward shorten every walk.
        let far: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::LumberCamp && b.complete())
            .map(Building::center)
            .filter(|c| towns.iter().all(|t| !near(*t, *c, 26)))
            .filter(|c| !self.known.values().any(|k| near(k.center(), *c, 28)))
            .collect();
        let hub = far
            .iter()
            .map(|c| (far.iter().filter(|o| near(**o, *c, 16)).count(), *c))
            .max_by_key(|(n, c)| (*n, std::cmp::Reverse(distance_squared(*c, home)), *c));
        if let Some((camps, at)) = hub
            && (camps >= 2 || self.land.timber < 1000)
        {
            return at;
        }
        let wood = if self.land.timber < 1500 { 46 } else { 32 };
        // With one mine or none the next town belongs beside gold, also when that is a walk.
        let mines = buildings.iter().filter(|b| b.kind() == B::MiningCamp).count();
        let bonus = if mines < 2 && towns.len() >= 2 { 30 } else { 0 };
        world
            .resources_in(Some(ResourceKind::Gold), around(home, 48 + bonus))
            .into_iter()
            .chain(world.resources_in(Some(ResourceKind::Wood), around(home, wood)))
            .filter(|n| {
                towns.iter().all(|t| !near(*t, n.tile, 18))
                    && !self.known.values().any(|k| near(k.center(), n.tile, 30))
                    && (!world.land_known(home)
                        || world.land_reachable(home, toward(n.tile, home, 2)))
            })
            .min_by_key(|n| {
                let gold = if n.kind == ResourceKind::Gold { bonus } else { 0 };
                (super::gap(n.tile, home) as i32 - gold, n.id)
            })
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
        let State { count, soldiers, saving, wall, bare, .. } = *state;
        let s = eco.stockpile();
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let advancing =
            buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge));
        let has = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let ranges = has(B::ArcheryRange);
        let stoneless = s.stone < 100 && (has(B::TownCenter) < 3 || count > 110);
        let farmless = turn.world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let debt = self.debt(turn, eco);
        let weights: [u8; 4] = match age {
            // At weight 0 he plants nothing: each plank is for what is owed.
            _ if debt && s.food > 150 => [0, 94, 6, 0],
            _ if debt => [30, 70, 0, 0],
            // Mine, Barracks and two Ranges cost 625 wood: that decides when the first Archer
            // stands.
            Age::Dark if advancing => [22, 62, 16, 0],
            Age::Dark if saving => [70, 30, 0, 0],
            Age::Feudal if (ranges < 1 || has(B::Blacksmith) == 0) && s.food > 60 => [26, 56, 18, 0],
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
            // Swords need no wood, but Houses, fields, bows and Barracks do.
            _ if s.wood < 250 && s.food > 900 => [28, 44, 26, 2],
            _ if wall => [48, 23, 27, 2],
            _ => [40, 27, 31, 2],
        };
        let towns: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !debt && !saving && !bare && count < crowd(towns.len()) - 5;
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
        } else if self.debt(turn, eco) && u32::from(prices.wood) * 4 / 3 + 5 < s.gold {
            buy(TradeResource::Wood)
        } else if s.wood < 60 && s.gold < 150 && hewn < 40 && s.stone >= 200 {
            // The plank trap: without the hundred for a camp nothing ever moves again.
            sell(TradeResource::Stone)
        } else if s.stone >= keep + 100 && prices.stone > 40 {
            sell(TradeResource::Stone)
        } else if s.wood > 900 && prices.wood > 30 {
            sell(TradeResource::Wood)
        } else if !saving
            && prices.food > 30
            && ((s.food > 1800 && s.gold < 1200) || (castle && s.food > 700 && s.gold < 250))
        {
            sell(TradeResource::Food)
        } else if castle && towns >= 3 && !saving && s.wood > 500 && s.gold < 150 && prices.wood > 25 {
            // A swordsman lacks nothing but his 20 gold.
            sell(TradeResource::Wood)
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
        let State { count, soldiers, pressed: raided, wall, saving, .. } = *state;
        let world = turn.world;
        let known: Vec<Tech> = eco.researched().collect();
        let options = |building: B| match world.civilisation() {
            Some(c) => c.training_options(building, eco.age(), &known),
            None => rules::training_options(building, eco.age(), &known),
        };
        // Thirty schools ask the same question: the answer is kept for this decision.
        let table: Vec<(B, Vec<U>)> = [B::Barracks, B::ArcheryRange, B::SiegeWorkshop]
            .into_iter()
            .map(|b| (b, options(b)))
            .collect();
        let pick = |building: B, line: U| {
            let options = &table.iter().find(|(b, _)| *b == building)?.1;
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
        // Some peoples have their own foot instead of swordsmen.
        let sword = pick(B::Barracks, U::Militia).or_else(|| {
            options(B::Barracks).into_iter().find(|k| {
                let p = rules::unit_profile(*k);
                p.armed && !p.siege && !p.naval && p.range < 3 && p.line != U::Spearman
            })
        });
        // Who stands in the queues counts too: twenty Barracks would all answer the same riders.
        let kinds: Vec<U> = turn
            .units
            .iter()
            .filter(|u| u.is_military())
            .map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
            .collect();
        let (mut spears, mut swords, mut bows, mut skirms, mut rams) = (0, 0, 0, 0, 0);
        for kind in kinds {
            let p = self.profile(kind);
            if p.siege {
                rams += 1;
            } else if p.line == U::Spearman {
                spears += 1;
            } else if p.line == U::Skirmisher {
                skirms += 1;
            } else if p.ranged {
                bows += 1;
            } else if kind != U::Villager && kind != U::Steward && !p.rider && !p.naval {
                swords += 1;
            }
        }
        let foe_riders = self.riders_seen();
        let bowmen = self.bows_seen();
        // Men with swords make up what we meet: pikes and Skirmishers only feed them. The food and
        // the wood for those go over the Market into gold, and that into swords (see `trade`).
        let foot = {
            let foes = self.pack.foes.len();
            foes >= 10 && (foe_riders + bowmen) * 2 < foes
        };
        // A thin screen always; pikes against riders, for no horse of ours meets them.
        let screen = if soldiers >= 8 { (soldiers / 9).min(8) } else { 0 };
        let against = if wall {
            (foe_riders * 4 / 5).min(soldiers / 2 + 4)
        } else {
            foe_riders + 2 * usize::from(foe_riders > 1)
        };
        let spears_wanted = screen.max(against).min(160);
        // In the Feudal Age the food is for the next age; a few swords hold the wood line.
        let swords_wanted = if wall {
            usize::MAX
        } else if raided || (!saving && turn.bank.food > 900) {
            12
        } else {
            3
        };
        // Who is trained next to the enemy fights five minutes earlier.
        let field = self.known.values().filter(|k| super::army::trains(k.kind));
        let field: Vec<TileCoord> = field.map(super::Known::center).collect();
        let mut makers: Vec<(usize, usize, i64, EntityId, &Building)> = buildings
            .iter()
            .filter(|b| {
                b.complete() && matches!(b.kind(), B::Barracks | B::ArcheryRange | B::SiegeWorkshop)
            })
            .map(|b| {
                let rank = match b.kind() {
                    // Spearmen before Archers while more riders were seen than we have spears.
                    B::Barracks if foe_riders >= 2 && spears < spears_wanted => 0,
                    B::SiegeWorkshop => 0,
                    // Five swords stand before two bows: they take less of the gold and none of
                    // the wood, and those two are always short. Whoever is rarer goes first.
                    B::Barracks if wall && swords < bows * 4 => 1,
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
            // Forty Archers before the Castle Age cost it ten minutes, and the second town with it.
            Age::Feudal if raided || self.foe_strength(None) > 0.8 * soldiers as f64 => {
                16 + count * 3 / 4
            }
            Age::Feudal => 12 + count / 5,
            _ if flush => 1400,
            _ => (20 + count * 5 / 2).min(800),
        };
        let deep = match turn.bank.food {
            2001.. => 5,
            901.. => 3,
            _ => 2,
        };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        // Three rams for each host.
        let rams_wanted = if soldiers >= 50 { 7 + soldiers / 45 } else { 4 };
        let spear = pick(B::Barracks, U::Spearman);
        let mut held = false;
        let mut prices: Vec<(U, aoe_sdk::Stockpile)> = Vec::new();
        for (_, queue, _, _, b) in makers {
            let kind = match b.kind() {
                B::SiegeWorkshop if rams < rams_wanted && queue == 0 && soldiers >= 8 => {
                    pick(B::SiegeWorkshop, U::BatteringRam)
                }
                _ if queue >= deep => None,
                B::ArcheryRange if !crowded || (raided && soldiers < limit + 10) => {
                    // They die to swords: 160 of them and 230 pikes once met 600 Champions.
                    let broke = turn.bank.gold < 45
                        && (soldiers < 12 || skirms * if foot { 9 } else { 3 } < soldiers);
                    // Skirmishers cost no gold and win against bows, whatever else we train.
                    if (skirms < bowmen.min(soldiers / if wall { 5 } else { 3 }) || broke)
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
                    if raided && soldiers < 4 { sword } else { None }
                }
                B::Barracks if !crowded || (foe_riders >= 2 && spears < spears_wanted) => {
                    let paid = |k: &U| turn.has(turn.unit_cost(*k));
                    // Without gold the wall is made of spears.
                    let planks = if turn.bank.food > 900 { 60 } else { 220 };
                    let mass = turn.bank.wood > planks
                        && turn.bank.food > 250
                        && wall
                        && spears * if foot { 5 } else { 2 } < soldiers + 6;
                    if spears < spears_wanted && spear.is_some() {
                        spear
                    } else if swords < swords_wanted && sword.as_ref().is_some_and(paid) {
                        sword
                    } else if mass || (raided && soldiers < 12) {
                        spear
                    } else if wall {
                        sword
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some(kind) = kind else { continue };
            // A second unit in the queue only when money lies about.
            let ranged = b.kind() == B::ArcheryRange;
            if queue > 0 && (turn.bank.food < 250 || (turn.bank.gold < 250 && ranged)) {
                continue;
            }
            let cost = match prices.iter().find(|(k, _)| *k == kind) {
                Some((_, cost)) => *cost,
                None => {
                    let cost = turn.unit_cost(kind);
                    prices.push((kind, cost));
                    cost
                }
            };
            if turn.pay(cost) {
                spears += usize::from(Some(kind) == spear);
                swords += usize::from(Some(kind) == sword);
                rams += usize::from(b.kind() == B::SiegeWorkshop);
                skirms += usize::from(ranged && cost.gold == 0);
                let order = Order::Train { building: b.id(), kind };
                self.send(turn, order, Ask::Other("soldier"));
            } else if (b.kind() == B::SiegeWorkshop && rams < 4) || (ranged && !held) {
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
        let queued: Vec<Tech> =
            buildings.iter().flat_map(|b| b.state.queued_technologies()).collect();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        let mut held = false;
        // Eight studies for four Archers once ate the gold of two hundred swords.
        let bows = turn
            .units
            .iter()
            .filter(|u| u.is_military())
            .map(|u| self.profile(u.kind()))
            .filter(|p| p.ranged && !p.siege && !p.naval)
            .count();
        for (tech, villagers, army, hold) in STUDIES {
            let for_bows = matches!(
                tech,
                Tech::Crossbowman
                    | Tech::BodkinArrow
                    | Tech::Arbalester
                    | Tech::Bracer
                    | Tech::PaddedArcherArmor
                    | Tech::LeatherArcherArmor
                    | Tech::RingArcherArmor
                    | Tech::Ballistics
                    | Tech::Chemistry
                    | Tech::EliteSkirmisher
            );
            // Raiders with blades in the Feudal Age: our foot needs its own at once.
            let (villagers, army) = match tech {
                Tech::ManAtArms if state.pressed => (20, 2),
                _ => (villagers, army),
            };
            if state.count < villagers
                || (for_bows && (bows < 6 || bows * 6 < state.soldiers))
                || state.soldiers < army
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || queued.contains(&tech)
                || self.lacks(turn, tech)
            {
                continue;
            }
            let Some(row) = rules::technology(tech) else { continue };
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
            if place.state.production_queue.len() > 2 {
                continue;
            }
            let cost = turn.tech_cost(tech);
            if turn.pay(cost) {
                used.insert(place.id());
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
            } else if hold && !held && !state.raided {
                // One price at a time, or two arms' upgrades leave nothing for the men.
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
}
