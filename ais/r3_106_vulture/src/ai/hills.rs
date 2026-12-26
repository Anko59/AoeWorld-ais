//! Compact field command: hold home, otherwise keep one massed host on one
//! producer until it falls.  The vulture module may override this on a collapse.
use super::{is_producer, is_wall, siege, Wave};
use aoe_sdk::{Building, EntityId, Event, Formation, Order, TileCoord, Unit, UnitKind as U,
    World, distance_squared as d2, program::Orders};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Hills { last: u64, alarm: Option<(TileCoord, u64)>, pushing: bool }

fn near(a: TileCoord, b: TileCoord, r: i32) -> bool { d2(a, b) <= i64::from(r * r) }
fn centre(units: &[Unit], fallback: TileCoord) -> TileCoord {
    if units.is_empty() { return fallback; }
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / units.len() as i64) as i32, (y / units.len() as i64) as i32)
}

impl Hills {
    pub fn describe(&self) -> String { format!("compact host {}", self.pushing) }

    pub fn observe(&mut self, w: &World, events: &[Event], _mine: &[Unit], _foes: &[Unit], now: u64) {
        for event in events {
            if let Event::UnderAttack { tile, attacker, .. } = *event {
                let animal = attacker.is_some_and(|id| w.animals().iter().any(|a| a.id == id));
                if !animal { self.alarm = Some((tile, now)); }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn command(&mut self, w: &World, o: &mut Orders, home: TileCoord,
        fighters: &[Unit], rams: &[Unit], _census: &[(U, u32)], foes: &[Unit],
        buildings: &[Building], now: u64, _minute: u64, wave: &mut Option<Wave>,
        recall_until: &mut u64, _last_ram: &mut u64)
    {
        if now < self.last + 2 { return; }
        self.last = now;
        let army: Vec<Unit> = fighters.iter().chain(rams.iter()).copied()
            .filter(|u| u.commanded_by().is_none()).collect();
        if army.is_empty() { *wave = None; return; }
        let at = centre(&army, home);
        let threats: Vec<Unit> = foes.iter().copied().filter(|e| near(e.tile(), home, 34)).collect();
        if !threats.is_empty() || self.alarm.is_some_and(|(_, at)| now < at + 8) {
            *wave = None;
            self.pushing = false;
            let target = threats.iter().min_by_key(|e| d2(e.tile(), home)).map_or(home, Unit::tile);
            self.march(w, o, &army, target, 4, true);
            o.focus_view(Some(target));
            return;
        }
        if fighters.len() < 28 || now < *recall_until {
            self.march(w, o, &army, home, 14, false);
            o.focus_view(Some(home));
            return;
        }
        if wave.is_some_and(|v| army.len() * 2 < v.peak) {
            *wave = None;
            self.pushing = false;
            *recall_until = now + 25;
            self.march(w, o, &army, home, 8, false);
            return;
        }
        if wave.is_none() {
            let target = self.select(w, at, home, buildings, foes);
            *wave = target.map(|at| Wave { target: at, ordered: now, peak: army.len() });
            self.pushing = false;
        }
        let Some(mut current) = *wave else {
            self.march(w, o, &army, home, 12, false);
            return;
        };
        let exists = buildings.iter().any(|b| near(b.center(), current.target, 6) && !is_wall(b.kind()));
        if !exists {
            if let Some(target) = self.select(w, at, home, buildings, foes) {
                current.target = target;
                current.ordered = now;
                current.peak = army.len();
                *wave = Some(current);
            } else {
                *wave = None;
                self.march(w, o, &army, current.target, 8, true);
                o.focus_view(Some(current.target));
                return;
            }
        }
        if now > current.ordered + 90 {
            *wave = None;
            *recall_until = now + 20;
            self.march(w, o, &army, home, 8, false);
            return;
        }
        let structure = buildings.iter().filter(|b|
            near(b.center(), current.target, 7) && !is_wall(b.kind()))
            .min_by_key(|b| d2(b.center(), at));
        let ids: Vec<EntityId> = army.iter().map(Unit::id).collect();
        if let Some(b) = structure {
            for part in ids.chunks(45) {
                o.send(Order::AttackSelection { units: part.to_vec(), target: b.id() });
            }
            self.pushing = true;
        } else {
            self.march(w, o, &army, current.target, 7, true);
        }
        o.focus_view(Some(current.target));
    }

    fn select(&self, w: &World, at: TileCoord, home: TileCoord,
        buildings: &[Building], foes: &[Unit]) -> Option<TileCoord> {
        buildings.iter().filter(|b| is_producer(b.kind()) && !is_wall(b.kind()))
            .min_by_key(|b| {
                let defenders = foes.iter().filter(|u| u.owner() == b.owner() && near(u.tile(), b.center(), 35)).count();
                (defenders * 30, d2(b.center(), at) + d2(b.center(), home) / 3, b.id())
            }).map(|b| b.center()).or_else(|| {
                let (width, height) = w.map_size();
                Some(TileCoord::new(width - 1 - home.x, height - 1 - home.y))
            })
    }

    fn march(&self, w: &World, o: &mut Orders, army: &[Unit], to: TileCoord, slack: i32, attack: bool) {
        let (width, height) = w.map_size();
        let to = TileCoord::new(to.x.clamp(1, width - 2), to.y.clamp(1, height - 2));
        let mut groups: BTreeMap<(i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in army {
            if near(u.tile(), to, slack) { continue; }
            groups.entry((u.tile().x.div_euclid(25), u.tile().y.div_euclid(25)))
                .or_default().push(u.id());
        }
        for ids in groups.into_values() {
            for part in ids.chunks(45) {
                o.send(Order::FormationMove { units: part.to_vec(), formation: Formation::Box,
                    to, queued: false, attack_move: attack });
            }
        }
    }
}
