//! The town: pays the plan's bill, most urgent first, and puts the Villagers where it needs them.
use super::{Ai, Ask, Turn, near, plan};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Order, ResourceKind, ResourceNode, Stockpile, Tech,
    TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Town {
    /// Nodes worth walking to for wood, gold, stone and wild food, nearest first.
    nodes: [Vec<ResourceNode>; 4],
    /// Villagers lately given a job or a building: leave them alone until then.
    busy: BTreeMap<EntityId, u64>,
    farm_of: BTreeMap<EntityId, (EntityId, u64)>,
    /// What share of the Villagers each resource asks for.
    share: [f32; 4],
    /// Trees close enough to a drop-off, per resource: nothing there means a new camp.
    pub want_camp: [bool; 4],
    pub threatened: Vec<TileCoord>,
}

fn index(kind: ResourceKind) -> usize {
    match kind {
        ResourceKind::Food => 0,
        ResourceKind::Wood => 1,
        ResourceKind::Gold => 2,
        ResourceKind::Stone => 3,
    }
}

const KINDS: [ResourceKind; 4] =
    [ResourceKind::Food, ResourceKind::Wood, ResourceKind::Gold, ResourceKind::Stone];

fn amounts(s: Stockpile) -> [u32; 4] {
    [s.food, s.wood, s.gold, s.stone]
}

/// The soldier schools.
pub const SCHOOLS: [B; 4] = [B::Barracks, B::ArcheryRange, B::Stable, B::Castle];

impl Ai {
    pub fn run_town(&mut self, turn: &mut Turn<'_>) {
        let Some(home) = self.home else {
            return;
        };
        let now = turn.now;
        self.town.busy.retain(|_, until| *until > now);
        self.town.farm_of.retain(|_, (_, until)| *until > now);
        if self.due("survey", turn.now, 15 * turn.hz) {
            self.survey(turn);
        }
        self.spend(turn, home);
        self.work(turn, home);
        if self.due("finish", turn.now, 4 * turn.hz) {
            self.finish(turn);
        }
        if self.due("market", turn.now, 5 * turn.hz) {
            self.trade(turn);
        }
    }

    /// Where the drop-offs are and which nodes lie within a short walk of them.
    fn survey(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        for (i, kind) in KINDS.iter().enumerate() {
            let camps: Vec<TileCoord> = turn
                .buildings
                .iter()
                .filter(|b| {
                    b.complete()
                        && (b.kind() == B::TownCenter
                            || match i {
                                0 => b.kind() == B::Mill,
                                1 => b.kind() == B::LumberCamp,
                                _ => b.kind() == B::MiningCamp,
                            })
                })
                .map(|b| b.center())
                .collect();
            let reach = if i == 0 { 16 } else { 9 };
            let mut list: Vec<(i64, ResourceNode)> = world
                .resources(Some(*kind))
                .into_iter()
                .filter(|n| n.remaining > 0 && !self.bad_nodes.contains_key(&n.id))
                .filter_map(|n| {
                    let d = camps.iter().map(|c| distance_squared(*c, n.tile)).min()?;
                    (d <= reach * reach).then_some((d, n))
                })
                // A fish in open water is no food for a Villager.
                .filter(|(_, n)| {
                    i != 0 || !world.known_water(n.tile)
                })
                .collect();
            list.sort_by_key(|(d, n)| (*d, n.id));
            self.town.nodes[i] = list.into_iter().take(80).map(|(_, n)| n).collect();
            self.town.want_camp[i] = i != 0 && self.town.nodes[i].len() < if i == 1 { 12 } else { 2 };
        }
    }

