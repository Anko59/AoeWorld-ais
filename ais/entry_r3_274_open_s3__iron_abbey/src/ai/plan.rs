//! Small calculations shared by the spending and field decisions.
//! This module can also run its tests without a live World.

/// The bolt reaches the point where it was aimed and continues one tile.
/// All inputs in tiles or tiles per game second.
pub struct Shot {
    x: f32,
    y: f32,
    beyond: f32,
    seconds: f32,
}

impl Shot {
    pub fn aim(x: f32, y: f32) -> Self {
        let d = (x*x + y*y).sqrt().max(0.01);
        Self { x: x/d, y: y/d, beyond: d+1.12, seconds: 0.32+d/6. }
    }

    /// Approximate the 0.6 tile strip, allowing for uncertain movement.
    pub fn hit(&self, x: f32, y: f32, vx: f32, vy: f32) -> f32 {
        let dx = x + self.seconds*vx;
        let dy = y + self.seconds*vy;
        let along = dx*self.x + dy*self.y;
        if along < 0. || along > self.beyond {return 0.;}
        let error = (dx*self.y - dy*self.x).abs();
        if vx.abs()+vy.abs()>0.16 {
            (0.66 - error*0.85).max(0.)
        } else if error <= 0.29 {1.} else if error < 0.42 {0.19} else {0.}
    }
}

pub fn secondary_guard(total: usize, danger: f64, court_under_attack: bool) -> usize {
    let ceiling = if court_under_attack {total/4} else {total/2};
    ceiling.min((danger*1.6) as usize+4)
}

pub fn settlements(n: usize) -> usize {
    match n {
        0..=22 => 2,
        23..=35 => 3,
        36..=52 => 4,
        53..=79 => 5,
        _ => 6+(n-80)/30,
    }
}

