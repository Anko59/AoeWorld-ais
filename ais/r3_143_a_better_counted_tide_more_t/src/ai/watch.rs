//! Count the walk to shelter as part of the stay. The SDK shows who's inside,
//! while the server also books a place for everyone still on the road.
use super::{Ai, Ask, Turn, dangerous, gap, near, toward};
use aoe_sdk::{Building, BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind as U, UnitTask, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Watch {
    pub full: BTreeMap<EntityId,u64>,
    walking: BTreeMap<EntityId, (EntityId, u64)>,
    blocked: BTreeMap<(EntityId,EntityId),u64>,
    safe_after: BTreeMap<EntityId,u64>,
    running: BTreeMap<EntityId,u64>,
}

impl Watch {
    pub fn refused(&mut self, unit: EntityId, roof: EntityId, until: u64) {
        self.walking.remove(&unit);
        self.blocked.insert((unit, roof), until);
    }
}

struct Post<'a> {
    roof: &'a Building,
    at: TileCoord,
    room: usize,
    load: usize,
}

impl Ai {
    // An automatic volley can be wasted on a ram. Aim for men who can
    // actually be killed, allowing the rest of the line to cut up the ram.
    fn crossfire(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], posts: &[Post<'_>],
                 busy: &mut BTreeSet<EntityId>) {
        use aoe_sdk::Tech;
        if !self.due("volley",turn.now,turn.hz) {return}
        let enemies = turn.world.visible_enemies();
        let range = [Tech::Fletching,Tech::BodkinArrow,Tech::Bracer]
            .iter().filter(|t| turn.research.contains(t)).count() as i32;
        let mut hit = BTreeSet::new();
        let repairs = self.due("repair",turn.now,8*turn.hz);
        for p in posts {
            if turn.sent>=30 {break}
            let b = p.roof;
            let town = b.kind()==B::TownCenter;
            if town && b.garrison().is_empty() {continue}
            let r = if town {6} else {7+range};
            let area = b.footprint();
            let target = enemies.iter().filter(|e| dangerous(turn.world,e) && near(e.tile(),p.at,r+3))
                .filter(|e| {
                    let t = e.tile();
                    let edge = TileCoord::new(t.x.clamp(area.min.x,area.max.x-1),
                                              t.y.clamp(area.min.y,area.max.y-1));
                    let d = distance_squared(t,edge);
                    d <= i64::from(r*r) && (town || d>2 || turn.research.contains(&Tech::MurderHoles))
                })
                .filter(|e| !self.profile(e.kind()).siege)
                .min_by_key(|e| (hit.contains(&e.id()),e.state.hp, distance_squared(e.tile(),p.at),e.id()));
            if let Some(e) = target {
                hit.insert(e.id());
                self.send(turn, Order::Attack{unit:b.id(),target:e.id()}, Ask::Other("volley"));
            }
            if !repairs || u32::from(b.state.hp)*10 >= u32::from(b.state.max_hp)*9 {continue}
            let mut handy: Vec<_> = villagers.iter()
                .filter(|v| near(v.tile(),p.at,9) && !busy.contains(&v.id())
                    && v.state.task != UnitTask::Building && v.health()>0.7
                    && !enemies.iter().any(|e|near(v.tile(),e.tile(),5)))
                .map(|v| (distance_squared(v.tile(),p.at),v.id())).collect();
            handy.sort_unstable();
            let builders: Vec<_> = handy.iter().take(3).map(|p| p.1).collect();
            if !builders.is_empty() {
                busy.extend(builders.iter().copied());
                self.send(turn,Order::Construct{building:b.id(),builders},Ask::Other("repair"));
            }
        }
    }

