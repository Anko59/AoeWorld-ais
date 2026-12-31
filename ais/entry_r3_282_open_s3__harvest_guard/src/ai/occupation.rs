//! The ring is measured from the nearest occupied tile of the
//! building, including its corners, not from its centre.
pub fn in_ring(x:i32, y:i32, w:i32, h:i32) -> bool {
    if w<1 || h<1 {return false;}
    let dx=x-x.clamp(0,w-1);
    let dy=y-y.clamp(0,h-1);
    dx*dx+dy*dy<=100
}

#[derive(Default, Debug)]
pub struct Action {
    pub anchor:usize,
    pub chase:usize,
    pub hammer:usize,
}

pub fn divide(hp:u32, troops:usize, defenders:usize, retake:bool)->Action {
    if hp>55 || troops==0 || (hp>50 && troops<6) {return Action::default();}
    let weak=hp<=25;
    let limit=if retake {24} else if weak {18} else {14};
    let size=troops.min(limit);
    // Keep somebody on the point while the others go after the last
    // defender. A manager can be hidden even in a quiet town.
    let anchor=if weak {size.min(if defenders==0 {4} else {2})} else {0};
    let aside=if weak {anchor} else {size.min(if defenders>2 {3} else if defenders>0 {4} else {6})};
    let chase=(size-aside).min(defenders.saturating_mul(4)).min(12);
    let hammer=if weak {0} else {(size-chase).min(9)};
    Action{anchor,chase,hammer}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edges() {
        assert!(in_ring(-10,1,4,4));
        assert!(in_ring(9,11,4,4));
        assert!(!in_ring(10,11,4,4));
        assert!(!in_ring(-11,0,4,4));
    }
    #[test]
    fn always_leave_someone() {
        for hp in 0..=50 {
            for n in 1..60 {
                for e in 0..18 {
                    let a=divide(hp,n,e,true);
                    assert!(a.hammer+a.anchor>=1);
                    assert!(a.hammer+a.anchor+a.chase<=n);
                    if hp<=25 {assert_eq!(a.hammer,0);}
                }
            }
        }
        assert_eq!(divide(24,16,2,false).chase,8);
        assert_eq!(divide(40,8,1,false).hammer,4);
    }
}
