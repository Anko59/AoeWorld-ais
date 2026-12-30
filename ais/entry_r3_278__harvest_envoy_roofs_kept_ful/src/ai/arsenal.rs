//! The arsenal: what a rich realm does with the stock it cannot eat. The line this entry comes
//! from ended long games with tens of thousands of wood in store and no food for recruits. Here
//! spare wood goes to the Market in large lots, bows and skirmishers (little food, much wood)
//! stand beside the swords, and spare gold buys knights. Nothing here moves before the Castle Age.
use super::{Ai, NONE, Out, TECH, View, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, Tech, TradeResource as T, UnitKind as U,
    distance_squared, rules,
};
use std::collections::BTreeMap;

/// Wood beyond this is a glut.
const GLUT: u32 = 1500;

#[derive(Default)]
pub struct Arsenal {
    /// Sticky: entered at the glut mark, left at half of it.
    rich: bool,
    /// Enemy archers and spearmen lately in sight: what skirmishers and bows are good against.
    prey: BTreeMap<EntityId, (bool, u64)>,
}

impl Ai {
    pub fn run_arsenal(&mut self, v: &View<'_>, o: &mut Out<'_>, saving: bool) {
        for e in &v.foes {
            let t = self.of(e.kind());
            if e.is_military() && !t.siege && !t.rider {
                self.arsenal.prey.insert(e.id(), (t.ranged, v.now));
            }
        }
        self.arsenal.prey.retain(|_, p| v.now < p.1 + 180);
        if !v.castle() {
            return;
        }
        let s = v.eco.stockpile();
        if s.wood > GLUT {
            self.arsenal.rich = true;
        } else if s.wood < GLUT / 2 {
            self.arsenal.rich = false;
        }
        self.sell_glut(v, o);
        if saving || v.count < 60 {
            return;
        }
        self.arsenal_schools(v, o);
        self.arsenal_trades(v, o);
        self.bows(v, o);
        self.knights(v, o);
    }

    pub fn glut(&self) -> bool {
        self.arsenal.rich
    }

    /// Lots grow with the pile. Food is bought at once when the granary is empty.
    fn sell_glut(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.done(B::Market) == 0 || !self.arsenal.rich || !self.due("glut", v.now, 4) {
            return;
        }
        let Some(market) = v.b.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let building = market.id();
        let s = v.eco.stockpile();
        let p = v.eco.market_prices();
        if s.wood > GLUT + 500 && p.wood > 18 && s.gold < 4000 {
            let lots = ((s.wood - GLUT) / 500).clamp(1, 8);
            let order = Order::MarketTrade { building, resource: T::Wood, buy: false, lots };
            self.send(o, order, "sell", NONE, 0);
        }
        let price = u32::from(p.food) * 4 / 3 + 5;
        if s.food < 800 && s.gold >= price * 3 + 200 {
            let lots = (s.gold / (price * 3)).clamp(1, 4);
            let order = Order::MarketTrade { building, resource: T::Food, buy: true, lots };
            self.send(o, order, "buy", NONE, 0);
        }
    }

    /// Ranges, and a few stables, out of the pile.
    fn arsenal_schools(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("arsenal schools", v.now, 8) {
            return;
        }
        let s = v.eco.stockpile();
        let n = v.count;
        let mut plans: Vec<(B, usize)> = Vec::new();
        if self.arsenal.rich {
            plans.push((B::ArcheryRange, (n / 35).clamp(2, 10)));
            plans.push((B::SiegeWorkshop, 1 + n / 50));
        } else if n >= 100 && s.wood > 700 && s.gold > 500 {
            plans.push((B::ArcheryRange, 3));
        }
        if s.gold > 800 && s.food > 600 {
            plans.push((B::Stable, (n / 50).clamp(1, 6)));
        }
        let front = self.war.front().unwrap_or(v.home);
        for (kind, wanted) in plans {
            if v.total(kind) >= wanted || v.total(kind) > v.done(kind) + 1 || !v.can(kind) {
                continue;
            }
            let town = v.towns.get(v.total(kind) % v.towns.len().max(1)).copied();
            let base = town.unwrap_or(v.home);
            let at = if front == v.home { base } else { toward(base, front, 8) };
            if self.build(v, o, kind, at, 22, 3) {
                break;
            }
        }
    }

