//! How a raid is met, tried out on paper before anybody moves: every man of ours with the time he
//! needs to the fight, the arrows of the roof beside it, and three ways to go about it. Whoever
//! runs first into a great army dies alone; whoever waits too long loses the fields.
use super::foresight::{self, Outcome, Side};
use super::reckon::{self, Force};
use super::{Ai, gap};
use aoe_sdk::{TileCoord, Unit, UnitKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stance {
    /// Go at them now, those behind come after.
    Charge,
    /// Draw up out of reach and strike as one body.
    Gather,
    /// Under the arrows until more men are there.
    Hold,
}

/// Tiles a man on foot walks in a second.
const PACE: f64 = 0.95;

/// Our men by the time they need to `at`: who is there now, and four waves after them.
fn waves(men: &[Unit], at: TileCoord, head: f64) -> (Force, Vec<(f64, Force)>) {
    let mut now = Vec::new();
    let mut late: [Vec<Unit>; 4] = Default::default();
    for u in men {
        let away = (gap(u.tile(), at) - 6.0).max(0.0) / PACE - head;
        match away {
            t if t <= 5.0 => now.push(*u),
            t if t <= 15.0 => late[0].push(*u),
            t if t <= 35.0 => late[1].push(*u),
            t if t <= 70.0 => late[2].push(*u),
            t if t <= 140.0 => late[3].push(*u),
            _ => {}
        }
    }
    let later = [10.0, 25.0, 52.0, 105.0]
        .into_iter()
        .zip(&late)
        .filter(|(_, w)| !w.is_empty())
        .map(|(t, w)| (t, reckon::force(w)))
        .collect();
    (reckon::force(&now), later)
}

pub(super) fn balance(end: &Outcome) -> f64 {
    end.killed - end.lost + if end.won { 0.3 * end.kept } else { -0.25 * end.left }
}

impl Ai {
    /// The best of the three ways, and whether it wins.
    pub(super) fn stance(
        &self,
        men: &[Unit],
        foes: &[Unit],
        raid: TileCoord,
        town: TileCoord,
    ) -> (Stance, bool) {
        let theirs = Side { now: reckon::force(foes), ..Side::default() };
        let roof = |at: TileCoord| {
            let forts = self.roofs_near(at);
            (forts as f64 * 0.45).min(1.4)
        };
        let try_out = |at: TileCoord, head: f64| {
            let (now, later) = waves(men, at, head);
            let ours = Side { now, later, forts: roof(at) };
            foresight::play(&ours, &theirs)
        };
        let charge = try_out(raid, 0.0);
        // Twenty seconds to draw up: the fields burn meanwhile.
        let post = super::toward(raid, town, 13);
        let gather = try_out(post, 20.0);
        // Under the arrows a minute's walk of men has come up.
        let hold = try_out(town, 45.0);
        let burn = 0.12 * foresight::value(&theirs.now).min(60.0);
        let mut best = (balance(&charge), Stance::Charge, charge.won);
        for (score, way, won) in [
            (balance(&gather) - burn, Stance::Gather, gather.won),
            (balance(&hold) - burn * 2.0, Stance::Hold, hold.won),
        ] {
            if score > best.0 + 0.5 {
                best = (score, way, won);
            }
        }
        (best.1, best.2)
    }

    /// What forty spears do to the enemies seen lately, against what forty swords do to them.
    pub(super) fn spear_worth(&self, spear: UnitKind, sword: UnitKind) -> f64 {
        let foes = self.war.foe_kinds();
        let size: f64 = foes.values().sum();
        // Nobody seen: everybody comes with swords in the end.
        let foes = if size < 5.0 {
            Force::from([(sword, 40.0)])
        } else {
            foresight::scaled(&foes, 40.0 / size)
        };
        let theirs = Side { now: foes, ..Side::default() };
        let kills = |kind: UnitKind| {
            let ours = Side { now: Force::from([(kind, 40.0)]), ..Side::default() };
            foresight::play(&ours, &theirs).killed
        };
        kills(spear) / kills(sword).max(0.5)
    }

    /// How many of our Castles and Town Centers shoot at this place.
    fn roofs_near(&self, at: TileCoord) -> usize {
        self.roof_tiles.iter().filter(|r| super::near(**r, at, 9)).count()
    }

    /// The fewest helpers, nearest first, with whom the fight at `raid` is won clearly; all of them
    /// when nothing less will do.
    pub(super) fn helpers(
        &self,
        home: &[Unit],
        help: &[Unit],
        foes: &[Unit],
        raid: TileCoord,
    ) -> usize {
        let theirs = Side { now: reckon::force(foes), ..Side::default() };
        let forts = (self.roofs_near(raid) as f64 * 0.45).min(1.4);
        let mut men: Vec<Unit> = home.to_vec();
        let mut taken = 0;
        for part in [0.0, 0.15, 0.3, 0.45, 0.6, 0.8] {
            let want = (help.len() as f64 * part) as usize;
            men.extend_from_slice(&help[taken..want]);
            taken = want;
            let (now, later) = waves(&men, raid, 0.0);
            let end = foresight::play(&Side { now, later, forts }, &theirs);
            if end.won && end.lost < 0.8 * end.killed {
                return taken;
            }
        }
        help.len()
    }
}