/// Limit early savings by how much the mines can realistically supply.
pub fn escrow(goal: u32, income: u64, schools: usize, men: usize, ready: bool) -> u32 {
    let ceiling = if ready && men>=11 {goal}
        else if schools>=2 && men>=11 {goal*3/4} else {goal/2};
    ceiling.min(income.saturating_mul(3).saturating_add(75).min(u64::from(goal)) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bolt_crosses_the_target_and_stops() {
        let s=Shot::aim(6.,0.);
        for x in [0.1,2.,5.,6.,6.95] {
            assert_eq!(s.hit(x,0.27,0.,0.),1.);
        }
        for (x,y) in [(-0.2,0.),(7.5,0.),(5.,-0.44)] {
            assert_eq!(s.hit(x,y,0.,0.),0.);
        }
    }

    #[test]
    fn diagonal_bolt() {
        for x in [-3.,3.] {
            for y in [-4.,4.] {
                let s=Shot::aim(x,y);
                assert_eq!(s.hit(x*0.5,y*0.5,0.,0.),1.);
                assert_eq!(s.hit(x,-y,0.,0.),0.);
            }
        }
    }

    #[test]
    fn moving_target_leads_and_trails() {
        let s=Shot::aim(6.,0.);
        assert!(s.hit(4.,1.32,0.,-1.)>0.6);
        assert!(s.hit(4.,1.32,0.,1.)<0.01);
        assert_eq!(s.hit(4.,0.,0.,1.),0.);
        assert!(Shot::aim(0.,0.).hit(0.,0.,0.,0.).is_finite());
    }

    #[test]
    fn keep_a_reserve_at_the_main_attack() {
        for total in 0..2000 {
            assert!(secondary_guard(total,800.,true)*4<=total);
            assert!(secondary_guard(total,800.,false)*2<=total);
        }
        assert_eq!(secondary_guard(200,2.,false),7);
    }

    #[test]
    fn settlement_thresholds() {
        for n in 1..5000 {
            assert!(settlements(n)>=settlements(n-1));
            assert!(settlements(n)<=settlements(n-1)+1);
        }
        assert_eq!(settlements(53),5);
        assert_eq!(settlements(79),5);
        assert_eq!(settlements(80),6);
    }

    #[test]
    fn retain_gold_for_early_infantry() {
        assert_eq!(escrow(800,85,1,10,false),330);
        assert_eq!(escrow(800,450,1,10,false),400);
        assert_eq!(escrow(800,400,2,12,false),600);
        assert_eq!(escrow(800,400,2,12,true),800);
        assert_eq!(escrow(535,400,2,12,true),535);
    }
}

/// Cashing in excess food is useful when it will unlock another resource.
/// Keep enough for both the planned upgrade and some ordinary production.
pub fn food_floor(held:u32, n:usize, urgent:bool, fighting:bool)->u32 {
    let ordinary=if fighting {600} else if urgent {300} else if n<36 {350} else {530};
    ordinary.max(held+if held>0 {60} else {0})
}

/// Approximate worker seconds saved by moving a drop-off closer to a
/// resource. Ignore the first tile at the gate and bound the forecast
/// by the amount that several workers could gather over five minutes.
pub fn trip_gain(before:i32, after:i32, remaining:u16, gold:bool)->i32 {
    let offered=if gold {520} else {i32::from(remaining).min(260)};
    let time=|walk:i32| 25+2*walk.clamp(0,23);
    let useful=offered.min((if gold {5} else {3})*3000/time(after));
    useful*(time(before)-time(after)).max(0)/10
}

/// Approximate damage dealt over a unit's lifetime per weighted cost.
/// Include an allowance for time and population per recruit. Exclude
/// very expensive heroes and one-use explosive units.
pub fn value(power:u64, food:u32, wood:u32, gold:u32, metal:u32, timber:u32)->u64 {
    if !(20..=320).contains(&(food+wood+gold)) || power>15000 {return 0;}
    power*100_000 / u64::from(100*(food+32)+metal*gold+timber*wood)
}

#[cfg(test)]
mod economy {
    use super::*;
    #[test]
    fn market_respects_sword_budget() {
        for attack in [false,true] {
            for short in [false,true] {
                let floor=food_floor(650,86,short,attack);
                assert!(floor>=650 && floor<800);
                for stock in (200u32..=700).step_by(10) {
                    assert_eq!(stock.saturating_sub(floor)/100,0);
                }
            }
        }
        assert!(food_floor(0,86,true,false)<400);
    }
    #[test]
    fn remote_and_exhausted_deposits() {
        assert!(trip_gain(16,3,100,false)>trip_gain(8,3,100,false));
        assert_eq!(trip_gain(2,3,100,false),0);
        assert!(trip_gain(8,2,100,false)>trip_gain(8,2,10,false));
        assert_eq!(trip_gain(8,2,10,true),trip_gain(8,2,500,true));
    }
    #[test]
    fn choice_tracks_supply_and_ignores_outliers() {
        let evaluate=|power,f,g|value(power,f,0,g,135,125);
        assert!(evaluate(980,50,20)>evaluate(1111,60,75));
        assert!(evaluate(3000,100,70)>evaluate(1600,60,75));
        assert!(evaluate(750,60,20)>value(750,60,0,20,190,120));
        assert_eq!(evaluate(250000,80,20),0);
        assert_eq!(evaluate(6500,500,500),0);
    }
}

/// Bids are in preference order. Give contested targets to their best
/// bidders, then look for a short exchange that puts a free Monk to use.
/// Return indices in the original order so a binding order limit still
/// sends the most important instructions first.
pub fn pair<T:Ord+Copy>(bids:&[(T,T)])->Vec<usize> {
    use std::collections::BTreeMap;
    let mut by_source=BTreeMap::new();
    let mut by_target=BTreeMap::new();
    let mut spare=BTreeMap::<T,Vec<usize>>::new();
    for (i,&(s,t)) in bids.iter().enumerate() {
        if by_source.contains_key(&s) || by_target.contains_key(&t) {
            spare.entry(s).or_default().push(i);
        } else {
            by_source.insert(s,i);
            by_target.insert(t,s);
        }
    }
    for (i,&(s,t)) in bids.iter().enumerate() {
        if by_source.contains_key(&s) {continue;}
        let Some(&other)=by_target.get(&t) else {continue;};
        let Some(options)=spare.get(&other) else {continue;};
        if let Some(&swap)=options.iter().find(|&&j|!by_target.contains_key(&bids[j].1)) {
            by_source.insert(s,i);
            by_source.insert(other,swap);
            by_target.insert(t,s);
            by_target.insert(bids[swap].1,other);
        }
    }
    let mut answer:Vec<_>=by_source.into_values().collect();
    answer.sort_unstable();
    answer
}

#[cfg(test)]
mod pairing {
    use super::*;
    #[test]
    fn reach_overlaps_at_the_most_valuable_target() {
        assert_eq!(pair(&[(1,10),(2,10),(1,11)]),[1,2]);
        assert_eq!(pair(&[(2,10),(1,11),(1,10),(2,11)]),[0,1]);
    }
    #[test]
    fn no_double_booking() {
        for mask in 0..512 {
            let bids:Vec<_>=(0..9).filter(|i|mask&(1<<i)!=0).map(|i|(i%3,i/3)).collect();
            let result=pair(&bids);
            for &a in &result {
                for &b in &result {
                    if a!=b {
                        assert_ne!(bids[a].0,bids[b].0);
                        assert_ne!(bids[a].1,bids[b].1);
                    }
                }
            }
            for &(s,t) in &bids {
                assert!(result.iter().any(|&i|bids[i].0==s || bids[i].1==t));
            }
        }
    }
}
