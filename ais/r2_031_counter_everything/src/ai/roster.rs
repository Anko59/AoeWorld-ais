//! Allocate production against the enemy census and the counters already in hand.
use super::{Ai, Ask, Turn, intel::{Combatant, exchange, profile, ram}};
use aoe_sdk::{Age, Building, BuildingKind as B, Economy, Order, Stockpile, UnitKind as U, rules};
use std::collections::{BTreeMap, BTreeSet};

const SITES: [B; 6] = [B::ArcheryRange, B::Barracks, B::Stable, B::SiegeWorkshop, B::Monastery, B::Castle];

#[derive(Default)]
pub struct Roster {
    researched: Option<u128>,
    options: Vec<Choice>,
    pub site: Option<B>,
    siege_kinds: BTreeSet<U>,
}

#[derive(Clone, Copy)]
struct Choice {
    site: B,
    unit: Combatant,
    price: Stockpile,
    baseline: f64,
}

impl Roster {
    pub fn breach(&self, kind: U) -> bool {
        ram(kind) || matches!(kind, U::BombardCannon | U::Trebuchet | U::TrebuchetUnpacked)
            || self.siege_kinds.contains(&kind)
    }

    fn refresh(&mut self, turn: &Turn<'_>, eco: &Economy) {
        if self.researched == Some(eco.state.researched) {
            return;
        }
        self.researched = Some(eco.state.researched);
        self.options.clear();
        let world = turn.world;
        for site in SITES {
            let options = if let Some(civ) = world.civilisation() {
                civ.training_options(site, eco.age(), &turn.research)
            } else {
                rules::training_options(site, eco.age(), &turn.research)
            };
            for kind in options {
                let p = profile(world, kind);
                if (!p.armed && !matches!(p.line, U::Monk | U::Trebuchet)) || kind == U::Petard {
                    continue;
                }
                // A foreign roster can replace the ram with an imported,
                // short-range Workshop unit. Its SDK profile has no siege
                // flag, but its training site and actual range identify the role.
                if site == B::SiegeWorkshop && kind.is_imported() && p.range <= 2 {
                    self.siege_kinds.insert(kind);
                }
                let unit = Combatant::own(world, kind, false);
                let baseline = match p.line {
                    U::Archer => 1.18,
                    U::Knight => 1.07,
                    U::Militia => if kind == U::Militia { 0.70 } else { 0.90 },
                    U::Scout => 0.78,
                    U::Skirmisher | U::Spearman => 0.58,
                    U::CamelRider => 0.74,
                    U::Monk => 0.47,
                    U::Mangonel | U::Scorpion => 0.65,
                    _ if p.range >= 3 && !p.siege => 1.02,
                    _ if p.siege => 0.62,
                    _ => 0.88,
                };
                let advantage = world.civilisation().map_or(0.0, |c| c.unit_advantage(kind, eco.age()));
                self.options.push(Choice {
                    site, unit, price: turn.unit_cost(kind),
                    baseline: baseline * (1.0 + advantage * 0.48),
                });
            }
        }
    }
}

struct Demand {
    enemy: Combatant,
    weight: f64,
    covered: f64,
}

fn counter_gain(advantage: f64) -> f64 {
    (advantage - 1.20).max(0.0)
}

fn score(choice: Choice, demands: &[Demand], count: f64, stock: Stockpile) -> f64 {
    let sum: f64 = demands.iter().map(|d| d.weight).sum();
    let norm = sum.max(4.0);
    let mut weighted = 0.0;
    let mut largest_gap: f64 = 0.0;
    for demand in demands {
        let matchup = exchange(choice.unit, demand.enemy);
        let shortfall = (demand.weight / (demand.weight * 0.65 + demand.covered + 2.0)).min(1.0);
        let impact = counter_gain(matchup) * shortfall;
        weighted += demand.weight * (impact * 1.75 - (0.95 - matchup).max(0.0) * 0.48);
        largest_gap = largest_gap.max(impact * (demand.weight / norm).sqrt());
    }
    let food = f64::from(choice.price.food) * if stock.food < 240 { 1.0 } else { 0.35 };
    let wood = f64::from(choice.price.wood) * if stock.wood < 175 { 0.72 } else { 0.30 };
    let gold = f64::from(choice.price.gold) * if stock.gold < 140 { 0.87 } else { 0.33 };
    (choice.baseline + weighted / norm + 0.42 * largest_gap)
        / (1.0 + (food + wood + gold) / 230.0 + count * 0.0025)
}

