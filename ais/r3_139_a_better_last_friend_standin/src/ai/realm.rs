//! The realm: Stewards, Town Centers, ages, buildings, research and training. Barracks, Blacksmith
//! and Market carry the town to the Castle Age; Ranges and Stables stand only when the ledger of
//! enemy soldiers asks for what they train. (From Counted Tide, r3_104.)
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

/// Every Town Center feeds Villagers for itself. Six towns once stood still at 240 for twenty
/// minutes, and the realm that went on to 430 won.
fn crowd(towns: usize) -> usize {
    (200 + 60 * towns.saturating_sub(3)).min(430)
}

/// Research in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is
/// put aside when it cannot be paid at once. `counter::serves` adds which men it needs.
const STUDIES: [(Tech, usize, usize, bool); 43] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::HorseCollar, 22, 0, false),
    (Tech::DoubleBitAxe, 19, 0, false),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::Wheelbarrow, 32, 4, false),
    (Tech::Pikeman, 30, 14, true),
    (Tech::EliteSkirmisher, 30, 14, true),
    (Tech::ScaleMailArmor, 24, 8, false),
    (Tech::Forging, 26, 8, false),
    (Tech::GoldMining, 34, 0, false),
    (Tech::BowSaw, 40, 6, false),
    (Tech::HeavyPlow, 42, 8, false),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 30, true),
    (Tech::Arson, 34, 14, false),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::Squires, 40, 16, false),
    (Tech::LightCavalry, 0, 20, true),
    (Tech::Crossbowman, 40, 16, true),
    (Tech::Fletching, 40, 16, false),
    (Tech::IronCasting, 45, 20, true),
    (Tech::Bloodlines, 45, 20, false),
    (Tech::BodkinArrow, 50, 25, false),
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
    (Tech::Bracer, 80, 60, false),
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
        // Only the first town's trees are counted there, and those are always felled in the end:
        // a grown realm is dry only when no forest near ANY of its towns can be cut.
        if castle && count >= 45 && self.due("timber", turn.now, 30 * turn.hz) {
            self.timber = self.has_forest(turn, home, count, &buildings);
        }
        self.dry = done(B::Market) > 0
            && self.start.wood < 700
            && logs < count * 2
            && !(castle && count >= 45 && self.timber);
        // A hungry army strikes at half speed and nobody new is trained.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(300));
        self.muster(turn, age, home, &buildings);

        let ageing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        self.survey(turn, home, count, ageing);
        busy.extend(self.roofs.walking.keys().copied());
        self.wildlife_guard(turn, &villagers, &mut busy);
        if !dark {
            self.towers(turn, home, stock.stone, &villagers, &buildings, &mut busy);
        }

        // --- The next age, saved for only when it is near.
        let ready = |tech: Tech| {
            table().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT || (self.boxed && stock.food >= 550) => {
                Some((Tech::FeudalAge, 2.5))
            }
            Age::Feudal if count >= CASTLE_AT || (count >= 20 && stock.food >= 650) => {
                Some((Tech::CastleAge, if count >= 34 { 3.5 } else { 2.6 }))
            }
            Age::Castle if count >= 64 && soldiers >= 19 => Some((Tech::ImperialAge, 2.8)),
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        // Gold is the slow resource. Start banking it before stopping
        // villager queues. A rush can spend it on troops again immediately.
        let imperial = age==Age::Castle && !studying(Tech::ImperialAge)
            && count >= 57 && soldiers >= 18 && self.roofs.pressure*2 < soldiers
            && (eco.has_researched(Tech::LongSwordsman) || self.lacks(turn, Tech::LongSwordsman)
                || studying(Tech::LongSwordsman) || count >= 90);
        let price = turn.tech_cost(Tech::ImperialAge);
        let behind = turn.discount(Tech::ImperialAge)>0 || turn.discount(Tech::TwoHandedSwordsman)>0;
        // Don't stop food spending while a mine is still several minutes away.
        let gold_soon = stock.gold + ore as u32 * 2 >= price.gold
            || stock.gold + (stock.wood.saturating_sub(250)/100)*rules::market_quote(eco.market_prices().wood,false) >= price.gold;
        let saving = next_age.is_some_and(|(tech, reach)| {
            let price = turn.tech_cost(tech);
            if tech==Tech::ImperialAge {
                imperial && gold_soon && (turn.has(price) || self.start.save_for(price,eco,reach,turn.now,turn.hz))
            } else {
                turn.has(price) || self.start.save_for(price, eco, reach, turn.now, turn.hz)
            }
        });
        // A rich town with a small army is a gift to its neighbours.
        let bare = castle && count >= 60 && soldiers * 5 < count * 2 && soldiers < 140;
        let menace = self.start.under_threat(turn.now, turn.hz);
        // An army owed by the census gets food before another field, camp or Villager. In a quiet
        // Feudal Age a small screen is enough: the parent's Castle Age came at minute 46 because
        // every meal went to the men, and those who had it at 23 won.
        let army_owed = if castle {
            soldiers * 3 < count && soldiers < 120
        } else {
            !dark && soldiers < if menace { count / 3 } else { 4 + count / 9 }
        };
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

        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
            self.vanguard(turn, soldiers, &villagers, &buildings, &mut busy);
        }

        let emergency =
            self.home_hit > 0 && turn.now < self.home_hit + 25 * turn.hz && soldiers < 24;
        let alarm = world
            .visible_enemies()
            .iter()
            .filter(|e| dangerous(world, e) && near(e.tile(), home, 36))
            .take(24)
            .count();
        // An army bigger than ours was seen: soldiers before everything that can wait.
        let threat = self.foe_strength(None) > 0.9 * soldiers as f64 && soldiers < 40;
        let defend = !dark && (emergency || soldiers < alarm.min(20)
            || self.roofs.pressure >= 6 && self.roofs.pressure*3 >= soldiers*2);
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
        if !saving && !defend {
            if imperial {
                // In a safe town the next 3-5 minutes of ore go to Imperial.
                // Keep some of the flow for new swords when ore is abundant.
                purse = if ready(Tech::ImperialAge) || behind { price.gold }
                    else { price.gold.saturating_sub(150) };
                turn.bank.gold = turn.bank.gold.saturating_sub(purse);
            } else if age == Age::Feudal && count >= 22 && soldiers >= 4
                && !studying(Tech::CastleAge) {
                purse = turn.tech_cost(Tech::CastleAge).gold;
                turn.bank.gold = turn.bank.gold.saturating_sub(purse);
            }
        }
        // One call to each school per pass, in urgency order. Previously a
        // Barracks could get three train orders before the weapons upgrade.
        let study = soldiers >= 3 || count >= 24;
        if study && !defend && (castle || done(B::Market)>0 && done(B::Blacksmith)>0) {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        self.stewards(turn, eco, &buildings, saving || imperial, count, soldiers, bare);
        let early_train = defend || army_owed;
        if early_train {
            self.train(turn, eco, &buildings, soldiers, count, defend);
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
        if castle || done(B::Market)>0 || (self.starving && fed==0) {
            self.coast(turn, home, fed, &villagers, &buildings, &mut busy);
        }
        // Whoever walks to a field that stands is on the right way.
        if self.starving && fed == 0 && done(B::Farm) == 0 {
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
        let sowing = farms < self.farm_goal.min(floor);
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
            28..=41 => 2,
            42..=66 => 3,
            67..=105 => 4,
            106..=143 => 5,
            144..=215 => 6,
            _ => 8,
        };
        let price = turn.building_cost(B::TownCenter);
        let settle = castle
            && towns > 0
            && towns < town_goal
            && towns == done(B::TownCenter)
            && soldiers >= 9
            && (soldiers*3 >= count || (towns<4 && !menace && soldiers*5 >= count))
            && !(emergency && threat);
        let short = castle && barracks < (count / 13).min(11);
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
            (B::Barracks, !dark && barracks < 2 && (castle || menace || studying(Tech::CastleAge))),
            (B::TownCenter, settle && towns < 2 && stock.stone >= price.stone),
            (B::Barracks, castle && barracks < 3),
            (B::TownCenter, settle && towns < 3 && stock.stone >= price.stone),
            (B::SiegeWorkshop, castle && count >= 42 && total(B::SiegeWorkshop) == 0),
            (B::University, age == Age::Castle && count >= 54 && total(B::University)+done(B::Castle)==0),
            (B::Monastery, age == Age::Castle && count >= 65 && !can(B::University) && total(B::Monastery)==0),
            (B::TownCenter, settle && stock.stone >= price.stone),
            (B::ArcheryRange, castle && count>=72 && ranges > 0 && total(B::ArcheryRange) == 0),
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
                B::TownCenter => (self.homestead(turn, home, &buildings), 14, 7),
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
            let gold = u32::from(eco.market_prices().stone) * 4 / 3 + 5;
            if turn.bank.gold >= gold && self.due("stone", turn.now, turn.hz) {
                let order =
                    Order::MarketBuy { building: market.id(), resource: TradeResource::Stone };
                self.send(turn, order, Ask::Other("stone"));
            }
            turn.bank.gold = turn.bank.gold.saturating_sub(gold);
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

        // --- The first men of the tide.
        let screen = if castle || menace { 12 } else { 6 };
        let first = !dark && !defend && (soldiers < screen || (threat && menace) || bare);
        if first && !early_train {
            self.train(turn, eco, &buildings, soldiers, count, emergency);
        }
        if study && defend {
            self.study(turn, eco, &buildings, count, soldiers);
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
            if count >= 72 && !self.rests(&buildings, B::ArcheryRange) {
                plans.push((B::ArcheryRange, ranges, 3));
            }
            if count >= 85 && !self.rests(&buildings, B::Stable) {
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
        if !sowing && farms < self.farm_goal {
            self.field(turn, home, &villagers, &buildings, &mut busy);
        }

        self.trade(turn, eco, &buildings, saving, purse, farmless, towns, castle && count >= 80);
        // With the first men on duty the food for the Castle Age is not for more of them, or its
        // price never comes near and nobody ever saves for it.
        let hold = age == Age::Feudal
            && count >= CASTLE_AT - 4
            && !studying(Tech::CastleAge)
            && !emergency
            && !(threat && menace)
            && stock.food < 1000
            && !army_owed;
        if !early_train && !first && !hold {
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
        let at = self.strongpoint(&towns, &castles, villagers, home);
        self.build(turn, B::Castle, at, 7, 9, villagers, busy);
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
        let fields = buildings.iter().filter(|b| b.kind() == B::Farm && b.complete()).count();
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
            // Fields that stand want hands, not more planks.
            Age::Dark if self.starving && fed == 0 && fields >= 3 => [80, 20, 0, 0],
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
            _ if s.wood < 200 && s.food > 250 => [46, 36, 16, 2],
            _ if s.wood > 900 => [58, 6, 34, 2],
            _ if s.gold > 1200 && s.food < 800 => [72, 22, 4, 2],
            _ if s.food > 1500 && s.gold < 400 => [30, 26, 42, 2],
            _ => [54, 24, 20, 2],
        };
        if age == Age::Castle && saving && !self.dry && !self.woodless {
            weights = if s.gold < 600 { [44,26,28,2] } else { [58,25,15,2] };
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
        if castle && count >= 44 && s.stone < 700 && has(B::Castle) < towns.len() {
            let extra = weights[0].min(5);
            weights[0] -= extra;
            weights[3] += extra;
        }
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = false;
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
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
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
        // Use the market to close a projected shortfall even at poor prices.
        let debt_gold = purse.saturating_sub(s.gold);
        let order = if debt_gold > 0 && s.wood >= 390 && !debt {
            sell(TradeResource::Wood)
        } else if debt_gold > 0 && s.food >= if castle {1250} else {960} {
            sell(TradeResource::Food)
        } else if debt_gold > 0 && s.stone >= 380 && (towns>=3 || s.stone>600) {
            sell(TradeResource::Stone)
        } else if self.dry && s.wood < 400 && spare >= wood + 20 && !(saving && s.wood > 120)
        {
            buy(TradeResource::Wood)
        } else if self.dry && mineless && s.stone >= 100 {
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
        } else if castle && !debt && s.gold < 150 && s.wood > 450 && prices.wood > 25 {
            // A little gold makes swords of what would only be spears.
            sell(TradeResource::Wood)
        } else if castle && !saving && s.gold < 100 && s.food > 700 && prices.food > 25 {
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
            || (!saving && spare > 800 && s.food < 500)
            || (!saving && spare > 1200 && s.food < 900)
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
            _ => (50 + count * 5).min(2100),
        };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        let mut rams = 0;
        for k in world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military())
            .map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            rams += usize::from(self.profile(k).siege);
        }
        let rams_wanted = (soldiers / 27 + 1).min(22);
        let ram = if castle {
            let siege = match world.civilisation() {
                Some(c) => c.training_options(B::SiegeWorkshop, age, &turn.research),
                None => rules::training_options(B::SiegeWorkshop, age, &turn.research),
            };
            siege
                .iter()
                .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
                .or_else(|| siege.iter().find(|k| rules::unit_profile(**k).range <= 2))
                .copied()
        } else {
            None
        };
        self.war.ramless = castle && ram.is_none();
        let mut courses: BTreeMap<B, Vec<(U, U)>> = BTreeMap::new();
        for school in super::counter::SCHOOLS {
            let men = self.fighters(turn, age, school);
            courses.insert(school, men);
        }
        let mut makers: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(
                        b.kind(),
                        B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop
                    )
            })
            .collect();
        // The first rams are part of the plan, later ones come after the men. Then the schools
        // with the shortest queue, those nearest to the war first.
        let front = self.war.spearhead(20);
        let early = rams < (soldiers / 35).clamp(2, 8) && soldiers >= 25;
        makers.sort_by_key(|b| {
            let far = front.map_or(0, |f| distance_squared(b.center(), f));
            let rank = match b.kind() {
                B::SiegeWorkshop if early => 0,
                B::SiegeWorkshop => 2,
                _ => 1,
            };
            (rank, b.state.production_queue.len(), far, b.id())
        });
        for b in makers {
            let queue = b.state.production_queue.len();
            if b.kind() == B::SiegeWorkshop {
                let Some(kind) = ram else { continue };
                if rams >= rams_wanted || queue > 0 || soldiers < 23 || raided {
                    continue;
                }
                let price = turn.unit_cost(kind);
                if turn.pay(price) {
                    rams += 1;
                    self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("ram"));
                } else if early && rams < 2 && soldiers >= 34 && turn.bank.gold >= price.gold {
                    turn.save(price);
                }
                continue;
            }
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
            if turn.sent >= 39 { break; }
            let sum = self.ledger.have.values().sum::<f64>() + 300.0;
            let mut best: Option<(f64, U, U)> = None;
            for (kind, line) in courses.get(&b.kind()).into_iter().flatten() {
                if !turn.has(turn.unit_cost(*kind)) {
                    continue;
                }
                let want = self.ledger.want.get(line).copied().unwrap_or(0.0);
                let have = self.ledger.have.get(line).copied().unwrap_or(0.0);
                let mut lack = want * sum - have;
                if *line == U::Spearman && lack <= 0.0 {
                    // Without gold the tide is made of spears.
                    let mass = age>=Age::Castle && (turn.bank.wood>450
                        || turn.bank.gold<30 && turn.bank.wood>100
                            && (turn.bank.food>400 || self.roofs.pressure>0 || soldiers*3<count));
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
            if turn.pay(turn.unit_cost(kind)) {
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
            let arrows = matches!(tech,Tech::Fletching|Tech::BodkinArrow|Tech::Bracer)
                && buildings.iter().any(|b| b.kind()==B::Castle && b.complete());
            if let Some((lines, least)) = serves(tech)
                && !arrows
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
            } else if hold || matches!(tech, Tech::DoubleBitAxe | Tech::HorseCollar | Tech::BowSaw
                | Tech::GoldMining | Tech::Forging | Tech::ScaleMailArmor | Tech::Squires | Tech::Wheelbarrow) || arrows {
                // Fund one project at a time. Never freeze food waiting for a
                // distant final ingredient or wood while gold is reserved.
                let urgent = matches!(tech, Tech::LongSwordsman | Tech::TwoHandedSwordsman | Tech::Champion);
                let r = eco.state.recent_deliveries;
                if cost.gold <= turn.bank.gold + r[2] as u32 + if urgent {150} else {0}
                    && cost.wood <= turn.bank.wood + r[1] as u32
                    && cost.food <= turn.bank.food + r[0] as u32 * if urgent {2} else {1}
                    && (eco.age() >= Age::Castle || tech==Tech::ManAtArms || count>=31)
                    && self.roofs.pressure*2 < soldiers.max(1)
                {
                    turn.save(cost);
                    break;
                }
            }
        }
    }

    fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }
}
