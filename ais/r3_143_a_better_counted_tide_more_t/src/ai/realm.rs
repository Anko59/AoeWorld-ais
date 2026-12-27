//! The realm: Stewards, Town Centers, ages, buildings, research and training. Barracks, Blacksmith
//! and Market carry the town to the Castle Age; Ranges and Stables stand only when the ledger of
//! enemy soldiers asks for what they train.
use super::counter::serves;
use super::{Ai, Ask, Turn, around, dangerous, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 26;

/// The public table is built anew on every question.
fn table() -> &'static [rules::Technology] {
    static ROWS: std::sync::OnceLock<Vec<rules::Technology>> = std::sync::OnceLock::new();
    ROWS.get_or_init(rules::technologies)
}

/// Every Town Center feeds Villagers for itself, without an end.
fn crowd(towns: usize) -> usize {
    (210 + 45 * towns.saturating_sub(2)).min(460)
}

/// Research in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is
/// put aside when it cannot be paid at once. `counter::serves` adds which men it needs.
const STUDIES: [(Tech, usize, usize, bool); 45] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::HorseCollar, 22, 0, false),
    (Tech::DoubleBitAxe, 19, 0, false),
    (Tech::LongSwordsman, 0, 3, true),
    (Tech::Wheelbarrow, 32, 4, false),
    (Tech::Pikeman, 30, 14, true),
    (Tech::EliteSkirmisher, 30, 14, true),
    (Tech::ScaleMailArmor, 24, 8, false),
    (Tech::Forging, 26, 8, false),
    (Tech::GoldMining, 34, 0, false),
    (Tech::BowSaw, 40, 6, false),
    (Tech::HeavyPlow, 42, 8, false),
    (Tech::TwoHandedSwordsman, 0, 10, true),
    (Tech::Champion, 0, 12, true),
    (Tech::Arson, 34, 14, false),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::Squires, 40, 16, false),
    (Tech::LightCavalry, 0, 20, true),
    (Tech::Crossbowman, 40, 16, true),
    (Tech::Fletching, 32, 8, false),
    (Tech::IronCasting, 45, 20, true),
    (Tech::Bloodlines, 45, 20, false),
    (Tech::BodkinArrow, 48, 16, false),
    (Tech::MurderHoles, 88, 42, false),
    (Tech::Gambesons, 45, 20, false),
    (Tech::Hussar, 0, 55, true),
    (Tech::HandCart, 60, 14, false),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::Halberdier, 80, 50, true),
    (Tech::GoldShaftMining, 70, 20, false),
    (Tech::CappedRam, 60, 40, false),
    (Tech::CropRotation, 70, 20, false),
    (Tech::TwoManSaw, 80, 20, false),
    (Tech::PaddedArcherArmor, 60, 40, false),
    (Tech::ScaleBardingArmor, 60, 40, false),
    (Tech::Arbalester, 60, 40, false),
    (Tech::Bracer, 80, 40, false),
    (Tech::Chemistry, 100, 54, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::SiegeRam, 100, 80, false),
    (Tech::LeatherArcherArmor, 100, 80, false),
    (Tech::Masonry, 120, 80, false),
    (Tech::Guilds, 120, 80, false),
    (Tech::Hoardings, 150, 120, false),
];

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        self.plots = buildings.iter().map(Building::footprint).collect();
        let villagers = world.my_units(Some(U::Villager));
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + hidden;
        // Only the scout himself is no soldier: some peoples start with a man of the same kind as
        // their foot, and the parent counted sixty of them as none.
        let soldiers = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && u.kind() != U::Scout && Some(u.id()) != self.war.spy)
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
        let farmless = !can(B::Farm);
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();

        // --- The pulse: what really arrived in the last minute.
        let [fed, logs, ore] = [0, 1, 2].map(|i| eco.state.recent_deliveries[i] as usize);
        let clock = world.seconds();
        self.starving = clock > 170 && stock.food < 120 && fed < 8 + count;
        self.lean = clock > 150 && stock.food < 150 && fed < count * 14;
        self.woodless = count >= 14 && clock > 480 && stock.wood < 130 && logs * 2 < count * 3;
        // On a treeless plain (Syrian edge, 20 realms) the four who founded a Market by minute 14
        // took the first four places; the others sat for an hour on 15,000 gold and ten planks.
        self.tight =
            can(B::Market) && total(B::Market) == 0 && clock > 240 && self.start.wood < 1300;
        self.dry = done(B::Market) > 0 && self.start.wood < 700 && logs < count * 2;
        // A hungry army strikes at half speed and nobody new is trained.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(300));
        self.muster(turn, age, home, &buildings);

        let ageing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        self.survey(turn, home, count, ageing);
        self.refuge(turn, &villagers, &buildings, &mut busy);
        if clock >= 1050 && !self.due("industry", turn.now, turn.hz) {
            return;
        }
        self.wildlife_guard(turn, &villagers, &mut busy);
        if !dark && (total(B::TownCenter) >= 3 || stock.stone >= 325 || self.worker_losses.len() > 5) {
            self.towers(turn, home, stock.stone, &villagers, &buildings, &mut busy);
        }

        // --- The next age, saved for only when it is near.
        let ready = |tech: Tech| {
            table().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let alarm = world.visible_enemies().iter()
            .filter(|e| dangerous(world,e) && near(e.tile(),home,36)).count();
        let bleeding = self.worker_losses.len() >= 3;
        let attacked = alarm > 1 || bleeding;
        let rush = !castle && !studying(Tech::CastleAge) && !attacked;
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT || (self.boxed && stock.food >= 550) => {
                Some((Tech::FeudalAge, 2.5))
            }
            Age::Feudal if count >= CASTLE_AT || (count >= 20 && stock.food >= 650) => {
                Some((Tech::CastleAge, if count >= 34 { 3.5 } else { 2.6 }))
            }
            Age::Castle if count >= 60 && soldiers >= 18 && (!attacked || alarm*2 < soldiers) => Some((Tech::ImperialAge, 2.7)),
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some_and(|(tech, reach)| {
            let price = turn.tech_cost(tech);
            eco.can_afford(price) || self.start.save_for(price, eco, reach, turn.now, turn.hz)
        });
        // A rich town with a small army is a gift to its neighbours.
        let bare = castle && count >= 60 && soldiers * 5 < count * 2 && soldiers < 140;

        // An army owed by the census gets food before another field, camp or Villager. In a quiet
        // Feudal Age a small screen is enough: the parent's Castle Age came at minute 46 because
        // every meal went to the men, and those who had it at 23 won.
        if self.due("slots", turn.now, 10 * turn.hz) {
            let camps: Vec<TileCoord> = buildings
                .iter()
                .filter(|b| b.complete() && matches!(b.kind(), B::MiningCamp | B::TownCenter))
                .map(Building::center)
                .collect();
            // Round every camp and town, the colonies too.
            let mut tiles = BTreeSet::new();
            for c in camps {
                let nodes = world.resources_in(Some(R::Gold), around(c, 9));
                tiles.extend(nodes.iter().filter(|n| near(c, n.tile, 9)).map(|n| n.id));
            }
            self.gold_room = 5 * tiles.len();
        }
        let settled = total(B::TownCenter);
        let surplus = count>95 && villagers.iter().filter(|v|v.idle()).count() > count/8;

        let town_goal = match count {
            0..=37 => 2, 38..=63 => 3, 64..=96 => 4, 97..=144 => 5,
            145..=219 => 6, _ => 8,
        };
        if castle && !self.dry && !farmless && count>=28 {
            self.forecast(turn,eco,&villagers,&buildings,soldiers,
                          settled < town_goal, next_age.is_some());
        } else { self.budget = None }
        let quota = if attacked { (alarm*3/2 + 5).max(count/3) }
            else if castle && count >= 78 {self.budget.map_or(count*2/5,|b|count*b.muster.max(33)/100)}
            else if castle {count/4}
            else if studying(Tech::CastleAge) {8}
            else if clock > 1500 {4} else {0};
        let army_owed = !dark && soldiers < quota.min(240);
        self.stewards(turn, eco, &buildings, saving, count, soldiers, bare || army_owed || surplus);
        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
            self.vanguard(turn, soldiers, &villagers, &buildings, &mut busy);
        }

        let emergency =
            self.home_hit > 0 && turn.now < self.home_hit + 25 * turn.hz && soldiers < 24;
        // An army bigger than ours was seen: soldiers before everything that can wait.
        let threat = self.foe_strength(None) > 0.9 * soldiers as f64 && soldiers < 40;
        let defend = !dark && (bleeding || soldiers < alarm.min(32));
        // An age that is saved for is paid before the recruits: behind them its gold was always
        // gone, and the Imperial Age came at minute 90.
        let mut purse = 0;
        let mut clicked = false;
        if saving
            && !defend
            && let Some((tech, _)) = next_age
        {
            let cost = turn.tech_cost(tech);
            let free = buildings.iter().find(|b| {
                b.kind() == B::TownCenter && b.complete() && b.state.production_queue.is_empty()
            });
            if let Some(town) = free
                && turn.pay(cost)
            {
                eprintln!("{clock}s {tech:?} with {count} Villagers, {soldiers} soldiers");
                let order = Order::Research { building: town.id(), tech };
                self.send(turn, order, Ask::Study(tech));
                clicked = true;
            } else {
                turn.save(cost);
                purse = cost.gold;
            }
        }
        // When ore is the bottleneck accumulate it independently. Food can
        // still go to the town until the rest is within reach.
        if !defend && !saving && let Some((tech,_)) = next_age {
            purse = turn.tech_cost(tech).gold;
            turn.bank.gold = turn.bank.gold.saturating_sub(purse);
        }
        let improve = castle || studying(Tech::CastleAge) || attacked;
        if improve && (!defend || soldiers >= 5) {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        if castle && !defend && !saving && soldiers>=23 && eco.free_population()>=2 {
            self.engines(turn,eco,&buildings,soldiers);
        }
        if defend {
            self.train(turn, eco, &buildings, soldiers, count, true);
        } else if army_owed {
            self.train(turn, eco, &buildings, soldiers, count, emergency);
        }

        // --- Villagers without a pause.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match age {
            Age::Dark => FEUDAL_AT + 6,
            Age::Feudal => 60,
            _ if surplus => count,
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
            // One Town Center keeps its yard free for the click.
            if saving && !defend && !aged {
                aged = true;
                if clicked || turn.bank.food < 50 || queue > 0 {
                    continue;
                }
            }
            if (bare && at > 0 && (alarm >= 5 || turn.bank.food < 130))
                || (army_owed && stock.food < if castle { 260 } else { 110 })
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
        if self.starving || done(B::TownCenter) >= 2 || (dark && fed < count*6) {
            self.coast(turn, home, fed, &villagers, &buildings, &mut busy);
        }
        if self.starving && fed == 0 {
            self.rescue(turn, &villagers, &mut busy);
        }
        self.break_out(turn, eco, home, &villagers, &buildings, &mut busy);
        if total(B::LumberCamp) == 0
            && let Some(tree) = world.resources_in(Some(R::Wood),around(home,60))
                .into_iter().min_by_key(|t|(distance_squared(t.tile,home),t.id))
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
        if (done(B::Mill) > 0 || !dark) && !(self.tight && total(B::LumberCamp) >= 2) && (!self.dry || castle) {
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

        // --- Fields up to the floor of this stage.
        let farms = total(B::Farm);
        let barracks = total(B::Barracks);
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
            // Fields for a new town, but never so many that no plank is left for a Barracks.
            (18 + 9 * towns.saturating_sub(1)).min(12 + 8 * barracks)
        };
        let founding = castle && towns < 2;
        let hungry = stock.food < 165 && fed < (count*7).max(85);
        let floor = if rush || founding {if hungry {count/4} else {0}} else {floor.min(count/3)};
        let sowing = farms < self.farm_goal.min(floor);
        if sowing {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }

        // --- The one thing the town owes itself.
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        let feudal = !dark || studying(Tech::FeudalAge) || stranded;
        let gold = if feudal && total(B::MiningCamp)==0 {
            world.resources_in(Some(R::Gold),around(home,45)).into_iter()
                .filter(|n| near(n.tile,home,45) && !self.known.values().any(|k| near(n.tile,k.center(),16)))
                .min_by_key(|n|(distance_squared(n.tile,home),n.id))
        } else {None};
        // Little timber, or gold beside no wood: the Market turns the one into the other.
        let barter = farmless || self.start.wood < 1500 || (stock.gold > 500 && logs < count * 3);
        let price = turn.building_cost(B::TownCenter);
        let settle = castle && !surplus && towns > 0 && towns < town_goal && towns == done(B::TownCenter)
            && (towns == 1 || soldiers*5 >= count || soldiers > 100)
            && (towns <= 2 || self.budget.is_none_or(|b| b.town) || soldiers*2>count || stock.wood>450)
            && (!attacked || alarm*2 < soldiers) && !(emergency && threat);
        let short = castle && barracks < self.budget.map_or(count/13,|b| b.barracks).min(15);
        // A people without a Smith or a Market needs another Feudal building for the Castle Age.
        let spare_school = !dark && !castle && !(can(B::Blacksmith) && can(B::Market));
        // The schools of the answers: as many as the ledger's share of the army asks for.
        let bows = self.school_share(turn, age, B::ArcheryRange);
        let riders = self.school_share(turn, age, B::Stable);
        let share = |part: f64, most: usize| {
            if part < 0.1 { 0 } else { ((part * count as f64 / 8.0).round() as usize).clamp(1, most) }
        };
        let (ranges, stables) = (share(bows, 7), share(riders, 5));
        let open = |kind: B| {
            can(kind) && self.no_site.get(&kind).is_none_or(|until| *until <= turn.now)
        };
        let ladder: Vec<(B, bool)> = [
            (B::Market, !dark && barter && total(B::Market) == 0 && done(B::Mill) > 0),
            // With gold in reach but no trees the mine pays for every later plank.
            (B::MiningCamp, self.dry && total(B::MiningCamp) == 0 && gold.is_some()),
            (B::Barracks, feudal && barracks == 0 && (!self.tight || stranded)),
            (
                B::MiningCamp,
                feudal && total(B::MiningCamp) == 0 && gold.is_some() && !self.tight,
            ),
            (B::Blacksmith, !dark && total(B::Blacksmith) == 0),
            (B::Market, !dark && total(B::Market) == 0 && done(B::Mill) > 0),
            (B::Stable, spare_school && total(B::Stable) == 0),
            (B::ArcheryRange, spare_school && total(B::ArcheryRange) == 0),
            (B::TownCenter, settle && towns < 2 && stock.stone >= price.stone),
            (B::Barracks, improve && barracks < 2),
            (B::Barracks, castle && barracks < 3),
            (B::University, castle && count >= 48 && total(B::University) + done(B::Castle) == 0),
            (B::TownCenter, settle && towns == 2 && stock.stone >= price.stone),
            (B::ArcheryRange, castle && ranges > 0 && total(B::ArcheryRange) == 0),
            (B::SiegeWorkshop, castle && count >= 40 && total(B::SiegeWorkshop) == 0),
            (B::TownCenter, settle && stock.stone >= price.stone),
            (B::Stable, castle && stables > 0 && total(B::Stable) == 0),
            (B::Barracks, short),
            (B::ArcheryRange, castle && count >= 60 && total(B::ArcheryRange) < ranges.min(3)),

        ]
        .into_iter()
        .map(|(kind, missing)| (kind, missing && open(kind)))
        .collect();
        if sowing && stock.wood < 60 {
            self.start.owed = None;
        } else if let Some(kind) = self.start.owe(&ladder, turn.now, turn.hz) {
            let (at, reach, hands) = match kind {
                B::MiningCamp => (gold.map_or(home, |g| g.tile), 5, 3),
                B::TownCenter if stock.wood + 150 >= price.wood => (self.homestead(turn, home, &buildings), 12, 7),
                B::TownCenter => (home, 18, 7),
                B::Barracks => (self.gate(home), 20, 3),
                _ => (home, 24, 4),
            };
            self.build(turn, kind, at, reach, hands, &villagers, &mut busy);
        }
        if settle
            && stock.stone < price.stone
            && let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete())
        {
            // The Market takes about a third more than the quote.
            let gold = rules::market_quote(eco.market_prices().stone,true);
            if turn.bank.gold >= gold && self.due("stone", turn.now, turn.hz) {
                let order =
                    Order::MarketBuy { building: market.id(), resource: TradeResource::Stone };
                self.send(turn, order, Ask::Other("stone"));
            }
            turn.bank.gold = turn.bank.gold.saturating_sub(gold);
        }

        if studying(Tech::CastleAge) && !attacked {
            turn.save(price);
        }
        let makers = done(B::Barracks)
            + done(B::ArcheryRange)
            + done(B::Stable)
            + done(B::SiegeWorkshop)
            + done(B::TownCenter);
        let margin = 3 + 2 * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 + barracks / 5
        {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }

        if castle && !emergency {
            self.gold_line(turn, stock.gold, ore, home, count, &villagers, &buildings, &mut busy);
        }

        // --- Everything else: what, how many in all, how many builders.
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        if castle {
            let rich = stock.food > 1200 && stock.wood > 400;
            let idle_schools = self.rests(&buildings, B::Barracks);
            let schools = (count / 9).clamp(3, 24) + if rich { 6 } else { 0 };
            if soldiers >= 10 {
                plans.push((B::SiegeWorkshop, 1, 4));
            }
            if count >= 45 && !self.rests(&buildings, B::ArcheryRange) {
                plans.push((B::ArcheryRange, ranges, 3));
            }
            if count >= 45 && !self.rests(&buildings, B::Stable) {
                plans.push((B::Stable, stables, 3));
            }
            if !idle_schools || barracks < 4 {
                plans.push((B::Barracks, schools, 3));
            }
            if count >= 80 {
                plans.push((B::SiegeWorkshop, 2, 3));
                plans.push((B::Blacksmith, 2, 2));
            }
            if count >= 43 && total(B::Castle) < towns && can(B::Castle) && stock.stone < 700 {
                self.quarry(turn, home, &villagers, &buildings, &mut busy);
            }
            self.forts(turn, home, count, &villagers, &buildings, &mut busy);
        } else if !dark && count >= 34 && stock.wood >= 260 {
            plans.push((B::Barracks, 3, 2));
        }
        for (kind, wanted, hands) in plans {
            let blocked = self.no_site.get(&kind).is_some_and(|until| *until > turn.now);
            if total(kind) >= wanted || !can(kind) || blocked {
                continue;
            }
            let at = if kind == B::Barracks { self.gate(home) } else { home };
            self.build(turn, kind, at, 30, hands, &villagers, &mut busy);
            break;
        }
        if castle {
            self.develop(turn, home, &villagers, &buildings, &mut busy);
        }
        if !sowing && (!rush || done(B::Market)+done(B::Blacksmith)>=2 || hungry) && farms < self.farm_goal {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }

        self.trade(turn, eco, &buildings, saving, purse, farmless, towns, castle && count >= 80);
        if !defend && !army_owed && !dark && (improve || stock.food > 1150) {
            self.train(turn, eco, &buildings, soldiers, count, emergency);
        }
        if stock.food < 500 && !farmless {
            self.reap(turn, &villagers, &buildings, &mut busy);
        }
        self.leash(turn, home, &villagers, &buildings, &mut busy);
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// The side of the town that looks at the enemy: Barracks stand there.
    fn gate(&self, home: TileCoord) -> TileCoord {
        self.known
            .values()
            .map(super::Known::center)
            .min_by_key(|k| (distance_squared(*k, home), *k))
            .map_or(home, |foe| toward(home, foe, 10))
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
        if count < 46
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
            Age::Dark if saving => [69, 31, 0, 0],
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
            Age::Feudal if s.gold < 190 && !advancing => [50,26,24,0],
            Age::Feudal if saving => [60, 24, 16, 0],
            Age::Feudal => [52, 34, 14, 0],
            _ if s.food > 4000 => [16, if s.wood > 2000 { 4 } else { 40 }, 42, 2],
            _ if s.wood > 900 => [58, 6, 34, 2],
            _ if s.gold > 1200 && s.food < 800 => [72, 22, 4, 2],
            _ if s.food > 1500 && s.gold < 400 => [30, 26, 42, 2],
            _ => [54, 24, 20, 2],
        };
        if let Some(b) = self.budget && !debt && !self.woodless {
            let w = b.wood as u8;
            let g = b.gold as u8;
            for (slot,goal) in weights.iter_mut().zip([98-w-g,w,g,2]) {
                *slot = ((u16::from(*slot)+2*u16::from(goal))/3) as u8;
            }
        }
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
        if castle && count >= 38 && s.stone < 700 && has(B::Castle) < towns.len() {
            let extra = weights[0].min(5);
            weights[0] -= extra;
            weights[3] += extra;
        }
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && !bare && count < 225;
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
        if castle && roaming.is_empty() && !queued && !saving && !bare && (count >= 60 && !buildings.iter().flat_map(|b|b.garrison()).any(|g|g.steward.is_some()) || s.food > 3500 && s.gold > 2400 && count >= 180) {
            let cost = turn.unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 110
                    && soldiers >= 62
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
        purse: u32,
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
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let building = market.id();
        let buy = |resource| Some(Order::MarketBuy { building, resource });
        let sell = |resource| Some(Order::MarketSell { building, resource });
        let cost = |price: u16| rules::market_quote(price,true);
        let (wood, food, stone) = (cost(prices.wood), cost(prices.food), cost(prices.stone));
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        // The gold of the next age is not for sale: the Market used to spend it on planks.
        let spare = s.gold.saturating_sub(purse).min(turn.bank.gold);
        let reserve = 60;
        let keep = if castle || forting {
            800
        } else if towns < 3 {
            200
        } else {
            100
        };
        let hungry = s.food < if saving { 805 } else { 180 };
        let mineless = !buildings.iter().any(|b| b.kind() == B::MiningCamp);
        let order = if s.gold < purse && s.wood > 360 {
            sell(TradeResource::Wood)
        } else if s.gold < purse && s.food > if saving {1100} else {650} {
            sell(TradeResource::Food)
        } else if self.dry && s.wood < 400 && s.gold >= wood + 20 && !(saving && s.wood > 120)
        {
            buy(TradeResource::Wood)
        } else if self.dry && mineless && s.stone >= 200 && s.wood < 100 && s.gold < wood {
            // The first stone pays the planks of the mine.
            sell(TradeResource::Stone)
        } else if debt && spare >= wood + reserve {
            buy(TradeResource::Wood)
        } else if debt && s.gold < 400 && s.food > if saving { 900 } else { 500 } {
            sell(TradeResource::Food)
        } else if s.stone >= keep + 100 && prices.stone > 40 {
            sell(TradeResource::Stone)
        } else if (s.wood > 900 && prices.wood > 30) || (s.wood > 2000 && prices.wood > 12) {
            sell(TradeResource::Wood)
        } else if castle && !debt && s.gold < 110 && s.wood > 380 {
            // A little gold makes swords of what would only be spears.
            sell(TradeResource::Wood)
        } else if castle && !saving && s.gold < 95 && s.food > 650 {
            sell(TradeResource::Food)
        } else if s.wood < 150
            && spare >= wood + reserve + 60
            && (wood < 300 || spare > 900 || s.wood < 60)
        {
            buy(TradeResource::Wood)
        } else if hungry
            && spare >= food + if farmless { 60 } else { reserve + 100 }
            && (food < 350 || spare > 900 || s.food < 60)
            // Gold beyond the next swords is worth more as their food.
            || (!saving && s.gold > 800 && s.food < 500)
            || (!saving && s.gold > 1200 && s.food < 900)
        {
            buy(TradeResource::Food)
        } else if forting && s.stone < 650 && spare > 900 && stone < 380 {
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

    /// One ram fund shared by all workshops. Pay it before extra fields
    /// and production buildings. Duplicate reserves would starve the swords.
    fn engines(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], soldiers: usize) {
        let choices = match turn.world.civilisation() {
            Some(c) => c.training_options(B::SiegeWorkshop, eco.age(), &turn.research),
            None => rules::training_options(B::SiegeWorkshop, eco.age(), &turn.research),
        };
        let ram = choices.iter().copied().find(|k|rules::unit_profile(*k).line==U::BatteringRam)
            .or_else(|| choices.into_iter().find(|k|rules::unit_profile(*k).range<=2));
        self.war.ramless=ram.is_none();
        let Some(kind)=ram else {return};
        let Some(workshop)=buildings.iter().find(|b|b.kind()==B::SiegeWorkshop && b.idle()) else {return};
        let count = turn.world.my_units(None).iter().filter(|u|self.profile(u.kind()).siege).count()
            + buildings.iter().filter(|b|b.kind()==B::SiegeWorkshop).map(|b|b.state.queued_units().count()).sum::<usize>();
        if count >= (soldiers/30+2).min(12) {return}
        let p=turn.unit_cost(kind);
        if turn.bank.wood < p.wood && count<3 {
            self.reclaim_wood(turn,B::SiegeWorkshop,p.wood-turn.bank.wood);
        }
        if turn.pay(p) {
            self.send(turn,Order::Train{building:workshop.id(),kind},Ask::Other("ram"));
        } else if count<2 || (count<soldiers/35+2 && eco.state.recent_deliveries[1]>200) {
            turn.save(p);
        }
    }

    /// Every school trains the line the army lacks most, measured against the ledger's answer.
    /// Barracks never rest: blades are right against most things. Rams open the forts.
    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
        count: usize,
        raided: bool,
    ) {
        let world = turn.world;
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let menace = self.start.under_threat(turn.now, turn.hz);
        let limit = match age {
            Age::Dark => 4,
            Age::Feudal if raided || menace => 14 + count,
            Age::Feudal => 12 + count / 2,
            // No ceiling beside full stores.
            _ if turn.bank.food > 1200 => 1500,
            _ => (30 + count * 3).min(900),
        };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        let mut courses: BTreeMap<B, Vec<(U, U)>> = BTreeMap::new();
        for school in super::counter::SCHOOLS {
            let men = self.fighters(turn, age, school);
            courses.insert(school, men);
        }
        let prices: BTreeMap<_,_> = courses.values().flatten().map(|(k,_)| (*k,turn.unit_cost(*k))).collect();
        let mut makers: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(
                        b.kind(),
                        B::Barracks | B::ArcheryRange | B::Stable
                    )
            })
            .collect();
        // The shortest queue and then the shortest walk to the front.
        let front = self.war.spearhead(20);
        makers.sort_by_key(|b| {
            let far = front.map_or(0, |f| distance_squared(b.center(), f));
            (b.state.production_queue.len(), far, b.id())
        });
        for b in makers {
            let queue = b.state.production_queue.len();
            let deep = match turn.bank.food {
                2001.. => 5,
                901.. => 3,
                _ => 2,
            };
            if crowded || queue >= deep || (age == Age::Dark && !(raided && soldiers < 4)) {
                continue;
            }
            // A second man in the queue only when money lies about.
            if queue > 0 && turn.bank.food < 250 {
                continue;
            }
            let sum = self.ledger.have.values().sum::<f64>() + 300.0;
            let mut best: Option<(f64, U, U)> = None;
            for (kind, line) in courses.get(&b.kind()).into_iter().flatten() {
                if !turn.has(prices[kind]) {
                    continue;
                }
                let want = self.ledger.want.get(line).copied().unwrap_or(0.0);
                let have = self.ledger.have.get(line).copied().unwrap_or(0.0);
                let mut lack = want * sum - have;
                if *line == U::Spearman && lack <= 0.0 {
                    // Without gold the tide is made of spears.
                    let mass = turn.bank.wood > 700 && turn.bank.food > 550 && have < sum * 0.28;
                    if !(mass || raided && soldiers < 12) {
                        continue;
                    }
                    lack -= 200.0;
                }
                if best.is_none_or(|(most, _, _)| lack > most) {
                    best = Some((lack, *kind, *line));
                }
            }
            let Some((lack, kind, line)) = best else { continue };
            let glut = match b.kind() {
                B::Barracks => true,
                B::Stable => turn.bank.food > 1500,
                _ => turn.bank.food > 900 && turn.bank.wood > 700,
            };
            if lack <= 0.0 && !glut {
                continue;
            }
            if turn.pay(prices[&kind]) {
                let price = self.book.stat(kind).price;
                *self.ledger.have.entry(line).or_default() += price;
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("soldier"));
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
        let table = table();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        for (tech, villagers, army, hold) in STUDIES {
            if count < villagers
                || soldiers < army
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
                || self.lacks(turn, tech)
            {
                continue;
            }
            let fort_tech = matches!(tech,Tech::Fletching|Tech::BodkinArrow|Tech::Bracer)
                && (self.start.under_threat(turn.now,turn.hz)
                    || buildings.iter().any(|b| b.kind()==B::Castle) || count>=94);
            if !fort_tech && let Some((lines, least)) = serves(tech)
                && self.men_of(lines) < least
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
            } else if (hold || matches!(tech,Tech::DoubleBitAxe|Tech::HorseCollar|Tech::BowSaw|Tech::Wheelbarrow|Tech::GoldMining))
                && cost.wood <= eco.stockpile().wood + eco.state.recent_deliveries[1] as u32
                && cost.gold <= eco.stockpile().gold + eco.state.recent_deliveries[2] as u32 + 20
                && cost.food <= eco.stockpile().food + eco.state.recent_deliveries[0] as u32
            {
                turn.save(cost);
                break;
            }
        }
    }

    fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }
}
