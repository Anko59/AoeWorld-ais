//! The answer to a broken raid: whose army lies dead before our gate cannot stop half as many for
//! some minutes. That is the moment to march at him, and the play of `foresight` is told so.
//! (Raids counted as in r3_126.) And what lies under the arrows of enemy forts.
use super::{Ai, Turn, near};
use aoe_sdk::{BuildingKind as B, TileCoord, Unit, UnitKind, World};
use std::collections::BTreeMap;

/// A raid on our land while it lasts.
#[derive(Clone, Copy)]
struct Wave {
    owner: u64,
    peak: f64,
    last: u64,
    /// Enemy soldiers dead before it began.
    killed: u32,
}

#[derive(Default)]
pub struct Blow {
    wave: Option<Wave>,
    /// The realm whose army broke on us, and until when we strike back.
    debt: Option<(u64, u64)>,
    pub struck: u32,
}

impl Blow {
    pub fn debtor(&self) -> Option<u64> {
        self.debt.map(|d| d.0)
    }

    pub fn paid(&mut self) {
        self.debt = None;
        self.struck += 1;
    }
}

/// How far from its middle a building's arrows reach, with a tile to spare.
fn arrows(kind: B) -> i32 {
    match kind {
        B::Castle => 12,
        B::TownCenter => 9,
        B::WatchTower | B::GuardTower | B::Keep => 10,
        _ => 0,
    }
}

impl Ai {
    /// Whether enemy arrows from buildings reach this tile.
    pub fn covered(&self, at: TileCoord) -> bool {
        self.known.values().any(|k| {
            let reach = arrows(k.kind);
            reach > 0 && near(k.center(), at, reach)
        })
    }

    /// What the soldiers under our roofs are worth.
    pub fn hidden_guard(&mut self, world: &World) -> f64 {
        let mut kinds: Vec<UnitKind> = Vec::new();
        for kind in [B::Castle, B::TownCenter] {
            for b in world.my_complete_buildings(Some(kind)) {
                kinds.extend(b.garrison().iter().map(|g| g.kind));
            }
        }
        kinds.retain(|k| *k != UnitKind::Villager && *k != UnitKind::Steward);
        kinds.into_iter().map(|k| self.profile(k).worth).sum()
    }

    /// Follows the raid on our land, and names its realm the debtor when it has broken.
    pub fn reckon_wave(&mut self, turn: &Turn<'_>, armed: &[Unit], danger: f64, guard: f64) {
        let (now, hz) = (turn.now, turn.hz);
        if self.blow.debt.is_some_and(|(_, until)| now >= until) {
            self.blow.debt = None;
        }
        if danger > 4.0 && !armed.is_empty() {
            let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
            for e in armed {
                let owner = self.owner_index(e.owner());
                *sums.entry(owner).or_default() += self.profile(e.kind()).worth;
            }
            let who = sums.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
            if let Some((owner, _)) = who {
                let killed = self.killed[1];
                let wave =
                    self.blow.wave.get_or_insert(Wave { owner, peak: 0.0, last: now, killed });
                if danger > wave.peak {
                    wave.peak = danger;
                    wave.owner = owner;
                }
                wave.last = now;
            }
            return;
        }
        let Some(wave) = self.blow.wave.filter(|w| now > w.last + 12 * hz) else { return };
        self.blow.wave = None;
        let dead = self.killed[1].saturating_sub(wave.killed);
        if wave.peak >= 7.0 && f64::from(dead) > wave.peak * 0.45 && guard > 8.0 {
            eprintln!(
                "{}s a raid of {:.0} by {} broke, {dead} dead, guard {guard:.0}",
                turn.world.seconds(),
                wave.peak,
                wave.owner
            );
            self.blow.debt = Some((wave.owner, now + 200 * hz));
        }
    }
}
