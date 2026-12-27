//! A page lives longer than a sighting. Only pages touched by the current
//! observation have their counts reset. Do not equate loss of vision with death.
use super::{Ai, Known, dangerous, gap, near, trains};
use aoe_sdk::{BuildingKind as B, PlayerId, EntityId, TileCoord as P, Unit, UnitKind as U, World, rules};
use std::collections::BTreeMap;

#[derive(Clone,Copy,Default)]
pub struct Profile {
    pub naval:bool,
    pub siege:bool,
    pub ranged:bool,
    pub pike:bool,
    pub horse:bool,
    pub value:f32,
    age:u8,
}

#[derive(Default)]
pub struct Page {
    pub anchor:Option<P>,
    pub distance:f32,
    pub towns:usize,
    pub castles:usize,
    pub schools:usize,
    pub seen:u64,
    pub age:u8,
    pub troops:usize,
    pub power:f32,
    pub away:f32,
    pub pikes:usize,
    pub battle:Option<(PlayerId,u64)>,
    pub raid:u64,
    pub lost:u32,
    pub lost_v:u32,
    pub lost_tc:u64,
    pub blocked:u64,
    pub patrol:u64,
    pub witness:Option<(P,u64)>,
    last_army:u64,
    peak:f32,
    peak_at:u64,
    recent:f32,
    last_loss:u64,
}
impl Page {
    fn survivor_estimate(&self, now:u64)->f32 {
        self.peak * (1.-now.saturating_sub(self.peak_at) as f32/5400.).max(0.)
    }
    pub fn losses(&self,now:u64)->f32 {
        self.recent*(1.-now.saturating_sub(self.last_loss) as f32/1700.).max(0.)
    }
    // Estimate strength at the target, then value a short crossing and
    // opportunities that will expire when the field army returns.
    pub fn bid(&self,now:u64,me:Option<PlayerId>,rams:bool)->(f32,f32) {
        let fresh=now.saturating_sub(self.last_army)<700;
        let outside=self.battle.is_some_and(|(other,t)| Some(other)!=me && now<t+1150);
        let away=if fresh {self.away} else {0.};
        let shown=if fresh {self.power} else {0.};
        let dead=self.losses(now);
        let old=now.saturating_sub(self.seen) as f32 / 600.;
        let expected=match self.age {
            0=>2.,1=>5.,2=>10.,_=>18.
        } + self.schools.min(16) as f32*1.35;
        let unseen=(expected-dead*0.8).max(0.)+old.min(8.);
        let army=shown.max(self.survivor_estimate(now)).max(unseen);
        let home=(army-away*if outside {0.8} else {0.53}).max(0.);
        let fort=(self.castles.min(3)*10+self.towns.min(4)*4) as f32;
        let risk=home+fort*if rams {0.46} else {1.15}+if fresh {self.pikes as f32*0.52} else {0.};
        let broken=if self.lost_tc>0 && self.lost_tc+1500>now {20.} else {0.};
        let chance=dead.min(30.)+away.min(20.)*0.6+broken+if outside {18.} else {0.};
        let value=self.distance*0.78 + risk*1.45 -chance
            + if self.towns==0 && self.schools==0 {21.} else {0.}
            - if self.raid>0 && self.raid+1350>now {21.} else {0.};
        (value,risk)
    }
}

#[derive(Default)]
pub struct Book {
    ids:BTreeMap<PlayerId,usize>,
    pub pages:Vec<Page>,
    profiles:BTreeMap<u16,Profile>,
    pub pikes:bool,
    pub horses:bool,
    pub scanned:u64,
    pub active:Vec<usize>,
}
impl Book {
    pub fn describe(&self)->String {
        format!("rivals {} visible {} deaths {}",self.pages.len(),self.active.len(),
            self.pages.iter().map(|p| p.lost).sum::<u32>())
    }
    pub fn index(&mut self,owner:PlayerId)->usize {
        if let Some(i)=self.ids.get(&owner) {return *i}
        let i=self.pages.len();
        self.ids.insert(owner,i);
        self.pages.push(Page::default());
        i
    }
    pub fn traits(&mut self,k:U)->Profile {
        *self.profiles.entry(k as u16).or_insert_with(|| {
            let p=rules::unit_profile(k);
            let value=match k {
                U::Paladin=>2.75,U::Cavalier=>2.15,U::Knight=>1.85,
                U::HeavyCavalryArcher=>1.6,U::CavalryArcher=>1.3,
                U::Champion=>1.45,U::TwoHandedSwordsman=>1.22,
                U::Scout|U::Militia|U::Skirmisher=>0.55,
                U::Spearman|U::Archer|U::ManAtArms=>0.72,
                U::BatteringRam|U::SiegeRam|U::CappedRam=>0.45,
                U::Arbalester|U::Hussar=>1.2,_=>1.
            };
            Profile {naval:p.naval,siege:p.siege,ranged:p.range>=3,
                pike:p.line==U::Spearman,horse:rules::unit_counter_bonus(U::Spearman,k)>5,
                age:p.age as u8,value}
        })
    }
    pub fn broken(&mut self,owner:PlayerId,kind:B,now:u64) {
        let i=self.index(owner);
        if kind==B::TownCenter {self.pages[i].lost_tc=now}
        if trains(kind) { self.scanned=0; }
    }
    pub fn loss(&mut self,owner:PlayerId,k:U,now:u64) {
        let i=self.index(owner);
        let p=self.traits(k);
        let r=&mut self.pages[i];
        r.seen=now;
        if k==U::Villager {r.lost_v+=1;return}
        if p.naval {return}
        r.lost+=1;
        r.peak=(r.survivor_estimate(now)-p.value).max(0.);
        r.peak_at=now;
        r.recent=r.losses(now)+p.value;
        r.last_loss=now;
        r.power=(r.power-p.value).max(0.);
        r.troops=r.troops.saturating_sub(1);
    }
}

