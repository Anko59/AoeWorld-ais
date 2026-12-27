//! Size the work force from the cost of the queues we want to run.
//! The last minute's deliveries include time spent walking, not just gather speed.
use super::{Ai,Turn,around,near,land::approach};
use aoe_sdk::{Building,BuildingKind as B,Economy,Age,TileCoord,Unit,ResourceKind as R,distance_squared};

#[derive(Clone,Copy,Debug)]
pub(super) struct Budget {
    pub wood:f64,
    pub gold:f64,
    pub fields:usize,
    pub towns:usize,
    pub guard:usize,
}

impl Ai {
    pub(super) fn budget(&mut self, turn:&Turn<'_>, eco:&Economy, workers:&[Unit], sites:&[Building], army:usize, danger:bool) {
        let n=workers.len().max(1);
        let s=eco.stockpile();
        let town=sites.iter().filter(|b| b.kind()==B::TownCenter).count();
        let idle=workers.iter().filter(|u|u.idle()).count();
        let active=n-idle;
        let towns=if danger || idle*5>n {town.max(2)} else {
            // Spend the initial 200 stone on two new towns in quick succession.
            match active {
                0..=32=>2,33..=49=>3,50..=71=>4,72..=90=>5,
                _=>(6+(active-91)/33).min(12)
            }
        };
        let (riders,archers,blades)=self.foes_seen();
        let pressure=self.war.alarm_now(turn.now,turn.hz);
        let guard=if danger {((pressure*1.25) as usize + 8).max(n/2)}
            else if n<62 {n/4} else if n<106 {n/3} else {(n/2).min(145)};
        let flow=eco.state.recent_deliveries;
        for (i,k) in [R::Food,R::Wood,R::Gold].into_iter().enumerate(){
            let hands=workers.iter().filter(|v| v.state.gathering==Some(k) || (i==0 && v.state.task==aoe_sdk::UnitTask::Farming)).count();
            let rate=if hands>=4 { (flow[i] as f64 / hands as f64).clamp(10.,28.) } else {18.};
            self.yields[i]=if self.yields[i]==0. {rate} else {self.yields[i]*0.8 + rate*0.2};
        }
        // Three minutes of costs. New villagers come every 25s. Include wood
        // for their fields and housing, the next town, and replacements.
        let growth=if n>=510 {0.} else {(town as f64 * 2.4).min(n as f64*0.155)};
        let troops=n as f64 * if danger || army<guard {0.22} else if n<84 {0.085} else {0.166};
        let bolt_share=if riders>blades+archers {0.05} else {0.145};
        let pike=(riders as f64/(blades+archers+riders+10) as f64).min(0.52);
        let age=eco.age()==Age::Castle && n>=55;
        let tc=turn.building_cost(B::TownCenter);
        let mut cost=[
            growth*50. + army as f64 + troops*(50.-pike*15.-50.*bolt_share),
            growth*34. + n as f64*1.9 + troops*(10.+25.*pike+75.*bolt_share),
            troops*(20.-pike*20.+55.*bolt_share)
        ];
        if age {cost[0]+=245.;cost[2]+=215.;}
        if town<towns {cost[1]+=f64::from(tc.wood)*0.45;}
        let stock=[s.food,s.wood,s.gold];
        let mut want=[0.;3];
        for i in 0..3 {
            let buffer=match i {0=>160.+army as f64*0.65,1=>240.,_=>150.};
            let net=cost[i]+(buffer-f64::from(stock[i]))/2.5;
            want[i]=net.clamp(cost[i]*0.28,cost[i]*1.45)/self.yields[i];
        }
        let sum=want.iter().sum::<f64>().max(1.);
        let wood=(want[1]/sum).clamp(0.18,if s.food<130 {0.32}else{0.42});
        let gold=(want[2]/sum).clamp(0.08,0.31).min(0.60-wood);
        let fields=((n as f64 + 2.1*growth)*(0.98-wood-gold)).round() as usize;
        self.course=Some(Budget{wood,gold,fields,towns,guard});
    }

    /// Score resource sites near every town, using distance from the closest
    /// existing town. Prefer an unworked gold deposit on a timber line.
    pub(super) fn frontier(&self,turn:&Turn<'_>,home:TileCoord,sites:&[Building],hands:&[Unit])->TileCoord{
        let towns:Vec<_>=sites.iter().filter(|b|b.kind()==B::TownCenter).map(Building::center).collect();
        let forts:Vec<_>=self.known.values().filter(|b|matches!(b.kind,B::TownCenter|B::Castle|B::WatchTower|B::Barracks)).map(|k|k.center()).collect();
        let mut scores=Vec::new();
        for c in towns.iter().take(10){
            let mut cells=std::collections::BTreeMap::new();
            for node in turn.world.resources_in(None,around(*c,42)){
                let p=node.tile;
                if !matches!(node.kind,R::Wood|R::Gold) || self.bad_nodes.contains_key(&node.id){continue;}
                let cell=cells.entry((p.x/10,p.y/10)).or_insert((0u32,0u32,p));
                if node.kind==R::Wood {cell.0+=u32::from(node.remaining);}
                else {cell.1+=u32::from(node.remaining);cell.2=p;}
            }
            for (wood,gold,p) in cells.into_values(){
                let dist=towns.iter().map(|t|distance_squared(*t,p)).min().unwrap_or(0);
                if dist<17*17 || dist>43*43 || self.is_deadly(p) || forts.iter().any(|f|near(*f,p,30)){continue;}
                let ore=gold.min(4000) as i64/65;
                let timber=wood.min(4500) as i64/62;
                let travel=(dist as f64).sqrt() as i64 + (super::gap(home,p)/4.) as i64;
                scores.push((travel-ore-timber,p));
            }
        }
        scores.sort_unstable();
        scores.dedup();
        for (_,p) in scores.into_iter().take(6){
            if let Some(v)=hands.iter().min_by_key(|v| distance_squared(v.tile(),p))
                && approach(turn,v.tile(),p) {return super::toward(p,v.tile(),4);}
        }
        self.homestead(turn,home,sites)
    }
}
