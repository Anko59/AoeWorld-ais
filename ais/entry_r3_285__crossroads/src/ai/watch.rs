//! Where the guard waits, and the intelligence that can change its orders.
use super::{Ai, Out, View, TECH, court, gap, near};
use aoe_sdk::{Age, BuildingKind as B, EntityId, Order, PlayerId, Tech,
    TileCoord, UnitKind, Visibility, distance_squared};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Watch {
    sentries:BTreeMap<EntityId,(TileCoord,u64)>,
    health: BTreeMap<EntityId, u16>,
    // A movement in the health bar can arrive before sight of the attacker.
    pub distress: Option<(TileCoord,u64,f64)>,
    pub loss: Option<(TileCoord,u64)>,
    // A king seen outside is a better lead than a guess at his original seat.
    // Kings left standing after their first evacuation can remain in
    // place for the whole Dark and Feudal ages. Verify on returning.
    pub exposed: BTreeMap<PlayerId,(TileCoord,u64)>,
    kings: BTreeMap<PlayerId,(TileCoord,u64)>,
    palaces: BTreeMap<PlayerId,(TileCoord,u64)>,
}

impl Watch {
    pub fn forget(&mut self, owner:PlayerId) { self.palaces.remove(&owner); }
    pub fn palace(&self, owner:PlayerId) -> Option<TileCoord> {
        self.palaces.get(&owner).map(|p|p.0)
    }
}

impl Ai {
    /// Avoid ringing the town bell indefinitely for an isolated scout
    /// that has stopped well outside striking range. Keep fighting it.
    pub fn observe_scouts(&mut self,v:&View<'_>) {
        if v.now<880 {return;}
        let posts=&mut self.watch.sentries;
        posts.retain(|id,_|v.w.unit(*id).is_some());
        for u in &v.foes {
            if !u.state.can_auto_scout {continue;}
            if u.state.attack_target.is_some() {
                posts.remove(&u.id());
                continue;
            }
            let p=posts.entry(u.id()).or_insert((u.tile(),v.now));
            if !near(p.0,u.tile(),2) {*p=(u.tile(),v.now);}
        }
    }

    pub fn threatens(&self,v:&View<'_>,u:&aoe_sdk::Unit)->bool {
        self.armed(v,u) && !(u.state.can_auto_scout && u.state.attack_target.is_none()
            && self.watch.sentries.get(&u.id()).is_some_and(|p|v.now>=p.1+16)
            && !v.v.iter().any(|a|near(a.tile(),u.tile(),3)) && self.losses.is_empty())
    }

    pub fn observe_seats(&mut self,v:&View<'_>) {
        let w=&mut self.watch;
        let now=v.now;
        let capital=self.court.seat.unwrap_or(v.home);
        w.distress=w.distress.filter(|p|now<p.1+14);
        w.loss=w.loss.filter(|p|now<p.1+25);
        if now%30<2 {
            w.health.retain(|id,_|v.w.building(*id).is_some_and(|b|b.mine));
        }
        for b in v.b.iter().filter(|b|court::seat(b)) {
            let at=b.center();
            let hp=b.state.hp;
            let Some(old)=w.health.insert(b.id(),hp) else { continue; };
            let damage=old.saturating_sub(hp);
            if damage<7 { continue; }
            let weight=(f64::from(damage)/11.0+4.).min(60.);
            let royal=near(at,capital,4);
            let take=w.distress.is_none_or(|(t,s,q)| {
                (royal && !near(t,capital,4)) || now>=s+6 || weight>=q
            });
            if take {
                w.distress=Some((at,now,weight));
            }
        }
        for event in v.w.conquests() {
            if Some(event.loser)==v.w.me() && event.kind==aoe_sdk::ConquestKind::SeatCaptured {
                let t=event.tick/10;
                if t+25>now && w.loss.is_none_or(|p|p.1<t) {
                    w.loss=Some((event.at,t));
                }
            }
        }

        w.palaces.retain(|_,p|p.1>now);
        for u in v.foes.iter().filter(|u|u.kind()==UnitKind::King) {
            if u.idle() && near(u.tile(),v.home,163) && now<2240 {
                w.exposed.insert(u.owner(),(u.tile(),now));
            } else {
                w.exposed.remove(&u.owner());
            }
            w.kings.insert(u.owner(),(u.tile(),now));
            w.palaces.remove(&u.owner());
        }
        w.exposed.retain(|who,(at,seen)|{
            now <= *seen+1420 && now < 2240 && !self.conquered.contains(who)
                && (now==*seen || v.w.visibility(*at)!=Visibility::Visible)
                && v.w.diplomacy().is_none_or(|d|d.stance(*who)==aoe_sdk::DiplomaticStance::Enemy)
        });
        w.kings.retain(|who,(at,seen)|{
            if now==*seen { return true; }
            if now<=*seen+5 && v.w.visibility(*at)==Visibility::Visible {
                if let Some(b)=v.w.enemy_buildings()
                    .filter(|b|b.owner()==*who && court::seat(b) && near(*at,b.center(),7))
                    .min_by_key(|b|distance_squared(*at,b.center())) {
                    w.palaces.insert(*who,(b.center(),now+260));
                }
            }
            false
        });
        for &(owner,tile,opacity) in &v.eco.state.spies.kings {
            if opacity==100 { w.palaces.insert(owner,(tile,now+240)); }
        }
    }

    /// The price varies with the size of all belligerents. Use only a
    /// windfall, and only if a marching army can act on the information.
    pub fn intelligence(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.age!=Age::Imperial || v.done(B::Castle)==0 || v.men.len()<90 ||
            self.banned(TECH,Tech::Spies as u64) || v.studying(Tech::Spies) {return;}
        let quote=&v.eco.state.spies;
        if quote.gold==0 || o.bank.gold<quote.gold+475 ||
            !self.due("intelligence",v.now,20) {return;}
        let fighting=self.war.victims();
        if !quote.targets.iter().any(|id|fighting.contains(id) && self.watch.palace(*id).is_none()) {return;}
        if let Some(b)=v.b.iter().find(|b|b.kind()==B::Castle && b.idle()) {
            o.bank.gold-=quote.gold;
            self.send(o,Order::Research{building:b.id(),tech:Tech::Spies},"intelligence",TECH,Tech::Spies as u64);
        }
    }

    /// Minimise travel to the whole settlement with extra weight on
    /// the King and the nearest known enemy. A remote logging town
    /// alone should not attract the whole guard.
    pub fn rally_town(&self,v:&View<'_>) -> TileCoord {
        let seat=self.court.seat.unwrap_or(v.home);
        let edge=self.war.front().unwrap_or(seat);
        if v.towns.len()<=1 { return v.home; }
        let bases:Vec<_>=v.towns.iter().copied().filter(|t|near(*t,seat,90) || near(*t,v.home,68)).collect();
        if bases.is_empty() {return v.home;}
        let strong=v.men.len()>=115;
        bases.iter().copied().min_by_key(|&t|{
            let worst=bases.iter().map(|&p|distance_squared(p,t)).max().unwrap_or(0);
            let average=bases.iter().map(|&p|gap(p,t)).sum::<f64>() / bases.len() as f64;
            let rank=(worst as f64).sqrt()*0.55 + average*1.6
                + gap(seat,t)*if strong {0.4} else {0.85}
                + gap(edge,t)*if strong {1.55} else {1.02};
            (rank as i64,t)
        }).unwrap_or(v.home)
    }
}
