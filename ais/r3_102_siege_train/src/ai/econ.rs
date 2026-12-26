//! The town: Villagers, houses, fields, the buildings that make soldiers and rams, the ages, and
//! what the production buildings train. Whatever is needed most is paid first.
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Stockpile,
    Tech, TileCoord, Unit, UnitKind as U, World, distance_squared, rules,
};

/// Villagers one realm keeps training up to.
const WORKERS: usize = 110;

fn price_b(turn: &Turn<'_>, eco: &Economy, kind: B) -> Stockpile {
    let done: Vec<Tech> = eco.researched().collect();
    turn.world
        .civilisation()
        .map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, &done))
}

fn price_u(turn: &Turn<'_>, eco: &Economy, kind: U) -> Stockpile {
    let done: Vec<Tech> = eco.researched().collect();
    turn.world
        .civilisation()
        .map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &done))
}

/// What a building of this kind can train now, in this age and with this research.
fn options(turn: &Turn<'_>, eco: &Economy, kind: B) -> Vec<U> {
    let done: Vec<Tech> = eco.researched().collect();
    match turn.world.civilisation() {
        Some(c) => c.training_options(kind, eco.age(), &done),
        None => rules::training_options(kind, eco.age(), &done),
    }
}

/// The unit of a line (Militia, Spearman, Archer, BatteringRam...) that this building trains now.
fn pick(options: &[U], line: U) -> Option<U> {
    options
        .iter()
        .copied()
        .find(|o| rules::unit_profile(*o).line == line)
}

/// Which resource the next idle Villager should cut, given what is in store. The cheapest
/// stock wins; wood is never let run out, and every fourth pick on food goes to wood.
fn wanted_kind(s: Stockpile, round: usize) -> R {
    if s.wood < 120 {
        return R::Wood;
    }
    let food = f64::from(s.food);
    let wood = f64::from(s.wood) * 1.1;
    let gold = f64::from(s.gold) * 1.5;
    let mut pick = (food, R::Food);
    if wood < pick.0 {
        pick = (wood, R::Wood);
    }
    if gold < pick.0 {
        pick = (gold, R::Gold);
    }
    if round % 4 == 3 && pick.1 == R::Food {
        R::Wood
    } else {
        pick.1
    }
}

impl Ai {
    pub(super) fn can_build(&self, turn: &Turn<'_>, kind: B) -> bool {
        turn.world
            .civilisation()
            .is_none_or(|c| c.building_available(kind))
    }