impl Ai {
    fn production_demand(&self, turn: &Turn<'_>, own: &BTreeMap<U, f64>) -> Vec<Demand> {
        let friendly: Vec<_> = own.iter().map(|(&kind, &count)| {
            (Combatant::own(turn.world, kind, false), count)
        }).collect();
        self.intel.demand.iter().map(|&(kind, weight)| {
            let enemy = self.intel.enemy_profile(kind, self.intel.mounted.contains(&kind));
            let covered = friendly.iter().map(|&(unit, count)| {
                count * counter_gain(exchange(unit, enemy))
            }).sum();
            Demand { enemy, weight, covered }
        }).collect()
    }

    pub fn counter_building(&mut self, turn: &Turn<'_>, eco: &Economy, buildings: &[Building], count: usize) -> Option<B> {
        self.roster.refresh(turn, eco);
        let own = self.force(turn, buildings);
        let demand = self.production_demand(turn, &own);
        let total = |site| buildings.iter().filter(|b| b.kind() == site).count();
        let pool = self.roster.options.iter().copied().filter(|c| !self.roster.breach(c.unit.kind));
        let stock = eco.stockpile();
        let best_existing = pool.clone().filter(|c| total(c.site) > 0)
            .map(|c| score(c, &demand, 0.0, stock)).fold(0.0, f64::max);
        pool.filter(|c| {
            let sites = total(c.site);
            let budget = match c.site {
                B::ArcheryRange => (count / 11).clamp(2, 14),
                B::Stable | B::Barracks => (count / 16).clamp(1, 10),
                B::SiegeWorkshop => if count >= 65 { 3 } else { 1 },
                B::Monastery => 1,
                B::Castle => 0,
                _ => 0,
            };
            sites < budget && (sites == 0 || count >= 35)
                && turn.world.civilisation().is_none_or(|civ| civ.building_available(c.site))
                && rules::building_requires(c.site).is_none_or(|req| {
                    buildings.iter().any(|b| b.complete() && b.kind() == req)
                })
        }).map(|c| {
            let value = score(c, &demand, 0.0, stock);
            (value / (1.0 + total(c.site) as f64 * 0.16), value, c.site)
        }).filter(|(_, value, site)| {
            let threshold = if total(*site) == 0 && *site != B::ArcheryRange { 0.96 } else { 0.70 };
            *value >= threshold * best_existing
        }).max_by(|a, b| a.0.total_cmp(&b.0).then(b.2.cmp(&a.2)))
            .map(|(_, _, site)| site)
    }

    fn force(&self, turn: &Turn<'_>, buildings: &[Building]) -> BTreeMap<U, f64> {
        let mut own = BTreeMap::new();
        let scout = turn.world.civilisation().map_or(U::Scout, |c| c.starting_scout());
        for u in turn.world.my_units(None).iter().filter(|u| {
            super::intel::fighter(u) && u.kind() != scout && !u.kind().is_naval()
        }) {
            *own.entry(u.kind()).or_default() += 0.45 + f64::from(u.health()) * 0.55;
        }
        for kind in buildings.iter().flat_map(|b| b.state.queued_units()) {
            if self.roster.options.iter().any(|c| c.unit.kind == kind) {
                *own.entry(kind).or_default() += 1.0;
            }
        }
        own
    }