    pub fn refuge(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building],
                  busy: &mut BTreeSet<EntityId>) {
        let (world, now, hz) = (turn.world, turn.now, turn.hz);
        let mut posts: Vec<Post> = buildings.iter()
            .filter(|b| b.complete() && b.garrison_capacity() > 0 && b.kind() != B::Wonder)
            .map(|b| Post {roof:b, at:b.center(), room:(b.garrison_capacity() as usize)
                .saturating_sub(b.garrison().len()), load:0}).collect();
        self.watch.walking.retain(|id,(dest,when)| {
            if let Some(p) = posts.iter_mut().find(|p| p.roof.id() == *dest)
                && world.unit(*id).is_some_and(|v| v.mine && v.alive() &&
                    (now < *when + 2*hz || v.state.task == UnitTask::Moving))
            {
                p.room = p.room.saturating_sub(1);
                true
            } else { false }
        });
        self.watch.full.retain(|_,t| *t > now);
        self.watch.blocked.retain(|_,t| *t > now);
        self.watch.running.retain(|_,t| *t > now);
        self.watch.safe_after.retain(|_,t| *t > now);
        busy.extend(self.watch.walking.keys().chain(self.watch.running.keys()).copied());

        let mut blades = Vec::new();
        for e in world.visible_enemies() {
            if !dangerous(world,&e) {continue}
            let p = self.profile(e.kind());
            if !p.naval || p.ranged {
                blades.push((e.tile(), if p.ranged || p.rider {11} else {8}));
            }
        }
        // Fill the arrow slots before contact, including when our troops
        // outnumber the raiders. One weak visitor should not stop the town.
        for post in &mut posts {
            let b = post.roof;
            let cap = match b.kind() { B::Castle => 16, B::TownCenter => 10, _ => 5 };
            let n = blades.iter().filter(|(at,_)| near(*at, post.at, 16)).take(15).count();
            if n > 0 {
                self.watch.safe_after.insert(b.id(), now + 6*hz);
                let seats = b.garrison_capacity() as usize - post.room;
                post.load = (n*2+2).min(cap).saturating_sub(seats);
                // The Steward also sends people to his seat. These are
                // invisible reservations, so leave a margin at his TC and
                // probe it only one worker at a time.
                if b.garrison().iter().any(|g| g.steward.is_some()) {
                    post.room = post.room.saturating_sub(5).min(1);
                }
            } else if b.garrison().iter().any(|g| g.kind == U::Villager)
                && !self.watch.safe_after.contains_key(&b.id()) && turn.sent < 10
            {
                self.send(turn, Order::BackToWork {building:b.id()}, Ask::Other("work"));
                self.watch.safe_after.insert(b.id(),now+4*hz);
                self.watch.full.remove(&b.id());
            }
            if self.watch.full.contains_key(&b.id()) {post.room=0;}
        }
        if blades.is_empty() { return }
        self.crossfire(turn,villagers,&posts,busy);
        // Give endangered workers first choice. Crossings through the
        // attacker are penalised. A near worker beats a long preemptive walk.
        let mut choices = Vec::new();
        let mut escape = Vec::new();
        for v in villagers.iter().filter(|v| !busy.contains(&v.id())) {
            let at = v.tile();
            // The office has already ordered this worker to safety.
            if v.state.task == UnitTask::Moving && v.state.gathering.is_none()
                && v.managed_by().is_some() && v.state.hunt_target.is_none() {continue}
            let foe = blades.iter().filter(|(t,r)| near(*t,at,*r))
                .min_by_key(|(t,_)| distance_squared(at,*t)).map(|x| x.0);
            if let Some(t) = foe {
                self.start.menaced = now;
                self.start.raid_at = Some(at);
                if near(at,t,6) { escape.push((v.id(),at,t)); }
            }
            for (i,p) in posts.iter().enumerate() {
                if p.room == 0 || !near(p.at,at,if foe.is_some() {25} else {10})
                    || (foe.is_none() && p.load == 0)
                    || self.watch.blocked.contains_key(&(v.id(),p.roof.id())) {continue}
                let dist = gap(at,p.at);
                let cross = foe.is_some_and(|t| gap(at,t)+gap(p.at,t) < dist+1. && dist>5.);
                let score = dist + if cross {11.} else {0.} + if p.load==0 {2.} else {0.}
                    + if v.health() < 0.75 {-4.} else {0.};
                choices.push((foe.is_none(),(score*10.) as i32,v.id(),i,at));
            }
        }
        choices.sort_unstable();
        for (extra,_,unit,i,at) in choices {
            if turn.sent >= 25 {break}
            let p = &mut posts[i];
            if busy.contains(&unit) || p.room == 0 || (extra && p.load == 0) {continue}
            if world.land_known(at) && !world.land_reachable(at,p.at) {continue}
            let building = p.roof.id();
            p.room -= 1;
            p.load = p.load.saturating_sub(1);
            busy.insert(unit);
            self.watch.walking.insert(unit,(building,now));
            self.send(turn, Order::Garrison {unit,building}, Ask::Shelter(unit,building));
        }
        for (unit,at,t) in escape {
            if turn.sent >= 29 {break}
            if busy.insert(unit) {
                let to = self.standable(world,toward(at,t,-9));
                self.send(turn, Order::Move{unit,to},Ask::Goal(to));
                self.watch.running.insert(unit,now+4*hz);
            }
        }
    }
}
