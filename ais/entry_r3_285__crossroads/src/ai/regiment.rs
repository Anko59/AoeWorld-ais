//! Some strong melee lines never appear at a Barracks. Compare the
//! civilisation's actual offers, including changes to their prices.
use super::{Ai, NONE, Out, View};
use aoe_sdk::{Age, BuildingKind as B, Order, Tech, UnitKind as U, rules};
use std::collections::BTreeMap;

impl Ai {
    /// An elephant line can justify an earlier Stable even if there
    /// are no Knights in this tree. Exclude siege elephants.
    pub fn heavy_stable(v: &View<'_>) -> bool {
        v.w.civilisation().is_some_and(|c| {
            c.has_training(B::Stable, |k| c.unit_profile(k).is_some_and(|p|
                p.armed && !p.siege && p.range <= 1 && p.strength >= 2600))
        })
    }

    /// Judge a unique technology by how many troops would benefit
    /// *now*. Imported technology numbers mean different things in
    /// different trees. The table gives specific units and base lines.
    pub fn regiment_tech(&self, v: &View<'_>) -> Option<Tech> {
        if v.age != Age::Imperial || v.men.len() < 30 ||
            v.done(B::Castle) + v.done(B::Stable) == 0 { return None; }
        let c = v.w.civilisation()?;
        let mut units = BTreeMap::<U, usize>::new();
        for u in &v.men { *units.entry(u.kind()).or_default() += 1; }
        let mut best = None;
        for row in c.technologies().iter().filter(|row| row.civilisation_specific
            && matches!(row.building, B::Castle | B::Stable)
            && !row.economic && (!row.improves.is_empty() || !row.upgrades.is_empty()))
        {
            if v.done(row.building) == 0 || v.studying(row.tech) || v.eco.has_researched(row.tech)
                || self.banned(super::TECH, row.tech as u64) {continue;}
            let mut benefit = 0;
            for (&kind, &n) in &units {
                let Some(p) = c.unit_profile(kind) else { continue };
                if row.upgrades.contains(&p.line) || row.improves.contains(&kind) {
                    benefit += n * (p.strength / 800).clamp(1, 4) as usize;
                }
            }
            if benefit < 10 || self.desk(v, row.tech, 2).is_none() { continue; }
            let cost = v.tech_cost(row.tech);
            let sum = (cost.food + cost.gold + cost.wood + cost.stone) as usize;
            if benefit * 90 < sum { continue; }
            let score = benefit * 1000 / (sum + 120);
            if best.is_none_or(|(s, _)| score > s) { best = Some((score, row.tech)); }
        }
        best.map(|p| p.1)
    }

    /// Add a limited contingent while keeping the main line in training.
    /// The Captain's comparison overvalues high health against pikes,
    /// so limit the mounted share when they are common in enemy ranks.
    pub fn regiments(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.men.len() < 20 || o.bank.gold < 65 || o.bank.food < 130
            || v.eco.state.food_upkeep_shortage || o.sent >= 42 ||
            v.done(B::Castle) + v.done(B::Stable) == 0 ||
            !self.due("regiments", v.now, 6) { return; }
        let Some(c) = v.w.civilisation() else { return };
        let mounted = rules::unit_profile(U::Knight).class;
        let pikes = self.war.pike_front();
        let mut room = (v.eco.free_population() as usize).saturating_sub(2).min(5);
        for site in [B::Castle, B::Stable] {
            if room == 0 || v.done(site) == 0 { continue; }
            let candidate = v.options(site).into_iter().filter_map(|kind| {
                let p = c.unit_profile(kind)?;
                let cost = v.unit_cost(kind);
                let price = cost.food + cost.gold + cost.wood;
                if !p.armed || p.naval || p.siege || p.range > 1 || p.line == U::Knight
                    || cost.stone != 0 || !(50..=300).contains(&price) {return None;}
                if site == B::Stable {
                    if p.strength < 2600 {return None;}
                } else if !c.is_castle_unit(kind) || p.strength < 990 ||
                    p.strength < u64::from(price) * 8 {return None;}
                let score = p.strength * 100 / u64::from(price + 25);
                Some((score, kind, p.line, p.class == mounted))
            }).max_by_key(|p| (p.0, p.1));
            let Some((_, kind, line, rider)) = candidate else {continue};
            let limit = if rider && pikes { v.men.len() / 30 }
                else if site == B::Stable { v.men.len() / 5 + 2 }
                else { v.men.len() / 6 + 2 };
            let own = v.men.iter().map(|u|u.kind())
                .chain(v.b.iter().filter(|b|b.kind()==site).flat_map(|b|b.state.queued_units()))
                .filter(|&k| c.unit_profile(k).is_some_and(|p|p.line==line)).count();
            let cost = v.unit_cost(kind);
            let make = room.min(limit.saturating_sub(own));
            let mut batch = Vec::new();
            for b in v.b.iter().filter(|b| b.kind() == site && b.idle()).take(make) {
                if o.bank.gold < cost.gold + 30 || o.bank.food < cost.food + 65 || !o.pay(cost) {
                    break;
                }
                room -= 1;
                batch.push(b.id());
            }
            if !batch.is_empty() {
                self.send(o, Order::TrainBatch { buildings: batch, kind }, "regiment", NONE, 0);
            }
        }
    }
}
