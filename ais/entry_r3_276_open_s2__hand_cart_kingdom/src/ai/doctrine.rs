//! Pick a line the economy can sustain. E.g. a 30 food / 60 gold
//! warrior is an attractive Castle unit but can leave a food-rich
//! kingdom fielding almost nothing when it loses one of its mines.
//! Examine future ranks too, even if the basic rank is uncompetitive.
use super::{Ai, View, Out, NONE, TECH, rules};
use aoe_sdk::{BuildingKind as B, Tech, UnitKind as U, Order, Stockpile};

#[derive(Default)]
pub struct Doctrine {
    pub standard: bool,
    pub native: Option<U>,
    pub cheap: Option<U>,
    pub stables: bool,
    pub elephant: bool,
    pub heavy: bool,
    pub siege: bool,
    pub last: u64,
    pub learning: usize,
}

fn price(c: Stockpile, ore: u64, logs: u64) -> u64 {
    u64::from(c.food) * 10 + u64::from(c.gold) * ore + u64::from(c.wood) * logs + u64::from(c.stone) * 25
}

impl Ai {
    /// Project the best attainable Imperial rank per family. Refresh
    /// after every technology change: some lines have several intermediate
    /// ranks and the first one may be hidden until Feudal or Castle.
    pub fn doctrine(&mut self, v: &View<'_>) {
        if self.doctrine.last != 0 && self.doctrine.learning == v.techs.len() &&
            v.now < self.doctrine.last + 120 { return; }
        let Some(c) = v.w.civilisation() else {
            self.doctrine.standard = true;
            self.doctrine.stables = true;
            return;
        };
        let mut d = Doctrine { last: v.now, learning: v.techs.len(), ..Doctrine::default() };
        let has = |tech| c.technologies().iter().any(|r| r.tech == tech);
        d.standard = has(Tech::Champion);
        d.stables = c.has_training(B::Stable, |k| c.unit_profile(k).is_some_and(|p| p.armed && p.range <= 2));
        d.elephant = c.has_training(B::Stable, |k| c.unit_profile(k).is_some_and(|p| p.armed && p.strength >= 2600));
        d.heavy = d.elephant || !d.standard && (has(Tech::Paladin) ||
            !has(Tech::TwoHandedSwordsman) && has(Tech::Cavalier));
        d.siege = c.has_training(B::SiegeWorkshop, |k| k == U::Scorpion);
        let mut top = None;
        let mut cheap = None;
        let mut roster = v.options(B::Barracks);
        for row in c.technologies().iter().filter(|r| r.building == B::Barracks) {
            roster.extend(row.unlocks.iter().copied());
        }
        for kind in roster {
            let Some(p) = c.unit_profile(kind) else { continue };
            if !p.armed || p.line == U::Spearman || p.siege || p.naval { continue; }
            let cost = v.unit_cost(kind);
            let power = u64::from(p.strength);
            let value = power * 10000 / price(cost, 21, 15).max(1);
            let rank = (value, p.line);
            if top.is_none_or(|old| rank > old) { top = Some(rank); }
            if cost.gold <= 30 && power > 300 && cheap.is_none_or(|old| rank > old) { cheap = Some(rank); }
        }
        d.native = top.map(|p| p.1);
        d.cheap = cheap.map(|p| p.1);
        self.doctrine = d;
    }

    /// The observed shortfall can be paid over several decision cycles.
    /// This goes before regular recruitment: an entire rank otherwise
    /// misses its upgrade as every lot of gold buys one more soldier.
    pub fn promote_line(&mut self, v: &View<'_>, o: &mut Out<'_>) -> Option<Stockpile> {
        if !v.castle() || v.done(B::Barracks) == 0 || self.doctrine.standard { return None; }
        let c = v.w.civilisation()?;
        let urgent = self.war.danger() > 0.6 * v.men.len() as f64 + 6.;
        let mut best = None;
        for row in c.technologies().iter().filter(|r| r.civilisation_specific &&
            matches!(r.building, B::Barracks | B::Stable | B::Castle) && !r.unlocks.is_empty()
            && r.age <= v.age && !v.eco.has_researched(r.tech) && !v.studying(r.tech)) {
            let Some(building) = self.desk(v, row.tech, 2) else { continue };
            let mut score = 0;
            for k in &row.unlocks {
                let Some(p) = c.unit_profile(*k) else { continue };
                if !p.armed || p.siege || p.line == U::Spearman { continue; }
                let main = Some(p.line) == self.doctrine.native || Some(p.line) == self.doctrine.cheap;
                let trained = v.men.iter().filter(|u| c.unit_profile(u.kind()).is_some_and(|q| q.line == p.line && q.strength < p.strength))
                    .take(20).count();
                if main || trained >= if urgent { 12 } else { 6 } {
                    score = score.max(trained * 15 + if main { 120 } else { 0 }+p.strength as usize / 15);
                }
            }
            if score == 0 { continue; }
            let cost = v.tech_cost(row.tech);
            let r = v.eco.state.recent_deliveries;
            let wait = |amount: u32, have: u32, per: u64|(amount.saturating_sub(have) as u64) * 60 / per.max(1);
            let seconds = wait(cost.gold, o.bank.gold, r[2]).max(wait(cost.food, o.bank.food, r[0]));
            if seconds > if urgent { 24 } else { 105 } { continue; }
            let item = (score.saturating_sub(seconds as usize), row.tech, building);
            if best.is_none_or(|x| item > x) { best = Some(item); }
        }
        let (_, tech, building) = best?;
        let cost = v.tech_cost(tech);
        if o.has(cost) {
            self.send(o, Order::Research { building, tech }, "rank", TECH, tech as u64);
            o.busy.insert(building);
            self.ban(TECH, tech as u64, v.now + 1);
        }
        o.save(cost);
        Some(cost)
    }

    /// Choose a second line from the Castle if it can compete with
    /// our main force. Ranged melee damage and anti-infantry bonuses
    /// are especially useful in the crowded battles around a seat.
    pub fn retainers(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.done(B::Castle) == 0 || !v.castle() || v.eco.free_population() < 2 ||
           v.eco.state.food_upkeep_shortage || o.sent >= 52 { return; }
        let Some(c) = v.w.civilisation() else { return };
        let scarce = o.bank.gold < 170 && v.eco.state.recent_deliveries[2] < v.count as u64 * 3;
        let mut pick = None;
        for k in v.options(B::Castle) {
            if !c.is_castle_unit(k) { continue; }
            let p = c.unit_profile(k).unwrap_or_else(|| rules::unit_profile(k));
            let cost = v.unit_cost(k);
            if !p.armed || p.naval || p.siege || cost.food + cost.wood + cost.gold > 270 { continue; }
            let bonus = u64::from(c.unit_counter_bonus(k, U::Champion)).min(15);
            let force = u64::from(p.strength).min(7500) * (15 + bonus) *
                if p.range >= 4 { 18 } else { 10 };
            let rank = force * 10 / price(cost, if scarce { 25 } else { 13 }, 18).max(1);
            if rank < if self.doctrine.standard { 1390 } else { 1000 } { continue; }
            if pick.is_none_or(|old| (rank, k) > old) { pick = Some((rank, k)); }
        }
        let Some((_, kind)) = pick else { return };
        let cost = v.unit_cost(kind);
        for b in v.b.iter().filter(|b| b.kind() == B::Castle && b.idle()).take(4) {
            if o.busy.contains(&b.id()) { continue; }
            if !o.pay(cost) { break; }
            self.send(o, Order::Train { building: b.id(), kind }, "retainer", NONE, 0);
        }
    }
}