    /// The bill, most urgent first. `pay` spends, `save` keeps later items from spending.
    fn spend(&mut self, turn: &mut Turn<'_>, home: TileCoord) {
        let mut targets = plan::at(turn.second);
        let soon = plan::at(turn.second + 180);
        // Scouting changes the plan: match what a neighbour has shown.
        let seen = self.war.seen_strength;
        targets.soldiers = targets.soldiers.max(seen + seen / 4).max(soon.soldiers / 2);
        let standing: Vec<(B, bool)> =
            turn.buildings.iter().map(|b| (b.kind(), b.complete())).collect();
        let count = |k: B| standing.iter().filter(|b| b.0 == k).count() as u32;
        let done = |k: B| standing.iter().any(|b| b.0 == k && b.1);
        let soldiers = self.war.soldiers as u32;
        let villagers = turn.villagers().count() as u32;
        let towns = count(B::TownCenter);
        let schools: u32 = SCHOOLS.iter().map(|k| count(*k)).sum();
        let pending = |k: B| standing.iter().any(|b| b.0 == k && !b.1);
        let unfinished = |k: B| standing.iter().filter(|b| b.0 == k && !b.1).count();
        let mut bill = [0_u32; 4];
        let mut owe = |c: Stockpile| {
            for (t, v) in bill.iter_mut().zip(amounts(c)) {
                *t += v;
            }
        };
        // How far behind the timetable the army is.
        let behind = turn.second > 600 && soldiers * 4 < targets.soldiers * 3;
        let alarm = !self.town.threatened.is_empty() && soldiers < self.war.threat * 2;

        // Houses.
        let houses_wanted = {
            let producers = towns * 2 + schools;
            let free = turn.cap.saturating_sub(turn.pop);
            free < 3 + producers && turn.cap < 600
        };
        if houses_wanted {
            let building = unfinished(B::House) as u32;
            let cost = turn.building_cost(B::House);
            owe(cost);
            if building < 1 + turn.pop / 60 {
                if turn.has(cost) {
                    if self.build(turn, B::House, home, 1) {
                        turn.save(cost);
                    }
                } else {
                    turn.save(cost);
                }
            }
        }

        // The age.
        let age_tech = match turn.age {
            // Never before the Villagers that pay for it: saving early froze the town at 20.
            Age::Dark => (villagers >= 23 || (turn.second > 720 && villagers >= 21))
                .then_some(Tech::FeudalAge),
            Age::Feudal => (villagers >= 32 || (turn.second > 1080 && villagers >= 28))
                .then_some(Tech::CastleAge),
            Age::Castle => (villagers >= 90 && (soldiers >= 30 || turn.second > 2400))
                .then_some(Tech::ImperialAge),
            Age::Imperial => None,
        };
        // Buildings the next age asks for.
        let mut needs: Vec<(B, u32)> = Vec::new();
        if villagers >= 6 {
            needs.push((B::Mill, 1));
        }
        if villagers >= 7 {
            needs.push((B::LumberCamp, 1));
        }
        if villagers >= 18 || turn.age != Age::Dark {
            needs.push((B::Barracks, 1));
        }
        if turn.age != Age::Dark {
            needs.push((B::MiningCamp, 1));
            needs.push((B::Blacksmith, 1));
            needs.push((B::Market, 1));
        }
        if turn.age >= Age::Castle {
            needs.push((B::SiegeWorkshop, 1));
            if villagers >= 80 {
                needs.push((B::University, 1));
            }
        }
        for &(kind, n) in &needs {
            if count(kind) < n {
                let cost = turn.building_cost(kind);
                owe(cost);
                if turn.has(cost) {
                    if self.build(turn, kind, home, n) {
                        turn.save(cost);
                    }
                } else if turn.soon(cost, 120) {
                    turn.save(cost);
                }
            }
        }
        let queued_age = turn.buildings.iter().any(|b| {
            b.state.production_queue.iter().any(|p| {
                matches!(
                    p.kind.technology(),
                    Some(Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge)
                )
            })
        });
        let mut age_waits = false;
        if let Some(tech) = age_tech
            && !queued_age
            && !alarm
        {
            let cost = turn.tech_cost(tech);
            owe(cost);
            let town = turn
                .buildings
                .iter()
                .filter(|b| b.kind() == B::TownCenter && b.complete())
                .find(|b| b.state.production_queue.len() <= 1)
                .map(|b| b.id());
            let allowed = turn.age == Age::Dark
                || (turn.age == Age::Feudal
                    && [B::Blacksmith, B::Market, B::ArcheryRange, B::Stable]
                        .iter()
                        .filter(|k| done(**k))
                        .count()
                        >= 2)
                || (turn.age == Age::Castle
                    && [B::University, B::SiegeWorkshop, B::Castle, B::Monastery]
                        .iter()
                        .filter(|k| done(**k))
                        .count()
                        >= 2);
            if allowed && let Some(town) = town {
                if turn.pay(cost) {
                    if !self.bad_techs.contains_key(&(tech as u8)) {
                        self.send(turn, Order::Research { building: town, tech }, Ask::Study(tech));
                    }
                } else if turn.soon(cost, if turn.age == Age::Castle { 100 } else { 70 }) {
                    turn.save(cost);
                    age_waits = true;
                }
            }
        }

        // Villagers: every Town Center at work, unless the town is under the sword.
        let villager_goal = (soon.villagers + 25 + towns * 8).min(210);
        let cost = turn.unit_cost(U::Villager);
        let pause = (alarm && villagers > 60) || (behind && villagers > 110);
        let idle_towns: Vec<EntityId> = turn
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete() && b.state.production_queue.is_empty())
            .map(|b| b.id())
            .collect();
        for _ in 0..towns * 4 {
            owe(cost);
        }
        if villagers < villager_goal && !pause {
            for town in idle_towns {
                if turn.pop < turn.cap && turn.pay(cost) {
                    self.send(turn, Order::Train { building: town, kind: U::Villager }, Ask::Other);
                }
            }
        }

