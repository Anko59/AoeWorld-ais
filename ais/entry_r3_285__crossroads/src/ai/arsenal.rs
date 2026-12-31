//! Invest in a line of troops. The force on the field when the new
//! weapons arrive includes yesterday's recruits. Count those before
//! valuing the next rank, including when the rank has a local name.
use super::{Ai, Out, View, TECH};
use aoe_sdk::{Age, BuildingKind as B, Order, Tech, UnitKind as U};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Arsenal {
    pub primary: Option<U>,
    pub booked: Option<Tech>,
    saving: Option<(Tech, u64)>,
    pause: u64,
    pub priority: bool,
}

impl Ai {
    // Estimate a line at maturity, before any recruits. Heavy, gold-only
    // alternatives to the common militia often win at Castle but lose their
    // advantage a few minutes later. Compare at the final available rank.
    pub fn select_line(&mut self, v: &View<'_>) {
        if self.arsenal.primary.is_some() || !v.castle() {return;}
        let Some(c) = v.w.civilisation() else { return };
        let mut best = None;
        let ranks=c.technologies().iter().filter(|r|r.building==B::Barracks)
            .flat_map(|r|r.unlocks.iter().copied());
        for k in v.options(B::Barracks).into_iter().chain(ranks) {
            if let Some(p) = c.unit_profile(k)
                && p.armed && p.line!=U::Spearman && p.range<=1 && !p.siege
            {
                let cost=v.unit_cost(k);
                let price=cost.food+cost.wood+cost.gold*2+cost.stone*2+24;
                let rank=p.strength*1000/u64::from(price);
                let score=(rank,p.line==U::Militia,p.line);
                if best.is_none_or(|b|score>b) {best=Some(score);}
            }
        }
        self.arsenal.primary=best.map(|b|b.2);
    }

    /// Fund the next major promotion before buying routine imports. During
    /// research of its prerequisite, protect only what will still be missing
    /// when the desk becomes available. Give up the hold if mining collapses.
    pub fn commission(&mut self,v:&View<'_>,o:&mut Out<'_>,emergency:bool) {
        self.arsenal.booked=None;
        self.arsenal.priority=false;
        if !v.castle() || v.men.len()<7 || v.now<self.arsenal.pause {return;}
        if v.men.len()>145 && self.arsenal.saving.is_none() && !self.due("review ranks",v.now,10) {return;}
        let Some(c)=v.w.civilisation() else {return;};
        let late=v.age==Age::Imperial || v.studying(Tech::ImperialAge);
        let mut trained=BTreeMap::<U,usize>::new();
        for u in &v.men {
            let Some(p)=c.unit_profile(u.kind()) else {continue};
            *trained.entry(p.line).or_default()+=1;
        }
        let mut choice=None;
        for row in c.technologies() {
            if !matches!(row.building,B::Barracks|B::Stable) || row.upgrades.is_empty()
                || v.done(row.building)==0 || v.studying(row.tech) || v.eco.has_researched(row.tech)
                || self.banned(TECH,row.tech as u64) || row.age==Age::Imperial && !late { continue; }
            for &line in &row.upgrades {
                let n=trained.get(&line).copied().unwrap_or(0);
                if line==U::Spearman || line==U::Scout || n<4 {continue;}
                let main=if self.town.cavalry {line==U::Knight} else {Some(line)==self.arsenal.primary};
                if !main && n<18 {continue;}
                let Some(power)=row.unlocks.iter().filter_map(|&k|c.unit_profile(k))
                    .filter(|p|p.line==line && p.range<=1 && p.armed).map(|p|p.strength).max() else {continue;};
                if row.age==Age::Imperial && n<if power>=950 {14} else {11} {continue;}
                let ready=c.meets_technology_prerequisite(row,&v.techs);
                if !ready && !c.technologies().iter().any(|r|r.upgrades.contains(&line) && v.studying(r.tech)) {continue;}
                let priority=(ready,main,n,std::cmp::Reverse(power),row.tech);
                if choice.is_none_or(|(score,_)|priority>score) {choice=Some((priority,row));}
            }
        }
        let Some(((_,_,troops,_,tech),row))=choice else {
            self.arsenal.saving=None;
            return;
        };
        let cost=v.tech_cost(tech);
        let desk=self.desk(v,tech,1);
        if let Some(building)=desk && o.pay(cost) {
            self.send(o,Order::Research{building,tech},"line",TECH,tech as u64);
            self.arsenal.booked=Some(tech);
            self.arsenal.saving=None;
            return;
        }
        let future=row.age>v.age;
        let flow=v.eco.state.recent_deliveries;
        let s=v.eco.stockpile();
        if emergency && troops<22 || u64::from(cost.gold.saturating_sub(s.gold))>flow[2]*2+30
            || u64::from(cost.food.saturating_sub(s.food))>flow[0]*2+50 {return;}
        let start=match self.arsenal.saving {
            Some((t,since)) if t==tech => since,
            _=>v.now,
        };
        if v.now>start+125 {
            self.arsenal.saving=None;
            self.arsenal.pause=v.now+48;
            return;
        }
        // While the age advances, leave the barracks at work until
        // approximately thirty seconds from the Imperial unlock.
        let seconds=if future {
            v.b.iter().filter(|b|b.kind()==B::TownCenter &&
                b.state.queued_technologies().any(|t|t==Tech::ImperialAge))
                .flat_map(|b|b.state.production_queue.iter()).map(|q|q.total_ticks.saturating_sub(q.progress_ticks)/10)
                .max().unwrap_or(60)
        } else if desk.is_none() {24} else {0};
        if seconds>45 {return;}
        self.arsenal.saving=Some((tech,start));
        self.arsenal.priority=true;
        self.arsenal.booked=Some(tech);
        let mut reserve=cost;
        reserve.food=cost.food.saturating_sub((flow[0]*seconds/85) as u32);
        reserve.gold=cost.gold.saturating_sub((flow[2]*seconds/100) as u32);
        if emergency && !o.has(cost) {
            reserve.food=reserve.food.min(o.bank.food.saturating_sub(100));
            reserve.gold=reserve.gold.min(o.bank.gold.saturating_sub(40));
        }
        o.save(reserve);
    }
}
