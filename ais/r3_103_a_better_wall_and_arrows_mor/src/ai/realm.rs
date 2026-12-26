//! The realm: Stewards, Town Centers, ages, buildings, research and the training of the tide.
//! Barracks, Blacksmith and Market carry the town to the Castle Age. Then two schools of swords
//! stand for each Range, towns come before fields, and one wall of men is owed by the clock.
use super::{Ai, Ask, Turn, around, dangerous, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, distance_squared, rules,
};
use std::collections::BTreeSet;

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 26;

/// Every Town Center feeds Villagers for itself, without an end.
fn crowd(towns: usize) -> usize {
    (170 + 35 * towns.saturating_sub(4)).min(420)
}

/// Research in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is
/// put aside when it cannot be paid at once.
/// What the bows behind the wall want: fewest Villagers, fewest soldiers, fewest bowmen.
const ARROWS: [(Tech, usize, usize, usize); 16] = [
    (Tech::Fletching, 30, 12, 0),
    (Tech::Crossbowman, 40, 14, 4),
    (Tech::BodkinArrow, 45, 20, 8),
    (Tech::HeavyCavalryArcher, 0, 20, 10),
    (Tech::ThumbRing, 60, 30, 16),
    (Tech::Arbalester, 0, 20, 8),
    (Tech::Bracer, 0, 30, 12),
    (Tech::EliteSkirmisher, 60, 30, 14),
    (Tech::PaddedArcherArmor, 45, 24, 14),
    (Tech::LeatherArcherArmor, 70, 40, 24),
    (Tech::Ballistics, 80, 50, 24),
    (Tech::RingArcherArmor, 80, 50, 30),
    (Tech::Husbandry, 80, 60, 40),
    (Tech::Chemistry, 90, 60, 40),
    (Tech::ParthianTactics, 90, 60, 40),
    (Tech::MurderHoles, 200, 200, 60),
];

/// What the riders want, and how many of them must be there.
const LANCES: [(Tech, usize); 7] = [
    (Tech::Bloodlines, 6),
    (Tech::ScaleBardingArmor, 6),
    (Tech::Cavalier, 10),
    (Tech::ChainBardingArmor, 12),
    (Tech::Husbandry, 20),
    (Tech::PlateBardingArmor, 24),
    (Tech::Paladin, 30),
];