    /// Orders a building near `near_to` if its site and price can be had. Otherwise its price
    /// is set aside for it, so that nothing cheaper eats it.
    pub(super) fn build(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        kind: B,
        near_to: TileCoord,
    ) -> bool {
        if !self.can_build(turn, kind) {
            return false;
        }
        let price = price_b(turn, eco, kind);
        let avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(t, _)| *t).collect();
        let world = turn.world;
        let Some(site) = [12, 22, 32]
            .into_iter()
            .find_map(|r| world.find_build_site(kind, near_to, r, 1, &avoid))
        else {
            return false;
        };
        let mut hands: Vec<Unit> = world
            .my_units(Some(U::Villager))
            .into_iter()
            .filter(|v| self.free(v.id(), turn.now))
            .collect();
        hands.sort_by_key(|v| (distance_squared(v.tile(), site), v.id()));
        let want = if kind == B::House { 1 } else { 3 };
        let builders: Vec<EntityId> = hands.iter().take(want).map(Unit::id).collect();
        if builders.is_empty() {
            return false;
        }
        if !turn.pay(price) {
            turn.save(price);
            return false;
        }
        for builder in &builders {
            self.busy.insert(*builder, turn.now + 20 * turn.hz);
        }
        self.send(
            turn,
            Order::Build {
                builders,
                kind,
                origin: site,
            },
            Ask::Site(site),
        );
        true
    }

    /// Foundations that nobody is raising get two Villagers, every 15 seconds.
    pub(super) fn help_foundations(&mut self, turn: &mut Turn<'_>, buildings: &[Building]) {
        let now = turn.now;
        let hz = turn.hz;
        self.helped.retain(|_, until| *until > now);
        for site in buildings.iter().filter(|b| !b.complete()) {
            if self.helped.get(&site.id()).is_some_and(|until| *until > now) {
                continue;
            }
            let mut hands: Vec<Unit> = turn
                .world
                .my_units(Some(U::Villager))
                .into_iter()
                .filter(|v| self.free(v.id(), now))
                .collect();
            hands.sort_by_key(|v| (distance_squared(v.tile(), site.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(2).map(Unit::id).collect();
            if builders.is_empty() {
                return;
            }
            self.helped.insert(site.id(), now + 15 * hz);
            for builder in &builders {
                self.busy.insert(*builder, now + 15 * hz);
            }
            self.send(
                turn,
                Order::Construct {
                    builders,
                    building: site.id(),
                },
                Ask::Other,
            );
        }
    }

    /// The nearest node of `kind` to `at` that has not refused us lately.
    fn node_for(&self, world: &World, kind: R, at: TileCoord) -> Option<aoe_sdk::ResourceNode> {
        world
            .resources_in(Some(kind), around(at, 24))
            .into_iter()
            .filter(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile))
            .min_by_key(|n| (distance_squared(n.tile, at), n.id))
            .or_else(|| {
                world
                    .nearest_resource(kind, at)
                    .filter(|n| !self.bad_nodes.contains_key(&n.id))
            })
    }

    /// Villagers nobody employs go to work: a field when food is short, else the cheapest stock.
    fn gather_idle(&mut self, turn: &mut Turn<'_>, eco: &Economy, villagers: &[Unit]) {
        let now = turn.now;
        let hz = turn.hz;
        let world = turn.world;
        self.idle_since
            .retain(|id, _| villagers.iter().any(|v| v.id() == *id && v.idle()));
        let mut waiting = Vec::new();
        for v in villagers.iter().filter(|v| v.idle()) {
            let since = *self.idle_since.entry(v.id()).or_insert(now);
            // A Steward's Villager gets a longer grace before we take him.
            let wait = if v.managed_by().is_some() { 12 } else { 3 };
            if now >= since + wait * hz && self.free(v.id(), now) {
                waiting.push(*v);
            }
        }
        if waiting.is_empty() {
            return;
        }
        let s = eco.stockpile();
        let farms: Vec<Building> = world.my_complete_buildings(Some(B::Farm));
        self.farmed.retain(|_, until| *until > now);
        for (round, v) in waiting.iter().take(12).enumerate() {
            let kind = wanted_kind(s, round);
            let at = v.tile();
            if kind == R::Food
                && let Some(farm) = farms
                    .iter()
                    .filter(|f| !self.farmed.contains_key(&f.id()) && near(f.center(), at, 30))
                    .min_by_key(|f| (distance_squared(f.center(), at), f.id()))
            {
                self.farmed.insert(farm.id(), now + 60 * hz);
                self.send(
                    turn,
                    Order::Farm {
                        unit: v.id(),
                        farm: farm.id(),
                    },
                    Ask::Other,
                );
                continue;
            }
            if let Some(node) = self.node_for(world, kind, at) {
                self.send(
                    turn,
                    Order::Gather {
                        unit: v.id(),
                        resource: node.id,
                    },
                    Ask::Node(node.id),
                );
            }
        }
    }

    /// Starts a technology when its prerequisites stand and its building is free. Returns
    /// `None` when it is not due yet, `Some(false)` when it waits (resources, or its building is
    /// busy; the price is set aside when `save`), `Some(true)` when it was started.
    fn study(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        tech: Tech,
        save: bool,
    ) -> Option<bool> {
        if eco.has_researched(tech)
            || buildings
                .iter()
                .any(|b| b.state.queued_technologies().any(|t| t == tech))
        {
            return None;
        }
        let row = rules::technology(tech)?;
        if row.age > eco.age() {
            return None;
        }
        if let Some(prerequisite) = row.prerequisite
            && !eco.has_researched(prerequisite)
        {
            return None;
        }
        if row.building_count > 0 {
            let have = buildings
                .iter()
                .filter(|b| b.complete() && row.building_kinds.contains(&b.kind()))
                .count();
            if have < row.building_count {
                return None;
            }
        }
        let at = buildings
            .iter()
            .find(|b| b.kind() == row.building && b.complete())?;
        let done: Vec<Tech> = eco.researched().collect();
        let price = turn
            .world
            .civilisation()
            .map_or_else(|| rules::tech_cost(tech), |c| c.tech_cost(tech, &done));
        if !at.state.production_queue.is_empty() || !turn.pay(price) {
            if save {
                turn.save(price);
            }
            return Some(false);
        }
        self.send(
            turn,
            Order::Research {
                building: at.id(),
                tech,
            },
            Ask::Other,
        );
        Some(true)
    }

    /// Trains one unit of `line` at the first free buildings of `kind`, at most `limit` of them.
    fn train(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        kind: B,
        line: U,
        limit: usize,
        save: bool,
    ) -> usize {
        if eco.free_population() == 0 {
            return 0;
        }
        let Some(unit) = pick(&options(turn, eco, kind), line) else {
            return 0;
        };
        let price = price_u(turn, eco, unit);
        let mut sent = 0;
        for b in buildings
            .iter()
            .filter(|b| b.kind() == kind && b.complete() && b.state.production_queue.len() < 2)
        {
            if sent >= limit {
                break;
            }
            if !turn.pay(price) {
                if save {
                    turn.save(price);
                }
                break;
            }
            self.send(
                turn,
                Order::Train {
                    building: b.id(),
                    kind: unit,
                },
                Ask::Other,
            );
            sent += 1;
        }
        sent
    }

    /// Holds Villagers while an age is nearly paid for, so that the Town Center is free for it.
    /// Returns true when Villagers must wait.
    fn age_step(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        tech: Tech,
    ) -> bool {
        let price = rules::tech_cost(tech);
        let s = eco.stockpile();
        // Saving for an age that is far off starves the town, so only a near one is saved for.
        let close = s.food * 2 >= price.food
            && s.wood * 2 >= price.wood
            && s.gold * 2 >= price.gold
            && s.stone * 2 >= price.stone;
        if !close {
            return false;
        }
        self.study(turn, eco, buildings, tech, true) == Some(false)
    }

    pub(super) fn run_town(&mut self, turn: &mut Turn<'_>, eco: &Economy, home: TileCoord) {
        let world = turn.world;
        let now = turn.now;
        let hz = turn.hz;
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let count = villagers.len();
        let age = eco.age();
        let castle = matches!(age, Age::Castle | Age::Imperial);
        let towns: Vec<Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .cloned()
            .collect();
        let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
        let done = |k: B| buildings.iter().filter(|b| b.kind() == k && b.complete()).count();
        let pending = |k: B| total(k) - done(k);

        self.gather_idle(turn, eco, &villagers);
        self.help_foundations(turn, &buildings);

        // Ages first: what they need is set aside before anything else can spend it.
        let mut hold = false;
        if age == Age::Dark && count >= 18 {
            hold |= self.age_step(turn, eco, &buildings, Tech::FeudalAge);
        }
        let castle_types = [B::ArcheryRange, B::Stable, B::Blacksmith, B::Market]
            .into_iter()
            .filter(|k| done(*k) > 0)
            .count();
        if age == Age::Feudal && count >= 26 && castle_types >= 2 {
            hold |= self.age_step(turn, eco, &buildings, Tech::CastleAge);
        }
        if age != Age::Dark && self.due("study", now, 6 * hz) {
            for tech in [
                Tech::DoubleBitAxe,
                Tech::HorseCollar,
                Tech::Wheelbarrow,
                Tech::GoldMining,
                Tech::BowSaw,
                Tech::HandCart,
                Tech::HeavyPlow,
            ] {
                if self.study(turn, eco, &buildings, tech, false) == Some(true) {
                    break;
                }
            }
        }

        // Villagers, two queued per Town Center at most.
        let queued: usize = towns
            .iter()
            .map(|t| {
                t.state
                    .queued_units()
                    .filter(|k| *k == U::Villager)
                    .count()
            })
            .sum();
        if !hold && count + queued < WORKERS && eco.free_population() > 0 {
            let price = price_u(turn, eco, U::Villager);
            for town in &towns {
                if town.state.production_queue.len() >= 2 {
                    continue;
                }
                if !turn.pay(price) {
                    break;
                }
                self.send(
                    turn,
                    Order::Train {
                        building: town.id(),
                        kind: U::Villager,
                    },
                    Ask::Other,
                );
            }
        }

        // The first Barracks comes before houses and fields: two games lost their Villagers to raids
        // in minutes 20-30 with no soldier at all, because wood went to houses and fields first.
        if total(B::Barracks) == 0 && count >= 8 {
            self.build(turn, eco, B::Barracks, TileCoord::new(home.x - 6, home.y - 6));
        }

        // Houses, placed on a spiral round home.
        let coming = pending(B::House) as u32 * 5;
        if eco.free_population() + coming < 8
            && eco.population_cap() < 260
            && pending(B::House) < 2
            && self.due("house", now, 3 * hz)
        {
            let n = total(B::House) as f64;
            let a = n * 2.399_963;
            let r = 7.0 + n * 0.6;
            let spot = TileCoord::new(
                home.x + (r * a.cos()).round() as i32,
                home.y + (r * a.sin()).round() as i32,
            );
            self.build(turn, eco, B::House, spot);
        }

        // Food and wood, and gold once the Castle Age wants it.
        if count >= 14 && total(B::Mill) == 0 {
            self.build(turn, eco, B::Mill, TileCoord::new(home.x + 5, home.y + 5));
        }
        if count >= 10 && pending(B::LumberCamp) == 0 && total(B::LumberCamp) < 1 + count / 30 {
            if let Some(node) = world.nearest_resource(R::Wood, home)
                && distance_squared(node.tile, home) > 100
            {
                self.build(turn, eco, B::LumberCamp, node.tile);
            }
        }
        let fields = total(B::Farm);
        let wanted_fields = (count * 2 / 5).clamp(4, 40);
        if done(B::Mill) > 0
            && fields < wanted_fields
            && pending(B::Farm) < 2
            && eco.stockpile().food < 1500
            && self.due("farm", now, 4 * hz)
        {
            let mill = buildings
                .iter()
                .find(|b| b.kind() == B::Mill && b.complete())
                .map_or(home, Building::center);
            self.build(turn, eco, B::Farm, mill);
        }
        if castle
            && pending(B::MiningCamp) == 0
            && total(B::MiningCamp) < 1 + count / 30
            && self.due("mine", now, 15 * hz)
        {
            let gold = world
                .resources(Some(R::Gold))
                .into_iter()
                .filter(|n| near(n.tile, home, 40) && !self.bad_nodes.contains_key(&n.id))
                .min_by_key(|n| (distance_squared(n.tile, home), n.id));
            if let Some(node) = gold {
                self.build(turn, eco, B::MiningCamp, node.tile);
            }
        }

        // Production buildings, the Blacksmith and the Archery Range being the two that open the
        // Castle Age. The Siege Workshop comes with the Castle Age.
        if total(B::Barracks) == 0 && count >= 12 {
            self.build(turn, eco, B::Barracks, TileCoord::new(home.x - 6, home.y - 6));
        }
        if age != Age::Dark && total(B::ArcheryRange) == 0 && count >= 16 {
            self.build(turn, eco, B::ArcheryRange, TileCoord::new(home.x + 6, home.y - 6));
        }
        if age != Age::Dark && total(B::Blacksmith) == 0 && count >= 24 {
            self.build(turn, eco, B::Blacksmith, TileCoord::new(home.x - 6, home.y + 6));
        }
        if castle && total(B::SiegeWorkshop) == 0 && count >= 30 {
            self.build(turn, eco, B::SiegeWorkshop, TileCoord::new(home.x + 7, home.y + 7));
        }
        let barracks_wanted = if castle && count >= 60 {
            4
        } else if castle && count >= 40 || age != Age::Dark && count >= 30 {
            3
        } else {
            1
        };
        if total(B::Barracks) < barracks_wanted && count >= 30 {
            self.build(turn, eco, B::Barracks, TileCoord::new(home.x - 10, home.y));
        }
        if castle && total(B::ArcheryRange) < 2 && count >= 40 {
            self.build(turn, eco, B::ArcheryRange, TileCoord::new(home.x + 10, home.y));
        }

        // Another Town Center once the town is large: more Villagers, and a second home to fall back on.
        let centers: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        if count >= 40
            && pending(B::TownCenter) == 0
            && centers.len() < 1 + count / 35
            && self.due("colony", now, 20 * hz)
        {
            let spot = world
                .resources(Some(R::Wood))
                .into_iter()
                .chain(world.resources(Some(R::Gold)))
                .filter(|n| {
                    near(n.tile, home, 36)
                        && !near(n.tile, home, 14)
                        && centers.iter().all(|t| !near(n.tile, *t, 14))
                })
                .min_by_key(|n| (distance_squared(n.tile, home), n.id))
                .map(|n| n.tile);
            if let Some(at) = spot {
                self.build(turn, eco, B::TownCenter, at);
            }
        }

        // Soldiers: the army for home is counted by what the buildings hold.
        let (mut rams, mut melee, mut bows) = (0_usize, 0_usize, 0_usize);
        for u in world.my_units(None).iter().filter(|u| u.is_military()) {
            let profile = rules::unit_profile(u.kind());
            if profile.siege {
                rams += 1;
            } else if profile.range > 1 {
                bows += 1;
            } else {
                melee += 1;
            }
        }
        if castle && done(B::SiegeWorkshop) > 0 {
            let want_rams = (3 + count / 12).min(14);
            if rams < want_rams {
                self.train(turn, eco, &buildings, B::SiegeWorkshop, U::BatteringRam, 1, true);
            }
        }
        let want = if castle {
            (40 + count).min(220)
        } else if age == Age::Feudal {
            (14 + count / 2).min(120)
        } else {
            (6 + count / 4).min(40)
        };
        if melee + bows < want && !hold {
            let spear = if age == Age::Dark { U::Militia } else { U::Spearman };
            let mut sent = 0;
            if bows * 3 < melee * 2 {
                sent += self.train(turn, eco, &buildings, B::ArcheryRange, U::Archer, 3, false);
            }
            if sent == 0 {
                sent += self.train(turn, eco, &buildings, B::Barracks, spear, 3, false);
            }
            if sent == 0 {
                self.train(turn, eco, &buildings, B::ArcheryRange, U::Archer, 3, false);
            }
        }
    }
}
