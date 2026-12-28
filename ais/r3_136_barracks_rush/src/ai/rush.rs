//! Two Barracks send a pair, then a stream. The starting gold is five Militia.
//! Do not pay Loom from that gold. An occupied TC kills our first pair in
//! seconds, so work around it, from one resource camp to the next.
use super::{Ai, Ask, Turn, Known, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, Tech, TileCoord as Tile,
    Unit, UnitKind as U, World, distance_squared, rules,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Rush {
    pub mark: Option<u64>,
    sent: bool,
    done: bool,
    probe: Option<(Tile, u64)>,
    sweep: usize,
    line: Option<Tile>,
    skip: BTreeMap<EntityId, u64>,
    job: Option<(EntityId, u64)>,
    flank: usize,
    next_flank: u64,
    last: u64,
    contact: u64,
    retreats: BTreeMap<EntityId, (Tile, u64)>,
    steps: BTreeMap<EntityId, (Tile, u64)>,
    path: usize,
    approach: usize,
    visited: BTreeMap<EntityId, u64>,
}

impl Ai {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn enlist(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building],
                         count: usize, soldiers: usize, alarm: usize, feudal: bool, castle: bool) {
        let dark = eco.age() == Age::Dark;
        let world = turn.world;
        let queued = buildings.iter().filter(|b| b.kind()==B::Barracks)
            .map(|b| b.state.queued_units().count()).sum::<usize>();
        let ready = soldiers + queued;
        let raised = ready + self.lost[1] as usize;
        let upgrade = Tech::ManAtArms;
        let want_upgrade = !dark && soldiers >= 2 && !eco.has_researched(upgrade)
            && !self.lacks(turn,upgrade) && !self.bad_techs.contains_key(&(upgrade as u8))
            && !buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == upgrade));
        if want_upgrade && let Some(place) = buildings.iter().find(|b| b.kind()==B::Barracks && b.complete() && b.idle()) {
            let cost = turn.tech_cost(upgrade);
            if turn.pay(cost) {
                self.send(turn, Order::Research {building: place.id(), tech:upgrade},Ask::Study(upgrade));
                return;
            }
            if turn.bank.gold >= cost.gold && count >= 13 {
                turn.save(cost);
                return;
            }
        }
        let goal = if castle { 26 }
            else if feudal { 8 }
            else if dark { (2 + count.saturating_sub(5)/2).min(6) }
            else { 10 };
        let crisis = alarm > ready;
        let target = goal.max(alarm);
        if ready>=target || eco.state.food_upkeep_shortage { return; }
        let options = world.civilisation().map_or_else(
            || rules::training_options(B::Barracks,eco.age(),&turn.research),
            |c| c.training_options(B::Barracks,eco.age(),&turn.research));
        let sword = options.iter().find(|k| rules::unit_profile(**k).line==U::Militia)
            .or_else(|| options.iter().find(|k| rules::unit_profile(**k).armed)).copied();
        let spear = options.iter().find(|k| rules::unit_profile(**k).line==U::Spearman).copied();
        let Some(kind) = sword.filter(|k| turn.unit_cost(*k).gold<=turn.bank.gold).or(spear) else {return};
        let cost = turn.unit_cost(kind);
        let first = raised < 2;
        let pressing = self.rush.contact > 0 && turn.now <= self.rush.contact + 60*turn.hz;
        // A minimum working crew must be able to replace losses. Limit the
        // reinforcement drain on the food being put away for the next age.
        let cooldown = if dark { 83 } else { 65 };
        if !first && !crisis && !feudal && !castle {
            if count < 7 || (turn.bank.food < 235 && turn.now < self.rush.last + cooldown*turn.hz) {return;}
            if (dark && count>=16 || !dark && count>=25) && !(pressing && ready<4) {return;}
            if raised>=goal+3 && (!pressing || ready>=4) {return;}
        }
        if first && count>=5 && turn.bank.food < cost.food*2 {
            // Reserve enough for the next swordsman even while his school is being built.
            if !buildings.iter().any(|b| b.kind()==B::Barracks && b.complete() && b.idle()) {
                turn.save(cost);
                return;
            }
        }
        let mut yards: Vec<_> = buildings.iter().filter(|b| b.kind()==B::Barracks && b.complete() && b.idle()).collect();
        // Alternate the two yards when they have more capacity than the harvest.
        yards.sort_by_key(|b| b.id());
        if raised % 2 == 0 { yards.reverse(); }
        for b in yards.into_iter().take(target-ready) {
            if !turn.pay(cost) { break; }
            self.send(turn,Order::Train{building:b.id(),kind},Ask::Other("rush"));
            self.rush.last = turn.now;
        }
    }

    /// Probe the adjacent seats before exploring the middle. Estimate the
    /// angular separation from diplomacy, then correct with actual sightings.
    fn bearing(&self, world: &World, home: Tile, n: usize) -> Tile {
        let seats = (self.pact.seats.len()+1).max(2);
        let (w,h) = world.map_size();
        let (cx,cy) = (w as f64/2.,h as f64/2.);
        let (x,y) = (home.x as f64-cx,home.y as f64-cy);
        let angle = std::f64::consts::TAU / seats as f64
            * [1.,-1.,2.,-2.,3.,-3.][n%6];
        let (s,c) = angle.sin_cos();
        // One displaced start should not pull the entire search into the
        // map centre. Keep the direction and correct the radius.
        let scale = if seats <= 8 {
            let expected = 0.334 * f64::from(w.min(h));
            (expected / x.hypot(y).max(1.)).clamp(0.74, 1.75)
        } else { 1.0 };
        let (x,y) = (x*scale,y*scale);
        let aim = Tile::new(((cx+x*c-y*s) as i32).clamp(6,w-7), ((cy+y*c+x*s) as i32).clamp(6,h-7));
        if near(aim,home,30) {
            let a = n as f64 * 2.4 + (cy-home.y as f64).atan2(cx-home.x as f64);
            Tile::new((home.x+(a.cos()*64.) as i32).clamp(6,w-7),(home.y+(a.sin()*64.) as i32).clamp(6,h-7))
        } else {aim}
    }

    fn trace_neighbour(&mut self, turn: &mut Turn<'_>, home: Tile, spy: Unit) {
        let w = turn.world;
        if w.seconds() < 45 {
            self.scout(turn, home, spy);
            return;
        }
        let at = spy.tile();
        if self.rush.probe.is_some_and(|(p,t)| turn.now<t && !near(p,at,2)
            && !spy.idle() && !self.bad_goals.contains_key(&p))
            || !self.due("trace", turn.now, 2 * turn.hz) {
            return;
        }
        if self.rush.sweep >= 4 && !self.war.no_auto && spy.state.can_auto_scout {
            if !spy.state.auto_scout && self.due("auto again", turn.now, 20 * turn.hz) {
                let order = Order::AutoScout { unit: spy.id(), enabled: true };
                self.send(turn, order, Ask::Other("autoscout"));
            }
            return;
        }
        if spy.state.auto_scout {
            self.send(turn, Order::AutoScout{unit:spy.id(),enabled:false}, Ask::Other("scout off"));
        }
        let aim = self.bearing(w, home, self.rush.sweep);
        if self.rush.line.is_none() {
            eprintln!("{}s scout {:?} from {home:?} to {aim:?}, {} rivals",w.seconds(),w.map_size(),self.pact.seats.len());
            self.rush.line = Some(aim);
        }
        let to = if self.rush.sweep >= 4 {
            self.unseen(turn,at).unwrap_or(aim)
        } else {
            // Search a small area around each prediction. Actual town locations
            // can be several tiles away from the nominal seat.
            let (dx,dy) = [(0,0),(9,6),(-6,10),(-11,-5),(7,-11)][self.rush.path];
            self.rush.path += 1;
            if self.rush.path == 5 {
                self.rush.sweep += 1;
                self.rush.path = 0;
            }
            self.standable(w, Tile::new(aim.x+dx,aim.y+dy))
        };
        if self.bad_goals.contains_key(&to) || near(at,to,1) {
            self.rush.probe = None;
            self.timers.insert("trace", turn.now + 8 * turn.hz);
            return;
        }
        self.rush.probe=Some((to,turn.now+140*turn.hz));
        self.send(turn, Order::Move{unit:spy.id(),to}, Ask::Goal(to));
    }

    /// Attack until the Castle army takes over. The scout searches independently
    /// while every new swordsman heads for the same worker line.
    pub(super) fn ambush(&mut self,turn:&mut Turn<'_>,home:Tile,spy:Option<Unit>,men:&[Unit],enemies:&[Unit])->bool {
        if self.rush.done {return false;}
        let world=turn.world;
        let now=turn.now;
        let hz=turn.hz;
        let sec=world.seconds();
        let castle=world.economy().is_some_and(|e| e.age()>=Age::Castle);
        let mut force = men.to_vec();
        let siege = castle && self.bring_rams(turn,home,&mut force,enemies);
        let stop = castle && (men.len() >= 16 || self.known.is_empty() || self.breach.begun);
        if (!siege && (stop || sec >= 1980 || men.len()>38)) || sec >= 2520 || men.len()>62 {
            self.rush.done = true;
            self.rush.mark = None;
            self.war.sent.clear();
            return false;
        }
        let men = force.as_slice();
        let town = self.known.values().any(|k| k.kind==B::TownCenter);
        if !town && let Some(spy) = spy { self.trace_neighbour(turn,home,spy); }
        let raiders: Vec<_>=enemies.iter().copied().filter(|u| super::dangerous(world,u) && near(u.tile(),home,23)).collect();
        if raiders.len() >= 2 || (!raiders.is_empty() && !self.worker_losses.is_empty()) {
            let at=raiders[0].tile();
            self.war.alarm=Some((raiders.len() as f64,at,now));
            let engaged=self.fight(turn,men,&raiders,12);
            let spare:Vec<_>=men.iter().copied().filter(|m| !engaged.contains(&m.id())).collect();
            self.march(turn,&spare,at,2,false);
            return true;
        }
        if !self.rush.sent && men.len()>=2 {
            eprintln!("{sec}s first {} march",men.len());
            self.rush.sent=true;
        }
        let mut band = if self.rush.sent { men.to_vec() } else { Vec::new() };
        if town && let Some(spy) = spy { band.push(spy); }
        if band.is_empty() { return true; }
        let best=self.known.iter().filter(|(id,k)| !self.bad_target(**id) && !self.rush.skip.get(id).is_some_and(|t| *t>now)
            && !matches!(k.kind,B::Dock|B::FishTrap))
            .min_by_key(|(id,k)| (Some(k.owner)!=self.rush.mark,k.kind!=B::TownCenter,distance_squared(home,k.center()),**id))
            .map(|(id,k)|(*id,*k));
        let Some((id,k))=best else {
            let mut to=self.rush.line.unwrap_or_else(||self.bearing(world,home,0));
            if band.iter().any(|m|near(m.tile(),to,4)) || self.bad_goals.contains_key(&to) {
                let aim = self.bearing(world,home,self.rush.approach / 5);
                let angle = self.rush.approach as f64 * 2.4;
                to = radial(aim,angle,14.);
                self.rush.approach += 1;
                self.rush.line=Some(to);
            }
            let goal = self.standable(world,to);
            if self.bad_goals.contains_key(&goal) || self.rush.approach >= 20 {
                if self.due("bank",now,12*hz) {
                    let at = band[0].tile();
                    if let Some(edge) = world.land_frontier(at,goal) {
                        let edge = self.standable(world,edge);
                        self.march(turn,&band,edge,2,false);
                    }
                }
            } else {
                self.march(turn,&band,goal,2,false);
            }
            return true;
        };
        if self.rush.mark!=Some(k.owner) {
            self.rush.mark=Some(k.owner);
            self.rush.job=None;
            self.rush.flank=0;
            eprintln!("{sec}s found {:?} at {:?}",k.kind,k.center());
        }
        if self.rush.job.is_none_or(|(target,_)|target!=id) {
            self.rush.job=Some((id,now));
        } else if self.rush.job.is_some_and(|(_,t)|now>t.max(self.rush.contact)+185*hz && !siege) {
            for (bid,b) in &self.known {
                if k.owner==b.owner {self.rush.skip.insert(*bid,now+240*hz);}
            }
            self.rush.mark=None;
            self.rush.line=None;
            return true;
        }
        if k.kind == B::TownCenter {
            self.track_blockade(turn, id, k.center(), men);
        }
        self.cut_off(turn,home,k,&band,enemies);
        true
    }

    /// Each soldier walks tangentially until the whole leg is clear of the
    /// Town Center. Otherwise the route to a camp on the far side is lethal.
    fn cut_off(&mut self, turn: &mut Turn<'_>, home: Tile, k: Known, men: &[Unit], enemies: &[Unit]) {
        let world = turn.world;
        let (now,hz) = (turn.now, turn.hz);
        let tc = k.center();
        let town = k.kind == B::TownCenter;
        let towers: Vec<_> = self.known.values()
            .filter(|b| matches!(b.kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower))
            .map(|b| (b.center(), if b.kind == B::TownCenter { 9 } else { 12 }))
            .collect();
        let safe = |p| towers.iter().all(|&(t,r)| !near(t,p,r));
        let quarry: Vec<_> = enemies.iter()
            .filter(|e| (e.kind()==U::Villager || super::dangerous(world,e)) && safe(e.tile()))
            .filter(|e| !self.bad_target(e.id())).collect();
        let angle = angle_from(tc, home) + self.rush.flank as f64 * 0.72;
        let patrol = radial(tc,angle,14.);
        if now>=self.rush.next_flank || men.iter().any(|m| near(m.tile(),patrol,4)) {
            self.rush.flank += 1;
            self.rush.next_flank = now + 23*hz;
        }
        let camps: Vec<_> = self.known.iter()
            .filter(|(id,b)| b.owner==k.owner && safe(b.center()) && !self.bad_target(**id)
                && near(b.center(),tc,34)
                && matches!(b.kind,B::LumberCamp|B::MiningCamp|B::Mill|B::Barracks|B::ArcheryRange|B::Stable))
            .map(|(id,b)| (*id,b.center(),world.building(*id).is_some_and(|b|b.visible)))
            .collect();
        let mut strikes: BTreeMap<(EntityId,bool),Vec<_>> = BTreeMap::new();
        for m in men {
            let at = m.tile();
            let id = m.id();
            let mut goal = if town { patrol } else { tc };
            if let Some(&(t,r)) = towers.iter().find(|&&(t,r)| near(t,at,r)) {
                if self.rush.retreats.get(&id).is_none_or(|&(_,end)| end<=now) {
                    let escape = radial(t,angle_from(t,at), f64::from(r)+6.);
                    self.rush.retreats.insert(id,(escape,now+7*hz));
                    self.rush.steps.remove(&id);
                }
            }
            if let Some(&(escape,until)) = self.rush.retreats.get(&id)
                && now<until && !near(at,escape,2) {
                goal = escape;
            } else if town && !near(at,tc,28) {
                goal = toward(tc,home,14);
            } else {
                let victim = quarry.iter().filter(|v| near(at,v.tile(),13))
                    .filter(|v| !town || clear(tc,at,v.tile(),9.0))
                    .min_by_key(|v| {
                        let change = if m.state.attack_target==Some(v.id()) {0} else {30};
                        (distance_squared(at,v.tile()) + change + i64::from(v.state.hp),v.id())
                    });
                if let Some(v) = victim {
                    if m.state.attack_target!=Some(v.id()) {
                        strikes.entry((v.id(),false)).or_default().push(id);
                    }
                    self.rush.contact = now;
                    self.rush.steps.remove(&id);
                    continue;
                }
                if let Some(&(bid,p,visible)) = camps.iter()
                    .filter(|(b,_,seen)| *seen || self.rush.visited.get(b).is_none_or(|until| *until<now))
                    .min_by_key(|(b,p,_)| (distance_squared(at,*p),*b)) {
                    if visible && near(at,p,10) && (!town || clear(tc,at,p,9.5)) {
                        if m.state.attack_target!=Some(bid) {
                            strikes.entry((bid,true)).or_default().push(id);
                        }
                        self.rush.contact = now;
                        self.rush.steps.remove(&id);
                        continue;
                    }
                    if near(at,p,5) { self.rush.visited.insert(bid,now+45*hz); }
                    goal=p;
                }
                if town && !clear(tc,at,goal,10.5) {
                    let a = angle_from(tc,at);
                    let dir = if (angle_from(tc,goal)-a).sin() < 0. {-1.} else {1.};
                    goal = radial(tc,a+dir*0.68,15.);
                }
            }
            let ongoing = self.rush.steps.get(&id).is_some_and(|&(to,at_tick)| {
                now < at_tick + 3*hz || (!m.idle() && near(goal,to,5)
                    && now<at_tick+90*hz && !self.bad_goals.contains_key(&to))
            });
            if ongoing { continue; }
            let to=self.standable(world,goal);
            if near(at,to,1) && m.idle() {continue;}
            self.rush.steps.insert(id,(to,now));
            self.send(turn, Order::Move{unit:id,to}, Ask::Goal(to));
        }
        for ((target,building),ids) in strikes {
            self.strike(turn,ids,target,building);
        }
    }
}

fn angle_from(centre: Tile, p: Tile) -> f64 {
    ((p.y-centre.y) as f64).atan2((p.x-centre.x) as f64)
}

fn radial(c: Tile, angle: f64, radius: f64) -> Tile {
    Tile::new(c.x + (angle.cos()*radius).round() as i32, c.y + (angle.sin()*radius).round() as i32)
}

fn clear(c: Tile, start: Tile, end: Tile, radius: f64) -> bool {
    let (dx,dy) = ((end.x-start.x) as f64,(end.y-start.y) as f64);
    let (x,y) = ((c.x-start.x) as f64,(c.y-start.y) as f64);
    let u = ((x*dx+y*dy) / (dx*dx+dy*dy).max(1.)).clamp(0.,1.);
    (x-u*dx).powi(2) + (y-u*dy).powi(2) > radius*radius
}
