//! Pick production lines by projecting the roster with the local tech tree.
//! Unit codes for the various native replacements need not be known.
use super::{View, plan};
use aoe_sdk::{Age, BuildingKind as B, Stockpile, Tech, UnitKind as U};

#[derive(Default)]
pub struct Roster {
    pub foot: Option<U>,
    pub horse: Option<U>,
    pub heavy: bool,
    pub mixed: bool,
    pub ranks: Vec<(U,Tech)>,
}

impl Roster {
    pub fn project(v:&View<'_>)->Self {
        let Some(c)=v.w.civilisation() else {return Self::default()};
        let full:Vec<_>=c.technologies().iter().map(|r|r.tech).collect();
        let best=|b| {
            c.training_options(b,Age::Imperial,&full).into_iter().filter_map(|k| {
                let p=c.unit_profile(k)?;
                if !p.armed || p.naval || p.siege || p.range>2 || p.line==U::Spearman {return None;}
                let price=c.unit_cost(k,&full);
                if b==B::Stable && (price.gold==0 || p.strength<690) {return None;}
                let score=plan::value(p.strength,price.food,price.wood,price.gold,135,125);
                (score>0).then_some((score,p.strength,p.line))
            }).max()
        };
        let foot=best(B::Barracks);
        let horse=best(B::Stable);
        let heavy=horse.is_some_and(|(score,_,_)|
            foot.is_none_or(|(s,p,_)|p<600 && score*10>=s*9 || score*10>s*15 && p<810));
        let mixed=horse.is_some_and(|(_,p,_)|p>=2800);
        let ranks=c.technologies().iter().filter(|row|row.civilisation_specific &&
            matches!(row.building,B::Barracks|B::Stable|B::Castle) && !row.unlocks.is_empty())
            .filter_map(|row| {
                let line=row.unlocks.iter().filter_map(|&k|c.unit_profile(k))
                    .filter(|p|p.armed && !p.siege && p.range<=2 && !p.naval)
                    .max_by_key(|p|p.strength)?.line;
                Some((line,row.tech))
            }).collect();
        Self {foot:foot.map(|f|f.2),horse:horse.map(|h|h.2),heavy,mixed,ranks}
    }

    /// The best currently trainable melee unit at each kind of school.
    /// Favour a slightly weaker immediate choice if the same recruits
    /// improve again with a line upgrade.
    pub fn recruits(&self,v:&View<'_>,b:B,bank:Stockpile)->Vec<U> {
        let Some(c)=v.w.civilisation() else {
            return v.options(b).into_iter().filter(|k|match b {
                B::Barracks=>aoe_sdk::rules::unit_profile(*k).line==U::Militia,
                B::Stable=>aoe_sdk::rules::unit_profile(*k).line==U::Knight,
                _=>false
            }).collect();
        };
        let mut choices=Vec::new();
        let gold=if bank.gold<110 {210} else if bank.gold<415 {145} else {104};
        let wood=if bank.wood<145 {270} else if bank.wood<390 {145} else {100};
        for k in v.options(b) {
            let Some(p)=c.unit_profile(k) else {continue;};
            if p.line==U::Spearman || !p.armed || p.siege || p.naval || p.range>2 {continue;}
            let cost=v.unit_cost(k);
            if b==B::Stable && (cost.gold==0 || p.strength<550) {continue;}
            let mut value=plan::value(p.strength,cost.food,cost.wood,cost.gold,gold,wood);
            if value==0 || b==B::Castle && (!c.is_castle_unit(k) || p.strength<650 || value<5600) {continue;}
            if Some(p.line)==self.foot || Some(p.line)==self.horse {value=value*5/4;}
            choices.push((std::cmp::Reverse(value),k));
        }
        choices.sort_unstable();
        choices.into_iter().map(|x|x.1).collect()
    }
}
