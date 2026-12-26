//! The realm: Stewards, Town Centers, ages, buildings, research and the training of the army.
//! Barracks, Blacksmith and Market carry the town to the Castle Age (r3_113); then Ranges put a wing
//! of bows behind the swords (r3_057), as large as the enemies seen deserve.
use super::{Ai, Ask, Turn, around, dangerous, near, table, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, distance_squared, rules,
};
use std::collections::BTreeSet;

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 26;

/// Every Town Center feeds Villagers for itself, without an end.
fn crowd(towns: usize) -> usize {
    (200 + 60 * towns.saturating_sub(3)).min(440)
}

/// Steel in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is
/// put aside when it cannot be paid at once. Axes and barrows are bought in purse.rs.
const STEEL: [(Tech, usize, usize, bool); 8] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::ScaleMailArmor, 24, 8, false),
    (Tech::Forging, 26, 8, false),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 30, true),
    (Tech::Arson, 34, 14, false),
    (Tech::ChainMailArmor, 40, 16, true),
];

/// What makes a bow a weapon, by the number of bows that carry it.
const ARROWS: [(Tech, usize, bool); 11] = [
    (Tech::Fletching, 5, false),
    (Tech::Crossbowman, 5, true),
    (Tech::BodkinArrow, 10, true),
    (Tech::Arbalester, 12, true),
    (Tech::Bracer, 20, false),
    (Tech::EliteSkirmisher, 12, false),
    (Tech::ThumbRing, 24, false),
    (Tech::HeavyCavalryArcher, 24, false),
    (Tech::PaddedArcherArmor, 20, false),
    (Tech::LeatherArcherArmor, 32, false),
    (Tech::Ballistics, 36, false),
];

