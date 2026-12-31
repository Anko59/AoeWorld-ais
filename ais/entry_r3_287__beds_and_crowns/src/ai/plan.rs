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
        // With 95 to 119 Villagers at minute 38 five towns led to 200 at 52, six to 277, seven to 326.
        0..=21 => 2,
        22..=33 => 3,
        34..=48 => 4,
        49..=68 => 5,
        69..=91 => 6,
        _ => 7+(n-92)/26,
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
        assert_eq!(settlements(49),5);
        assert_eq!(settlements(68),5);
        assert_eq!(settlements(92),7);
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
