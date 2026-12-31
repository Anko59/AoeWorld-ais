//! Cash flow while growing the army. One stream of food keeps the
//! town queues moving even when the next rank costs a whole harvest.
#[derive(Clone, Copy, Default, Debug)]
pub struct Flow {
    pub workers: usize,
    pub idle: usize,
    pub towns: usize,
    pub troops: usize,
    pub farmers: usize,
    pub food: u32,
    pub logs: u32,
    pub grain: u32,
    pub timber: u32,
    pub ore: u32,
    pub pressure: bool,
}

impl Flow {
    /// Seconds between protected hires. Leave enough income to pay
    /// for the next investment even in a two-town realm.
    pub fn cadence(self, price: u32) -> Option<u64> {
        let n=self.workers;
        if self.towns<2 || n<31 || n>=385 || self.pressure || self.idle*9>n ||
            self.farmers*4+10<n || self.grain<195 ||
            (n>=95 && self.troops*5<n && self.food<400) {return None;}
        let fraction=if self.troops*5<n && n>=55 {18}
            else if n<120 {35} else if n<200 {28} else {18};
        let rate=(self.grain*fraction/100).max(1);
        Some(u64::from((price*60).div_ceil(rate).clamp(5,32)))
    }

    /// Avoid serialising age, ranks and hauling when each of them
    /// would consume several minutes of receipts on its own.
    pub fn imperial(self, seconds:u64, liquid:bool)->bool {
        if self.pressure && !liquid {return false;}
        if liquid || seconds>=2370 {return true;}
        let n=self.workers;
        let line = self.troops >= if n>=95 {21} else {16};
        let earning = self.grain>=410 && self.ore>=180 || self.food>=770 && self.ore>=125;
        line && (earning && (n>=77 || seconds>=2020) || n>=105)
    }

    pub fn rank(self, blades:usize, elite:bool, f:u32,g:u32, gold:u32)->bool {
        let ready=self.food>=f && gold>=g;
        if self.pressure && !ready {return false;}
        let cost=f+g;
        let minimum=if elite { (cost/86).clamp(44,150) } else { (cost/115).clamp(14,32) };
        if blades<minimum as usize && !(ready && blades>=12 && !elite) {return false;}
        let food=self.grain.saturating_sub((self.troops as u32).min(self.grain/3));
        let delay=if elite {95} else if blades>=45 {175} else if self.workers<128 {105} else {146};
        f.saturating_sub(self.food)*60 <= food*delay && g.saturating_sub(gold)*60 <= self.ore*delay
    }

    /// Grow food on the frontier when new workers have few local
    /// jobs. Restrict foundation starts to spare lumber after reseeds.
    pub fn rows(self, price:u32, fields:usize, open:usize)->usize {
        if self.workers<72 || self.logs<price || open>=self.workers/16+2 ||
            (self.food>1550 && self.grain>self.workers as u32*7) {return 0;}
        let mut target=if self.food<350 {51} else {44};
        if self.idle*8>=self.workers || self.logs>=800 {target+=6;}
        let short=(self.workers*target/100).saturating_sub(fields);
        let allowance=if self.logs>1100 {5} else if self.logs>530 || self.timber>=1450 {3}
            else if self.logs>=215 && self.timber>=380 {2} else {1};
        let reserve=if fields*3<self.workers || self.logs>=450 || self.food<130 {0}
            else if self.pressure {140} else {72};
        let funds=self.logs.saturating_sub(reserve)/price.max(1);
        short.min(allowance).min(funds as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mongols()->Flow {
        Flow{workers:97,towns:5,farmers:34,troops:37,grain:638,timber:545,ore:325,
            food:1529,logs:85,..Default::default()}
    }
    #[test]
    fn growth_during_research() {
        let m=mongols();
        assert_eq!(m.cadence(50),Some(14));
        assert!(m.rank(32,false,2400,1200,1363));
        assert!(!m.rank(32,true,7800,4200,1363));
        assert!(!Flow{food:0,..m}.rank(32,false,2400,1200,1363));
        assert!(Flow{idle:20,..m}.cadence(50).is_none());
        assert!(Flow{pressure:true,..m}.cadence(50).is_none());
    }
    #[test]
    fn empire_with_support() {
        assert!(mongols().imperial(1940,false));
        let weak=Flow{workers:72,food:55,grain:305,ore:120,troops:14,..mongols()};
        assert!(!weak.imperial(1940,false));
        assert!(weak.imperial(1940,true));
        assert!(weak.imperial(2380,false));
    }
    #[test]
    fn plots_fit_budget() {
        let m=Flow{workers:705,logs:2578,timber:5015,food:158,grain:3903,..mongols()};
        assert_eq!(m.rows(60,196,0),5);
        assert_eq!(m.rows(60,410,0),0);
        for logs in 0..2000 {
            let f=Flow{logs,..m};
            assert!(f.rows(60,196,1)*60<=logs as usize);
        }
    }
}
