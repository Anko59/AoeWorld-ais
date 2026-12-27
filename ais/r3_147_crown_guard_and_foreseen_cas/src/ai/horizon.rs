//! The town played ten minutes ahead, as in outlook.rs of r3_127, but with two more questions: how
//! many Town Centers it shall have, and when it turns from Villagers to soldiers (one weight for
//! the next four minutes, another for the time after). The ways are too many to try all, so three
//! starting points are improved one question after another until nothing gets better.
use super::{Ai, Turn, foresight};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, ResourceKind as R, TileCoord, Unit, UnitTask,
};

/// One way to run the town.
#[derive(Clone, Copy, Debug)]
pub struct Course {
    /// Shares of the hands on wood and gold; stone has two in a hundred and food the rest.
    pub wood: f64,
    pub gold: f64,
    /// Soldiers for each Villager before the next Villager is paid: now, and after four minutes.
    pub men: f64,
    pub later: f64,
    /// Town Centers to have.
    pub towns: usize,
    pub score: f64,
    /// Until when it holds.
    pub until: u64,
}

#[derive(Clone, Copy)]
struct Town {
    hands: f64,
    men: f64,
    barracks: f64,
    towns: f64,
    /// Seconds until the Town Center that is being built stands.
    rising: f64,
    fields: f64,
    /// Hands that wild food and boats employ.
    wild: f64,
    /// Hands that find a place at our mines.
    mine: f64,
    stock: [f64; 3],
    stone: f64,
    /// Free places in Houses.
    room: f64,
    crowd: f64,
}

struct Climate {
    /// What one hand brings in a minute: food, wood, gold.
    yields: [f64; 3],
    minute: f64,
    /// The army of the strongest neighbour we saw.
    foe: f64,
    /// An age or a study that is saved for: food and gold.
    debt: [f64; 2],
}

const STEP: f64 = 10.0;
const STEPS: usize = 60;
const TURNING: usize = 24;