#[derive(Clone,Copy)]
pub struct Contact {
    pub i:usize, pub tile:P, pub value:f32,
    pub town:Option<usize>, pub id:EntityId, pub siege:bool
}

impl Ai {
    // Refresh the expensive building view independently of army observations.
    // The SDK retains fogged foundations. Only keep strategic sites and one
    // fallback address per owner for isolated worker sightings.
    pub(super) fn remember(&mut self,w:&World) {
        let now=w.tick();
        let Some(home)=self.home else {return};
        self.book.scanned=now;
        let mut sites=BTreeMap::new();
        for r in &mut self.book.pages {
            r.anchor=None;
            r.towns=0;
            r.castles=0;
            r.schools=0;
            r.distance=1e6;
        }
        for b in w.known_enemy_buildings() {
            if self.bad_target(b.id()) {continue}
            let i=self.book.index(b.owner());
            let k=b.kind();
            let at=b.center();
            let r=&mut self.book.pages[i];
            if b.visible {r.seen=now}
            if !trains(k) && !matches!(k,B::WatchTower|B::GuardTower|B::Keep|B::Mill|B::LumberCamp|B::MiningCamp) {
                continue
            }
            r.age=r.age.max(rules::building_required_age(k) as u8);
            let d=self.towns.iter().map(|t|gap(at,*t) as f32).fold(gap(at,home) as f32,f32::min);
            let first=r.anchor.is_none() || k==B::TownCenter && r.towns==0
                || trains(k) && r.schools==0 && r.towns==0;
            if first || d<r.distance && (k==B::TownCenter || r.towns==0 && (r.schools==0 || trains(k))) {
                r.distance=d;
                r.anchor=Some(at);
            }
            match k {
                B::TownCenter=>r.towns+=1,
                B::Castle=>r.castles+=1,
                _ if trains(k)=>r.schools+=1,
                _=>()
            }
            sites.insert(b.id(), Known{owner:i as u64,kind:k,area:b.footprint()});
        }
        for (id,k) in &self.known {
            if k.kind==B::TownCenter && !sites.contains_key(id) && !self.bad_target(*id) {
                self.taken_towns.push((k.center(),now));
            }
        }
        self.known=sites;
    }

    pub(super) fn contacts(&mut self,w:&World,enemies:&[Unit])->Vec<Contact> {
        let now=w.tick();
        self.book.active.clear();
        let mut contacts=Vec::with_capacity(enemies.len());
        let (mut horses,mut pikes,mut attacks)=(0,0,0);
        for u in enemies {
            let i=self.book.index(u.owner());
            let p=self.book.traits(u.kind());
            let at=u.tile();
            let r=&mut self.book.pages[i];
            r.seen=now;
            r.age=r.age.max(p.age);
            if u.kind()==U::Villager {r.witness=Some((at,now))}
            if p.naval || !dangerous(w,u) {continue}
            if r.last_army!=now {
                self.book.active.push(i);
                r.last_army=now;
                r.power=0.;
                r.troops=0;
                r.away=0.;
                r.pikes=0;
            }
            let value=p.value*(0.25+0.75*u.health());
            r.troops+=1;
            r.power+=value;
            r.pikes+=usize::from(p.pike);
            pikes+=usize::from(p.pike);
            horses+=usize::from(p.horse);
            if r.anchor.is_some_and(|base| !near(base,at,35)) {r.away+=value}
            if attacks<64 && let Some(id)=u.state.attack_target {
                attacks+=1;
                if let Some(other)=w.unit(id).map(|t| t.owner()).or_else(||w.building(id).map(|b| b.owner())) {
                    r.battle=Some((other,now));
                }
            }
            let town=self.towns.iter().enumerate().filter(|(_,t)|near(**t,at,31))
                .min_by_key(|(_,t)|aoe_sdk::distance_squared(**t,at)).map(|(i,_)|i);
            if town.is_some() {r.raid=now}
            contacts.push(Contact{i,tile:at,value,town,id:u.id(),siege:p.siege});
        }
        for i in &self.book.active {
            let r=&mut self.book.pages[*i];
            if r.power>=r.survivor_estimate(now) {
                r.peak=r.power;
                r.peak_at=now;
            }
        }
        if contacts.len()>=4 {
            self.book.horses=horses*3>=contacts.len();
            self.book.pikes=pikes*5>=contacts.len();
        }
        contacts
    }
}
