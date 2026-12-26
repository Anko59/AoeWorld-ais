//! Spending, in order: defence, the next age, Villagers, houses, the land grab, soldiers.
use super::{Ai, Ask, Turn, around, dangerous, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, distance_squared, rules,
};
use std::collections::BTreeSet;

/// Research in the order wanted: fewest Villagers, fewest soldiers, and whether to save for it.
const STUDIES: [(Tech, usize, usize, bool); 30] = [
    (Tech::DoubleBitAxe, 16, 0, true),
    (Tech::HorseCollar, 24, 0, false),
    (Tech::ManAtArms, 0, 6, true),
    (Tech::Wheelbarrow, 34, 4, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::ScaleMailArmor, 28, 10, false),
    (Tech::Forging, 30, 10, false),
    (Tech::GoldMining, 34, 0, false),
    (Tech::BowSaw, 40, 6, false),
    (Tech::HeavyPlow, 45, 8, false),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 30, true),
    (Tech::Arson, 40, 20, false),
    (Tech::ChainMailArmor, 45, 20, true),
    (Tech::Squires, 45, 20, false),
    (Tech::IronCasting, 50, 24, true),
    (Tech::Gambesons, 50, 24, false),
    (Tech::HandCart, 60, 14, false),
    (Tech::Pikeman, 45, 20, false),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::GoldShaftMining, 70, 20, false),
    (Tech::CappedRam, 60, 40, false),
    (Tech::CropRotation, 70, 20, false),
    (Tech::TwoManSaw, 80, 20, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::Halberdier, 100, 70, false),
    (Tech::SiegeRam, 100, 80, false),
    (Tech::Masonry, 120, 80, false),
    (Tech::Guilds, 120, 80, false),
];

