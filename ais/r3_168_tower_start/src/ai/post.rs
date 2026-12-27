use super::*;
use aoe_sdk::{Age,Unit,UnitTask,BuildingKind as B,ResourceKind as R};
pub type Post = vanguard::Camp;

impl Ai {
    fn safe_post(&self,t:TileCoord)->bool {
        !self.known.values().any(|k| matches!(k.kind,B::Castle|B::TownCenter|B::WatchTower|B::GuardTower|B::Keep) && near(k.center(),t,10))
    }

    pub(super) fn outpost(&mut self,turn:&mut Turn,home:TileCoord,workers:&[Unit],busy:&mut BTreeSet<EntityId>){
        let w=turn.world;
        if self.post.is_none(){
            if self.marked.is_some() || w.seconds()>1600 || workers.len()<15 || turn.bank.stone<125
                || !self.due("survey post",turn.now,5*turn.hz)
                || w.civilisation().is_some_and(|c|!c.building_available(B::WatchTower)){return}
            let mut sites=Vec::new();
            for k in self.known.values().filter(|k|near(home,k.center(),190)){
                let c=k.center();
                match k.kind{
                    B::MiningCamp|B::LumberCamp=>sites.push((c,k.owner,0)),
                    B::TownCenter|B::Mill|B::House=>{
                        for r in [R::Gold,R::Wood]{
                            if let Some(n)=w.resources_in(Some(r),around(c,15)).iter()
                                .filter(|n|self.safe_post(toward(n.tile,home,3)))
                                .min_by_key(|n|distance_squared(home,n.tile)){
                                sites.push((n.tile,k.owner,if r==R::Gold{24}else{34}));
                            }
                        }
                    }
                    _=>()
                }
            }
            sites.sort_by_key(|(t,_,bias)|gap(*t,home) as i32+bias);
            for (t,owner,_) in sites.into_iter().take(15){
                let at=toward(t,home,4);
                if !self.safe_post(at){continue}
                let mut hands:Vec<_>=workers.iter().filter(|v|v.state.task!=UnitTask::Building).collect();
                hands.sort_by_key(|v|distance_squared(v.tile(),at));
                let crew=hands.into_iter().take(4).map(Unit::id).collect();
                self.post=Some(Post{at,crew,until:turn.now+420*turn.hz});
                self.marked=Some(owner);
                break
            }
        }
        let Some(p)=self.post.take() else{return};
        let at=p.at;
        let crew:Vec<_>=workers.iter().filter(|v|p.crew.contains(&v.id())).copied().collect();
        if turn.now>p.until||crew.is_empty()||workers.len()<12{return}
        let local:Vec<_>=turn.view.buildings.iter().filter(|b|near(at,b.center(),18)).collect();
        let tower=local.iter().find(|b|matches!(b.kind(),B::WatchTower|B::Keep|B::GuardTower));
        let school=local.iter().find(|b|b.kind()==B::Barracks);
        if school.is_some_and(|b|b.complete()) && let Some(b)=tower.filter(|b|b.complete()){
            let units=crew.iter().map(Unit::id).collect();
            self.send(turn,Order::GarrisonSelection{units,building:b.id()},Ask::Other("post guard"));
            busy.extend(p.crew);
            return
        }
        busy.extend(p.crew.iter().copied());
        self.post=Some(p);
        if !self.due("post orders",turn.now,4*turn.hz){return}
        let builders=crew.iter().filter(|v|v.state.task!=UnitTask::Building).map(Unit::id).collect::<Vec<_>>();
        if builders.is_empty(){return}
        if let Some(b)=local.iter().find(|b|!b.complete()&&matches!(b.kind(),B::Barracks|B::WatchTower)){
            self.send(turn,Order::Construct{builders,building:b.id()},Ask::Other("post finish"));
            return
        }
        let (kind,goal)=if tower.is_none(){(B::WatchTower,at)}else{(B::Barracks,toward(at,home,7))};
        if turn.age!=Age::Dark && crew.iter().any(|v|near(v.tile(),at,12)){
            let cost=turn.building_cost(kind);
            if turn.pay(cost){
                let mut avoid:Vec<_>=self.bad_sites.iter().map(|x|x.0).collect();
                for _ in 0..8{
                    let Some(origin)=w.find_build_site(kind,goal,5,0,&avoid) else{break};
                    if self.safe_post(origin){
                        self.send(turn,Order::Build{builders,kind,origin},Ask::Site(kind,origin));return
                    }
                    avoid.push(origin);
                }
            }
        }
        let to=self.standable(w,at);
        for v in crew{
            if !near(v.tile(),at,5) && (v.idle()||self.due_unit(v.id(),turn.now,22*turn.hz)){
                self.send(turn,Order::Move{unit:v.id(),to},Ask::Goal(to));
            }
        }
    }
}
