//! Remember raids across camera changes. A King leaving a siege can
//! take a dogleg around the fighting on the way to his next seat.
use super::{Ai, View, fort, gap, near};
use aoe_sdk::{ConquestKind, TileCoord};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Retreat {
    // Centre of a square of eight tiles and when to trust the road again.
    blocked: BTreeMap<TileCoord, u64>,
    clergy: BTreeMap<TileCoord,u64>,
    pub via: Option<(TileCoord, u64)>,
    pub travelling: bool,
}

pub struct Roads(Vec<(TileCoord, f64)>);

#[derive(Clone, Copy)]
pub struct Ride {
    pub distance: f64,
    pub risk: f64,
    pub via: Option<TileCoord>,
}

impl Retreat {
    pub fn exposed(&self,at:TileCoord)->bool {
        self.clergy.keys().any(|p|near(*p,at,15))
    }

    // A profitable mine beyond enemy Monks is a way of giving the
    // opponent our miners. Reserve the straight approach for soldiers.
    pub fn crossing(&self,a:TileCoord,b:TileCoord)->bool {
        if self.clergy.is_empty(){return false;}
        let (x,y)=(i64::from(b.x-a.x),i64::from(b.y-a.y));
        let length=x*x+y*y;
        if length<225 {return false;}
        self.clergy.keys().any(|p|{
            let (dx,dy)=(i64::from(p.x-a.x),i64::from(p.y-a.y));
            let projection=dx*x+dy*y;
            let side=dx*y-dy*x;
            projection>0 && projection<length && side*side<=length*144
        })
    }
}

impl Ai {
    pub fn remember_raids(&mut self, v: &View<'_>) {
        let centre = self.court.seat.unwrap_or(v.home);
        self.retreat.clergy.retain(|_,t|*t>v.now);
        for u in v.foes.iter().filter(|u|u.kind()==aoe_sdk::UnitKind::Monk).take(100) {
            let at=u.tile();
            let cell=TileCoord::new(at.x/8*8+4,at.y/8*8+4);
            self.retreat.clergy.insert(cell,v.now+32);
        }
        let mut contacts = BTreeMap::<TileCoord, usize>::new();
        for u in &v.foes {
            let p = u.tile();
            if near(centre, p, 175) && self.armed(v, u) {
                let cell = TileCoord::new(p.x / 8 * 8 + 4, p.y / 8 * 8 + 4);
                *contacts.entry(cell).or_default() += 1;
            }
        }
        let blocked = &mut self.retreat.blocked;
        blocked.retain(|_, t| *t > v.now);
        for (p, n) in contacts {
            let until = v.now + if n >= 4 { 34 } else { 10 };
            let t = blocked.entry(p).or_default();
            *t = (*t).max(until);
        }
        for ev in v.w.conquests() {
            if ev.kind == ConquestKind::SeatCaptured && Some(ev.loser) == v.w.me()
                && ev.tick / 10 + 96 > v.now
            {
                let t = blocked.entry(ev.at).or_default();
                *t = (*t).max(ev.tick / 10 + 96);
            }
        }
    }

    pub fn roads(&self, v: &View<'_>, from: TileCoord) -> Roads {
        let mut hazards = Vec::new();
        for (&p, &end) in &self.retreat.blocked {
            if near(from, p, 195) {
                hazards.push((p, if end > v.now + 10 { 21. } else { 15. }));
            }
        }
        for k in self.known.values() {
            if fort(k.kind) && near(from, k.at(), 195) {
                hazards.push((k.at(), 14.));
            }
        }
        for &(t, p) in self.losses.iter().rev().take(32) {
            if v.now < t + 42 && near(from, p, 180) {
                hazards.push((p, 12.));
            }
        }
        Roads(hazards)
    }
}

impl Roads {
    /// Greatest penetration into a danger area. Project the hazard
    /// onto the route segment. At the point of departure danger behind
    /// us is unavoidable, and we give preference to moving away.
    pub fn risk(&self, from: TileCoord, to: TileCoord) -> f64 {
        let dx = f64::from(to.x - from.x);
        let dy = f64::from(to.y - from.y);
        let norm = (dx * dx + dy * dy).max(1.);
        let mut worst: f64 = 0.;
        for &(p, radius) in &self.0 {
            let x = f64::from(p.x - from.x);
            let y = f64::from(p.y - from.y);
            let projection = (dx * x + dy * y) / norm;
            if projection <= 0. {
                continue;
            }
            let t = projection.min(1.);
            let a = x - dx * t;
            let b = y - dy * t;
            let d2 = a * a + b * b;
            if d2 < radius * radius {
                worst = worst.max(radius - d2.sqrt());
            }
        }
        worst
    }

    /// Sample either side of the direct road, preferring short
    /// deviations. Only the single chosen waypoint needs a move order.
    pub fn ride(
        &self,
        from: TileCoord,
        to: TileCoord,
        limit: f64,
        usable: impl Fn(TileCoord) -> bool,
    ) -> Ride {
        let distance = gap(from, to);
        let mut best = Ride { distance, risk: self.risk(from, to), via: None };
        if best.risk <= 0.5 || distance < 15. || distance >= limit {
            return best;
        }
        let dx = f64::from(to.x - from.x);
        let dy = f64::from(to.y - from.y);
        for offset in [19., -19., 27., -27., 38., -38., 43., -43., 56., -56.] {
            for f in [0.45, 0.18, 0.30, 0.72] {
                let p = TileCoord::new(
                    from.x + (dx * f - dy * offset / distance).round() as i32,
                    from.y + (dy * f + dx * offset / distance).round() as i32,
                );
                let cost = gap(from, p) + gap(p, to);
                if cost > limit || cost >= best.distance + best.risk * 15. {
                    continue;
                }
                let risk = self.risk(from, p).max(self.risk(p, to));
                if cost + risk * 15. < best.distance + best.risk * 15. && usable(p) {
                    best = Ride { distance: cost, risk, via: Some(p) };
                }
            }
        }
        best
    }
}