impl Ai {
    pub fn run_town(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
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
        let scout = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        let soldiers =
            world.my_units(None).iter().filter(|u| u.is_military() && u.kind() != scout).count();
        let age = eco.age();
        let dark = age == Age::Dark;
        let castle = age >= Age::Castle;
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let can = |kind: B| world.civilisation().is_none_or(|c| c.building_available(kind));
        let stock = eco.stockpile();
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();
        let studying =
            |tech: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));

        self.wildlife(turn, &villagers, &mut busy);
        self.shelter(turn, &villagers, &buildings, &mut busy);
        self.survey(turn, home, &buildings);
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);

        let towns = total(B::TownCenter);
        if towns == 0 {
            let at = villagers.first().map_or(home, Unit::tile);
            self.build(turn, B::TownCenter, at, 30, 8, &villagers, &mut busy);
        }

        // --- Men at the gate come before everything.
        let alarm = world
            .visible_enemies()
            .iter()
            .filter(|e| {
                dangerous(world, e) && buildings.iter().any(|b| near(b.center(), e.tile(), 12))
            })
            .take(40)
            .count();
        let threat = self.foe_strength(None);
        let defend = !dark && alarm > 0 && soldiers < alarm + 12;
        if defend {
            self.train(turn, eco, &buildings, soldiers, count, true);
        }

        // --- The next age.
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= 19 => Some((Tech::FeudalAge, 2.5)),
            Age::Feudal if count >= 27 => {
                Some((Tech::CastleAge, if count >= 36 { 5.0 } else { 2.5 }))
            }
            Age::Castle if count >= 90 && soldiers >= 30 && towns >= 3 => {
                Some((Tech::ImperialAge, 2.0))
            }
            _ => None,
        }
        .filter(|(t, _)| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        // Saved for only when it is near: a Town Center that stands still costs Villagers.
        let saving = next_age.is_some_and(|(tech, minutes)| {
            let price = turn.tech_cost(tech);
            let r = eco.state.recent_deliveries;
            let wait = |need: u32, have: u32, income: u64| {
                f64::from(need.saturating_sub(have)) / income.max(1) as f64
            };
            wait(price.food, stock.food, r[0]).max(wait(price.gold, stock.gold, r[2])) <= minutes
        });
        let mut hold_town = false;
        if saving && !defend && let Some((tech, _)) = next_age {
            let cost = turn.tech_cost(tech);
            let place = buildings.iter().find(|b| b.kind() == B::TownCenter && b.complete());
            if let Some(town) = place {
                if town.state.production_queue.is_empty() && turn.pay(cost) {
                    eprintln!("{}s {tech:?} with {count} Villagers {soldiers} soldiers", world.seconds());
                    let order = Order::Research { building: town.id(), tech };
                    self.send(turn, order, Ask::Study(tech));
                } else {
                    turn.save(cost);
                    // The first Town Center empties its queue for the click.
                    hold_town = stock.food >= cost.food && stock.gold >= cost.gold;
                }
            }
        }

        // --- Villagers without a pause, from every Town Center.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match age {
            Age::Dark => 23,
            Age::Feudal => 44,
            _ => (60 + 40 * done(B::TownCenter)).min(450),
        };
        let mut hired = queued;
        let mut first = true;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if std::mem::take(&mut first) {
                if hold_town {
                    continue;
                }
                if dark
                    && count >= 14
                    && queue <= 1
                    && !eco.has_researched(Tech::Loom)
                    && !studying(Tech::Loom)
                    && !self.lacks(turn, Tech::Loom)
                    && turn.pay(turn.tech_cost(Tech::Loom))
                {
                    let order = Order::Research { building: town.id(), tech: Tech::Loom };
                    self.send(turn, order, Ask::Study(Tech::Loom));
                    continue;
                }
            }
            if queue < 1 + usize::from(turn.bank.food > 250)
                && count + hired < cap
                && turn.pay(turn.unit_cost(U::Villager))
            {
                hired += 1;
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other);
            }
        }

        // --- Houses.
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let makers = done(B::Barracks) + done(B::SiegeWorkshop) + done(B::TownCenter);
        if (eco.free_population() as usize + 5 * open_house) < 3 + 2 * makers
            && open_house < 1 + count / 40
        {
            let at = self.build_place(turn, home, &buildings);
            self.build(turn, B::House, at, 22, 1 + usize::from(open_house == 0), &villagers, &mut busy);
        }

        // --- The camps of the first town.
        let food_low = stock.food < 150;
        if total(B::Mill) == 0 && (count >= 8 || food_low && count >= 5) {
            let at = world
                .resources_in(Some(R::Food), around(home, 16))
                .into_iter()
                .filter(|n| !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 9, 2, &villagers, &mut busy);
        }
        self.camps(turn, eco, home, count, &villagers, &buildings, &mut busy);

        // --- Fields.
        let farms = total(B::Farm);
        let wanted = self.farms_wanted(turn, home, count, age);
        let open_farms = buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        let first_things = !dark && (total(B::Barracks) == 0 || (!castle && total(B::Blacksmith) == 0));
        // No plank goes into fields beyond a few while the first Barracks is owed.
        let floor = if total(B::Barracks) == 0 {
            wanted.min(3)
        } else if first_things {
            wanted.min(6)
        } else {
            wanted
        };
        if farms < floor && open_farms < 3 + count / 30 {
            for _ in 0..1 + count / 50 {
                self.field(turn, home, &villagers, &buildings, &mut busy);
            }
        }

        // --- The land grab: its Town Centers are paid before anything but the first Barracks.
        let barracks = total(B::Barracks);
        if castle && barracks > 0 {
            self.grab(turn, eco, home, count, soldiers, &villagers, &buildings, &mut busy);
        }

        // --- The buildings the realm owes itself.
        let gold = world.nearest_resource(R::Gold, home).filter(|g| near(g.tile, home, 60));
        let feudal = !dark || studying(Tech::FeudalAge);
        let school_cap = match age {
            Age::Dark => 1,
            Age::Feudal => 2 + usize::from(stock.wood > 500),
            _ => (count / 9).clamp(3, 26) + if stock.food > 1500 && stock.wood > 400 { 6 } else { 0 },
        };
        let resting = buildings
            .iter()
            .filter(|b| b.kind() == B::Barracks && b.complete() && b.state.production_queue.is_empty())
            .count();
        let ladder: [(B, bool, TileCoord); 9] = [
            (B::Barracks, (feudal || count >= 15) && barracks == 0, self.gate(home)),
            (B::Blacksmith, !dark && total(B::Blacksmith) == 0, home),
            (B::Market, !dark && total(B::Market) == 0 && done(B::Mill) > 0, home),
            (B::Barracks, !dark && barracks < 2, self.gate(home)),
            (B::Barracks, castle && towns >= 2 && barracks < 4, self.gate(home)),
            (B::SiegeWorkshop, castle && count >= 55 && total(B::SiegeWorkshop) == 0, home),
            (B::University, castle && count >= 110 && total(B::University) == 0, home),
            (B::Barracks, castle && towns >= 3 && barracks < school_cap && resting < 2, self.front(home, &buildings)),
            (B::SiegeWorkshop, castle && count >= 130 && total(B::SiegeWorkshop) < 2, home),
        ];
        let mut owed = 0;
        for (kind, missing, at) in ladder {
            let blocked = self.no_site.get(&kind).is_some_and(|until| *until > turn.now);
            if !missing || !can(kind) || blocked {
                continue;
            }
            self.build(turn, kind, at, 26, 3, &villagers, &mut busy);
            owed += 1;
            if owed >= 2 {
                break;
            }
        }

        if !dark {
            self.towers(turn, count, &villagers, &buildings, &mut busy);
        }
        // Spare stone makes a Castle beside a town.
        if castle
            && count >= 80
            && can(B::Castle)
            && stock.stone >= 650
            && total(B::Castle) < 1 + towns / 3
        {
            let at = self.front(home, &buildings);
            self.build(turn, B::Castle, at, 20, 8, &villagers, &mut busy);
        }

        // --- Soldiers and studies.
        let urgent = !dark && (soldiers < if castle { 12 } else { 7 } || threat > soldiers as f64);
        if urgent && !defend {
            self.train(turn, eco, &buildings, soldiers, count, false);
        }
        if !dark && (soldiers >= 4 || count >= 24) {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        // Food for the Castle Age is not for more men than the guard.
        let hold = age == Age::Feudal && next_age.is_some() && stock.food < 1000 && soldiers >= 9;
        if !defend && !hold {
            self.train(turn, eco, &buildings, soldiers, count, false);
        }
        self.trade(turn, eco, &buildings, saving, towns);
        let owed_wood = !dark
            && (total(B::Barracks) == 0
                || total(B::Blacksmith) == 0 && !castle
                || castle && towns < 4 && stock.wood < 300);
        let seated = self.steward(turn, eco, &buildings, owed_wood);
        self.jobs(turn, eco, home, &villagers, &buildings, &seated, &mut busy);
    }

    /// The side of the town that looks at the enemy.
    pub fn gate(&self, home: TileCoord) -> TileCoord {
        self.known
            .values()
            .map(super::Known::center)
            .min_by_key(|k| (distance_squared(*k, home), *k))
            .map_or(home, |foe| toward(home, foe, 9))
    }

    /// Our town nearest to the war.
    pub fn front(&self, home: TileCoord, buildings: &[Building]) -> TileCoord {
        buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .min_by_key(|t| {
                let foe = self
                    .known
                    .values()
                    .map(|k| distance_squared(k.center(), *t))
                    .min()
                    .unwrap_or_else(|| distance_squared(home, *t));
                (foe, *t)
            })
            .unwrap_or(home)
    }

    /// Where the next House goes: round the towns in turn.
    fn build_place(&self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) -> TileCoord {
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        let tick = (turn.now / (20 * turn.hz)) as usize;
        towns.get(tick % towns.len().max(1)).copied().unwrap_or(home)
    }

    /// Whoever has an enemy close by runs under a roof, and comes out when it is quiet.
    fn shelter(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("shelter", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        let blades: Vec<TileCoord> = world
            .visible_enemies()
            .iter()
            .filter(|e| dangerous(world, e))
            .map(Unit::tile)
            .take(150)
            .collect();
        let roofs: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower))
            .collect();
        let guards: Vec<TileCoord> = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military())
            .map(Unit::tile)
            .collect();
        let mut room: Vec<usize> = roofs
            .iter()
            .map(|b| usize::from(b.garrison_capacity()).saturating_sub(b.garrison().len()))
            .collect();
        let mut ran = 0;
        for v in villagers {
            if blades.is_empty() || ran >= 20 {
                break;
            }
            let at = v.tile();
            let threats = blades.iter().filter(|b| near(**b, at, 6)).count();
            if threats == 0 || guards.iter().filter(|g| near(**g, at, 8)).count() > threats {
                continue;
            }
            let roof = roofs
                .iter()
                .enumerate()
                .filter(|(i, b)| near(b.center(), at, 16) && room[*i] > 0)
                .min_by_key(|(_, b)| (distance_squared(b.center(), at), b.id()))
                .map(|(i, b)| (i, b.id()));
            if let Some((i, id)) = roof {
                room[i] -= 1;
                busy.insert(v.id());
                ran += 1;
                self.belled.insert(id);
                self.send(turn, Order::Garrison { unit: v.id(), building: id }, Ask::Other);
            }
        }
        if !self.due("come out", turn.now, 6 * turn.hz) {
            return;
        }
        for b in roofs {
            if b.garrison().iter().any(|g| g.kind == U::Villager)
                && !blades.iter().any(|t| near(*t, b.center(), 11))
            {
                self.belled.remove(&b.id());
                self.send(turn, Order::BackToWork { building: b.id() }, Ask::Other);
            }
        }
    }

    fn trade(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
        towns: usize,
    ) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let castle = eco.age() >= Age::Castle;
        let building = market.id();
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
        let (wood, food, stone) = (cost(prices.wood), cost(prices.food), cost(prices.stone));
        let buy = |resource| Some(Order::MarketBuy { building, resource });
        let sell = |resource| Some(Order::MarketSell { building, resource });
        let price = turn.building_cost(B::TownCenter);
        let order = if castle && towns < 6 && s.stone < price.stone && s.gold >= stone + 150 {
            buy(TradeResource::Stone)
        } else if s.wood < 150 && s.gold >= wood + 150 {
            buy(TradeResource::Wood)
        } else if s.food < 150 && s.gold >= food + 150 {
            buy(TradeResource::Food)
        } else if s.food > 1000 && (s.gold < 200 || s.wood < 150) && prices.food > 25 && !saving {
            sell(TradeResource::Food)
        } else if s.wood > 900 && (s.gold < 600 || s.food < 300) && prices.wood > 25 {
            sell(TradeResource::Wood)
        } else if s.stone > 900 {
            sell(TradeResource::Stone)
        } else if s.gold > 1200 && s.food < 700 {
            buy(TradeResource::Food)
        } else if s.gold > 1200 && s.wood < 500 {
            buy(TradeResource::Wood)
        } else {
            None
        };
        if let Some(order) = order {
            self.send(turn, order, Ask::Other);
        }
        // Mountains of one thing and nothing of another: trade in lots.
        if castle && s.gold < 500 {
            for (resource, have) in [(TradeResource::Food, s.food), (TradeResource::Wood, s.wood)] {
                for _ in 0..(have.saturating_sub(2000) / 400).min(3) {
                    self.send(turn, Order::MarketSell { building, resource }, Ask::Other);
                }
            }
        }
    }

    /// Swords for food and a little gold; spears against riders and when the gold is out; rams.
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
        if age == Age::Dark {
            return;
        }
        let known = turn.research.clone();
        let options = |building: B| match world.civilisation() {
            Some(c) => c.training_options(building, age, &known),
            None => rules::training_options(building, age, &known),
        };
        let foot = options(B::Barracks);
        let of = |line: U| foot.iter().find(|k| rules::unit_profile(**k).line == line).copied();
        let spear = of(U::Spearman);
        let sword = of(U::Militia).or_else(|| {
            foot.iter()
                .find(|k| {
                    let p = rules::unit_profile(**k);
                    p.armed && !p.siege && !p.naval && p.line != U::Spearman
                })
                .copied()
        });
        let ram = options(B::SiegeWorkshop)
            .into_iter()
            .find(|k| rules::unit_profile(*k).line == U::BatteringRam);
        let (mut spears, mut rams) = (0, 0);
        for kind in world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military())
            .map(Unit::kind)
            .chain(buildings.iter().flat_map(|b| b.state.queued_units()))
        {
            let p = self.profile(kind);
            spears += usize::from(p.line == U::Spearman);
            rams += usize::from(p.siege);
        }
        let riders = self.foe_riders();
        let spears_wanted = (riders * 4 / 5).min(soldiers / 2 + 4).min(160);
        let limit = match age {
            Age::Feudal if raided => 30,
            Age::Feudal => 7 + count / 3,
            _ if turn.bank.food > 1200 => 1500,
            _ => (30 + count * 3).min(900),
        };
        let crowded = soldiers >= limit || (eco.state.food_upkeep_shortage && soldiers > 30);
        let rams_wanted = (soldiers / 18 + 1).min(14);
        let front = self.war.spearhead();
        let mut makers: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::Barracks | B::SiegeWorkshop))
            .collect();
        makers.sort_by_key(|b| {
            let far = front.map_or(0, |f| distance_squared(b.center(), f));
            (b.kind() == B::Barracks, b.state.production_queue.len(), far, b.id())
        });
        for b in makers {
            let queue = b.state.production_queue.len();
            if b.kind() == B::SiegeWorkshop {
                let Some(kind) = ram else { continue };
                if rams >= rams_wanted || queue > 0 || soldiers < 14 {
                    continue;
                }
                let price = turn.unit_cost(kind);
                if turn.pay(price) {
                    rams += 1;
                    self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other);
                } else if rams < 3 && soldiers >= 25 {
                    turn.save(price);
                }
                continue;
            }
            let deep = match turn.bank.food {
                2001.. => 5,
                901.. => 3,
                _ => 2,
            };
            if crowded || queue >= deep || queue > 0 && turn.bank.food < 250 {
                continue;
            }
            let affordable =
                |kind: Option<U>, turn: &Turn<'_>| kind.filter(|k| turn.has(turn.unit_cost(*k)));
            let kind = if spears < spears_wanted && spear.is_some() {
                affordable(spear, turn)
            } else {
                affordable(sword, turn).or_else(|| {
                    let mass = turn.bank.wood > 250 && spears * 2 < soldiers + 6;
                    affordable(spear, turn).filter(|_| mass || (raided && soldiers < 12))
                })
            };
            let Some(kind) = kind else { continue };
            if turn.pay(turn.unit_cost(kind)) {
                spears += usize::from(Some(kind) == spear);
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other);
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
        if !self.due("study", turn.now, 2 * turn.hz) {
            return;
        }
        let table = rules::technologies();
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
            } else if hold {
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
