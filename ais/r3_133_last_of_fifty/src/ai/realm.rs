//! Early Castle and the emergency economy from r3_126. Stables and mine access drive expansion.
use super::{Ai, Ask, Turn, around, near, table, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, distance_squared, rules,
};
use std::collections::BTreeSet;

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 26;

/// Every Town Center feeds Villagers for itself.
fn crowd(towns: usize) -> usize {
    (200 + 60 * towns.saturating_sub(3)).min(440)
}

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        self.towns = buildings.iter().filter(|b| b.complete() && b.kind()==B::TownCenter)
            .map(Building::center).collect();
        if !self.towns.is_empty() && !self.towns.contains(&home) {
            self.home = Some(self.towns[0]);
        }
        let units = world.my_units(None);
        let villagers: Vec<Unit> = units.iter().filter(|u| u.kind()==U::Villager).copied().collect();
        let hidden = buildings.iter().flat_map(|b| b.garrison()).filter(|g| g.kind==U::Villager).count();
        let count = villagers.len()+hidden;
        self.men.clear();
        self.archers = 0;
        self.rams = 0;
        for u in units.iter().filter(|u| (u.is_military() || u.kind()==U::Scout) && !u.state.auto_scout) {
            let p = self.book.traits(u.kind());
            if !p.naval {
                self.men.push(u.kind());
                self.archers += usize::from(p.ranged && !p.siege);
                self.rams += usize::from(p.siege);
            }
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
        let mut busy: BTreeSet<EntityId> = self.stuck.keys().copied().collect();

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
        // --- The town under attack: roofs first, then stone.
        self.refuge(turn, home, &villagers, &buildings, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);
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
            || self.war.alarm > soldiers as f32 * 0.85;
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT || (self.boxed && stock.food >= 550) => {
                Some((Tech::FeudalAge, 2.5))
            }
            Age::Feudal if count >= CASTLE_AT || (count >= 20 && stock.food >= 650) => {
                Some((Tech::CastleAge, if count >= 40 { 3.5 } else { 2.2 }))
            }
            // An older town put gold into a purse and left the food to the recruits: it stood in the
            // Castle Age for an hour beside 1,500 gold while others came with Champions.
            Age::Castle if count >= 75 && soldiers >= 28 && !hard_pressed => {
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
        let bare = castle && count >= 60 && soldiers * 6 < count && soldiers < 40;
        let alarm = self.war.alarm.ceil() as usize;
        let defend = alarm >= 3 && alarm > soldiers || self.worker_losses.len() > 2;
        let army_owed = castle && (soldiers < count / 6 || defend || soldiers < 7);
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
        }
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
        if castle && soldiers >= 4 {
            self.study(turn,eco,&buildings,count,soldiers);
        }
        if castle && !defend && (soldiers >= 10 || count < 32) {
            self.learn_trades(turn,eco,&buildings,!saving && !army_owed);
        }
        if castle && soldiers >= 14 && !defend {
            self.siege(turn,eco,&buildings,soldiers);
        }
        if army_owed || defend && !dark {
            self.train(turn,eco,&buildings,soldiers,count,defend);
        }
        // --- Villagers without a pause.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        // Pause growth when one in four is idle.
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
            if bare && at > 0 && (alarm >= 5 || turn.bank.food < 130)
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
        let stable = if can(B::Stable) { B::Stable } else { B::ArcheryRange };
        let yards = total(stable);
        let floor = if self.tight {2} else if dark {4} else if !castle {7}
            else if yards == 0 {8} else {(13 + 8*towns).min(10+6*yards)};
        let sow = farms < self.farm_goal.min(floor);
        if sow {
            self.field(turn,home,&villagers,&buildings,&mut busy);
        }

        // Stables under construction during the advance. Replacements follow the front.
        let goal = match count { 0..=41=>2,42..=69=>3,70..=102=>4,103..=155=>5,_=>6 };
        let gate = match towns {0|1=>0,2=>6,3=>14,4=>25,_=>42};
        let spread = castle && towns < goal && towns == done(B::TownCenter)
            && soldiers >= gate && (!defend || towns < 2);
        let stone = turn.building_cost(B::TownCenter).stone;
        let mine = self.near_gold(turn,home);
        let advancing = castle || studying(Tech::CastleAge);
        let feudal = !dark || studying(Tech::FeudalAge) || count >= 16;
        let ladder = [
            (B::Market, !dark && self.tight && total(B::Market)==0),
            (B::Barracks, feudal && barracks==0 && !self.tight),
            (B::MiningCamp, feudal && total(B::MiningCamp)==0 && mine.is_some()),
            (B::Blacksmith, !dark && total(B::Blacksmith)==0),
            (B::Market, !dark && total(B::Market)==0 && done(B::Mill)>0),
            (stable, (advancing || !dark && !ready(Tech::CastleAge)) && yards==0),
            (B::TownCenter, spread && towns<2 && stock.stone>=stone),
            (stable, advancing && yards<2),
            (B::SiegeWorkshop, castle && soldiers>=9 && total(B::SiegeWorkshop)==0),
            (B::TownCenter, spread && towns<4 && stock.stone>=stone),
            (B::ArcheryRange, castle && ranges==0 && (count>=48 || self.book.pikes)),
            (stable, castle && yards<(count/15).min(6)),
            (B::University, castle && count>=55 && total(B::University)+done(B::Castle)==0),
            (B::TownCenter, spread && stock.stone>=stone)
        ].map(|(k,need)| (k,need && can(k) && self.no_site.get(&k).is_none_or(|t| *t<=turn.now)));
        let front = self.war.goal.unwrap_or(home);
        let base = self.towns.iter().copied().min_by_key(|t| distance_squared(*t,front)).unwrap_or(home);
        if let Some(k) = self.start.owe(&ladder,turn.now,turn.hz) {
            let (at,r,h) = match k {
                B::MiningCamp => (mine.map_or(home,|m| m.tile),6,3),
                B::TownCenter => (if turn.has(turn.building_cost(k)) {
                    self.homestead(turn,home,&buildings)
                } else {home},14,7),
                B::Stable | B::ArcheryRange | B::SiegeWorkshop => (self.gate(base),21,4),
                _ => (home,23,3)
            };
            self.build(turn,k,at,r,h,&villagers,&mut busy);
        }
        if spread && stock.stone<stone && let Some(market)=buildings.iter().find(|b| b.kind()==B::Market && b.complete()) {
            let gold = rules::market_quote(eco.market_prices().stone,true);
            if turn.bank.gold>=gold && self.due("stone",turn.now,3*turn.hz) {
                self.send(turn,Order::MarketBuy {building:market.id(), resource:TradeResource::Stone},Ask::Other("stone"));
            }
            if towns < 4 { turn.bank.gold=turn.bank.gold.saturating_sub(gold); }
        }
        let margin = 4+2*(yards+ranges+towns+total(B::SiegeWorkshop)).min(32) as u32;
        if eco.free_population()+5*(open_house as u32)<margin && open_house<4+yards/5 {
            let at = self.towns.get(self.turns as usize/2 % towns.max(1)).copied().unwrap_or(home);
            self.build(turn,B::House,at,23,2,&villagers,&mut busy);
        }
        if castle {
            self.gold_line(turn,stock.gold,ore,home,count,&villagers,&buildings,&mut busy);
            if count>=65 && stock.stone<700 && total(B::Castle)<towns {
                self.quarry(turn,home,&villagers,&buildings,&mut busy);
            }
            self.forts(turn,home,count,&villagers,&buildings,&mut busy);
            if !army_owed {
                self.train(turn,eco,&buildings,soldiers,count,false);
            }
            let busy_stables = !self.rests(&buildings,stable);
            let plans = [
                (stable,if busy_stables { (count/10+2).min(34) } else {3}),
                (B::ArcheryRange, if self.rests(&buildings,B::ArcheryRange) {1} else {(count/25).min(14)}),
                (B::SiegeWorkshop,(soldiers/60+1).min(5)),
                (B::Blacksmith,usize::from(count>=82)+1),
            ];
            for (k,n) in plans {
                if total(k)<n && can(k) && turn.has(turn.building_cost(k))
                    && self.build(turn,k,base,24,3,&villagers,&mut busy) {break}
            }
            self.develop(turn,home,&villagers,&buildings,&mut busy);
        }
        if !sow && farms<self.farm_goal {
            self.field(turn,home,&villagers,&buildings,&mut busy);
        }
        self.trade(turn,eco,&buildings,saving,farmless,towns,castle && count>=80);
        if stock.food<500 && !farmless {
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

    /// Stewards distribute villagers within walking distance of each seat.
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
            // Keep both stables and villager queues fed.
            _ if s.gold > 900 && s.food < 700 && self.purse == 0 => {
                [68, if s.wood > 700 { 8 } else { 25 }, 5, 2]
            }
            _ if s.food > 4000 => [16, if s.wood > 2000 { 4 } else { 40 }, 42, 2],
            _ if s.wood > 900 => [49, 6, 43, 2],
            _ if s.gold > 1200 && s.food < 800 => [72, 22, 4, 2],
            _ if s.food > 1500 && s.gold < 400 => [30, 26, 42, 2],
            _ => [42, 24, 32, 2],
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
            let extra = weights[0].min(3);
            weights[0] -= extra;
            weights[3] += extra;
        }
        // All of them hear it at once: one a second left twelve towns with twelve old plans.
        let tell = self.due("steward", turn.now, 4 * turn.hz);
        for town in towns.iter().filter(|_| tell) {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && !bare && count < 230;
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
        // A realm office has a 100-tile domain but NO census cap. Fund a
        // new one only on the frontier. A redundant steward costs 13 knights.
        let staffed: Vec<_> = towns.iter()
            .filter(|t| t.garrison().iter().any(|g| g.kind == U::Steward))
            .map(|t| t.center()).collect();
        let empty: Vec<&&Building> = towns.iter()
            .filter(|t| !staffed.iter().any(|p| near(*p,t.center(),72)))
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
        if castle && roaming.is_empty() && !queued && !saving && !bare && count >= 90 {
            let cost = turn.unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 110
                    && soldiers >= 100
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
            // Gold beyond the next few riders is worth more as their food.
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
            let food_lots = if saving { 0 } else { lots(s.food, 1450) };
            for (resource, n) in
                [(TradeResource::Food, food_lots), (TradeResource::Wood, lots(s.wood, 850))]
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
    pub(super) fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }
}