fn run(mut t: Town, c: &Climate, way: &Course) -> f64 {
    let part = STEP / 60.0;
    let food_share = 0.98 - way.wood - way.gold;
    let mut debt = c.debt;
    let (mut hatch, mut drill) = (0.0_f64, 0.0_f64);
    let mut shame = 0.0;
    for i in 0..STEPS {
        // --- The harvest. Who finds no field and no mine cuts wood, but badly.
        let eaters = (t.hands * food_share).min(t.fields + t.wild);
        let miners = (t.hands * way.gold).min(t.mine);
        let spare = t.hands * (food_share + way.gold) - eaters - miners;
        let fed = eaters * c.yields[0] * part;
        t.stock[0] += fed - t.men * part;
        t.stock[1] += (t.hands * way.wood + spare * 0.5) * c.yields[1] * part;
        t.stock[2] += miners * c.yields[2] * part;
        // A field gives some three hundred food for its sixty wood.
        t.stock[1] -= fed * (t.fields / (t.fields + t.wild).max(1.0)) * 0.2;
        // New mines are found with the years, and with every new town.
        t.mine += (3.0 + t.towns) * part;
        if t.rising > 0.0 {
            t.rising -= STEP;
            if t.rising <= 0.0 {
                t.towns += 1.0;
            }
        }

        // --- What is paid first.
        for (at, slot) in [(0, 0), (1, 2)] {
            if debt[at] > 0.0 {
                let pay = t.stock[slot].max(0.0).min(debt[at]) * 0.6;
                t.stock[slot] -= pay;
                debt[at] -= pay;
            }
        }
        let weight = if i < TURNING { way.men } else { way.later };
        let owed = t.men < weight * t.hands;
        drill = (drill + t.barracks * STEP / 21.0).min(t.barracks * 2.0);
        hatch = (hatch + t.towns * STEP / 25.0).min(t.towns * 2.0);
        let train = |t: &mut Town, drill: &mut f64| {
            let n = drill
                .min(t.stock[0] / 60.0)
                .min((t.stock[2] / 20.0).max(t.stock[1] / 35.0 * 0.5))
                .min(t.room)
                .max(0.0);
            let gold = n.min(t.stock[2].max(0.0) / 20.0);
            t.stock[0] -= n * 58.0;
            t.stock[2] -= gold * 20.0;
            t.stock[1] -= (n - gold) * 25.0;
            // Pikes for want of gold are half a sword against swords.
            t.men += gold + (n - gold) * 0.6;
            t.room -= n;
            *drill -= n;
        };
        if owed {
            train(&mut t, &mut drill);
        }
        if !owed || t.stock[0] > 260.0 {
            let n = hatch
                .min(t.stock[0] / 50.0)
                .min(t.room)
                .min(t.crowd - t.hands)
                .max(0.0);
            t.stock[0] -= n * 50.0;
            t.hands += n;
            t.room -= n;
            hatch -= n;
        }
        // --- Planks: Houses, fields, towns, Barracks, camps.
        let need = 3.0 + 2.0 * (t.barracks + t.towns) - t.room;
        if need > 0.0 {
            let n = need.min(25.0).min(t.stock[1].max(0.0) / 5.0);
            t.stock[1] -= n * 5.0;
            t.room += n;
        }
        let bare = t.hands * food_share - t.fields - t.wild;
        if bare > 0.0 {
            let n = bare.min(3.0 + t.towns * 0.5).min(t.stock[1].max(0.0) / 60.0);
            t.stock[1] -= n * 60.0;
            t.fields += n;
        }
        let founding = t.rising <= 0.0 && t.towns < way.towns as f64;
        if founding && t.barracks >= 2.0 {
            // Stone that is not there comes from the Market.
            let lack = (100.0 - t.stone).max(0.0) * 1.5;
            if t.stock[1] >= 275.0 && t.stock[2] >= lack {
                t.stock[1] -= 275.0;
                t.stock[2] -= lack;
                t.stone = (t.stone - 100.0).max(0.0);
                t.rising = 80.0;
            }
        } else if t.stock[1] > 175.0 && t.barracks < (t.hands / 9.0).clamp(3.0, 24.0) {
            t.stock[1] -= 175.0;
            t.barracks += 1.0;
        }
        if t.hands > 40.0 {
            // A camp of a hundred planks for every fourteen new hands.
            t.stock[1] -= hatch.min(1.0) * 4.0;
        }
        if !owed {
            train(&mut t, &mut drill);
        }
        // --- Whoever is weaker than his neighbours pays for it, the sooner the dearer.
        let ahead = (i + 1) as f64 * part;
        let want =
            (foresight::usual(c.minute + ahead) * 0.9).max(c.foe * (1.0 + 0.05 * ahead));
        // A town spread wide is harder to hold.
        let gone = (want + 2.0 * (t.towns - 3.0).max(0.0) - t.men).max(0.0);
        shame += gone * part * if ahead < 1.0 { 0.0 } else { 0.22 };
    }
    let left = (t.stock[0].max(0.0) + t.stock[2].max(0.0)).min(2000.0) / 160.0
        + t.stock[1].clamp(0.0, 600.0) / 240.0;
    t.men + 0.75 * t.hands + 1.5 * t.barracks + left - shame
}

const WOOD: [f64; 8] = [0.13, 0.17, 0.21, 0.25, 0.29, 0.34, 0.39, 0.45];
const GOLD: [f64; 7] = [0.05, 0.08, 0.12, 0.16, 0.20, 0.24, 0.29];
const MEN: [f64; 7] = [0.12, 0.2, 0.33, 0.5, 0.7, 0.9, 1.2];

/// Improves one way, question after question.
fn climb(town: Town, c: &Climate, mut best: Course, most: usize) -> Course {
    best.score = run(town, c, &best);
    for _ in 0..3 {
        let before = best.score;
        let base = best;
        for wood in WOOD {
            for gold in GOLD {
                let score = run(town, c, &Course { wood, gold, ..base });
                if score > best.score {
                    best = Course { wood, gold, score, ..base };
                }
            }
        }
        let base = best;
        for men in MEN {
            for later in MEN {
                let score = run(town, c, &Course { men, later, ..base });
                if score > best.score {
                    best = Course { men, later, score, ..base };
                }
            }
        }
        let base = best;
        for towns in (town.towns as usize)..=most {
            let score = run(town, c, &Course { towns, ..base });
            if score > best.score {
                best = Course { towns, score, ..base };
            }
        }
        if best.score < before + 0.2 {
            break;
        }
    }
    best
}

