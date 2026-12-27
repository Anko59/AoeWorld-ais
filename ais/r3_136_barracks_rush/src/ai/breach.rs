//! Bring the first rams to the workers' blockade. Only commit the machines
//! if we still have men there. Keep producing a reserve behind the siege.
use super::{Ai, Turn, near, toward};
use aoe_sdk::{BuildingKind as B, EntityId, TileCoord, Unit, distance_squared};

#[derive(Default)]
pub(super) struct Breach {
    town: Option<EntityId>,
    paid_until: u64,
    deadline: u64,
    pub(super) begun: bool,
    hit: bool,
}

impl Ai {
    /// Has the raid held a real foothold lately?
    pub(super) fn blockade(&self, now: u64) -> bool {
        self.breach.town.is_some() && self.breach.paid_until > now
    }

    pub(super) fn track_blockade(&mut self, turn: &Turn<'_>, town: EntityId, spot: TileCoord, men: &[Unit]) {
        if self.breach.begun || turn.world.seconds() > 2100 {
            return;
        }
        let here = men.iter().filter(|u| near(u.tile(), spot, 25)).count();
        if here >= 3 && self.rush.mark.is_some_and(|o| self.foe_strength(Some(o)) < here as f64 + 2.0) {
            self.breach.town = Some(town);
            self.breach.paid_until = turn.now + 65 * turn.hz;
        }
    }

    /// Keep a direct order on the building. A ram on attack-move can
    /// spend the whole siege chasing units or breaking houses.
    pub(super) fn bring_rams(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        men: &mut Vec<Unit>,
        enemies: &[Unit],
    ) -> bool {
        let now = turn.now;
        let hz = turn.hz;
        if !self.breach.begun && !self.blockade(now) {
            return false;
        }
        let Some(id) = self.breach.town else { return false };
        let Some(town) = self.known.get(&id).copied() else { return false };
        if town.kind != B::TownCenter || self.rush.mark != Some(town.owner) {
            return false;
        }
        let tc = town.center();
        let outside = men.iter().filter(|u| near(u.tile(), tc, 24)).count();
        if !self.breach.begun {
            if men.len() < 7 || outside < 3 || self.foe_strength(Some(town.owner)) > outside as f64 + 4.0 {
                return false;
            }
            self.breach.begun = true;
            self.breach.deadline = now + 430 * hz;
            eprintln!("{}s first siege at {tc:?}, {outside} holding", turn.world.seconds());
        }
        if now >= self.breach.deadline || (outside < 2 && !self.breach.hit) {
            return false;
        }
        self.breach.paid_until = now + 15 * hz;
        let mut rams = Vec::new();
        men.retain(|u| {
            if self.profile(u.kind()).siege {
                rams.push(*u);
                false
            } else { true }
        });
        let here: Vec<_> = men.iter().filter(|u| near(u.tile(), tc, 26)).copied().collect();
        let post = self.standable(turn.world, toward(tc, home, 14));
        let near_gate = rams.iter().filter(|u| near(u.tile(), tc, 18)).count();
        if near_gate >= 2 && here.len() >= 4 {
            self.breach.hit = true;
        }
        if self.breach.hit && rams.is_empty() { return false; }
        let shown = turn.world.building(id).is_some_and(|b| b.visible);
        let mut attack = Vec::new();
        let mut travel = Vec::new();
        for r in &rams {
            if r.state.attack_target == Some(id) {
                continue;
            }
            if self.breach.hit && shown && near(tc,r.tile(),21) {
                if self.due_unit(r.id(), now, 3 * hz) {
                    attack.push(r.id());
                }
            } else {
                travel.push(*r);
            }
        }
        let to = if self.breach.hit { self.standable(turn.world,tc) } else { post };
        self.march(turn, &travel, to, if self.breach.hit { 1 } else { 3 }, false);
        if self.breach.hit && rams.iter().any(|r| near(r.tile(),tc,8)) {
            let fighters: Vec<_> = enemies.iter()
                .filter(|u| u.is_military() && near(u.tile(),tc,14)).copied().collect();
            let guards = self.fight(turn, &here, &fighters, 13);
            let mut free = Vec::new();
            for u in &here {
                if guards.contains(&u.id()) || u.state.attack_target == Some(id) {
                    continue;
                }
                if fighters.is_empty() {
                    if shown && self.due_unit(u.id(),now,4*hz) { attack.push(u.id()); }
                } else {
                    free.push(*u);
                }
            }
            if let Some(enemy) = fighters.iter().min_by_key(|e| distance_squared(e.tile(),tc)) {
                self.march(turn, &free, enemy.tile(), 1, true);
            }
            men.retain(|u| !near(u.tile(),tc,26));
        }
        self.strike(turn,attack,id,true);
        true
    }
}
