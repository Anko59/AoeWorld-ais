//! Keep soldiers inside threatened seats. At hostile seats pin an
//! occupying party to the footprint and sweep the opposition out.
use super::{Ai, NONE, Out, View, court, near};
use aoe_sdk::{EntityId, Order, PlayerId, TileCoord, UnitKind, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Watch {
    pub inside: BTreeSet<EntityId>,
    inbound: BTreeMap<EntityId,(EntityId,u64)>,
    seen: BTreeMap<PlayerId, (TileCoord, u64)>,
    seats: BTreeMap<PlayerId, (EntityId, u64)>,
    // For a short time after we lose a seat commit more nearby troops.
    lost: BTreeMap<EntityId, u64>,
    next: BTreeMap<EntityId, u64>,
    // Previous health, last attack, damage in the recent burst.
    health: BTreeMap<EntityId, (u16, u64, u32)>,
    pub alarm: Option<(TileCoord, f64)>,
}

impl Watch {
    pub fn damage(&mut self, v: &View<'_>, court: Option<TileCoord>) {
        self.alarm = None;
        let mut priority = 0.0;
        for b in v.b.iter().filter(|b| court::seat(b)) {
            let at = b.center();
            let hp = b.state.hp;
            let (last, when, damage) = self.health.entry(b.id()).or_insert((hp, 0, 0));
            if v.now > *when + 8 {
                *damage = 0;
            }
            if hp < *last {
                *damage = (*damage * 3 / 5 + u32::from(*last - hp)).min(8000);
                *when = v.now;
            }
            *last = hp;
            if *when == 0 || v.now > *when + 16 {
                continue;
            }
            let royal = court.is_some_and(|p| near(p, at, 3));
            let force = (4.0 + f64::from(*damage) / 8.0).min(70.);
            let weight = if royal { 100.0 } else { 0.0 }
                + force / (1.0 + (v.now - *when) as f64 / 4.0);
            if weight > priority {
                self.alarm = Some((at, force));
                priority = weight;
            }
        }
        // A recapture resets the health baseline.
        self.health.retain(|id, _| v.w.building(*id).is_some_and(|b| b.mine));
    }

    pub fn likely(&self, player: PlayerId, id: EntityId) -> bool {
        self.seats.get(&player).is_some_and(|s| s.0 == id)
    }

    pub fn loss(&mut self, town: EntityId, now: u64) {
        self.lost.insert(town, now + 65);
    }
}

impl Ai {
    /// Buy the current report when facing a large, scattered kingdom.
    /// The cost depends on all wars, so a busy border may rule it out.
    pub fn scout_crowns(&mut self, v:&View<'_>, o:&mut Out<'_>) {
        use aoe_sdk::{Tech,BuildingKind as B};
        if v.men.len()<80 || v.done(B::Castle)==0 || v.studying(Tech::Spies)
            || !self.due("spy price",v.now,16) {return;}
        let intel=&v.eco.state.spies;
        if intel.gold==0 || !intel.kings.is_empty() || o.bank.gold<intel.gold.saturating_add(460) {
            return;
        }
        let hunted=self.war.victims();
        if intel.targets.iter().any(|p|hunted.contains(p) && !self.watch.seats.contains_key(p))
            && let Some((0,building))=v.desks[B::Castle as usize] {
            o.bank.gold-=intel.gold;
            o.busy.insert(building);
            self.send(o,Order::Research{building,tech:Tech::Spies},"locate",super::TECH,Tech::Spies as u64);
            self.put_off("spy price",v.now+210);
        }
    }

    // When a King vanishes on a visible tile next to a seat, make
    // this the new priority until another sighting or a change of flag.
    pub fn track(&mut self, v: &View<'_>) {
        let w = &mut self.watch;
        for &(player,p,confidence) in &v.eco.state.spies.kings {
            if confidence<75 {continue;}
            if let Some((&id,_))=self.known.iter().find(|(_,k)|k.owner==player &&
                matches!(k.kind,aoe_sdk::BuildingKind::TownCenter|aoe_sdk::BuildingKind::Castle)
                && k.area.contains(p)) {
                w.seats.insert(player,(id,v.now));
            } else {
                w.seats.remove(&player);
                w.seen.insert(player,(p,v.now));
            }
        }
        for u in &v.foes {
            if u.kind() == UnitKind::King {
                w.seen.insert(u.owner(), (u.tile(), v.now));
                w.seats.remove(&u.owner());
            }
        }
        w.seats
            .retain(|p, (id, t)| {
                v.now < *t + 700 && self.known.get(id).is_some_and(|k| k.owner == *p)
            });
        w.seen
            .retain(|&p, &mut (at, last)| {
                if last == v.now {
                    return true;
                }
                if v.now <= last + 8
                    && v.w.visibility(at) == aoe_sdk::Visibility::Visible
                    && let Some(b) = v.w.enemy_buildings()
                        .filter(|b| b.owner() == p && b.visible && court::seat(b))
                        .min_by_key(|b| (distance_squared(at, b.center()), b.id()))
                    && near(at, b.center(), 7)
                {
                    w.seats.insert(p, (b.id(), last));
                    return false;
                }
                v.now <= last + 6
            });
    }

    pub fn sentries(&mut self, v:&mut View<'_>,o:&mut Out<'_>) {
        use aoe_sdk::BuildingKind as B;
        self.watch.inside.clear();
        let now=v.now;
        self.watch.inbound.retain(|seat,(man,t)| now<*t+19 &&
            v.w.unit(*man).is_some_and(|u|u.mine && u.alive()) &&
            v.w.building(*seat).is_some_and(|b|b.mine && court::seat(&b)));
        let mut wanted=Vec::new();
        for b in v.b.iter().filter(|b|court::seat(b)) {
            let at=b.center();
            let royal=self.court.seat.is_some_and(|p|near(p,at,2)) || v.towns.len()<=1;
            let hurt=u32::from(b.state.hp)*5<4*u32::from(b.state.max_hp);
            let attacked=hurt || self.ward.alarm.contains_key(&b.id());
            let fort=b.kind()==B::Castle;
            if !royal && !attacked && !fort && v.men.len()<50 {continue;}
            if let Some(g)=b.garrison().iter().find(|g|super::war::soldier(g.kind)) {
                self.watch.inside.insert(g.id);
                self.watch.inbound.remove(&b.id());
                continue;
            }
            if self.watch.inbound.contains_key(&b.id()) ||
                b.garrison().len()>=usize::from(b.garrison_capacity()) ||
                !attacked && v.men.len()<if royal {7} else {20} {continue;}
            wanted.push((!royal,!attacked,!fort,b.id(),b));
        }
        wanted.sort_unstable_by_key(|r|(r.0,r.1,r.2,r.3));
        if !wanted.is_empty() && self.due("sentries",now,4) {
            let mut used:BTreeSet<_>=self.watch.inbound.values().map(|x|x.0).collect();
            for (other,safe,_,building,b) in wanted.into_iter().take(6) {
                let at=b.center();
                let reach=if !safe {19} else if other {10} else {29};
                let choice=v.men.iter().filter(|u|near(u.tile(),at,reach) &&
                    !used.contains(&u.id()) && !self.of(u.kind()).siege &&
                    (!safe || u.state.attack_target.is_none())).filter_map(|u|{
                    let k=u.kind();
                    let p=v.w.civilisation().and_then(|c|c.unit_profile(k))
                        .unwrap_or_else(||aoe_sdk::rules::unit_profile(k));
                    if !p.armed || p.siege || !b.kind().admits_class(k,p.class) {return None;}
                    let weight=if safe {p.strength.min(1800) as i32/70}else{0};
                    Some((super::gap(at,u.tile()) as i32+weight+(u.health()*5.) as i32,u.id()))
                }).min();
                if let Some((_,unit))=choice {
                    used.insert(unit);
                    self.watch.inbound.insert(building,(unit,now));
                    self.send(o,Order::Garrison{unit,building},"sentry",NONE,0);
                }
            }
        }
        if !self.watch.inbound.is_empty() {
            v.men.retain(|u|!self.watch.inbound.values().any(|e|e.0==u.id()));
        }
    }

    pub fn claim(&mut self, v:&View<'_>, o:&mut Out<'_>) {
        if v.men.is_empty() || o.sent>=87 {return;}
        self.watch.lost.retain(|_,t|v.now<*t);
        self.watch.next.retain(|_,t|v.now<*t);
        let mut targets=Vec::new();
        for (&id,k) in &self.known {
            if !matches!(k.kind,aoe_sdk::BuildingKind::Castle|aoe_sdk::BuildingKind::TownCenter)
                || v.w.visibility(k.at())!=aoe_sdk::Visibility::Visible {continue;}
            let Some(b)=v.w.building(id).filter(|b|b.visible && !b.mine && court::seat(b))
                else {continue};
            let hp=u32::from(b.state.hp)*100/u32::from(b.state.max_hp.max(1));
            if hp<=55 && !self.watch.next.contains_key(&b.id()) {
                let retake=self.watch.lost.contains_key(&b.id());
                targets.push((!retake,hp,b.id(),b.center(),b.footprint()));
            }
        }
        targets.sort_unstable_by_key(|r|(r.0,r.1,r.2));
        let mut used=BTreeSet::new();
        for (away,hp,target,at,rect) in targets.into_iter().take(5) {
            if o.sent>=87 {break;}
            let here=|t:TileCoord| {
                let x=t.x-t.x.clamp(rect.min.x,rect.max.x-1);
                let y=t.y-t.y.clamp(rect.min.y,rect.max.y-1);
                x*x+y*y<=100
            };
            let mut men:Vec<_>=v.men.iter().filter(|u|!used.contains(&u.id()) &&
                near(u.tile(),at,if away {20} else {26})).collect();
            if men.is_empty(){continue;}
            self.watch.next.insert(target,v.now+4);
            men.sort_unstable_by_key(|u|(!here(u.tile()),u.state.attack_target!=Some(target),
                !self.of(u.kind()).siege,distance_squared(u.tile(),at),u.id()));
            // The engine suspends damage below a quarter. Chase every
            // soldier who can stop the clock, including rival claimants.
            let mut foes:Vec<_>=v.foes.iter().filter(|e|here(e.tile()) &&
                (e.is_military() && e.kind()!=UnitKind::Monk || e.kind()==UnitKind::Scout))
                .collect();
            foes.sort_unstable_by_key(|e|(e.state.hp,distance_squared(e.tile(),at),e.id()));
            let hold=if hp<25 {2} else if foes.len()>5 {4} else {7};
            let mut wall=Vec::new();
            for u in men.iter().take(hold) {
                used.insert(u.id());
                if u.state.attack_target!=Some(target) && (hp>=25 || !here(u.tile()) || u.idle()) {
                    wall.push(u.id());
                }
            }
            if !wall.is_empty() {
                self.send(o,Order::AttackSelection{units:wall,target},"occupy",NONE,0);
            }
            for foe in foes.into_iter().take(6) {
                if o.sent>=89 {break;}
                let mut chase:Vec<_>=men.iter().filter(|u|!used.contains(&u.id())
                    && !self.of(u.kind()).siege && near(u.tile(),foe.tile(),15)).collect();
                chase.sort_unstable_by_key(|u|(u.state.attack_target!=Some(foe.id()),
                    distance_squared(u.tile(),foe.tile()),u.id()));
                let mut units=Vec::new();
                for u in chase.into_iter().take(4) {
                    used.insert(u.id());
                    if u.state.attack_target!=Some(foe.id()){units.push(u.id());}
                }
                if !units.is_empty() {
                    self.send(o,Order::AttackSelection{units,target:foe.id()},"sweep",NONE,0);
                }
            }
        }
    }
}