    /// The upgrades of bows, skirmishers and knights, one at a time, when they are cheap to us.
    fn arsenal_trades(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("arsenal trades", v.now, 10) {
            return;
        }
        let ranged = v.done(B::ArcheryRange) > 0 && v.men.len() >= 30;
        let horse = v.done(B::Stable) > 0 && v.eco.stockpile().gold > 800;
        let list = [
            (Tech::Fletching, ranged),
            (Tech::Crossbowman, ranged),
            (Tech::EliteSkirmisher, ranged),
            (Tech::BodkinArrow, ranged),
            (Tech::Arbalester, ranged),
            (Tech::Bloodlines, horse),
            (Tech::Cavalier, horse),
        ];
        for (tech, wanted) in list {
            if !wanted
                || v.eco.has_researched(tech)
                || v.studying(tech)
                || self.banned(TECH, tech as u64)
                || v.w.civilisation().is_some_and(|c| {
                    !c.technologies().iter().any(|r| r.tech == tech)
                })
            {
                continue;
            }
            let Some(row) = rules::technology(tech) else { continue };
            if row.age > v.age || row.prerequisite.is_some_and(|p| !v.eco.has_researched(p)) {
                continue;
            }
            let Some(desk) = v.b.iter().find(|b| {
                b.kind() == row.building && b.complete() && b.state.production_queue.len() < 2
            }) else {
                continue;
            };
            let building = desk.id();
            if o.pay(v.tech_cost(tech)) {
                self.send(o, Order::Research { building, tech }, "arms tech", TECH, tech as u64);
                break;
            }
        }
    }

    /// Ranges: skirmishers for timber, crossbows while gold lasts.
    fn bows(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let s = v.eco.stockpile();
        let men = v.men.len();
        if v.done(B::ArcheryRange) == 0 || v.eco.state.food_upkeep_shortage {
            return;
        }
        let shooters = v
            .men
            .iter()
            .map(|u| u.kind())
            .chain(v.b.iter().flat_map(|b| b.state.queued_units()))
            .filter(|k| *k != U::Villager && self.of(*k).ranged && !self.of(*k).siege)
            .count();
        // A third of the host at most, unless the granary is empty and the pile is high.
        let ceiling = if self.arsenal.rich && s.food < 500 { men / 2 + 30 } else { men / 4 + 12 };
        if shooters >= ceiling || !(self.arsenal.rich || s.gold > 500 && s.wood > 600) {
            return;
        }
        let options = v.options(B::ArcheryRange);
        let of = |line: U| options.iter().find(|k| rules::unit_profile(**k).line == line).copied();
        let bow = of(U::Archer);
        let skirmisher = of(U::Skirmisher);
        let archers = self.arsenal.prey.values().filter(|p| p.0).count();
        let kind = if archers * 3 > self.arsenal.prey.len() && archers > 6 || s.gold < 200 {
            skirmisher.or(bow)
        } else {
            bow.or(skirmisher)
        };
        let Some(kind) = kind else { return };
        let price = v.unit_cost(kind);
        let mut room = (v.eco.free_population() as usize).min(ceiling - shooters);
        let mut yards = Vec::new();
        for b in v.b.iter().filter(|b| {
            b.kind() == B::ArcheryRange && b.complete() && b.state.production_queue.len() < 2
        }) {
            if room == 0 || !o.pay(price) {
                break;
            }
            room -= 1;
            yards.push(b.id());
        }
        for part in yards.chunks(5) {
            let order = Order::TrainBatch { buildings: part.to_vec(), kind };
            self.send(o, order, "bows", NONE, 0);
        }
    }

    /// Gold that lies about becomes knights: more strength for each head of the population.
    fn knights(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let s = v.eco.stockpile();
        if s.gold < 700 || s.food < 500 || v.done(B::Stable) == 0 {
            return;
        }
        let Some(kind) = v
            .options(B::Stable)
            .into_iter()
            .find(|k| rules::unit_profile(*k).line == U::Knight)
        else {
            return;
        };
        let price = v.unit_cost(kind);
        let front = self.war.front().unwrap_or(v.home);
        let mut stables: Vec<&Building> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::Stable && b.complete() && b.state.production_queue.len() < 2)
            .collect();
        stables.sort_by_key(|b| (distance_squared(b.center(), front), b.id()));
        let mut yards = Vec::new();
        for b in stables.into_iter().take(v.eco.free_population() as usize) {
            if !o.pay(price) {
                break;
            }
            yards.push(b.id());
        }
        for part in yards.chunks(5) {
            let order = Order::TrainBatch { buildings: part.to_vec(), kind };
            self.send(o, order, "knights", NONE, 0);
        }
    }
}
