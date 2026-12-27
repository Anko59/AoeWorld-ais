//! The realm: Stewards, Town Centers, ages, buildings, research and the training of the tide.
//! No Range, no Stable: Barracks, Blacksmith and Market carry the town to the Castle Age, and the
//! wood that others put into schools for bows and horses becomes more Barracks.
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

/// Research in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is
/// put aside when it cannot be paid at once.
/// (Axes, collars and barrows are bought by what they repay, see purse.rs.)
const STUDIES: [(Tech, usize, usize, bool); 30] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::ScaleMailArmor, 24, 8, false),
    (Tech::Forging, 26, 8, false),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 30, true),
    (Tech::Arson, 34, 14, false),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::Squires, 40, 16, false),
    (Tech::Fletching, 48, 16, false),
    (Tech::BodkinArrow, 75, 26, false),
    (Tech::MurderHoles, 90, 30, false),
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
    (Tech::Bracer, 120, 55, false),
    (Tech::Chemistry, 140, 80, false),
    (Tech::Architecture, 155, 110, false),
    (Tech::Guilds, 120, 80, false),
    (Tech::Hoardings, 150, 120, false),
];

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers: Vec<Unit> = turn.people.iter().filter(|u|u.kind()==U::Villager).copied().collect();
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let count = villagers.len() + hidden;
        // Only the scout himself is no soldier: some peoples start with a man of the same kind as
        // their foot, and sixty of them once counted as none.
        self.men = turn.people
            .iter()
            .filter(|u| u.is_military() && u.kind() != U::Scout && Some(u.id()) != self.war.spy)
            .map(Unit::kind)
            .collect();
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
        if count >= 16 && self.start.wood<1350 && self.due("timber", turn.now, 26 * turn.hz) {
            self.timber = self.has_forest(turn, home, count, &buildings);
        }
        // A visible forest does not mean usable timber. In particular a
        // far working camp can have no safe road back to this town.
        let remote = total(B::TownCenter) == 1 && count >= 23
            && logs < count && ore >= 55 && self.start.wood < 700;
        self.dry = done(B::Market) > 0 && logs < count * 2
            && (remote || (self.start.wood < 700 && !self.timber));
        // A hungry army strikes at half speed and nobody new is trained.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(300));

        let ageing = studying(Tech::FeudalAge) || studying(Tech::CastleAge);
        self.survey(turn, home, count, ageing);
        self.watch_gate(turn, home, &villagers, &buildings, &mut busy);
        self.give_up(turn, &villagers, &buildings, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
        if !dark {
            self.fortify(turn, home, count, castle, &villagers, &buildings, &mut busy);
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
            // The parent put gold into a purse and left the food to the recruits: it stood in the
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
        // An army owed by the census gets food before another field, camp or Villager.
        // The parent reached 151 Villagers but only 22 soldiers, all with empty stores.
        // A young Castle town still doubles every ten minutes: there one man for five is enough
        // while nobody comes.
        let calm = castle
            && count < 80
            && !self.start.under_threat(turn.now, turn.hz)
            && self.worker_losses.is_empty();
        // An ordinary Castle town is played ahead; the odd ones keep their own cures.
        let ordinary = castle && !self.dry && !self.tight && !farmless && !self.boxed;
        if ordinary {
            let debt = next_age.filter(|_| saving || count >= 60).map_or([0.0; 2], |(tech, _)| {
                let c = turn.tech_cost(tech);
                [f64::from(c.food), f64::from(c.gold)]
            });
            let room = crowd(done(B::TownCenter));
            self.look_ahead(turn, eco, &villagers, &buildings, home, room, debt);
        } else {
            self.course = None;
        }
        let owed_men = match self.course {
            Some(c) => (count as f64 * c.men) as usize,
            None if calm => count / 5,
            None => count / 3,
        };
        let army_owed = !dark && soldiers < owed_men && soldiers < 300
            && (castle || self.start.under_threat(turn.now,turn.hz) || soldiers<4);
        let foe_riders = self.foes_seen().0;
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
        // The Stewards train Villagers with the food that the plan has given to recruits.
        self.stewards(turn, eco, &buildings, saving, count, soldiers, bare || army_owed);
        if castle {
            self.settle(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
            self.vanguard(turn, soldiers, &villagers, &buildings, &mut busy);
        }

        let emergency =
            self.home_hit > 0 && turn.now < self.home_hit + 25 * turn.hz && soldiers < 24;
        let alarm = turn.enemies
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
        // Save the gold separately when the food can still grow the town.
        if !defend && !saving && soldiers >= 32
            && let Some((Tech::ImperialAge,_)) = next_age
            && (ore >= 80 || stock.gold >= 320 || stock.food > 850) {
            self.purse = turn.tech_cost(Tech::ImperialAge).gold;
            turn.bank.gold = turn.bank.gold.saturating_sub(self.purse);
        }
        // Until the Castle Age has its two buildings every plank is theirs: on a treeless start
        // a barrow and a pick put the Blacksmith off from minute 17 to 27 (r3_127-0).
        let grounded = castle || ready(Tech::CastleAge);
        // The second Town Center starts paying back immediately. Before
        // it, keep growing the first and pay only for vital fields or defence.
        let expand = castle && total(B::TownCenter)==1 && done(B::TownCenter)==1
            && count>=28 && done(B::Barracks)>0 && !defend && !hard_pressed
            && stock.stone>=turn.building_cost(B::TownCenter).stone
            && eco.free_population()>=2 && fed>=100 && !self.starving
            && (stock.wood>=200 || logs>=70 ||
                (done(B::Market)>0 && (ore>=60 || stock.gold>=260)));
        if expand {
            let price = turn.building_cost(B::TownCenter);
            // Leave all the reseeds available for this project. A later
            // logging camp used to cash them even on turns we were saving.
            if turn.bank.wood + 120 >= price.wood {
                let at = self.homestead(turn, home, &buildings);
                self.build(turn, B::TownCenter, at, 12, 8, &villagers, &mut busy);
            } else {
                turn.save(price);
            }
            turn.refunded = true;
        }
        if !dark && !defend && grounded && (castle || ageing) && !expand {
            self.learn_trades(turn, eco, &buildings, castle && !saving);
        }
        let steel = castle && !defend && soldiers >= 8;
        if steel {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        if castle && !defend && soldiers >= 20 && eco.free_population() >= 6 {
            self.open_forts(turn, eco, &buildings, soldiers);
        }
        // The Field Marshal: one General at the Castle nearest home, and the schools within his
        // reach recruit into his squads. Those schools are then left out of the town's training.
        let raised = !turn.world.my_units(Some(U::General)).is_empty();
        if castle && (raised || count >= 60 && soldiers >= 20) {
            let funding = self.commission(turn, eco, count, soldiers, defend);
            self.recruit(turn, eco, funding || saving || clicked, defend, count, soldiers);
        } else {
            self.staff.delegated.clear();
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
        if !expand && (self.starving || (castle && towns>1) ||
            (!castle && done(B::Market)>0 && done(B::Blacksmith)>0)) {
            self.coast(turn, home, fed, &villagers, &buildings, &mut busy);
        }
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
            let enough = total(B::LumberCamp)>=2 && towns==1 && castle;
            if !expand && (!enough || logs < count && !self.lean) {
                self.wood_line(turn, logs, home, count, stock.wood, &villagers, &buildings, &mut busy);
            }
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
        if !farmless && castle && self.lean {
            self.farm_goal = self.farm_goal.max(count*2/5);
        }
        if let Some(c) = self.course.filter(|_| !self.starving && !self.lean) {
            // A field for each hand that the plan sends after food, less those whom the wild feeds.
            let eaters = (count as f64 * (0.98 - c.wood - c.gold)) as usize;
            let (wild, _) = self.wild_food(turn, home);
            self.farm_goal = eaters.saturating_sub((wild / 120).min(10) as usize);
        }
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
        // (Twenty men and one for every two Villagers kept the parent on one Town Center for a
        // quarter of an hour after the Castle Age.)
        let watch = match towns {
            0 | 1 => 0,
            2 => 12,
            3 => 24,
            _ => 40,
        };
        let settle = castle
            && towns > 0 && !expand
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
            (B::Stable, spare_school && total(B::Stable) == 0),
            (B::ArcheryRange, spare_school && total(B::ArcheryRange) == 0),
            (B::TownCenter, settle && towns < 2 && barracks > 0 && stock.stone >= price.stone),
            (B::Barracks, !dark && barracks < 2),
            (B::Barracks, castle && barracks < 3),
            (B::Stable, castle && count >= 85 && total(B::Stable) == 0),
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

        let makers = done(B::Barracks) + done(B::SiegeWorkshop) + done(B::TownCenter);
        let margin = 3 + 2 * makers as u32;
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 + barracks / 5
        {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }

        // --- The first men of the tide.
        // In the Feudal Age a handful is enough while nobody comes: thirty Men-at-Arms once ate
        // the price of the Castle Age twice over.
        let menace = self.start.under_threat(turn.now, turn.hz) || !self.worker_losses.is_empty();
        let quota = match age {
            Age::Feudal if !menace => 4,
            _ if count >= 24 => 12,
            _ => 8,
        };
        let first = !dark && !defend && (soldiers < quota || threat || bare);
        if first {
            self.train(turn, eco, &buildings, soldiers, count, emergency);
        }
        if !steel && (castle || menace && grounded) && (soldiers >= 3 || count >= 24) {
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
            if count >= 36 && total(B::Castle) < towns && can(B::Castle) && stock.stone < 700 {
                self.quarry(turn, home, &villagers, &buildings, &mut busy);
            }
            if towns >= 2 && !sowing && stock.wood > 270 && !self.woodless {
                self.close_gap(turn, home, &villagers, &buildings, &mut busy);
            }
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
        // The same holds while its buildings still lack: the Market turns the food into planks.
        let hold = age == Age::Feudal
            && !emergency
            && stock.food < 1200
            && (!menace || next_age.is_some() && soldiers * 2 >= count);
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
    pub(super) fn gate(&self,home: TileCoord) -> TileCoord {
        self.known
            .values()
            .map(super::Known::center)
            .min_by_key(|k| (distance_squared(*k, home), *k))
            .map_or(home, |foe| toward(home, foe, 10))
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
        if let Some(c) = self.course.filter(|_| castle) {
            let (wood, gold) = ((c.wood * 100.0).round() as u8, (c.gold * 100.0).round() as u8);
            weights = [98 - wood - gold, wood, gold, 2];
        }
        // No plan can add workers to farmland that does not exist.
        // On timber-poor ground the mine must buy the first fields.
        if castle && self.lean && has(B::Farm)*4 < count && s.wood<240 {
            weights = if self.dry { [45, 10, 43, 2] } else { [40, 37, 21, 2] };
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
        if castle && count>=36 && s.stone<700 && has(B::Castle)<towns.len() {
            let extra=weights[0].min(if has(B::Castle)==0 {8} else {4});
            weights[0] -= extra;
            weights[3] += extra;
        }
        // All of them hear it at once: one a second left twelve towns with twelve old plans.
        let tell = self.due("steward", turn.now, 4 * turn.hz);
        for town in towns.iter().filter(|_| tell) {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    // Steward training also buys fishing ships. A coastal town
                    // with enough ships uses our own villager queues.
                    let training = castle && !saving && !bare && count < 225
                        && (has(B::Dock)==0 || turn.people.iter().filter(|u|u.kind()==U::FishingShip).count()<4);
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
        let town_due = castle && towns==1 && s.stone>=turn.building_cost(B::TownCenter).stone
            && s.wood<turn.building_cost(B::TownCenter).wood;
        let order = if town_due && !self.starving && s.gold>=wood+20 {
            buy(TradeResource::Wood)
        } else if self.dry && s.wood < 400 && s.gold >= wood + 20 && !(saving && s.wood > 120)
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
            let food_lots = if saving { 0 } else { lots(s.food, if s.gold<120 {650} else {1750}) };
            for (resource, n) in
                [(TradeResource::Food, food_lots), (TradeResource::Wood, lots(s.wood, if s.gold<120 {550} else {1050}))]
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
        // are exhausted. They fight beside the tide; they do not replace its swords.
        let horse = options(B::Stable).into_iter().find(|k| {
            let cost = rules::unit_cost(*k);
            *k != U::Scout && cost.food > 0 && cost.wood == 0 && cost.gold == 0
                && rules::unit_counter_bonus(U::Spearman, *k) > 5
        });
        let ram = {
            let siege = options(B::SiegeWorkshop);
            siege
                .iter()
                .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
                .or_else(|| siege.iter().find(|k| rules::unit_profile(**k).range <= 2))
                .copied()
        };
        self.war.ramless = castle && ram.is_none();
        let (mut spears, mut rams, mut horses) = (0, 0, 0);
        for k in self
            .men
            .clone()
            .into_iter()
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            let p = self.profile(k);
            spears += usize::from(p.line == U::Spearman);
            rams += usize::from(p.siege);
            horses += usize::from(
                p.rider && rules::unit_cost(k).wood == 0 && rules::unit_cost(k).gold == 0,
            );
        }
        let (foe_riders, _, _) = self.foes_seen();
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
        let rams_wanted = (soldiers / 20 + 2).min(16);
        let mut makers: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(b.kind(), B::Barracks | B::Stable | B::SiegeWorkshop)
                    && !self.staff.delegated.contains(&b.id())
            })
            .collect();
        // The Barracks nearest to the war fill first; food-only horse use what is left.
        let front = self.war.spearhead(20);
        makers.sort_by_key(|b| {
            let far = front.map_or(0, |f| distance_squared(b.center(), f));
            // Outriders came first here once and ate the food of the swords.
            let rank = match b.kind() {
                B::Barracks => 0,
                B::SiegeWorkshop => 1,
                _ => 2,
            };
            (rank, b.state.production_queue.len(), far, b.id())
        });
        let mut batches=std::collections::BTreeMap::<U,Vec<EntityId>>::new();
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
                affordable(spear, turn).or_else(||affordable(sword,turn))
            } else {
                affordable(sword, turn).or_else(|| {
                    // Without gold the tide is made of spears.
                    let can_spare_wood = !castle || turn.bank.wood >= 180 || raided;
                    let need = raided || spears < spears_wanted + soldiers/5 + 6
                        || turn.bank.food > 750 || sword.is_none();
                    let mass = can_spare_wood && need;
                    affordable(spear, turn).filter(|_| mass || (raided && soldiers < 12))
                })
            };
            let Some(kind) = kind else { continue };
            if turn.pay(turn.unit_cost(kind)) {
                spears += usize::from(Some(kind) == spear);
                batches.entry(kind).or_default().push(b.id());
            }
        }
        for (kind,sites) in batches {
            for ids in sites.chunks(24) {
                self.send(turn, Order::TrainBatch { buildings: ids.to_vec(), kind }, Ask::Other("levy"));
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
        let pikes = [(Tech::Pikeman, 0, 10, true), (Tech::Halberdier, 0, 30, true)];
        let first = pikes.into_iter().filter(|_| cavalry);
        let mut met: BTreeSet<u8> = BTreeSet::new();
        for (tech, villagers, army, hold) in first.chain(STUDIES) {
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

    pub(super) fn lacks(&self,turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }
}