        // Fields before anything that can wait: food pays for both Villagers and swords.
        let hungry = (self.town.share[0] * villagers as f32) as u32;
        let wild = self.town.nodes[0].len() as u32 / 2;
        let farms = count(B::Farm);
        if villagers >= 12 && farms + wild < hungry + 2 && done(B::Mill) {
            let cost = turn.building_cost(B::Farm);
            for _ in 0..3.min(hungry + 2 - farms - wild) {
                owe(cost);
                if turn.has(cost) && self.build(turn, B::Farm, home, 1) {
                    turn.save(cost);
                }
            }
        }

        // Camps where the woods and mines are.
        for i in [1_usize, 2, 3] {
            let kind = if i == 1 { B::LumberCamp } else { B::MiningCamp };
            let wanted = self.town.want_camp[i]
                && !pending(kind)
                && (i == 1 || turn.age != Age::Dark)
                && (i != 3 || turn.age >= Age::Castle)
                && count(kind) < 2 + villagers / 14;
            if wanted && count(kind) > 0 && self.due(["", "lumber", "goldcamp", "stonecamp"][i], turn.now, 25 * turn.hz)
            {
                let cost = turn.building_cost(kind);
                if turn.has(cost) && self.camp(turn, kind, KINDS[i], home) {
                    turn.save(cost);
                }
            }
        }

        // More towns.
        if turn.age >= Age::Castle && towns < targets.towns.max(if villagers > 50 { 3 } else { 1 }) && !pending(B::TownCenter) && !alarm
        {
            let cost = turn.building_cost(B::TownCenter);
            owe(cost);
            if turn.has(cost) {
                if self.due("town_new", turn.now, 20 * turn.hz) && self.found(turn, home) {
                    turn.save(cost);
                }
            } else if turn.soon(cost, 90) && !behind {
                turn.save(cost);
            }
        }

        // The rams that open a town, before the men who would only die under its arrows.
        let rams = self.war.rams as u32;
        if turn.age >= Age::Castle && soldiers >= 15 && rams < (2 + soldiers / 25).min(8) {
            self.train_at(turn, B::SiegeWorkshop, |t, k| {
                t.world
                    .civilisation()
                    .and_then(|c| c.unit_profile(k))
                    .is_some_and(|p| matches!(p.line, U::BatteringRam))
            });
        }

        // Steel and tools.
        self.study(turn, villagers, soldiers, age_waits);

        // Soldiers, up to the plan and far beyond it when stock lies about.
        let rich = turn.bank.food > 300 && turn.bank.wood + turn.bank.gold > 300;
        if soldiers < targets.soldiers + 40 || rich {
            let army_goal = 120 + villagers * 2;
            if soldiers < army_goal.max(targets.soldiers) {
                self.recruit(turn, &mut owe);
            }
        }