/// The first seven come before the arrows. (What saws and collars are worth stands in purse.rs.)
const STUDIES: [(Tech, usize, usize, bool); 26] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::ScaleMailArmor, 24, 8, false),
    (Tech::Forging, 26, 8, false),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 30, true),
    (Tech::Arson, 34, 14, false),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::Squires, 40, 16, false),
    (Tech::LightCavalry, 0, 20, true),
    (Tech::Bloodlines, 45, 20, false),
    (Tech::Hussar, 0, 55, true),
    (Tech::IronCasting, 45, 20, true),
    (Tech::Gambesons, 45, 20, false),
    (Tech::Pikeman, 40, 18, false),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::CappedRam, 60, 40, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::Halberdier, 100, 80, false),
    (Tech::SiegeRam, 100, 80, false),
    (Tech::Masonry, 120, 80, false),
    (Tech::Fletching, 90, 60, false),
    (Tech::BodkinArrow, 110, 80, false),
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
        // Late in the game the forests are gone for everybody: planks are bought before soldiers.
        self.withered = castle
            && !farmless
            && count >= 60
            && logs < count
            && stock.wood < if self.withered { 700 } else { 250 };
        self.dry |= self.withered && done(B::Market) > 0;
        // A hungry army strikes at half speed and nobody new is trained.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(300));

        let ageing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        self.survey(turn, home, count, ageing);
        self.shelter(turn, home, &buildings);
        self.leave_exposed(turn, home, &villagers);
        self.refuge(turn, home, &villagers, &buildings, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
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
            let calm = self.home_hit == 0 || turn.now > self.home_hit + 25 * turn.hz;
            // While less than half the price is there another Villager pays for himself.
            let half = stock.food * 2 >= price.food || count >= 36;
            // Insisting on a price that is ten minutes away only stops the Town Center.
            let minutes = |need: u32, have: u32, income: usize| {
                f64::from(need.saturating_sub(have)) / (income as f64).max(1.0)
            };
            let half = half
                && minutes(price.food, stock.food, fed).max(minutes(price.gold, stock.gold, ore)) < 5.0;
            self.start.save_for(price, eco, reach, turn.now, turn.hz)
                || tech == Tech::CastleAge
                    && count >= 32
                    && half
                    && (calm || soldiers >= 10)
                    && self.start.insist(turn.now, turn.hz)
        });
        // Soldiers eat the gold of the Imperial Age for forty minutes. In quiet times it alone is
        // put aside, food and wood go on.
        self.start.hoard = 0;
        if let Some((Tech::ImperialAge, _)) = next_age
            && !saving
            && count >= 85
            && (soldiers >= 55 || turn.now > self.home_hit + 60 * turn.hz)
        {
            self.start.hoard = turn.tech_cost(Tech::ImperialAge).gold;
            turn.bank.gold = turn.bank.gold.saturating_sub(self.start.hoard);
        }
        // The wall of men: how many soldiers a town of this size owes itself by the clock. A fixed
        // third of the Villagers held Shieldwall Tide at 40 workers for half an hour.
        let share = match clock {
            0..=1079 => 12,
            1080..=1379 => 22,
            1380..=1679 => 32,
            1680..=2699 => 42,
            _ => 58,
        };
        let feared = self.foe_strength(None).min(90.0) as usize * 4 / 5;
        let own = count * share / 100;
        let quota = if dark { 0 } else { own.max(feared.min(own * 3 / 2)).min(170) };
        // A rich town with a small army is a gift to its neighbours.
        let bare = castle && soldiers < quota;
        // Below three fifths of it the army gets food before another field, camp or Villager.
        let army_owed = !dark && soldiers * 5 < quota * 3;
        let foe_riders = self.foes_seen().0;
        if !dark {
            self.muster(turn, age, home, &buildings);
        }
        // Lances only where a Stable's best man beats what the other schools make.
        let best_of = |picks: &[(B, U, f64)], school: B| {
            picks.iter().filter(|p| p.0 == school).map(|p| p.2).fold(-9.0, f64::max)
        };
        let blade = best_of(&self.war.picks, B::Barracks);
        let lance = castle
            && best_of(&self.war.picks, B::Stable) > blade.max(best_of(&self.war.picks, B::ArcheryRange)) - 0.02;
        let volley = best_of(&self.war.picks, B::ArcheryRange) > blade - 0.02;
        // --- The next four minutes, reckoned before the Stewards hear what to gather.
        if self.due("purse", turn.now, 4 * turn.hz) {
            let schools = total(B::Barracks) + total(B::ArcheryRange) + total(B::Stable);
            let owed = if castle { (count / 10).clamp(3, 20) } else { 2 };
            let look = super::purse::Outlook {
                count,
                soldiers,
                quota,
                cap: if dark { FEUDAL_AT + 6 } else if castle { crowd(done(B::TownCenter)) } else { 60 },
                schools_short: if dark { 1 } else { owed.saturating_sub(schools) },
                town_wanted: castle && total(B::TownCenter) < (count / 26 + 1).min(5),
                next_age: next_age.map(|(tech, _)| tech),
            };
            self.plan_purse(turn, eco, &buildings, &look);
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
        self.stewards(turn, eco, &buildings, saving, count, soldiers, army_owed);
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
        let defend = !dark && (emergency || soldiers < alarm.min(20));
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
            // 50 idle food become a Villager, and he counts 50 when the game stops.
            _ => crowd(done(B::TownCenter)) + if stock.food > 1500 { 80 } else { 0 },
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
            // The first Town Center never rests; the others wait for the wall.
            if army_owed && at > 0 && (alarm >= 5 || turn.bank.food < 260) {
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
        if !emergency && !self.tight && !self.starving {
            self.learn_trades(turn, eco, &buildings);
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
        } else if self.withered {
            // A field gives 175 food and more for 60 bought planks, and idle hands are there.
            count / 2
        } else {
            // Fields for a new town, but never so many that no plank is left for a Barracks.
            (16 + 8 * towns.saturating_sub(1)).min(12 + 6 * (barracks + total(B::ArcheryRange)))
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
            // One soldier for two Villagers held the parent at two towns until minute 40.
            && soldiers >= if towns >= 3 { count / 5 } else { 6 }
            && !(emergency && threat);
        let ranges = total(B::ArcheryRange);
        let short = castle && barracks + ranges + total(B::Stable) < (count / 10).min(20);
        // Two of three schools forge swords, or every second one while the reckoning asks for bows.
        let forge = barracks < if volley { 2 + ranges } else { 2 + ranges * 2 };
        let settled = towns >= town_goal.min(3);
        let open = |kind: B| {
            can(kind) && self.no_site.get(&kind).is_none_or(|until| *until <= turn.now)
        };
        // A people without a Smith or a Market needs another Feudal building for the Castle Age.
        let spare_school = !dark && !castle && !(can(B::Blacksmith) && can(B::Market));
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
            (B::Barracks, !dark && barracks < 2),
            (B::ArcheryRange, castle && ranges == 0 && (volley || barracks >= 4)),
            (B::Stable, lance && count >= 40 && total(B::Stable) == 0),
            (B::Barracks, castle && barracks < 3),
            (B::TownCenter, settle && towns < 3 && stock.stone >= price.stone),
            (B::Barracks, castle && count >= 62 && barracks + ranges < 5),
            (B::SiegeWorkshop, settled && castle && count >= 50 && total(B::SiegeWorkshop) == 0),
            // The second Castle Age building opens the Imperial Age: Steppe Harvest had 126
            // Villagers at minute 40 and this building at minute 52.
            (B::University, castle && count >= 72 && total(B::University) + done(B::Castle) == 0),
            (B::TownCenter, settle && stock.stone >= price.stone),
            (B::Barracks, short && forge),
            (B::ArcheryRange, short && !forge),
        ]
        .into_iter()
        .map(|(kind, missing)| (kind, missing && open(kind)))
        .collect();
        // Four men at the gate come before any debt.
        if !dark && !defend && soldiers < 4 && done(B::Barracks) > 0 {
            self.train(turn, eco, &buildings, soldiers, count, emergency);
        }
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
            + done(B::SiegeWorkshop)
            + done(B::TownCenter);
        let margin = 3 + 2 * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 + makers / 5
        {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }

        // --- The first men of the tide.
        let first = !dark && !defend && (soldiers < if count >= 24 { 12 } else { 8 } || threat || bare);
        if first {
            self.train(turn, eco, &buildings, soldiers, count, emergency);
        }
        if soldiers >= 3 || count >= 24 {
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
            // Stock counts for nothing when the game stops: every 700 unspent is one more school.
            let idle = (stock.food + stock.wood + stock.gold) as usize;
            let glut = if count >= 60 && stock.wood > 250 {
                (idle.saturating_sub(2500) / 700).min(12)
            } else {
                0
            };
            let schools = (count / 9).clamp(3, 28) + if rich { 6 } else { 0 }.max(glut);
            if soldiers >= 10 {
                plans.push((B::SiegeWorkshop, 1, 4));
            }
            if !idle_schools || barracks < 4 {
                plans.push((B::Barracks, schools, 3));
            }
            if ranges < 2 || !self.rests(&buildings, B::ArcheryRange) {
                plans.push((B::ArcheryRange, (count / 22).clamp(2, 10) + glut / 2, 3));
            }
            if lance && count >= 55 && !self.rests(&buildings, B::Stable) {
                plans.push((B::Stable, (count / 28).clamp(1, 8) + glut / 2, 3));
            }
            // Food-only outriders are what becomes of spare food.
            if count >= 80 && stock.food > 900 {
                plans.push((B::Stable, 2 + glut / 2, 3));
            }
            if count >= 80 {
                plans.push((B::University, 1, 3));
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
            plans.push((B::Barracks, 4, 2));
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

        self.trade(turn, eco, &buildings, saving, farmless, towns, castle && count >= 80);
        // With the first men on duty the food for the Castle Age is not for more of them, or its
        // price never comes near and nobody ever saves for it.
        let hold = age == Age::Feudal
            && next_age.is_some()
            && !emergency
            && stock.food < 900
            && !bare
            && soldiers >= quota.max(8);
        if !defend && !first && !hold {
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
            _ if s.food > 4000 => [16, if s.wood > 2000 { 4 } else { 40 }, 42, 2],
            _ if s.wood > 900 => [58, 6, 34, 2],
            _ if s.gold > 1200 && s.food < 800 => [72, 22, 4, 2],
            _ if s.food > 1500 && s.gold < 400 => [30, 26, 42, 2],
            // What the next four minutes cost.
            _ => self.purse.weights(),
        };
        // He hears a new mix only when it differs by more than a breath.
        for (i, w) in weights.iter_mut().enumerate() {
            *w = if *w < 3 { *w } else { (*w + 2) / 5 * 5 };
            if i == 0 {
                *w = (*w).max(5);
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
        if castle && roaming.is_empty() && !queued && !saving && !bare && count >= 60 {
            let cost = turn.unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 90
                    && soldiers >= 45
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
            } else if raiders == 0 && hidden && self.due("work", turn.now, 4 * turn.hz) {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            }
        } else if (raiders < 2 || guards > raiders + 2) && self.due("work", turn.now, 4 * turn.hz) {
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
        let reserve = if saving { 200 } else { 60 };
        let keep = if castle || forting {
            800
        } else if towns < 3 {
            200
        } else {
            100
        };
        // Swords live on food: 500 of them starved the parent beside 7,500 wood.
        let hungry = s.food < if saving { 805 } else if castle && s.gold > 700 { 500 } else { 180 };
        if self.withered && s.wood < 200 && s.gold >= wood + 60 {
            // The price climbs with each lot, so only as many as today's gold can carry.
            for _ in 0..((s.gold - 60) / (wood * 5 / 4).max(1)).clamp(1, 3) {
                let order = Order::MarketBuy { building, resource: TradeResource::Wood };
                self.send(turn, order, Ask::Other("planks"));
            }
            return;
        }
        let mineless = !buildings.iter().any(|b| b.kind() == B::MiningCamp);
        let order = if self.dry && s.wood < 400 && s.gold >= wood + 20 && !(saving && s.wood > 120)
        {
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
            // Gold beyond the next fifty swords is worth more as their food.
            || (!saving && s.gold > 1200 && s.food < 700)
        {
            buy(TradeResource::Food)
        } else if forting && s.stone < 650 && s.gold > 420 + self.start.hoard && stone < 320 {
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
        if castle && s.gold < 1000 {
            let lots = |have: u32, keep: u32| (have.saturating_sub(keep) / 400).min(4);
            let food_lots = if saving { 0 } else { lots(s.food, 2400) };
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

    /// Swords for food and a little gold; spears against riders, and whenever the gold is out;
    /// a few rams to open the Castles.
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
        let known: Vec<Tech> = eco.researched().collect();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let options = |building: B| match world.civilisation() {
            Some(c) => c.training_options(building, eco.age(), &known),
            None => rules::training_options(building, eco.age(), &known),
        };
        let foot = options(B::Barracks);
        let of = |line: U| foot.iter().find(|k| rules::unit_profile(**k).line == line).copied();
        let spear = of(U::Spearman);
        // Some peoples have their own foot instead of swordsmen.
        let sword = of(U::Militia).or_else(|| {
            foot.iter()
                .find(|k| {
                    let p = rules::unit_profile(**k);
                    p.armed && !p.siege && !p.naval && p.line != U::Spearman
                })
                .copied()
        });
        // Food-only outriders turn a glut of food into army when both gold and timber
        // are exhausted. They fight beside the tide; they do not replace its swords.
        let horse = options(B::Stable).into_iter().find(|k| {
            let cost = rules::unit_cost(*k);
            cost.food > 0 && cost.wood == 0 && cost.gold == 0
                && rules::unit_counter_bonus(U::Spearman, *k) > 5
        });
        // Behind the wall: horse archers where the people has them, else Crossbowmen, and
        // Skirmishers when gold is short. None before the Castle Age: that gold is the age's.
        let range = options(B::ArcheryRange);
        let shot = |line: U| {
            range.iter().find(|k| rules::unit_profile(**k).line == line).copied().filter(|_| castle)
        };
        let horseman = shot(U::CavalryArcher);
        let bow = horseman.or_else(|| shot(U::Archer));
        let javelin = shot(U::Skirmisher);
        let ram = {
            let siege = options(B::SiegeWorkshop);
            siege
                .iter()
                .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
                .or_else(|| siege.iter().find(|k| rules::unit_profile(**k).range <= 2))
                .copied()
        };
        let (mut spears, mut rams, mut horses, mut bows, mut javelins) = (0, 0, 0, 0, 0);
        for k in world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military())
            .map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            let p = self.profile(k);
            spears += usize::from(p.line == U::Spearman);
            rams += usize::from(p.siege);
            bows += usize::from(p.ranged && !p.siege);
            javelins += usize::from(p.line == U::Skirmisher);
            horses += usize::from(
                p.rider && rules::unit_cost(k).wood == 0 && rules::unit_cost(k).gold == 0,
            );
        }
        let (foe_riders, foe_bows, _) = self.foes_seen();
        let spears_wanted = if castle {
            (foe_riders * 4 / 5).min(soldiers / 2 + 4)
        } else {
            foe_riders + usize::from(foe_riders > 0) * 2
        }
        .min(160);
        let menace = self.start.under_threat(turn.now, turn.hz);
        let limit = match eco.age() {
            Age::Dark => 4,
            Age::Feudal if raided || menace => 14 + count,
            Age::Feudal => 12 + count / 2,
            // No ceiling beside full stores.
            _ if turn.bank.food > 1200 => 1500,
            _ => (30 + count * 3).min(900),
        };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        let rams_wanted = (soldiers / 22 + 1).min(14);
        let mut makers: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(
                        b.kind(),
                        B::Barracks | B::Stable | B::SiegeWorkshop | B::ArcheryRange
                    )
            })
            .collect();
        // The school nearest to the war fills first, and before that the school whose man helps the
        // army most: the reckoning of the last five seconds says which.
        let front = self.war.spearhead(20);
        let picks = self.war.picks.clone();
        let price_of = |kind: U, turn: &Turn<'_>| turn.unit_cost(kind);
        let choose = |school: B, turn: &Turn<'_>| {
            picks
                .iter()
                .filter(|p| p.0 == school && (castle || school == B::Barracks))
                .find(|p| turn.has(price_of(p.1, turn)))
                .map(|p| (p.1, p.2))
        };
        makers.sort_by_key(|b| {
            let far = front.map_or(0, |f| distance_squared(b.center(), f));
            let rank = if b.kind() == B::SiegeWorkshop {
                -1000
            } else {
                -(choose(b.kind(), turn).map_or(-9.0, |c| c.1) * 100.0) as i64
            };
            (rank, b.state.production_queue.len(), far, b.id())
        });
        // The best man of all is not lost for the price of a worse one.
        if castle
            && let Some(top) = picks.first()
            && let Some(second) = picks.iter().find(|p| p.0 != top.0)
            && top.2 > second.2 + 0.12
            && !turn.has(turn.unit_cost(top.1))
            && makers.iter().any(|b| b.kind() == top.0 && b.state.production_queue.is_empty())
        {
            let cost = turn.unit_cost(top.1);
            turn.save(cost);
        }
        for b in makers {
            let queue = b.state.production_queue.len();
            if matches!(b.kind(), B::Barracks | B::ArcheryRange | B::Stable)
                && let Some((kind, _)) = choose(b.kind(), turn)
                && (castle || eco.age() == Age::Feudal && spears >= spears_wanted)
            {
                let c = turn.unit_cost(kind);
                // Queues grow with the store of whatever this man costs.
                let lots = [(turn.bank.food, c.food), (turn.bank.wood, c.wood), (turn.bank.gold, c.gold)]
                    .into_iter()
                    .filter(|(_, need)| *need > 0)
                    .map(|(have, need)| have / need)
                    .min()
                    .unwrap_or(0);
                let deep = match lots {
                    0..=4 => 1,
                    5..=14 => 2,
                    15..=39 => 3,
                    _ => 5,
                };
                if crowded || queue >= deep || !turn.pay(c) {
                    continue;
                }
                spears += usize::from(self.profile(kind).line == U::Spearman);
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("muster"));
                continue;
            }
            if b.kind() == B::Stable {
                let Some(kind) = horse else { continue };
                if crowded
                    || queue >= 2
                    || horses * 2 >= soldiers + 8
                    || turn.bank.food < 160 + (soldiers as u32 * 2).min(300)
                {
                    continue;
                }
                let price = turn.unit_cost(kind);
                if turn.pay(price) {
                    horses += 1;
                    self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("outrider"));
                }
                continue;
            }
            if b.kind() == B::ArcheryRange {
                let deep = match turn.bank.gold {
                    1501.. => 4,
                    401.. => 2,
                    _ => 1,
                };
                // The wall first: more bows than blades only when the stores are full.
                let plenty = turn.bank.gold > 800 || turn.bank.wood > 900;
                if crowded || queue >= deep || (bows * 2 > soldiers + 6 && !plenty) {
                    continue;
                }
                let short = turn.bank.gold < if horseman.is_some() { 80 } else { 60 };
                let mut kind = bow;
                // Skirmishers against bowmen, and whenever the gold is out.
                if short || javelins * 2 < foe_bows.min(soldiers / 3) || kind.is_none() {
                    let spare = turn.bank.wood > 90 && turn.bank.food > 120;
                    kind = javelin.filter(|_| spare && (javelins * 3 < soldiers + 12 || plenty));
                }
                let Some(kind) = kind else { continue };
                if turn.pay(turn.unit_cost(kind)) {
                    bows += 1;
                    javelins += usize::from(Some(kind) == javelin);
                    self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("bow"));
                }
                continue;
            }
            if b.kind() == B::SiegeWorkshop {
                let Some(kind) = ram else { continue };
                if rams >= rams_wanted || queue > 0 || soldiers < 14 {
                    continue;
                }
                let price = turn.unit_cost(kind);
                if turn.pay(price) {
                    rams += 1;
                    self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other("ram"));
                } else if rams < 2 && soldiers >= 25 {
                    turn.save(price);
                }
                continue;
            }
            let deep = match turn.bank.food {
                2001.. => 5,
                901.. => 3,
                _ => 2,
            };
            if crowded || queue >= deep {
                continue;
            }
            if eco.age() == Age::Dark && !(raided && soldiers < 4) {
                continue;
            }
            // A second man in the queue only when money lies about.
            if queue > 0 && turn.bank.food < 250 {
                continue;
            }
            // Upgrades wait for no queue: one Barracks keeps its yard free for the next one.
            let affordable =
                |kind: Option<U>, turn: &Turn<'_>| kind.filter(|k| turn.has(turn.unit_cost(*k)));
            let kind = if spears < spears_wanted && spear.is_some() {
                affordable(spear, turn)
            } else {
                affordable(sword, turn).or_else(|| {
                    // Without gold the tide is made of spears.
                    let mass = (turn.bank.wood >= 25 && turn.bank.gold < 100)
                        || (turn.bank.wood > 220 && spears * 2 < soldiers + 6);
                    affordable(spear, turn).filter(|_| mass || (raided && soldiers < 12))
                })
            };
            let Some(kind) = kind else { continue };
            if turn.pay(turn.unit_cost(kind)) {
                spears += usize::from(Some(kind) == spear);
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
        let table = rules::technologies();
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        let (mut bows, mut riders) = (0, 0);
        for u in turn.world.my_units(None) {
            let p = self.profile(u.kind());
            bows += usize::from(p.ranged && !p.siege && u.is_military());
            riders += usize::from(p.rider && !p.ranged && u.is_military());
        }
        // One price at a time is put aside: five together stopped all training for minutes.
        let mut held = false;
        let mut begun: BTreeSet<u8> = BTreeSet::new();
        // The steel of the wall first, then the arrows, then what can wait.
        let head = STUDIES.iter().take(7).copied();
        let tail = STUDIES.iter().skip(7).copied();
        let arrows = ARROWS
            .iter()
            .filter(|(_, _, _, own)| bows >= *own)
            .map(|(tech, villagers, army, _)| (*tech, *villagers, *army, false));
        let lances = LANCES
            .iter()
            .filter(|(_, own)| riders >= *own)
            .map(|(tech, own)| (*tech, 45, 16, *own >= 10));
        for (tech, villagers, army, hold) in head.chain(arrows).chain(lances).chain(tail) {
            let horse = matches!(tech, Tech::LightCavalry | Tech::Hussar);
            if (horse && riders < 8)
                || begun.contains(&(tech as u8))
                || count < villagers
                || soldiers < army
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
                begun.insert(tech as u8);
                let order = Order::Research { building: place.id(), tech };
                self.send(turn, order, Ask::Study(tech));
            } else if hold && !held {
                held = true;
                turn.save(cost);
            }
        }
    }

    pub fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }
}
