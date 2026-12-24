//! The realm: Stewards, Town Centers, ages, buildings, research, training, shelter, hunting.
use super::{ Ai, Ask, Turn, around, near, toward };
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, TileRect, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{ BTreeMap, BTreeSet };

const FEUDAL_AT: usize = 18;
const CASTLE_AT: usize = 26;

/// Economy techs pay back early. Combat upgrades are ranked by the army
/// they would affect, using the civilisation's technology rows.
const ECONOMY_STUDIES: [(Tech, usize, f64); 13] = [
    (Tech::DoubleBitAxe, 16, 13.0),
    (Tech::HorseCollar, 20, 10.0),
    (Tech::Wheelbarrow, 28, 12.0),
    (Tech::GoldMining, 28, 8.0),
    (Tech::BowSaw, 36, 16.0),
    (Tech::HeavyPlow, 40, 12.0),
    (Tech::HandCart, 65, 14.0),
    (Tech::GoldShaftMining, 50, 9.0),
    (Tech::TwoManSaw, 65, 12.0),
    (Tech::CropRotation, 64, 10.0),
    (Tech::Loom, 10, 8.0),
    (Tech::Guilds, 66, 8.0),
    (Tech::Ballistics, 36, 6.0),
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
        let army = world.my_units(None);
        let soldiers = army.iter().filter(|u| super::intel::fighter(u) && !u.kind().is_naval())
            .count().saturating_sub(1);
        let ranged = army.iter().filter(|u| u.is_military() && !u.kind().is_naval()
            && super::intel::profile(world, u.kind()).range >= 3).count();
        let studying =
            |tech: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
        let age = eco.age();
        let dark = age == Age::Dark;
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let stock = eco.stockpile();
        let range_available = world.civilisation().is_none_or(|c| c.has_training(B::ArcheryRange, |k| {
            super::intel::profile(world, k).range >= 3
        }));
        let ranged_raid = self.intel.ranged_pressure >= 6.0;
        let guard_goal = if ranged_raid { 10 } else { 6 };
        let arming = age == Age::Feudal && range_available && ranged < guard_goal;
        let mut busy: BTreeSet<EntityId> = BTreeSet::new();

        self.shelter(turn, &buildings, &villagers, &mut busy);
        self.wildlife_guard(turn, &villagers, &mut busy);

        // --- The next age.
        let tree = technology_tree(world);
        let ready = |tech: Tech| {
            tree.iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let next_age = match age {
            Age::Dark if count >= FEUDAL_AT => Some(Tech::FeudalAge),
            Age::Feudal if count >= CASTLE_AT && (soldiers >= 4 || count >= 31)
                && (!arming || count >= 40 && stock.food >= 1050 && !ranged_raid) => {
                Some(Tech::CastleAge)
            }
            Age::Castle if count >= 80 && soldiers >= 30 => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|t| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8))
            && !self.lacks(turn, *t));
        let saving = next_age.is_some();

        self.stewards(turn, eco, &buildings, saving, count);

        let emergency = self.home_hit > 0 && turn.now < self.home_hit + 25 * turn.hz && soldiers < 16;
        let advancing = studying(Tech::CastleAge);
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        // Preserve the Castle savings once a few bows are on duty. If riders
        // or archers are approaching, arm the town before the first hit.
        let alarm = self.intel.home_pressure.ceil() as usize;
        let defend = emergency || soldiers < alarm.min(16)
            || arming && done(B::ArcheryRange) > 0 && (stock.food > 90 || ranged_raid)
            || (!dark && soldiers < 4 && done(B::ArcheryRange) > 0 && !saving && stock.food > 100);
        if defend {
            self.train(turn, eco, &buildings, soldiers, count);
        }
        // --- Villagers without a pause: by hand until the Stewards take over in the Castle Age.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = match age {
            Age::Dark => FEUDAL_AT + 5,
            Age::Feudal => 42,
            _ => 170,
        };
        let mut aged = false;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if dark && count >= 10 && count<FEUDAL_AT && queue <= 1
                && !eco.has_researched(Tech::Loom) && !studying(Tech::Loom)
                && !self.bad_techs.contains_key(&(Tech::Loom as u8))
                && !self.lacks(turn, Tech::Loom) && turn.pay(turn.tech_cost(Tech::Loom)) {
                let order = Order::Research { building: town.id(), tech: Tech::Loom };
                self.send(turn, order, Ask::Study(Tech::Loom));
                continue;
            }
            if let Some(tech) = next_age
                && !aged
            {
                aged = true;
                let cost = turn.tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    let order = Order::Research { building: town.id(), tech };
                    self.send(turn, order, Ask::Study(tech));
                    continue;
                }
                turn.save(cost);
                // While the price is far off a Villager pays for itself.
                if turn.bank.food < 50 || queue > 0 {
                    continue;
                }
            }
            if queue < 1 + usize::from(turn.bank.food > 200)
                && count + queued < cap
                && turn.pay(turn.unit_cost(U::Villager))
            {
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other("villager"));
            }
        }

        // --- Buildings.
        self.finish_foundations(turn, &villagers, &buildings, &mut busy);
        let towns = total(B::TownCenter);
        if towns == 0 && castle && stock.stone >= 100 {
            let at = villagers.first().map_or(home, Unit::tile);
            self.build(turn, B::TownCenter, at, 30, 8, &villagers, &mut busy);
        }
        // Trade out of a bad forest start while the town still has timber.
        // The Market only needs a Mill, so it needn't wait for a Barracks.
        let poor_wood = eco.state.recent_deliveries[1] < (count as u64 * 5).max(115);
        let urgent_market = !dark && total(B::Market) == 0 && done(B::Mill) > 0
            && (farmless || stock.gold > 400 || poor_wood && eco.state.recent_deliveries[1] < 65);
        if urgent_market {
            self.build(turn, B::Market, home, 24, 4, &villagers, &mut busy);
        }
        if total(B::LumberCamp) == 0
            && let Some(tree) = world.nearest_resource(ResourceKind::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            self.build(turn, B::LumberCamp, tree.tile, 6, hands, &villagers, &mut busy);
        }
        if count >= 20 && eco.state.recent_deliveries[1] < 65
            && self.due("new camps", turn.now, 24 * turn.hz) {
            self.new_camps(turn, eco, home, &villagers, &buildings, &mut busy);
        }
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let makers: usize = [B::ArcheryRange, B::Barracks, B::TownCenter, B::Stable, B::SiegeWorkshop, B::Dock, B::Castle]
            .into_iter().map(done).sum();
        let margin = 1 + makers as u32 + if castle { 5 } else { 0 };
        if eco.free_population() + 5 * (open_house as u32) < margin && open_house < 4 {
            self.build(turn, B::House, home, 20, 1, &villagers, &mut busy);
        }
        if count >= 8 && total(B::Mill) == 0 {
            let at = world
                .resources_in(Some(ResourceKind::Food), around(home, 16))
                .into_iter()
                .filter(|n| !world.known_water(n.tile))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, &villagers, &mut busy);
        }
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        if (dark && studying(Tech::FeudalAge)) || !dark || stranded {
            if total(B::MiningCamp) == 0
                && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, B::MiningCamp, gold.tile, 5, 2, &villagers, &mut busy);
            }
            if total(B::Barracks) == 0 {
                self.build(turn, B::Barracks, home, 20, 3, &villagers, &mut busy);
            }
        }
        let ranges = total(B::ArcheryRange);
        if !dark && ranged_raid && total(B::WatchTower) < 2 && stock.stone >= 125 {
            let bow = self.intel.contacts.values().filter(|c| {
                near(c.tile, home, 32) && turn.now < c.seen + 12 * turn.hz
                    && self.intel.enemy_profile(c.kind, c.mounted).range >= 3
            }).min_by_key(|c| distance_squared(c.tile, home));
            if let Some(bow) = bow {
                let post = toward(home, bow.tile, if near(home, bow.tile, 12) { 4 } else { 9 });
                if !buildings.iter().any(|b| b.kind() == B::WatchTower && near(b.center(), post, 7)) {
                    self.build(turn, B::WatchTower, post, 9, 6, &villagers, &mut busy);
                }
            }
        }
        let farms = total(B::Farm);
        // Keep the first field crew small enough that the first Range still gets paid.
        // As soon as there is cover, prepare to feed the next two Town Centers.
        let transition = !dark || studying(Tech::FeudalAge) || (count >= 14 && stock.food < 100);
        let mut goal = 0;
        if transition && !farmless && done(B::Mill) > 0 {
            let berries: u32 = world.resources_in(Some(ResourceKind::Food), around(home, 17))
                .iter().filter(|n| !world.known_water(n.tile)).map(|n| u32::from(n.remaining)).sum();
            let target = if castle {
                (8 * towns + soldiers / 14 + 8).max(count / 3).min(count * 44 / 100)
            } else if saving || advancing { count * 45 / 100 } else { count * 39 / 100 };
            goal = target.saturating_sub((berries / 140) as usize);
            if stock.food > 1400 { goal = goal.min(count / 4); }
            if stock.food > 600 && total(B::Market) == 0 { goal = 0; }
        }
        let floor = if ranges == 0 { if stock.food < 90 { 3 } else { 1 } } else if total(B::Market) == 0 { 4 }
            else if !castle { 9 } else { 11 + 4 * (towns.saturating_sub(1)) };
        if farms < goal.min(floor) {
            self.field(turn, &villagers, &buildings, &mut busy);
        }
        if !dark {
            if done(B::Barracks) > 0 && ranges == 0 && (!farmless || total(B::Market) > 0) {
                self.build(turn, B::ArcheryRange, home, 24, 4, &villagers, &mut busy);
            }
            if done(B::Barracks) > 0 && ranges == 1 {
                self.build(turn, B::ArcheryRange, home, 24, 3, &villagers, &mut busy);
            }
            if !urgent_market && total(B::Market) == 0 && done(B::Mill) > 0 {
                self.build(turn, B::Market, home, 24, 3, &villagers, &mut busy);
            }
            if total(B::Blacksmith) == 0 && (!arming || ranged >= 3 || !range_available) {
                self.build(turn, B::Blacksmith, home, 24, 3, &villagers, &mut busy);
            }
        }
        if castle {
            // Conquest pays for itself: anchor a new Steward economy in a realm we finished,
            // but only with a full treasury and no enemy nearby. Never let this reserve starve
            // the ordinary farms, ranges or the first four Town Centers.
            if towns < 6 && towns >= 4 && stock.food > 500 && stock.wood > 400
                && stock.gold > 300 && stock.stone >= 100
                && let Some(at) = self.war.conquered.first().copied()
                && world.land_reachable(home, at)
                && !world.visible_enemies().iter().any(|e| near(e.tile(), at, 28))
            {
                if self.build(turn, B::TownCenter, at, 18, 7, &villagers, &mut busy) {
                    self.war.conquered.remove(0);
                }
            }
            if towns < 4 && towns > 0 && towns == done(B::TownCenter)
                && (!ranged_raid || soldiers as f64 >= self.intel.home_pressure + 10.0)
                && (towns == 1 || count >= 20 * towns) && stock.stone >= 100 {
                let at = if turn.bank.wood >= 240 { self.expansion(turn, home, &buildings) } else { home };
                self.build(turn, B::TownCenter, at, 14, 7, &villagers, &mut busy);
            }
            if total(B::SiegeWorkshop) == 0 && soldiers >= 7 {
                self.build(turn, B::SiegeWorkshop, home, 28, 4, &villagers, &mut busy);
            }
        }
        if farms >= floor && farms < goal {
            self.field(turn, &villagers, &buildings, &mut busy);
        }
        let flexible = castle || !dark && (ranges == 0 && done(B::Barracks) > 0
            || soldiers >= 7 && self.intel.home_pressure >= 5.0);
        if flexible {
            if self.due("counter layouts", turn.now, 6 * turn.hz) {
                self.roster.site = self.counter_building(turn, eco, &buildings, count);
            }
            if let Some(site) = self.roster.site
                && self.build(turn, site, home, 28, 3, &villagers, &mut busy)
            {
                self.roster.site = None;
            }
        }
        if castle {
            if total(B::SiegeWorkshop) < 2 && count >= 64 {
                self.build(turn, B::SiegeWorkshop, home, 30, 3, &villagers, &mut busy);
            } else if total(B::University) == 0 && count >= 60 {
                self.build(turn, B::University, home, 30, 3, &villagers, &mut busy);
            }
        }
        if count >= 20 && (!arming || done(B::ArcheryRange) >= 2)
            && self.due("new camps", turn.now, 24 * turn.hz)
        {
            self.new_camps(turn, eco, home, &villagers, &buildings, &mut busy);
        }
        self.trade(turn, eco, &buildings, saving);
        self.shore_economy(turn, eco, home, &villagers, &buildings, &mut busy, soldiers);
        if castle || advancing || (!dark && !arming && !saving && (stock.food > 280 || emergency)) {
            self.study(turn, eco, &buildings, count, soldiers);
        }
        if !defend {
            self.train(turn, eco, &buildings, soldiers, count);
        }
        // An Outpost sees 20 tiles, often enough to reveal the opposite bank
        // and make the entire bridge footprint legal. Do this before the army
        // arrives and occupies the shore.
        if castle && soldiers >= 12 && turn.bank.wood >= 80 && turn.bank.stone >= 5
            && total(B::Outpost)<10 && self.due("survey",turn.now,55*turn.hz) {
            let (w, h) = world.map_size();
            let aim = self.known.values().filter(|k|k.kind == B::TownCenter)
                .min_by_key(|k|distance_squared(k.center(), home)).map_or(
                    TileCoord::new(w - 1 - home.x, h - 1 - home.y), |k|k.center());
            if !world.land_reachable(home, aim)
                && let Some(bank) = world.land_frontier(home, aim)
                && !buildings.iter().any(|b|b.kind() == B::Outpost && near(b.center(), bank, 12))
                && !self.known.values().any(|k|near(k.center(), bank, 16))
                && (-3..=3).any(|dx|(-3..=3).any(|dy|world.known_water(TileCoord::new(bank.x + dx, bank.y + dy)))) {
                self.build(turn, B::Outpost, bank, 3, 1, &villagers, &mut busy);
            }
        }
        self.crews(turn, eco, &villagers, &buildings, &mut busy);
        self.hands(turn, home, &villagers, &buildings, dark, &mut busy);
    }

    /// Where the next Town Center goes: a gold or wood field away from the other towns, on the
    /// near side of the map from the enemy.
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
                    && (!world.land_known(home) || world.land_reachable(home, toward_tile(n.tile, home)))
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
        saving: bool,
        count: usize,
    ) {
        let s = eco.stockpile();
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let farms = buildings.iter().filter(|b| b.kind() == B::Farm && b.complete()).count();
        let income = eco.state.recent_deliveries;
        let food_crunch = s.food < 225 && count >= 16 && income[0] < count as u64 * 8;
        let weights: [u8; 4] = match age {
            Age::Dark if buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == Tech::FeudalAge)) => {
                [30, 45, 25, 0]
            }
            Age::Dark if saving => [74, 26, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            _ if turn.world.civilisation().is_some_and(|c| !c.building_available(B::Farm)) => [23, 36, 41, 0],
            _ if food_crunch && farms >= count / 4 && (s.wood > 100 || income[1] >= count as u64 * 4) => [62, 24, 14, 0],
            _ if food_crunch && farms < count / 5 && s.wood < 190 => [29, 55, 16, 0],
            _ if s.wood < 230 && s.gold > 450 => [42, 55, 3, 0],
            _ if s.wood < 165 => [33, 50, 17, 0],
            _ if s.food < 200 && s.gold > 600 => [59, 38, 3, 0],
            Age::Feudal if saving => [53, 33, 14, 0],
            Age::Feudal => [45, 33, 22, 0],
            _ if s.wood > 900 => [52, 8, 38, 2],
            _ if s.gold > 1500 && s.food < 600 => [65, 27, 6, 2],
            _ if s.food > 1500 && s.gold < 500 => [32, 30, 36, 2],
            _ => [45, 28, 25, 2],
        };
        let towns: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .collect();
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = castle && !saving && count < 165;
                    if (report.weights != weights || report.training != training || report.cap != 100)
                        && self.due("steward", turn.now, 2 * turn.hz)
                    {
                        let order = Order::StewardSettings {
                            unit: seat.id,
                            weights,
                            cap: 100,
                            training,
                        };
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
        if castle && roaming.is_empty() && !queued && !saving && count >= 40 {
            let cost = turn.unit_cost(U::Steward);
            let town = empty.iter().min_by_key(|t| t.state.production_queue.len());
            if let Some(town) = town {
                if turn.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(turn, order, Ask::Other("new steward"));
                } else if count >= 96 && turn.bank.food > 360 {
                    // Half of the price is put aside so that the army does not eat it all.
                    let mut half = cost;
                    half.food /= 2;
                    half.gold /= 2;
                    turn.save(half);
                }
            }
        }
    }

    /// Keep workers alive at every Town Center. With a small raid, shelter
    /// just the threatened crew and keep the other drop-offs in operation.
    fn shelter(
        &mut self,
        turn: &mut Turn<'_>,
        buildings: &[Building],
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("shelter", turn.now, 2 * turn.hz) { return; }
        let world = turn.world;
        let threats: Vec<_> = world.visible_enemies().into_iter()
            .filter(|e| super::intel::fighter(e) && !e.kind().is_naval()).collect();
        for tower in buildings.iter().filter(|b| {
            b.complete() && matches!(b.kind(), B::WatchTower | B::GuardTower | B::Keep)
        }) {
            let at = tower.center();
            let threats_nearby = threats.iter().filter(|u| near(u.tile(), at, 13)).count();
            if threats_nearby == 0 {
                if tower.garrison().iter().any(|g| g.kind == U::Villager)
                    && self.war.raid.is_none_or(|(tile, until)| turn.now >= until || !near(tile, at, 20))
                {
                    self.send(turn, Order::BackToWork { building: tower.id() }, Ask::Other("tower release"));
                }
                continue;
            }
            let room = usize::from(tower.garrison_capacity()).saturating_sub(tower.garrison().len());
            if threats_nearby >= 3 && room > 0 {
                let mut hands: Vec<_> = villagers.iter().filter(|v| !busy.contains(&v.id())
                    && near(v.tile(), at, 10)).collect();
                hands.sort_by_key(|v| (distance_squared(at, v.tile()), v.state.hp, v.id()));
                let units: Vec<_> = hands.into_iter().take(room.min(4)).map(|v| {
                    busy.insert(v.id());
                    v.id()
                }).collect();
                if !units.is_empty() {
                    self.send(turn, Order::GarrisonSelection { units, building: tower.id() }, Ask::Other("tower crew"));
                }
            }
        }
        let towns: Vec<_> = buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        self.belled.retain(|id| towns.iter().any(|b| b.id() == *id));
        if threats.is_empty() && self.belled.is_empty() && !towns.iter()
            .any(|b| b.garrison().iter().any(|g| g.kind == U::Villager)) { return; }
        let troops = world.my_units(None);
        for town in towns {
            let at = town.center();
            let id = town.id();
            let foes: Vec<_> = threats.iter().filter(|u| near(u.tile(), at, 25)).collect();
            let close = foes.iter().filter(|u| near(u.tile(), at, 15)).count();
            let guard = troops.iter().filter(|u| u.is_military() && near(u.tile(), at, 22)).count();
            let hit = self.war.raid.is_some_and(|(tile, until)| turn.now < until && near(tile, at, 28));
            let sheltered = town.garrison().iter().any(|g| g.kind == U::Villager);
            if self.belled.contains(&id) || sheltered {
                if close == 0 && !hit || guard >= close + 4 {
                    self.belled.remove(&id);
                    self.send(turn, Order::BackToWork { building: id }, Ask::Other("back to work"));
                    continue;
                }
            }
            if self.belled.contains(&id) { continue; }
            if hit && close >= 4 && guard < close {
                self.belled.insert(id);
                for v in villagers.iter().filter(|v| near(v.tile(), at, 25)) {
                    busy.insert(v.id());
                }
                self.send(turn, Order::TownBell { building: id }, Ask::Other("bell"));
                continue;
            }
            let room = usize::from(town.garrison_capacity()).saturating_sub(town.garrison().len());
            if foes.is_empty() || room == 0 { continue; }
            let mut exposed: Vec<_> = villagers.iter().filter(|v| {
                !busy.contains(&v.id()) && near(v.tile(), at, 20)
                    && foes.iter().any(|e| near(e.tile(), v.tile(), 6))
            }).collect();
            exposed.sort_by_key(|v| (v.state.hp, distance_squared(v.tile(), at), v.id()));
            let units: Vec<_> = exposed.into_iter().take(room.min(7)).map(|v| {
                busy.insert(v.id());
                v.id()
            }).collect();
            if !units.is_empty() {
                self.send(turn, Order::GarrisonSelection { units, building: id }, Ask::Other("flee"));
            }
        }
    }

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], saving: bool) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let prices = eco.market_prices();
        let building = market.id();
        let buy = |resource, price| (true, resource, rules::market_quote(price, true));
        let sell = |resource| (false, resource, 100);
        let wood = rules::market_quote(prices.wood, true);
        let food = rules::market_quote(prices.food, true);
        let stone = rules::market_quote(prices.stone, true);
        let rebuild = eco.age() >= Age::Castle && !buildings.iter().any(|b| b.kind() == B::TownCenter);
        let reserve = if self.intel.ranged_pressure >= 6.0 { 0 } else if saving { 200 } else { 60 };
        let request = if rebuild && s.stone < turn.building_cost(B::TownCenter).stone {
            if turn.bank.gold >= stone {
                Some(buy(TradeResource::Stone, prices.stone))
            } else if s.wood >= 320 {
                Some(sell(TradeResource::Wood))
            } else if s.food >= 120 {
                Some(sell(TradeResource::Food))
            } else {
                None
            }
        } else if self.intel.ranged_pressure >= 6.0 && s.food < 115 && s.gold >= food {
            Some(buy(TradeResource::Food, prices.food))
        } else if s.gold > 1850 && s.food < 1100 && s.wood >= 120 {
            Some(buy(TradeResource::Food, prices.food))
        } else if s.wood < 165 && s.gold >= wood + reserve && (wood < 300 || s.gold > 900 || s.wood < 60) {
            Some(buy(TradeResource::Wood, prices.wood))
        } else if s.food < if saving { 805 } else { 150 } && s.gold >= food + reserve
            && (food < 350 || s.gold > 900 || s.food < 60) {
            Some(buy(TradeResource::Food, prices.food))
        } else if s.stone < 100 && s.gold > 700 && eco.age() >= Age::Castle {
            Some(buy(TradeResource::Stone, prices.stone))
        } else if s.stone >= 400 {
            Some(sell(TradeResource::Stone))
        } else if s.wood > 700 && (s.gold < 600 || s.food < 250) {
            Some(sell(TradeResource::Wood))
        } else if s.food > if saving { 1200 } else { 750 } && (s.gold < 500 || s.wood < 200) {
            Some(sell(TradeResource::Food))
        } else { None };
        if let Some((buying, resource, price)) = request {
            if buying {
                // Check the real stock: an age reserve is a local bookkeeping
                // choice, and a food purchase can refill that reserve.
                if s.gold >= price {
                    turn.bank.gold = turn.bank.gold.saturating_sub(price);
                    self.send(turn, Order::MarketBuy { building, resource }, Ask::Other("trade"));
                }
            } else {
                let stock = match resource {
                    TradeResource::Food => &mut turn.bank.food,
                    TradeResource::Wood => &mut turn.bank.wood,
                    TradeResource::Stone => &mut turn.bank.stone,
                };
                if *stock >= price {
                    *stock -= price;
                    self.send(turn, Order::MarketSell { building, resource }, Ask::Other("trade"));
                }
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
        if eco.age() == Age::Dark || !self.due("study", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let stock = eco.stockpile();
        let army = world.my_units(None);
        let mut lines = BTreeMap::new();
        let mut kinds = BTreeMap::new();
        let mut ranged = 0;
        for u in army.iter().filter(|u| super::intel::fighter(u) && !u.kind().is_naval()) {
            let profile = super::intel::profile(world, u.kind());
            *lines.entry(profile.line).or_insert(0) += 1;
            *kinds.entry(u.kind()).or_insert(0) += 1;
            ranged += usize::from(profile.range >= 3 && !profile.siege);
        }
        let table = technology_tree(world);
        let mut choices = Vec::new();
        for row in table {
            let tech = row.tech;
            if matches!(tech, Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge)
                || row.age > eco.age()
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
                || world.civilisation().map_or_else(
                    || row.prerequisite.is_some_and(|p| !eco.has_researched(p)),
                    |c| !c.meets_technology_prerequisite(row, &turn.research),
                )
                || row.building_count > row.building_kinds.iter().filter(|&&kind| {
                    buildings.iter().any(|b| b.kind() == kind && b.complete())
                }).count()
            {
                continue;
            }
            let changed: usize = row.upgrades.iter().map(|k| lines.get(k).copied().unwrap_or(0)).sum();
            let improved: usize = row.improves.iter().filter_map(|&kind| {
                let present = kinds.get(&kind)?;
                (!row.upgrades.contains(&super::intel::profile(world, kind).line)).then_some(*present)
            }).sum();
            let economic = ECONOMY_STUDIES.iter()
                .find(|(t, workers, _)| *t == tech && count >= *workers)
                .map_or(0.0, |(_, _, v)| *v);
            let broad = match tech {
                Tech::Fletching | Tech::BodkinArrow | Tech::Bracer if ranged >= 5 => 8.0 + ranged as f64 * 0.30,
                Tech::Ballistics if ranged >= 10 => 7.0 + ranged as f64 * 0.23,
                _ => 0.0,
            };
            let value = economic + broad
                + if changed >= 4 { 6.0 + changed as f64 * 1.15 } else { 0.0 }
                + if improved >= 8 { improved as f64 * 0.38 } else { 0.0 };
            if value >= 6.0 {
                let cost = turn.tech_cost(tech);
                let price = cost.food + cost.wood + cost.gold + cost.stone;
                choices.push((value / (1.0 + f64::from(price) / 650.0), row, changed, cost));
            }
        }
        choices.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1.tech as u8).cmp(&(b.1.tech as u8))));
        let mut used = BTreeSet::new();
        let mut protected = false;
        for (value, row, changed, cost) in choices {
            let Some(place) = buildings.iter()
                .find(|b| b.kind() == row.building && b.idle() && !used.contains(&b.id())) else { continue };
            if row.building == B::TownCenter && count < 48 && row.tech != Tech::Loom { continue; }
            if turn.pay(cost) {
                used.insert(place.id());
                self.send(turn, Order::Research { building: place.id(), tech: row.tech }, Ask::Study(row.tech));
            } else if !protected && (changed >= 9 || value >= 13.0 && soldiers >= 12)
                && stock.food >= cost.food / 2 && stock.gold >= cost.gold / 2
            {
                turn.save(cost);
                protected = true;
            }
        }
    }

    fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }

    fn field(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if turn.bank.wood < turn.building_cost(B::Farm).wood {
            turn.bank.wood = 0;
            return;
        }
        let mut drops: Vec<_> = buildings.iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center).collect();
        drops.sort_by_key(|at| buildings.iter().filter(|b| b.kind() == B::Farm && near(*at, b.center(), 9)).count());
        if !drops.is_empty() {
            let at = drops[(turn.world.seconds() as usize / 5) % drops.len()];
            self.build(turn, B::Farm, at, 9, 1, villagers, busy);
        }
    }

    /// Restart logging or mining at a fresh patch, with a work party. The first
    /// camp can be standing while there is nothing left to gather near it.
    fn new_camps(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord,
                workers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        use ResourceKind as R;
        let n = workers.len() as u64;
        let income = eco.state.recent_deliveries;
        let stock = eco.stockpile();
        let spare = workers.iter().filter(|v| v.idle()).count();
        let (kind, camp) = if (stock.wood < 450 || spare > 12) && income[1] < n * 5 {
            (R::Wood, B::LumberCamp)
        } else if stock.gold < 340 && income[2]<n * 3 && eco.age() != Age::Dark {
            (R::Gold, B::MiningCamp)
        } else { return };
        let existing: Vec<_> = buildings.iter().filter(|b| b.kind() == camp || b.kind() == B::TownCenter).collect();
        if existing.iter().any(|b| !b.complete()) || (turn.bank.wood < 100 && kind != R::Wood) { return; }
        let enemies = turn.world.visible_enemies();
        let mut patches = BTreeMap::new();
        for r in turn.world.resources_in(Some(kind), around(home, 64)) {
            if self.bad_nodes.contains_key(&r.id) || existing.iter().any(|b| near(b.center(), r.tile, 8)) { continue; }
            let key = (r.tile.x / 6, r.tile.y / 6);
            let (total, nearest) = patches.entry(key).or_insert((0u32, r.tile));
            *total += u32::from(r.remaining);
            if distance_squared(r.tile, home) < distance_squared(*nearest, home) { *nearest = r.tile; }
        }
        let mut sites: Vec<_> = patches.values().copied().filter(|(amount, _)| *amount >= 400).collect();
        sites.sort_by_key(|(amount, at)| (distance_squared(*at, home) - i64::from(*amount).min(1800) / 5, *at));
        for (_, at) in sites.into_iter().take(16) {
            if enemies.iter().any(|u|near(u.tile(), at, 15)) || self.known.values().any(|b|near(b.center(), at, 18)) { continue; }
            let edge = self.standable(turn.world, at);
            if !turn.world.land_reachable(home, edge) { continue; }
            self.build(turn, camp, edge, 5, 4, workers, busy);
            break;
        }
    }

    /// The Steward moves busy workers only under extreme imbalance. Count actual jobs,
    /// then take unloaded hands from a surplus crew to the nearest working drop-off.
    fn crews(&mut self, turn: &mut Turn<'_>, eco: &Economy, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        use ResourceKind as R;
        let n = villagers.len();
        if n < 7 || !self.due("crew",turn.now,5*turn.hz) { return; }
        let s = eco.stockpile();
        let dark = eco.age() == Age::Dark;
        let advanced = eco.age() >= Age::Castle;
        let jobs = |r| villagers.iter().filter(|v| v.state.gathering == Some(r)).count();
        let wood = jobs(R::Wood);
        let gold = jobs(R::Gold);
        let timber = if s.wood > 800 { n / 6 } else if dark { n / 3 } else if s.wood < 230 { n * 42 / 100 } else { n / 3 };
        let ore = if dark || s.gold > 1000 { 0 } else if s.gold > 430 { n / 9 }
            else if advanced { n * 28 / 100 } else { n / 5 };
        let pinch = s.wood < 200 && eco.state.recent_deliveries[1] < (n * 4) as u64;
        let (kind, short) = if wood < timber && (pinch || wood + 2 < timber || gold >= ore) {
            (R::Wood, timber - wood)
        } else if gold < ore {
            (R::Gold, ore - gold)
        } else { return };
        let camp = if kind == R::Wood { B::LumberCamp } else { B::MiningCamp };
        let mut spots = Vec::new();
        for b in buildings.iter().filter(|b| b.complete() && (b.kind() == camp || b.kind() == B::TownCenter)).take(15) {
            let at = b.center();
            let mut nodes = turn.world.resources_in(Some(kind), around(at, 9));
            nodes.retain(|r| !self.bad_nodes.contains_key(&r.id));
            nodes.sort_by_key(|r| (distance_squared(at, r.tile), r.id));
            for r in nodes.into_iter().take(4) {
                spots.push((r, distance_squared(at, r.tile)));
            }
        }
        if (spots.is_empty() || pinch && eco.state.recent_deliveries[1] < 30) && (pinch || kind == R::Gold && s.gold < 100) {
            // With less than a camp's cost in stock, bring in the first loads
            // from farther away. Waiting for the camp here can lock the town.
            if let Some(home) = self.home {
                let mut nodes = turn.world.resources_in(Some(kind), around(home, 60));
                nodes.retain(|node| !self.bad_nodes.contains_key(&node.id));
                nodes.sort_by_key(|r|(distance_squared(home, r.tile), r.id));
                for r in nodes.into_iter().take(64) {
                    if turn.world.land_reachable(home, toward_tile(r.tile, home)) {
                        spots.push((r, 0));
                        if spots.len() >= 12 { break; }
                    }
                }
            }
        }
        if spots.is_empty() {
            if pinch && kind == R::Wood && self.due("find trees", turn.now, 25 * turn.hz)
                && let Some(v) = villagers.iter().find(|v| !busy.contains(&v.id())
                    && (v.idle() || v.state.gathering == Some(R::Gold) && s.gold > 250))
                && let Some(to) = self.unseen(turn, v.tile()) {
                busy.insert(v.id());
                self.send(turn,Order::Move {unit:v.id(),to},Ask::Goal(to));
            }
            return;
        }
        for _ in 0..short.min(3) {
            let candidate = villagers.iter().filter(|v| !busy.contains(&v.id())
                && (v.state.hunt_target.is_none() || pinch && s.food > 320)
                && v.state.carried.is_none_or(|c| c.amount <= 2 || pinch && wood < n / 4)
                && (v.idle() || (v.state.task != UnitTask::Farming && (!v.state.moving || pinch) && match v.state.gathering {
                    Some(R::Gold) => kind != R::Gold && (gold > ore + 1 || pinch),
                    Some(R::Wood) => kind != R::Wood && wood > timber + 1,
                    Some(R::Food) => s.food > 350 || (pinch && wood < n / 4),
                    Some(R::Stone) => s.stone >= 100, _ => false
                })))
                .flat_map(|v| spots.iter().map(move |(r, d)| (distance_squared(v.tile(), r.tile) + 3 * d + if v.idle(){ 0 } else { 100 }, v.id(), r.id)))
                .min();
            let Some((score, unit, resource)) = candidate else { break };
            if score > 1600 && !pinch { break; }
            busy.insert(unit);
            self.send(turn, Order::Gather { unit, resource }, Ask::Node(resource));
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
        for b in buildings.iter().filter(|b| !b.complete()) {
            let at = b.state.progress_permille;
            progress.insert(b.id(), at);
            if self.progress.get(&b.id()) != Some(&at) {
                continue;
            }
            let hands = if b.kind() == B::TownCenter { 3 } else { 1 };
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
        let camp = matches!(kind, B::LumberCamp | B::MiningCamp | B::Farm);
        let space = i32::from(!camp);
        let layers = if camp {
            [(radius, 0), (radius + 4, 0), (radius + 8, 0)]
        } else {
            [(radius, space), (radius + 12, 0), (60, 0)]
        };
        let walker = villagers
            .iter()
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?
            .tile();
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        for footprint in &turn.placements {
            for y in footprint.min.y - kind.depth() + 1..footprint.max.y {
                for x in footprint.min.x - kind.side() + 1..footprint.max.x {
                    avoid.push(TileCoord::new(x, y));
                }
            }
        }
        for (reach, space) in layers {
            for _ in 0..3 {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                // The public search allows walkable shallows. Ordinary dry
                // foundations do not, so rule out the wet tiles for this
                // search before asking the server to move the builders.
                if kind != B::Dock {
                    let mut wet = false;
                    for y in site.y..site.y + kind.depth() {
                        for x in site.x..site.x + kind.side() {
                            if !world.known_water(TileCoord::new(x, y)) { continue; }
                            wet = true;
                            for oy in y - kind.depth() + 1..=y {
                                for ox in x - kind.side() + 1..=x {
                                    avoid.push(TileCoord::new(ox, oy));
                                }
                            }
                        }
                    }
                    if wet {
                        self.bad_sites.push((site, turn.now + 180 * turn.hz));
                        continue;
                    }
                }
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

    /// The Steward prepays up to two Farm reseeds per Mill. Borrow only
    /// enough of that wood to place a critical foundation on this very turn.
    fn reclaim_wood(&mut self, turn: &mut Turn<'_>, kind: B, needed: u32) {
        let amount = turn.building_cost(B::Farm).wood;
        if amount == 0 || turn.refunded || turn.sent >= 39 { return; }
        let count = needed.div_ceil(amount) as usize;
        let mills = turn.world.my_complete_buildings(Some(B::Mill));
        let refunds: Vec<_> = mills.iter()
            .flat_map(|m| std::iter::repeat_n(m.id(), usize::from(m.state.farm_reseeds)))
            .take(count).collect();
        if refunds.len() < count { return; }
        eprintln!("{}s refund {count} reseeds for {kind:?}", turn.world.seconds());
        for building in refunds {
            self.send(turn, Order::FarmReseed { building, add: false }, Ask::Other("refund"));
            turn.bank.wood += amount;
        }
        turn.refunded = true;
    }

    /// Places a building near a tile, or saves for it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build(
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
        if turn.bank.wood < cost.wood && matches!(kind,B::Market | B::LumberCamp | B::Barracks | B::ArcheryRange)
            && (matches!(kind, B::LumberCamp | B::Market) || turn.world.my_buildings(Some(kind)).is_empty()) {
            self.reclaim_wood(turn, kind, cost.wood - turn.bank.wood);
        }
        if !turn.has(cost) {
            if turn.bank.stone >= cost.stone {
                turn.save(cost);
            }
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
        turn.pay(cost);
        turn.placements.push(TileRect::from_xywh(origin.x, origin.y, kind.side(), kind.depth()));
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
        let patience = if seated { 20 * turn.hz } else { 0 };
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
                let mut nodes = world.resources_in(Some(kind), around(from, 45));
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes
                    .into_iter()
                    .filter(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile))
                    .take(32)
                    .filter(|n| world.land_reachable(from, toward_tile(n.tile, from)))
                    .nth(at / 3)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// One wolf can kill a whole logging camp. A live wolf accepts a Hunt
    /// order even though it has zero food. Send a volley before it gets there.
    fn wildlife_guard(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], busy: &mut BTreeSet<EntityId>) {
        if !self.due("wildlife",turn.now,2*turn.hz) { return; }
        for a in turn.world.animals() {
            if a.hp == 0 || !matches!(a.kind, AnimalKind::Wolf|AnimalKind::Boar) || self.bad_target(a.id) {
                continue;
            }
            let at = a.position.tile_floor();
            if !a.target.is_some_and(|id| villagers.iter().any(|v|v.id() == id))
                && !(a.kind == AnimalKind::Wolf && villagers.iter().any(|v|near(v.tile(), at, 6))) {
                continue;
            }
            let mut defenders: Vec<_> = villagers.iter().filter(|v| !busy.contains(&v.id())
                && near(v.tile(), at, 13) && !matches!(v.state.task, UnitTask::Building|UnitTask::Seeding))
                .collect();
            defenders.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            let mut units = Vec::new();
            for v in defenders.into_iter().take(8) {
                busy.insert(v.id());
                if v.state.hunt_target != Some(a.id) { units.push(v.id()); }
            }
            if !units.is_empty() {
                eprintln!("{}s defend {:?} with {}",turn.world.seconds(),a.kind,units.len());
                self.send(turn, Order::Hunt { units, animal: a.id }, Ask::Animal(a.id));
            }
            break;
        }
    }

    /// The Steward never hunts. A party takes one boar or deer at a time: together, because a
    /// boar kills Villagers who arrive one by one.
    fn big_game(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        if villagers.len() < 10
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 10 * turn.hz)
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
                    && (a.kind != AnimalKind::Boar || a.hp == 0 ||
                        villagers.iter().filter(|v|near(v.tile(), a.position.tile_floor(), 6)).count() >= 5)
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
        let size = if prey.kind == AnimalKind::Boar && prey.hp > 0 { 8 } else { 4 };
        let mut party: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 5)
                    && !matches!(
                        v.state.task,
                        UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                    )
                    && v.state.hunt_target.is_none()
                    && (v.state.gathering != Some(ResourceKind::Wood) || turn.bank.wood > 180)
                    && near(v.tile(), home, 24)
            })
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
        let units: Vec<EntityId> = party.iter().take(size).map(|v| v.id()).collect();
        busy.extend(units.iter().copied());
        let order = Order::Hunt { units, animal: prey.id };
        self.send(turn, order, Ask::Animal(prey.id));
    }
}

/// A tile two steps from a resource toward home, to ask whether one can walk there.
fn toward_tile(node: TileCoord, home: TileCoord) -> TileCoord {
    super::toward(node, home, 2)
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
                2600
            } else if v.state.gathering == Some(ResourceKind::Gold) {
                80
            } else {
                140
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}

fn technology_tree(world: &aoe_sdk::World) -> &[rules::Technology] {
    use std::sync::OnceLock;
    static DEFAULT: OnceLock<Vec<rules::Technology>> = OnceLock::new();
    world.civilisation().map_or_else(
        || DEFAULT.get_or_init(rules::technologies).as_slice(),
        |c| c.technologies(),
    )
}
