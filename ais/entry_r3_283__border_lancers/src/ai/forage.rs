//! Beyond the first hunting grounds. Hire a party only if the labour
//! exchange has already filled every useful nearby post.
use super::{Ai, View, Out, FOE, gap, near};
use aoe_sdk::{AnimalKind as A, Order, BuildingKind as B, Unit};

impl Ai {
    pub fn forage(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.count < 17 || o.sent > 56 || !self.due("company",v.now,8) {return;}
        let free: Vec<_> = v.v.iter().filter(|u|u.idle() && !o.busy.contains(&u.id())
            && u.state.hp>=20).take(48).collect();
        if free.len()<3 {return;}
        let range=if free.len()>10 && self.lumber_short(v) {65} else {30};
        let camps: Vec<_>=v.b.iter().filter(|b|b.complete() &&
            matches!(b.kind(),B::Mill | B::TownCenter)).map(|b|b.center()).collect();
        let mut game=Vec::new();
        for a in v.w.animals() {
            if a.kind==A::Wolf || a.food_remaining<27 || self.banned(FOE,u64::from(a.id.0))
                || a.owner.is_some() && a.owner!=v.w.me() {continue;}
            let p=a.position.tile_floor();
            let walk=camps.iter().map(|t|gap(*t,p) as i32).min().unwrap_or(100);
            if walk>range || self.covered(p,16) || self.losses.iter().any(|l|near(l.1,p,12))
                || v.v.iter().any(|u|u.state.hunt_target==Some(a.id))
                || v.foes.iter().any(|u|self.armed(v,u)&&near(u.tile(),p,12)) {continue;}
            let boar=a.kind==A::Boar && a.hp>0;
            let score=walk*3 + if boar {8} else {0} - (a.food_remaining as i32).min(300)/16;
            game.push((score,a.id,p,boar,a.food_remaining));
        }
        game.sort_unstable();
        for (_,animal,at,boar,food) in game.into_iter().take(6) {
            let mut party: Vec<_>=free.iter().copied().filter(|u|v.reach(u.tile(),at)).collect();
            party.sort_unstable_by_key(|u|(gap(u.tile(),at) as i32,u.id()));
            let max=if boar {8} else if food>135 {5} else {3};
            party.truncate(max);
            if party.len()<2 || boar && (party.len()<7 ||
                gap(party[party.len()-1].tile(),at)>gap(party[0].tile(),at)+5.) {continue;}
            let units:Vec<_>=party.into_iter().map(Unit::id).collect();
            o.busy.extend(units.iter().copied());
            self.send(o,Order::Hunt{units,animal},"forage",FOE,u64::from(animal.0));
            self.ban(FOE,u64::from(animal.0),v.now+42);
            break;
        }
    }
}