    pub fn train(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], soldiers: usize, count: usize) {
        if !self.due("muster", turn.now, 2 * turn.hz) || eco.free_population() == 0 {
            return;
        }
        self.roster.refresh(turn, eco);
        let mut own = self.force(turn, buildings);
        let mut demand = self.production_demand(turn, &own);
        let stock = eco.stockpile();
        let alarm = self.intel.home_pressure >= 2.5;
        let range_available = self.roster.options.iter().any(|c| c.site == B::ArcheryRange);
        let mut ranged: f64 = own.iter().filter(|(kind, _)| profile(turn.world, **kind).range >= 3)
            .map(|(_, n)| *n).sum();
        let limit = match eco.age() {
            Age::Dark if alarm => 5,
            Age::Dark => 0,
            Age::Feudal if alarm => 42,
            Age::Feudal => 25,
            _ => (20 + count * 2).min(310),
        };
        let rams_wanted = (3 + soldiers / 14).min(18);
        let in_queue: usize = buildings.iter().filter(|b| SITES.contains(&b.kind()))
            .map(|b| b.state.production_queue.len()).sum();
        let mut slots = (limit as usize).saturating_sub(soldiers + in_queue)
            .min(eco.free_population() as usize);
        if slots == 0 || eco.state.food_upkeep_shortage {
            return;
        }
        // Keep enough food in the real stockpile to sustain the army between deliveries.
        turn.save(Stockpile { food: if soldiers >= 25 && !alarm { (soldiers as u32).min(160) } else { 0 },
            ..Stockpile::default() });
        let mut makers: Vec<_> = buildings.iter().filter(|b| {
            b.complete() && b.state.production_queue.is_empty() && SITES.contains(&b.kind())
        }).collect();
        // Siege paid for first. Then queue the strongest affordable marginal
        // response, update coverage and solve again for the remaining sites.
        makers.sort_by_key(|b| (b.kind() != B::SiegeWorkshop, b.id()));
        let mut siege_saved = false;
        while slots > 0 && !makers.is_empty() {
            let ram_count: f64 = own.iter().filter(|(k, _)| self.roster.breach(**k)).map(|(_, n)| *n).sum();
            let need_ram = soldiers >= 9 && ram_count < rams_wanted as f64;
            if need_ram && !siege_saved {
                if let Some(c) = self.roster.options.iter().find(|c| self.roster.breach(c.unit.kind))
                    && makers.iter().any(|b| b.kind() == c.site)
                    && !turn.has(c.price)
                    && stock.gold >= c.price.gold
                {
                    turn.save(c.price);
                }
                siege_saved = true;
            }
            let mut best: Option<(f64, usize, Choice)> = None;
            let ceiling = self.roster.options.iter().filter(|c| !self.roster.breach(c.unit.kind)
                && buildings.iter().any(|b| b.complete() && b.kind() == c.site))
                .map(|c| score(*c, &demand, *own.get(&c.unit.kind).unwrap_or(&0.0), stock))
                .fold(0.0, f64::max);
            for (index, building) in makers.iter().enumerate() {
                for &c in self.roster.options.iter().filter(|c| c.site == building.kind()) {
                    if !turn.has(c.price) { continue; }
                    let n = *own.get(&c.unit.kind).unwrap_or(&0.0);
                    if eco.age() == Age::Feudal && range_available && c.unit.line == U::Militia {
                        let sword_cap = if alarm && self.intel.ranged_pressure < 3.0 { 8.0 }
                            else { (2.0_f64 + ranged / 4.0).min(6.0) };
                        if n >= sword_cap || self.intel.ranged_pressure >= 6.0 { continue; }
                    }
                    let value = if self.roster.breach(c.unit.kind) {
                        if !need_ram { continue; }
                        if ram(c.unit.kind) { 3.2 } else { 3.0 }
                    } else {
                        if matches!(c.unit.line, U::Monk | U::Mangonel | U::Scorpion)
                            && n >= (2 + soldiers / 10) as f64 { continue; }
                        let screen = eco.age() == Age::Feudal && c.site == B::ArcheryRange && ranged < 8.0;
                        let mut value = score(c, &demand, n, stock);
                        if screen {
                            value += 0.37;
                            if c.unit.line == U::Skirmisher && n < 3.0 && stock.gold < 125 {
                                value += 0.31;
                            }
                        }
                        let specialist = matches!(c.unit.line, U::Skirmisher | U::Spearman | U::CamelRider);
                        if !screen && specialist && n > 4.0 && value < ceiling * 0.83 { continue; }
                        if !screen && specialist && n > 3.0 && c.price.gold == 0
                            && n >= 4.0 + soldiers as f64 * 0.28
                            && !demand.iter().any(|d| d.weight >= 6.0 && exchange(c.unit, d.enemy) >= 1.45
                                && d.covered < d.weight * 0.95)
                        { continue; }
                        if value < ceiling * 0.57 { continue; }
                        value
                    };
                    if best.is_none_or(|(old, _, _)| value > old) {
                        best = Some((value, index, c));
                    }
                }
            }
            let Some((_, index, choice)) = best else { break };
            let b = makers.remove(index);
            if turn.pay(choice.price) {
                self.send(turn, Order::Train { building: b.id(), kind: choice.unit.kind }, Ask::Other("counter train"));
                *own.entry(choice.unit.kind).or_default() += 1.0;
                if choice.unit.range >= 3 { ranged += 1.0; }
                for d in &mut demand {
                    d.covered += counter_gain(exchange(choice.unit, d.enemy));
                }
                slots -= 1;
            }
        }
    }
}