impl Ai {
    /// Looks ahead every ten seconds; keeps its course unless another one is clearly better.
    #[allow(clippy::too_many_arguments)]
    pub fn look_ahead(
        &mut self,
        turn: &Turn<'_>,
        eco: &Economy,
        villagers: &[Unit],
        buildings: &[Building],
        home: TileCoord,
        crowd: usize,
        debt: [f64; 2],
    ) {
        if self.course.is_some_and(|c| turn.now < c.until) {
            return;
        }
        let n = villagers.len().max(1) as f64;
        let mut jobs = [0.0_f64; 3];
        for v in villagers {
            match v.state.gathering {
                Some(R::Wood) => jobs[1] += 1.0,
                Some(R::Gold) => jobs[2] += 1.0,
                Some(R::Food) => jobs[0] += 1.0,
                _ if v.state.task == UnitTask::Farming => jobs[0] += 1.0,
                _ => {}
            }
        }
        // What our own hands really bring, half trusted.
        let usual = [17.0, 21.0, 20.0];
        for i in 0..3 {
            let seen = eco.state.recent_deliveries[i] as f64 / jobs[i].max(3.0);
            let seen =
                if jobs[i] < 3.0 { usual[i] } else { seen.clamp(usual[i] * 0.5, usual[i] * 1.6) };
            let old = if self.yields[i] > 0.0 { self.yields[i] } else { usual[i] };
            self.yields[i] = old * 0.8 + (seen * 0.6 + usual[i] * 0.4) * 0.2;
        }
        let count = |kind: B| {
            buildings.iter().filter(|b| b.kind() == kind && b.complete()).count() as f64
        };
        let all = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count() as f64;
        let (land, _) = self.wild_food(turn, home);
        let boats = turn.view.boats as f64;
        let s = eco.stockpile();
        let towns = count(B::TownCenter).max(1.0);
        let town = Town {
            hands: n,
            men: self.men.len() as f64,
            barracks: count(B::Barracks),
            towns,
            rising: if all(B::TownCenter) > towns { 60.0 } else { 0.0 },
            fields: count(B::Farm),
            wild: f64::from(land / 120).min(10.0) + boats,
            mine: self.gold_room as f64 + 2.0,
            stock: [f64::from(s.food), f64::from(s.wood), f64::from(s.gold)],
            stone: f64::from(s.stone),
            room: eco.free_population() as f64,
            crowd: crowd as f64,
        };
        let climate = Climate {
            yields: self.yields,
            minute: turn.world.seconds() as f64 / 60.0,
            foe: self.foe_strength(None).min(400.0),
            debt: if eco.age() == Age::Castle {
                [debt[0].max(250.0), debt[1].max(200.0)]
            } else {
                [200.0, 150.0]
            },
        };
        let most = (towns as usize + 2).clamp(2, 9);
        let way = |wood, gold, men, later, towns| {
            Course { wood, gold, men, later, towns, score: 0.0, until: 0 }
        };
        let here = towns as usize;
        let mut best = climb(town, &climate, way(0.25, 0.16, 0.33, 0.5, here), most);
        for start in [way(0.34, 0.12, 0.2, 0.7, most), way(0.21, 0.24, 0.7, 0.7, here)] {
            let other = climb(town, &climate, start, most);
            if other.score > best.score {
                best = other;
            }
        }
        if let Some(mut old) = self.course {
            old.score = run(town, &climate, &old);
            if old.score * 1.015 + 0.3 > best.score {
                best = old;
            }
        }
        best.until = turn.now + 10 * turn.hz;
        self.course = Some(best);
    }
}
