//! Evaluate a limited first expedition. The usual siege train is slower
//! to arrive than the first mass promotion of Imperial infantry.
#[derive(Clone,Copy)]
pub struct Column {
    pub soldiers: usize,
    pub weight: f64,
    pub veterans: usize,
    pub promoted: usize,
    pub engines: usize,
    pub upgrading: bool,
}

impl Column {
    /// How many to keep in town, or no expedition. Count only those
    /// actually assembled at the rally, even if a large patrol is out.
    pub fn reserve(&self,distance:i32,foe:f64,keep:bool,weak:bool)->Option<usize> {
        if distance>144 || (keep && self.engines<2) {return None;}
        let early=self.promoted*2>=self.soldiers || self.upgrading && self.veterans*3>=self.soldiers*2;
        let need=if weak {24} else if early {28} else if self.engines>0 {33} else {40};
        let extra=if keep {12} else if distance>96 {6} else {0};
        let stay=(self.soldiers/5).clamp(6,23);
        if self.soldiers<need+extra || self.veterans<16 || self.veterans*2<self.soldiers
            || self.weight<((need+extra) as f64)*0.90
            || self.weight*0.73<foe*1.14+if keep {13.0} else {4.0} {return None;}
        Some(stay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opportunity() {
        let c=Column{soldiers:28,weight:30.,veterans:24,promoted:0,engines:0,upgrading:false};
        assert_eq!(c.reserve(77,8.,false,false),None);
        let c=Column{upgrading:true,..c};
        assert_eq!(c.reserve(77,8.,false,false),Some(6));
        assert_eq!(c.reserve(77,8.,true,false),None);
        assert_eq!(c.reserve(77,21.,false,false),None);
        assert_eq!(c.reserve(130,0.,false,false),None);
        assert_eq!(c.reserve(40,0.,false,true),Some(6));
    }
    #[test]
    fn militia_stay() {
        let c=Column{soldiers:50,weight:52.,veterans:9,promoted:3,engines:2,upgrading:true};
        assert_eq!(c.reserve(43,0.,false,false),None);
        let c=Column{veterans:35,..c};
        assert_eq!(c.reserve(43,17.,true,false),Some(10));
    }
}
