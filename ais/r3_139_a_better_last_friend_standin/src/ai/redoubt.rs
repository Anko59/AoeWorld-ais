//! Fight from occupied forts. Match threats, shelter seats and nearby hands
//! before job assignment or manoeuvres can give them a conflicting order.
use super::{Ai, Ask, Turn, dangerous, gap, near, toward};
use aoe_sdk::{Building, BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind as U, distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Defence {
    /// Count people walking to a roof against its capacity.
    pub walking: BTreeMap<EntityId, (EntityId, u64)>,
    hot: BTreeMap<EntityId, u64>,
    pub pressure: usize,
}

impl Ai {
    pub(super) fn redoubts(&mut self, t: &mut Turn<'_>) {
        let w = t.world;
        let (now, hz) = (t.now, t.hz);
        self.roofs.walking.retain(|_, (_, until)| now < *until);
        let foes: Vec<_> = w.visible_enemies().into_iter()
            .filter(|e| dangerous(w, e) && !self.profile(e.kind()).naval).collect();
        self.roofs.pressure = 0;
        if foes.is_empty() && !self.due("empty roofs", now, 4*hz) { return; }
        let mut roofs: Vec<_> = w.my_buildings(None).into_iter().filter(|b|
            b.complete() && matches!(b.kind(), B::TownCenter|B::Castle|B::WatchTower|B::GuardTower|B::Keep))
            .collect();
        for b in &roofs {
            for g in b.garrison() { self.roofs.walking.remove(&g.id); }
        }
        let villagers = w.my_units(Some(U::Villager));
        let mut groups = BTreeMap::<EntityId,Vec<EntityId>>::new();
        let mut room = BTreeMap::new();
        roofs.sort_by_key(|b| (b.kind() != B::Castle, b.kind() != B::TownCenter, b.id()));
        let mut releases = 0;
        for b in &roofs {
            let at = b.center();
            let outer = if b.kind() == B::Castle { 21 } else { 16 };
            let mut inside = 0;
            let nearby = foes.iter().filter(|e| {
                let d = distance_squared(at, e.tile());
                inside += usize::from(d <= 121);
                d <= outer*outer
            }).count();
            self.roofs.pressure = self.roofs.pressure.max(nearby);
            let held = b.garrison().len() + self.roofs.walking.values().filter(|p| p.0==b.id()).count();
            let free = usize::from(b.garrison_capacity()).saturating_sub(held);
            room.insert(b.id(), free);
            if nearby == 0 {
                if releases < 4 && b.garrison().iter().any(|g| g.kind==U::Villager)
                    && self.roofs.hot.get(&b.id()).is_none_or(|last| now > *last+7*hz) {
                    self.send(t, Order::BackToWork { building: b.id() }, Ask::Other("return"));
                    releases+=1;
                }
                continue;
            }
            self.roofs.hot.insert(b.id(),now);
            if nearby >= 3 || inside > 0 {
                self.start.menaced = now;
                self.start.raid_at = Some(at);
            }
            // Empty TCs shoot nothing. A full castle shoots 21 arrows.
            // Call the crew while the intruders are still outside range.
            let cap = match b.kind() { B::Castle => 16, B::TownCenter => 10, _ => 5 };
            let wanted = cap.min(2*nearby+inside+1).saturating_sub(held).min(free);
            if wanted == 0 || (inside==0 && nearby<3) { continue; }
            let mut hands: Vec<_> = villagers.iter().filter(|v| {
                near(v.tile(),at,if nearby >= 5 {16} else {10})
                    && !self.roofs.walking.contains_key(&v.id())
            }).map(|v| {
                let peril = foes.iter().take(240).any(|e| near(e.tile(),v.tile(),6));
                (distance_squared(v.tile(),at) - if peril {35} else {0}, v.id())
            }).collect();
            hands.sort_unstable();
            for (_, id) in hands.into_iter().take(wanted) {
                groups.entry(b.id()).or_default().push(id);
                self.roofs.walking.insert(id,(b.id(),now+23*hz));
                *room.entry(b.id()).or_default() -= 1;
            }
        }
        // Outside a fort's range, match endangered workers to spare places
        // or withdraw away from the contact, even on a remote wood line.
        if !foes.is_empty() && self.due("evacuate", now, 2*hz) {
            let mut fled = 0;
            let local: Vec<_> = foes.iter().filter(|e| roofs.iter().any(|b| near(b.center(), e.tile(), 55))).take(300).collect();
            for v in &villagers {
                if self.roofs.walking.contains_key(&v.id()) { continue; }
                let here = v.tile();
                let Some(enemy) = local.iter().filter(|e| near(e.tile(),here,9))
                    .min_by_key(|e| distance_squared(e.tile(),here)) else { continue };
                let blade = enemy.tile();
                if let Some(b) = roofs.iter()
                    .filter(|b| room[&b.id()] > 0 && near(here,b.center(),26))
                    .min_by_key(|b| distance_squared(b.center(),here)+if near(b.center(),blade,4){100}else{0})
                {
                    groups.entry(b.id()).or_default().push(v.id());
                    self.roofs.walking.insert(v.id(),(b.id(),now+30*hz));
                    *room.entry(b.id()).or_default() -= 1;
                } else if fled < 5 && self.due_unit(v.id(),now,7*hz) {
                    let escape = toward(here,blade,-9);
                    let to = self.standable(w, escape);
                    self.send(t, Order::Move{ unit:v.id(),to },Ask::Goal(to));
                    self.roofs.walking.insert(v.id(),(enemy.id(),now+7*hz));
                    fled+=1;
                }
            }
        }
        for (building,units) in groups {
            self.send(t,Order::GarrisonSelection{building,units},Ask::Other("crew"));
        }
    }

    /// Score approaches to every TC. A fort that covers two towns and their
    /// working ground, across the attackers' shortest path, beats a rear fort.
    pub(super) fn strongpoint(&self, towns: &[TileCoord], old: &[&Building],
                             hands: &[Unit], home: TileCoord) -> TileCoord {
        let mut best = (f64::NEG_INFINITY, home);
        let threats: Vec<_> = self.known.values().filter(|k|
            matches!(k.kind, B::Barracks|B::Stable|B::ArcheryRange|B::TownCenter|B::Castle))
            .map(|k| k.center()).take(160).collect();
        for &town in towns.iter().take(12) {
            let mut roads: Vec<_> = threats.iter().map(|p| (distance_squared(town,*p),*p)).collect();
            roads.sort_unstable();
            let mut approaches: Vec<_> = roads.iter().take(14)
                .map(|(_,p)| (toward(town,*p,10), 80.0/(gap(*p,town)+20.))).collect();
            for (_,p) in self.worker_losses.iter().rev().take(20) {
                if near(town,*p,32) { approaches.push((toward(town,*p,8),3.)); }
            }
            for &(x,y) in &[(9,0),(-9,0),(0,9),(0,-9),(6,6),(-6,6),(6,-6),(-6,-6),(0,0)] {
                let at = TileCoord::new(town.x+x,town.y+y);
                let mut score = 0.;
                for &(goal, weight) in &approaches {
                    score += (13.-gap(goal,at)).max(0.)*weight;
                }
                score += hands.iter().filter(|u|near(u.tile(),at,13)).count().min(35) as f64;
                score += towns.iter().filter(|p|near(**p,at,15)).count() as f64 * 24.;
                if near(home,town,3) { score+=18.; }
                for b in old {
                    score -= (21.-gap(at,b.center())).max(0.)*14.;
                }
                if score > best.0 { best=(score,at); }
            }
        }
        best.1
    }
}