        // More schools when the plan is behind or stock piles up.
        let floating = turn.bank.food + turn.bank.gold > 900 && turn.bank.wood > 200;
        if turn.age != Age::Dark
            && villagers >= 28
            && (schools < targets.schools || (floating && schools < 30))
            && !SCHOOLS.iter().any(|k| unfinished(*k) > usize::from(floating))
        {
            let barracks = count(B::Barracks);
            let range = count(B::ArcheryRange);
            let stable = count(B::Stable);
            let kind = if turn.age >= Age::Castle && count(B::Castle) < 1 + soldiers / 150 && turn.bank.stone >= 650 {
                B::Castle
            } else if barracks < 2 || barracks < (range + stable) * 2 {
                B::Barracks
            } else if range <= stable {
                B::ArcheryRange
            } else {
                B::Stable
            };
            let cost = turn.building_cost(kind);
            owe(cost);
            if turn.has(cost) && self.build(turn, kind, home, 40) {
                turn.save(cost);
            }
        }

        // Divide the hands by the bill of the next two minutes, less what lies in store.
        let stock = amounts(turn.world.economy().map_or_else(Stockpile::default, |e| e.stockpile()));
        let base: [f32; 4] = match turn.age {
            Age::Dark => [70.0, 30.0, 0.0, 0.0],
            Age::Feudal => [52.0, 35.0, 13.0, 0.0],
            Age::Castle => [46.0, 29.0, 20.0, 5.0],
            Age::Imperial => [44.0, 29.0, 24.0, 3.0],
        };
        let owed: u32 = bill.iter().sum::<u32>().max(1);
        let mut share = [0.0_f32; 4];
        for i in 0..4 {
            let need = 0.6 * base[i] + 40.0 * bill[i] as f32 / owed as f32;
            let spare = stock[i].saturating_sub(bill[i]) as f32;
            share[i] = if base[i] == 0.0 { 0.0 } else { need / (1.0 + spare / 350.0) };
        }
        if stock[3] > 800 {
            share[3] = 0.0;
        }
        let total: f32 = share.iter().sum::<f32>().max(1.0);
        for s in &mut share {
            *s /= total;
        }
        // Never let food or wood run dry altogether.
        share[0] = share[0].max(0.3);
        share[1] = share[1].max(0.12);
        self.town.share = share;
    }

    fn study(&mut self, turn: &mut Turn<'_>, villagers: u32, soldiers: u32, age_waits: bool) {
        use Tech as T;
        if turn.age == Age::Dark {
            return;
        }
        let mut wish: Vec<Tech> = Vec::new();
        if villagers >= 25 {
            wish.extend([T::DoubleBitAxe, T::HorseCollar]);
        }
        if villagers >= 40 {
            wish.extend([T::Wheelbarrow, T::GoldMining, T::BowSaw, T::HeavyPlow]);
        }
        if soldiers >= 12 {
            wish.extend([T::ManAtArms, T::LongSwordsman, T::Pikeman, T::Forging, T::ScaleMailArmor]);
        }
        if soldiers >= 30 {
            wish.extend([
                T::Squires, T::IronCasting, T::ChainMailArmor, T::TwoHandedSwordsman, T::Champion,
                T::Crossbowman, T::Fletching, T::BodkinArrow, T::EliteSkirmisher, T::LightCavalry,
                T::Halberdier, T::Conscription, T::BlastFurnace, T::PlateMailArmor, T::CappedRam,
            ]);
        }
        if villagers >= 100 {
            wish.extend([T::HandCart, T::TwoManSaw, T::GoldShaftMining, T::CropRotation]);
        }
        let Some(civ) = turn.world.civilisation() else {
            return;
        };
        let mut started = 0;
        for tech in wish {
            if turn.research.contains(&tech) || self.bad_techs.contains_key(&(tech as u8)) {
                continue;
            }
            let Some(row) = civ.technologies().iter().find(|r| r.tech == tech) else {
                continue;
            };
            if row.age > turn.age || !civ.meets_technology_prerequisite(row, &turn.research) {
                continue;
            }
            let queued = turn.buildings.iter().any(|b| {
                b.state.production_queue.iter().any(|p| p.kind.technology() == Some(tech))
            });
            if queued {
                continue;
            }
            let Some(building) = turn
                .buildings
                .iter()
                .filter(|b| b.kind() == row.building && b.complete())
                .find(|b| b.state.production_queue.len() <= usize::from(b.kind() == B::TownCenter))
                .map(|b| b.id())
            else {
                continue;
            };
            let cost = turn.tech_cost(tech);
            if turn.pay(cost) {
                self.send(turn, Order::Research { building, tech }, Ask::Study(tech));
                started += 1;
            } else if !age_waits && turn.soon(cost, 45) {
                turn.save(cost);
                started += 1;
            }
            if started >= 2 {
                break;
            }
        }
    }

    /// Queue the best unit a kind of building offers, at every one with an empty queue.
    fn train_at(&mut self, turn: &mut Turn<'_>, kind: B, fit: impl Fn(&Turn<'_>, U) -> bool) -> bool {
        let Some(civ) = turn.world.civilisation() else {
            return false;
        };
        let options = civ.training_options(kind, turn.age, &turn.research);
        let Some(unit) = options.iter().rev().copied().find(|k| fit(turn, *k)) else {
            return false;
        };
        let idle: Vec<EntityId> = turn
            .buildings
            .iter()
            .filter(|b| b.kind() == kind && b.complete() && b.state.production_queue.is_empty())
            .map(|b| b.id())
            .collect();
        let cost = turn.unit_cost(unit);
        let mut any = false;
        for building in idle {
            if turn.pop >= turn.cap || !turn.pay(cost) {
                break;
            }
            any |= self.send(turn, Order::Train { building, kind: unit }, Ask::Other);
        }
        any
    }

    /// Swords for the mass, spears against riders, skirmishers against bows, riders when rich.
    fn recruit(&mut self, turn: &mut Turn<'_>, owe: &mut impl FnMut(Stockpile)) {
        let Some(civ) = turn.world.civilisation() else {
            return;
        };
        let [riders, bows, foot] = self.war.seen_mix;
        let all = (riders + bows + foot).max(1);
        let gold_short = turn.bank.gold < 100;
        let spear_share = if riders * 3 > all { 60 } else if riders * 6 > all { 30 } else { 10 };
        let spears = self.war.spears * 100 < self.war.soldiers.max(4) * spear_share;
        for school in [B::Castle, B::Stable, B::ArcheryRange, B::Barracks] {
            let options = civ.training_options(school, turn.age, &turn.research);
            if options.is_empty() {
                continue;
            }
            let line = |k: U| civ.unit_profile(k).map(|p| p.line);
            let order: &[U] = match school {
                B::Barracks if spears || gold_short => &[U::Spearman, U::Militia],
                B::Barracks => &[U::Militia, U::Spearman],
                B::ArcheryRange if bows * 3 > all || gold_short => &[U::Skirmisher, U::Archer],
                B::ArcheryRange => &[U::Archer, U::Skirmisher],
                B::Stable if turn.bank.gold > 250 => &[U::Knight, U::Scout],
                B::Stable => &[U::Scout, U::Knight],
                _ => &[],
            };
            let unit = order
                .iter()
                .find_map(|want| {
                    options.iter().rev().copied().find(|k| {
                        line(*k) == Some(*want) && {
                            // A gold unit without gold waits for the next in line.
                            turn.unit_cost(*k).gold <= turn.bank.gold
                        }
                    })
                })
                .or_else(|| {
                    options.iter().copied().find(|k| {
                        civ.unit_profile(*k).is_some_and(|p| p.armed && !p.naval && !p.siege)
                    })
                });
            let Some(unit) = unit else {
                continue;
            };
            let cost = turn.unit_cost(unit);
            let n = turn
                .buildings
                .iter()
                .filter(|b| b.kind() == school && b.complete())
                .count();
            for _ in 0..n * 3 {
                owe(cost);
            }
            self.train_at(turn, school, |_, k| k == unit);
        }
    }

    fn builder(&mut self, turn: &Turn<'_>, at: TileCoord) -> Option<EntityId> {
        turn.villagers()
            .filter(|v| {
                !self.town.busy.contains_key(&v.id()) && v.state.task != UnitTask::Building
            })
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))
            .map(|v| v.id())
    }

    fn place(&mut self, turn: &mut Turn<'_>, kind: B, site: TileCoord, hands: u32) -> bool {
        let Some(first) = self.builder(turn, site) else {
            return false;
        };
        let mut builders = vec![first];
        self.town.busy.insert(first, turn.now + 8 * turn.hz);
        for _ in 1..hands {
            if let Some(more) = self.builder(turn, site) {
                self.town.busy.insert(more, turn.now + 8 * turn.hz);
                builders.push(more);
            }
        }
        let ok = self.send(turn, Order::Build { builders, kind, origin: site }, Ask::Site(site));
        // One footprint a decision near here, or the next order lands on this one.
        self.bad_sites.insert(site, turn.now + 40 * turn.hz);
        let timer = turn.now + 30 * turn.hz;
        self.town.busy.entry(first).and_modify(|t| *t = timer);
        ok
    }

    /// Place `kind` near the town. Returns whether an order went out.
    pub fn build(&mut self, turn: &mut Turn<'_>, kind: B, home: TileCoord, _wanted: u32) -> bool {
        let towns: Vec<TileCoord> = turn
            .buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && (b.kind() == B::TownCenter || (kind == B::Farm && b.kind() == B::Mill))
            })
            .map(|b| b.center())
            .collect();
        let mut anchors = towns;
        if anchors.is_empty() {
            anchors.push(home);
        }
        if kind == B::Mill {
            // Beside the berries, when there are some within reach.
            if let Some(n) = self.town.nodes[0].first() {
                anchors.insert(0, n.tile);
            }
        }
        if kind == B::LumberCamp {
            return self.camp(turn, kind, ResourceKind::Wood, home);
        }
        if kind == B::MiningCamp {
            return self.camp(turn, kind, ResourceKind::Gold, home);
        }
        let avoid: Vec<TileCoord> = self.bad_sites.keys().copied().collect();
        let radius = if kind == B::Farm { 9 } else { 26 };
        let gap = if kind == B::Farm { 0 } else { 1 };
        for anchor in anchors {
            // Schools stand on the side of the town, farms close to the drop-off.
            if let Some(site) = turn.world.find_build_site(kind, anchor, radius, gap, &avoid) {
                let hands = match kind {
                    B::Farm => 1,
                    B::House => 1,
                    B::Castle => 6,
                    B::TownCenter => 8,
                    _ => 3,
                };
                return self.place(turn, kind, site, hands);
            }
        }
        false
    }

    /// A camp beside the nearest cluster of its resource that no drop-off serves yet.
    fn camp(&mut self, turn: &mut Turn<'_>, kind: B, what: ResourceKind, home: TileCoord) -> bool {
        let drops: Vec<TileCoord> = turn
            .buildings
            .iter()
            .filter(|b| b.kind() == kind || b.kind() == B::TownCenter)
            .map(|b| b.center())
            .collect();
        let world = turn.world;
        let mut list: Vec<(i64, u64, TileCoord)> = world
            .resources(Some(what))
            .into_iter()
            .filter(|n| n.remaining > 0 && !self.bad_nodes.contains_key(&n.id))
            .filter(|n| !drops.iter().any(|d| near(*d, n.tile, 7)))
            .map(|n| {
                let d = drops
                    .iter()
                    .map(|c| distance_squared(*c, n.tile))
                    .min()
                    .unwrap_or(0);
                (d + distance_squared(home, n.tile) / 4, n.id, n.tile)
            })
            .collect();
        list.sort_unstable();
        let avoid: Vec<TileCoord> = self.bad_sites.keys().copied().collect();
        let least = if what == ResourceKind::Wood { 8 } else { 3 };
        for &(_, _, tile) in list.iter().take(60) {
            let cluster = world.resources_in(Some(what), super::town::square(tile, 4)).len();
            if cluster < least {
                continue;
            }
            // Not in the lap of an enemy.
            if self.war.enemy_places.iter().any(|e| near(*e, tile, 22)) {
                continue;
            }
            if let Some(site) = world.find_build_site(kind, tile, 6, 0, &avoid) {
                return self.place(turn, kind, site, 2);
            }
        }
        false
    }

    /// The next Town Center: between home and fresh forest and gold, away from the enemy.
    fn found(&mut self, turn: &mut Turn<'_>, home: TileCoord) -> bool {
        let world = turn.world;
        let towns: Vec<TileCoord> = turn
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(|b| b.center())
            .collect();
        let avoid: Vec<TileCoord> = self.bad_sites.keys().copied().collect();
        let mut best: Option<(i64, TileCoord)> = None;
        for ring in [16, 26, 38] {
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)] {
                let at = TileCoord::new(home.x + dx * ring, home.y + dy * ring);
                if towns.iter().any(|t| near(*t, at, 13))
                    || self.war.enemy_places.iter().any(|e| near(*e, at, 40))
                {
                    continue;
                }
                let Some(site) = world.find_build_site(B::TownCenter, at, 5, 1, &avoid) else {
                    continue;
                };
                if !world.land_reachable(
                    turn.villagers().next().map_or(home, Unit::tile),
                    TileCoord::new(site.x - 1, site.y - 1),
                ) {
                    continue;
                }
                let area = square(site, 10);
                let wood = world.resources_in(Some(ResourceKind::Wood), area).len() as i64;
                let gold = world.resources_in(Some(ResourceKind::Gold), area).len() as i64;
                let score = wood.min(80) + gold * 8 - distance_squared(home, site) / 30;
                if best.is_none_or(|(s, _)| score > s) {
                    best = Some((score, site));
                }
            }
        }
        best.is_some_and(|(_, site)| self.place(turn, B::TownCenter, site, 10))
    }

    /// Foundations nobody works on get builders.
    fn finish(&mut self, turn: &mut Turn<'_>) {
        let open: Vec<(EntityId, TileCoord, B)> = turn
            .buildings
            .iter()
            .filter(|b| !b.complete())
            .map(|b| (b.id(), b.center(), b.kind()))
            .take(12)
            .collect();
        for (id, at, kind) in open {
            let hands = turn
                .villagers()
                .filter(|v| {
                    matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                        && near(v.tile(), at, 4)
                })
                .count();
            if hands > 0 {
                continue;
            }
            let wanted = if matches!(kind, B::TownCenter | B::Castle) { 6 } else { 1 };
            let mut builders = Vec::new();
            for _ in 0..wanted {
                if let Some(v) = self.builder(turn, at) {
                    self.town.busy.insert(v, turn.now + 25 * turn.hz);
                    builders.push(v);
                }
            }
            if !builders.is_empty() {
                self.send(turn, Order::Construct { builders, building: id }, Ask::Other);
            }
        }
    }

    /// Idle hands get work, and a few move from where there are too many to where too few.
    fn work(&mut self, turn: &mut Turn<'_>, home: TileCoord) {
        let share = self.town.share;
        let mut have = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        let mut idle = Vec::new();
        let mut total = 0;
        for v in turn.units.iter().filter(|u| u.kind() == U::Villager) {
            if v.managed_by().is_some() || v.state.task == UnitTask::Building {
                continue;
            }
            total += 1;
            let kind = match v.state.task {
                UnitTask::Farming | UnitTask::Hunting | UnitTask::Shepherding | UnitTask::Seeding => {
                    Some(0)
                }
                _ => v.state.gathering.map(index),
            };
            if self.town.busy.contains_key(&v.id()) {
                if let Some(i) = kind {
                    have[i].push((v.id(), v.tile()));
                }
                continue;
            }
            match kind {
                _ if v.idle() => idle.push((v.id(), v.tile())),
                Some(i) => have[i].push((v.id(), v.tile())),
                None => {}
            }
        }
        // Shift hands: at most four every few seconds.
        let mut movers = Vec::new();
        if self.due("shift", turn.now, 5 * turn.hz) {
            for i in 0..4 {
                let target = (share[i] * total as f32) as usize;
                if have[i].len() > target + 3 {
                    let extra = (have[i].len() - target - 2).min(4);
                    movers.extend(
                        have[i]
                            .iter()
                            .filter(|(id, _)| !self.town.busy.contains_key(id))
                            .rev()
                            .take(extra)
                            .copied(),
                    );
                }
            }
        }
        let mut count: [usize; 4] = std::array::from_fn(|i| have[i].len());
        let mut used: BTreeSet<EntityId> = self.town.farm_of.values().map(|(f, _)| *f).collect();
        for &(id, at) in idle.iter().chain(&movers).take(30) {
            // Resources by how far below their share they are.
            let mut want: Vec<(i32, usize)> = (0..4)
                .filter(|&i| share[i] > 0.0)
                .map(|i| ((count[i] as f32 - share[i] * total as f32) as i32, i))
                .collect();
            want.sort_unstable();
            for (_, i) in want {
                if self.employ(turn, id, at, i, count[i], &mut used, home) {
                    count[i] += 1;
                    break;
                }
            }
        }
    }

    fn employ(
        &mut self,
        turn: &mut Turn<'_>,
        id: EntityId,
        at: TileCoord,
        i: usize,
        already: usize,
        used: &mut BTreeSet<EntityId>,
        home: TileCoord,
    ) -> bool {
        let now = turn.now;
        self.town.busy.insert(id, now + 6 * turn.hz);
        if i == 0 {
            // Meat that walks near a town comes first.
            let animal = turn
                .world
                .animals()
                .into_iter()
                .filter(|a| {
                    use aoe_sdk::AnimalKind as A;
                    matches!(a.kind, A::Sheep | A::Deer)
                        && a.food_remaining > 0
                        && !self.bad_foes.contains_key(&a.id)
                        && near(a.position.tile_floor(), home, 18)
                })
                .min_by_key(|a| (a.hp > 0, distance_squared(a.position.tile_floor(), at)));
            if already < 8
                && let Some(a) = animal
            {
                return self.send(
                    turn,
                    Order::Hunt { units: vec![id], animal: a.id },
                    Ask::Animal(a.id),
                );
            }
        }
        let nodes = &self.town.nodes[i];
        if i != 0 || already < nodes.len() * 2 {
            // Spread over the nearest nodes.
            let open = nodes
                .iter()
                .filter(|n| !self.bad_nodes.contains_key(&n.id))
                .take(14)
                .min_by_key(|n| distance_squared(n.tile, at) + (n.id % 7) as i64);
            if let Some(n) = open {
                let n = n.id;
                return self.send(turn, Order::Gather { unit: id, resource: n }, Ask::Node(n));
            }
        }
        if i == 0 {
            let farm = turn
                .buildings
                .iter()
                .filter(|b| {
                    b.kind() == B::Farm
                        && b.complete()
                        && !used.contains(&b.id())
                        && b.state.food_remaining != Some(0)
                })
                .filter(|b| {
                    !turn.units.iter().any(|u| {
                        u.state.task == UnitTask::Farming
                            && u.id() != id
                            && b.footprint().contains(u.tile())
                    })
                })
                .min_by_key(|b| distance_squared(b.center(), at))
                .map(|b| b.id());
            if let Some(farm) = farm {
                used.insert(farm);
                self.town.farm_of.insert(id, (farm, now + 25 * turn.hz));
                return self.send(turn, Order::Farm { unit: id, farm }, Ask::Other);
            }
        }
        false
    }

    /// What piles up is sold and what is missing bought.
    fn trade(&mut self, turn: &mut Turn<'_>) {
        let Some(market) = turn
            .buildings
            .iter()
            .find(|b| b.kind() == B::Market && b.complete())
            .map(|b| b.id())
        else {
            return;
        };
        let Some(e) = turn.world.economy() else {
            return;
        };
        let s = e.stockpile();
        let price = e.market_prices();
        let sell = |resource| Order::MarketSell { building: market, resource };
        let buy = |resource| Order::MarketBuy { building: market, resource };
        if s.food > 1200 && (s.gold < 400 || s.wood < 150) && price.food > 30 {
            self.send(turn, sell(TradeResource::Food), Ask::Other);
        }
        if s.wood > 1200 && (s.gold < 400 || s.food < 150) && price.wood > 30 {
            self.send(turn, sell(TradeResource::Wood), Ask::Other);
        }
        if s.stone > 900 {
            self.send(turn, sell(TradeResource::Stone), Ask::Other);
        }
        if s.gold > 350 && s.wood < 100 && price.wood < 200 {
            self.send(turn, buy(TradeResource::Wood), Ask::Other);
        } else if s.gold > 500 && s.food < 100 && price.food < 200 {
            self.send(turn, buy(TradeResource::Food), Ask::Other);
        }
    }
}

pub fn square(t: TileCoord, r: i32) -> aoe_sdk::TileRect {
    aoe_sdk::TileRect::new(
        TileCoord::new(t.x - r, t.y - r),
        TileCoord::new(t.x + r + 1, t.y + r + 1),
    )
}