const REST: [(Tech, usize, usize, bool); 19] = [
    (Tech::Squires, 40, 16, false),
    // Outriders are the smaller part of the army: their steel waits for that of the swords.
    (Tech::LightCavalry, 90, 60, false),
    (Tech::Bloodlines, 100, 70, false),
    (Tech::Hussar, 140, 100, false),
    (Tech::IronCasting, 45, 20, true),
    (Tech::Gambesons, 45, 20, false),
    (Tech::Pikeman, 45, 25, false),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::CappedRam, 60, 40, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::Halberdier, 100, 80, false),
    (Tech::SiegeRam, 100, 80, false),
    (Tech::Masonry, 120, 80, false),
    // Arrows of the roofs too.
    (Tech::Fletching, 90, 60, false),
    (Tech::BodkinArrow, 110, 80, false),
    (Tech::MurderHoles, 130, 90, false),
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
        // their foot, and sixty of them once counted as none.
        self.men = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && u.kind() != U::Scout && Some(u.id()) != self.war.spy)
            .map(Unit::kind)
            .collect();
        self.archers = 0;
        for kind in self.men.clone() {
            let p = self.profile(kind);
            self.archers += usize::from(p.ranged && !p.siege && !p.naval);
        }
        let soldiers = self.men.len();
        self.plots = buildings.iter().map(Building::footprint).collect();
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
        if castle && count >= 45 && self.due("timber", turn.now, 40 * turn.hz) {
            self.timber = self.has_forest(turn, home, count, &buildings);
        }
        self.dry = done(B::Market) > 0
            && self.start.wood < 700
            && logs < count * 2
            && !(castle && count >= 45 && self.timber);
        // A hungry army strikes at half speed and nobody new is trained.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(300));

        let ageing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        self.survey(turn, home, count, ageing);
        self.shelter(turn, home, &buildings);
        self.refuge(turn, home, &villagers, &buildings, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
        // The first hundred stone is the second Town Center's: before it stands a tower is only for
        // a town that is really bleeding.
        let two = total(B::TownCenter) >= 2 || eco.age() == Age::Imperial;
        if !dark && (two || self.worker_losses.len() >= 4 || stock.stone >= 325) {
            self.towers(turn, home, stock.stone, &villagers, &buildings, &mut busy);
        }
        // An ordinary start goes straight to the Castle Age; the odd ones have their own cures.
        if !castle && !self.tight && !self.dry && !farmless && !self.boxed && clock < 2700 {
            self.run_boom(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
            return;
        }

        // --- The next age, saved for only when it is near.
        let ready = |tech: Tech| {
            table().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let hard_pressed = self.worker_losses.len() >= 6
            || self.war.alarm_now(turn.now, turn.hz) > 0.6 * soldiers as f64;
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT || (self.boxed && stock.food >= 550) => {
                Some((Tech::FeudalAge, 2.5))
            }
            Age::Feudal if count >= CASTLE_AT || (count >= 20 && stock.food >= 650) => {
                Some((Tech::CastleAge, if count >= 40 { 3.5 } else { 2.2 }))
            }
            // An older town put gold into a purse and left the food to the recruits: it stood in the
            // Castle Age for an hour beside 1,500 gold while others came with Champions.
            Age::Castle if count >= 68 && soldiers >= 24 && !hard_pressed => {
                Some((Tech::ImperialAge, 2.5))
            }
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some_and(|(tech, reach)| {
            let price = turn.tech_cost(tech);
            self.start.save_for(price, eco, reach, turn.now, turn.hz)
        });
        // A rich town with a small army is a gift to its neighbours.
        let bare = castle && count >= 60 && soldiers * 5 < count * 2 && soldiers < 140;
        // An army owed by the census gets food before another field, camp or Villager. A young
        // Castle town still doubles every ten minutes: there one man for five is enough while
        // nobody comes.
        let calm = castle
            && count < 80
            && !self.start.under_threat(turn.now, turn.hz)
            && self.worker_losses.is_empty();
        let owed_men = if calm { count / 5 } else { count / 3 };
        let army_owed = !dark && soldiers < owed_men && soldiers < 120;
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
        self.stewards(turn, eco, &buildings, saving, count, soldiers, bare);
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
        // An age that is near is paid before the recruits, and so is the steel: behind them the
        // stores were always empty, and mail and iron came twenty minutes after the first swords.
        let mut clicked = false;
        self.purse = 0;
        if saving
            && !defend
            && let Some((tech, _)) = next_age
        {
            let cost = turn.tech_cost(tech);
            let yard = buildings.iter().find(|b| {
                b.kind() == B::TownCenter && b.complete() && b.state.production_queue.is_empty()
            });
            if let Some(town) = yard
                && stock.food >= cost.food
                && turn.bank.gold >= cost.gold
            {
                eprintln!("{clock}s {tech:?} with {count} Villagers, {soldiers} soldiers");
                let order = Order::Research { building: town.id(), tech };
                self.send(turn, order, Ask::Study(tech));
                clicked = true;
            } else {
                self.purse = cost.gold;
            }
            turn.save(cost);
        }
        if !dark && !defend {
            self.learn_trades(turn, eco, &buildings, !saving && !army_owed);
        }
        let steel = castle && !defend && soldiers >= 8;
        if steel {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        if castle && !defend && soldiers >= 20 && eco.free_population() >= 6 {
            self.open_forts(turn, eco, &buildings, soldiers);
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
        // Where every fourth Villager finds no work the next one is a swordsman.
        let jobless = villagers.iter().filter(|v| v.idle()).count();
        let cap = match age {
            _ if castle && count >= 45 && jobless * 4 > count => 0,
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
                if clicked || turn.bank.food < 50 || queue > 0 || castle {
                    continue;
                }
            }
            if (bare && at > 0 && (alarm >= 5 || turn.bank.food < 130))
                || (army_owed && stock.food < 260)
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

        // --- Fields up to the floor of this stage.
        let farms = total(B::Farm);
        let barracks = total(B::Barracks);
        let ranges = total(B::ArcheryRange);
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
        let gold = self.near_gold(turn, home).filter(|g| near(g.tile, home, 45));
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
        // The second town stands before the army does, the next ones behind a guard that grows.
        // (Twenty men and one for every two Villagers kept an older realm on one Town Center for a
        // quarter of an hour after the Castle Age.)
        let watch = match towns {
            0 | 1 => 0,
            2 => 12,
            3 => 24,
            _ => 40,
        };
        let settle = castle
            && towns > 0
            && towns < town_goal.max(2)
            && towns == done(B::TownCenter)
            && soldiers >= watch
            && !(emergency && threat && towns > 1);
        let short = castle && barracks < (count / 13).min(11);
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
            (B::ArcheryRange, spare_school && ranges == 0),
            (B::Stable, spare_school && total(B::Stable) == 0),
            (B::TownCenter, settle && towns < 2 && barracks > 0 && stock.stone >= price.stone),
            (B::Barracks, !dark && barracks < 2),
            (B::Barracks, castle && barracks < 3),
            // The wing behind the swords: its first men also shoot from under the roofs.
            (B::ArcheryRange, castle && count >= 52 && ranges == 0),
            (B::Stable, castle && count >= 60 && total(B::Stable) == 0),
            (B::SiegeWorkshop, settled && castle && count >= 45 && total(B::SiegeWorkshop) == 0),
            // The Imperial Age asks for it: behind five Barracks it came at minute 49, and the age
            // that could have been paid at 40 at 53.
            (B::University, castle && count >= 56 && total(B::University) + done(B::Castle) == 0),
            (B::TownCenter, settle && stock.stone >= price.stone),
            (B::Barracks, short),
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

        let makers = done(B::Barracks) + ranges + done(B::SiegeWorkshop) + done(B::TownCenter);
        let margin = 3 + 2 * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 + barracks / 5
        {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }

        // --- The first men of the army.
        let first = !dark && !defend && (soldiers < if count >= 24 { 12 } else { 8 } || threat || bare);
        if first {
            self.train(turn, eco, &buildings, soldiers, count, emergency);
        }
        if !steel && (soldiers >= 3 || count >= 24) {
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
            if barracks >= 5 && !self.rests(&buildings, B::ArcheryRange) {
                plans.push((B::ArcheryRange, (count / 32).clamp(1, 7), 3));
            }
            if !idle_schools || barracks < 4 {
                plans.push((B::Barracks, schools, 3));
            }
            if count >= 90 {
                plans.push((B::Stable, 3, 3));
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
            && soldiers * 2 >= count;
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
    pub(super) fn gate(&self, home: TileCoord) -> TileCoord {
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
            Age::Dark if self.starving && fed == 0 && has(B::Farm) == 0 => [5, 95, 0, 0],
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
            // Gold beside an empty larder arms nobody: a sword is five parts food to two of gold.
            _ if s.gold > 600 && s.food < 700 && self.purse == 0 => {
                [68, if s.wood > 700 { 8 } else { 25 }, 5, 2]
            }
            _ if s.food > 4000 => [16, if s.wood > 2000 { 4 } else { 40 }, 42, 2],
            _ if s.wood > 900 => [58, 6, 34, 2],
            _ if s.gold > 1200 && s.food < 800 => [72, 22, 4, 2],
            _ if s.food > 1500 && s.gold < 400 => [30, 26, 42, 2],
            _ => [54, 24, 20, 2],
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
        // All of them hear it at once: one a second left twelve towns with twelve old plans.
        let tell = self.due("steward", turn.now, 4 * turn.hz);
        for town in towns.iter().filter(|_| tell) {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && !bare && count < 225;
                    if report.weights != weights
                        || report.training != training
                        || report.cap != 100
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
        let mut s = eco.stockpile();
        // The purse of the Imperial Age is not for trading.
        s.gold = s.gold.saturating_sub(self.purse);
        let prices = eco.market_prices();
        let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
        let building = market.id();
        let buy = |resource| Some(Order::MarketBuy { building, resource });
        let sell = |resource| Some(Order::MarketSell { building, resource });
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
        let (wood, food, stone) = (cost(prices.wood), cost(prices.food), cost(prices.stone));
        let debt = self.start.owed.is_some_and(|(kind, _)| s.wood < turn.building_cost(kind).wood);
        // What the age costs is out of reach already.
        let reserve = 60;
        let plenty = if eco.age() == Age::Castle { 900 } else { 500 };
        let keep = if castle || forting {
            800
        } else if towns < 3 {
            200
        } else {
            100
        };
        let hungry = s.food
            < match (saving, castle) {
                (true, true) => 1100,
                (true, false) => 805,
                _ => 180,
            };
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
            || (!saving && s.gold > plenty && s.food < 700 && food < 300)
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

    /// What our people breaks forts with.
    fn ram_kind(&self, turn: &Turn<'_>, eco: &Economy) -> Option<U> {
        let known: Vec<Tech> = eco.researched().collect();
        let siege = match turn.world.civilisation() {
            Some(c) => c.training_options(B::SiegeWorkshop, eco.age(), &known),
            None => rules::training_options(B::SiegeWorkshop, eco.age(), &known),
        };
        siege
            .iter()
            .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
            .or_else(|| siege.iter().find(|k| rules::unit_profile(**k).range <= 2))
            .copied()
    }

    /// The rams of the hosts are paid before recruits, fields and camps. At the end of the line they
    /// never found 160 wood together: one ram was built in 115 minutes, and 972 of 1,534 fallen men
    /// died under the arrows of forts that nobody could break.
    fn open_forts(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
    ) {
        let Some(shop) = buildings
            .iter()
            .filter(|b| {
                b.kind() == B::SiegeWorkshop
                    && b.complete()
                    && b.state.production_queue.is_empty()
            })
            .min_by_key(|b| {
                let far = self.war.spearhead(20).map_or(0, |f| distance_squared(b.center(), f));
                (far, b.id())
            })
        else {
            return;
        };
        let Some(kind) = self.ram_kind(turn, eco) else { return };
        let mut rams = 0;
        for k in self
            .men
            .clone()
            .into_iter()
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            rams += usize::from(self.profile(k).siege);
        }
        if rams >= (soldiers / 40 + 2).min(8) {
            return;
        }
        let price = turn.unit_cost(kind);
        if turn.pay(price) {
            let order = Order::Train { building: shop.id(), kind };
            self.send(turn, order, Ask::Other("first ram"));
        } else {
            turn.save(price);
        }
    }

    /// Swords for food and a little gold in front; spears against riders, and whenever the gold is
    /// out; a wing of bows behind them; a few rams to open the forts.
    pub(super) fn train(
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
        // are exhausted. They fight beside the swords; they do not replace them.
        let horse = options(B::Stable).into_iter().find(|k| {
            let cost = rules::unit_cost(*k);
            cost.food > 0 && cost.wood == 0 && cost.gold == 0
                && rules::unit_counter_bonus(U::Spearman, *k) > 5
        });
        // None before the Castle Age: that gold is the age's.
        let range = if castle { options(B::ArcheryRange) } else { Vec::new() };
        let shot =
            |line: U| range.iter().find(|k| rules::unit_profile(**k).line == line).copied();
        let horseman = shot(U::CavalryArcher);
        let bow = shot(U::Archer).or(horseman);
        let javelin = shot(U::Skirmisher);
        let ram = self.ram_kind(turn, eco);
        self.war.ramless = castle && ram.is_none();
        let (mut spears, mut rams, mut horses, mut bows, mut javelins, mut feet) =
            (0, 0, 0, 0, 0, 0);
        for k in self
            .men
            .clone()
            .into_iter()
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            let p = self.profile(k);
            spears += usize::from(p.line == U::Spearman);
            rams += usize::from(p.siege);
            let shoots = p.ranged && !p.siege && !p.naval;
            bows += usize::from(shoots);
            feet += usize::from(shoots && !p.rider && p.line != U::Skirmisher);
            javelins += usize::from(p.line == U::Skirmisher);
            horses += usize::from(
                p.rider && rules::unit_cost(k).wood == 0 && rules::unit_cost(k).gold == 0,
            );
        }
        let (foe_riders, foe_bows, foe_blades) = self.foes_seen();
        let spears_wanted = if castle {
            (foe_riders * 4 / 5).min(soldiers / 2 + 4)
        } else {
            foe_riders + usize::from(foe_riders > 0) * 2
        }
        .min(160);
        // How many of a hundred men shoot: many against foot, few against lancers.
        let foes = foe_riders + foe_bows + foe_blades;
        let wing = if foe_riders * 2 > foes && foes >= 8 {
            18
        } else if foe_blades * 2 > foes && foes >= 8 {
            38
        } else {
            30
        };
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
        let rams_wanted = (soldiers / 20 + 2).min(16);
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
        // The school nearest to the war fills first; food-only horse use what is left.
        let front = self.war.spearhead(20);
        makers.sort_by_key(|b| {
            let far = front.map_or(0, |f| distance_squared(b.center(), f));
            // Outriders came first here once and ate the food of the swords.
            let rank = match b.kind() {
                B::ArcheryRange if bows * 100 < soldiers * wing / 2 => 0,
                B::Barracks => 1,
                B::ArcheryRange => 2,
                B::SiegeWorkshop => 3,
                _ => 4,
            };
            (rank, b.state.production_queue.len(), far, b.id())
        });
        for b in makers {
            let queue = b.state.production_queue.len();
            if b.kind() == B::Stable {
                let Some(kind) = horse else { continue };
                if crowded
                    || queue >= 2
                    || horses * 3 >= soldiers + 8
                    || turn.bank.food < if turn.bank.gold < 60 { 200 } else { 700 }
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
                let deep = if turn.bank.gold > 900 { 3 } else { 1 };
                // Gold that no sword can use, because the larder is empty, becomes bows.
                let glut = turn.bank.gold > 700 && turn.bank.wood > 300;
                if crowded
                    || queue >= deep
                    || soldiers < 12
                    || (bows * 100 >= (soldiers + 6) * if glut { 45 } else { wing })
                {
                    continue;
                }
                let bowed = foe_bows * 5 > foes * 2 && foe_bows >= 8;
                let spare = turn.bank.wood > 90 && turn.bank.food > 200;
                let kind = if spare && bowed && javelins * 4 < soldiers {
                    javelin
                } else if spare && turn.bank.gold < 60 && javelins * 7 < soldiers {
                    javelin
                } else if feet >= 16 && turn.bank.gold > 350 && foe_bows * 3 < foes {
                    horseman.or(bow)
                } else {
                    bow
                };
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
                } else if rams < 3 && soldiers >= 22 && !raided {
                    // Without rams no host leaves: 480 swords once died under towers and forts.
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
                    // Without gold the front is made of spears.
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
        // A price is put aside only when a minute of harvest brings it, and two at most.
        let (stock, flow) = (eco.stockpile(), eco.state.recent_deliveries);
        let mut held = 0;
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        // Riders in sight: the pike comes before all other steel, and its price is put aside.
        let cavalry = self.foes_seen().0 >= 8;
        let bows = self.archers;
        let pikes = [(Tech::Pikeman, 0, 10, true), (Tech::Halberdier, 0, 30, true)];
        let first = pikes.into_iter().filter(|_| cavalry);
        let arrows = ARROWS
            .into_iter()
            .filter(|(_, own, _)| bows >= *own)
            .map(|(tech, _, hold)| (tech, 0, 16, hold));
        let mut met: BTreeSet<u8> = BTreeSet::new();
        for (tech, villagers, army, hold) in first.chain(STEEL).chain(arrows).chain(REST) {
            if !met.insert(tech as u8)
                || count < villagers
                || soldiers < army
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
                || self.lacks(turn, tech)
            {
                continue;
            }
            let Some(row) = table().iter().find(|r| r.tech == tech) else { continue };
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
            } else if hold
                && held < 2
                && u64::from(cost.food) <= u64::from(stock.food) + flow[0]
                && u64::from(cost.gold) <= u64::from(stock.gold) + flow[2]
                && u64::from(cost.wood) <= u64::from(stock.wood) + flow[1]
            {
                held += 1;
                turn.save(cost);
            }
        }
    }

    pub(super) fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }
}
