//! The town played ten minutes ahead. Six hundred courses are run on paper every ten seconds with
//! the prices, queues, fields, Houses and Barracks of the real town and with the yield that our own
//! hands brought: how the hands are divided, how many soldiers come before the next Villager,
//! WHEN the Imperial Age is paid and whether another Town Center is worth its planks. The course
//! that ends strongest without being weaker than the neighbours on the way is taken.
//! (Hands and soldiers from Foreseen Castle Tide, r3_127; the ages and towns are new: a fixed rule
//! of 68 Villagers and 24 men left the parent in the Castle Age for ever once it was raided.)
use super::{Ai, Turn, foresight};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, ResourceKind as R, TileCoord, Unit, UnitKind as U,
    UnitTask,
};

/// One way to run the town.
#[derive(Clone, Copy, Debug)]
pub struct Course {
    /// Shares of the hands on wood and gold; stone has two in a hundred and food the rest.
    pub wood: f64,
    pub gold: f64,
    /// Soldiers for each Villager before the next Villager is paid.
    pub men: f64,
    /// Whether the Imperial Age is saved for now.
    pub crown: bool,
    /// Whether another Town Center is founded.
    pub town: bool,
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
    fields: f64,
    /// Hands that wild food and boats employ.
    wild: f64,
    /// Hands that find a place at our mines.
    mine: f64,
    stock: [f64; 3],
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
    /// Studies that are saved for in any case: food and gold.
    debt: [f64; 2],
    /// What the Imperial Age costs from here, or nothing when it is out of the question.
    crown: Option<[f64; 2]>,
    /// The Imperial Age is reached or on its way.
    crowned: bool,
}

const STEP: f64 = 12.0;
const STEPS: usize = 50;
/// What two-handed swords, iron and mail of the last age make of a man.
const STEEL: f64 = 1.45;

fn run(mut t: Town, c: &Climate, way: &Course) -> f64 {
    let part = STEP / 60.0;
    let food_share = 0.98 - way.wood - way.gold;
    let mut debt = c.debt;
    // First the age, then two and a half minutes of study, then the steel, then better men.
    let mut stage = u8::from(c.crowned) * 2;
    let mut wait = 0.0;
    if way.crown
        && let Some(price) = c.crown
    {
        debt = [debt[0] + price[0], debt[1] + price[1]];
        stage = 1;
    }
    let mut steel: f64 = if c.crowned { 1.2 } else { 1.0 };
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
        // New mines are found with the years, one place in a few seconds.
        t.mine += 5.0 * part;

        // --- What is paid first.
        for (at, slot) in [(0, 0), (1, 2)] {
            if debt[at] > 0.0 {
                let pay = t.stock[slot].max(0.0).min(debt[at]) * 0.7;
                t.stock[slot] -= pay;
                debt[at] -= pay;
            }
        }
        if stage > 0 && debt[0] + debt[1] < 30.0 {
            wait += STEP;
            if stage == 1 && wait >= 190.0 {
                // Two swords and the last mail and iron cost about as much as the age.
                (stage, wait, debt) = (2, 0.0, [1000.0, 700.0]);
            } else if stage == 2 && wait >= 90.0 {
                (stage, steel) = (3, STEEL);
            }
        }
        let owed = t.men * steel < way.men * t.hands;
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
            t.men += n;
            t.room -= n;
            *drill -= n;
        };
        if owed {
            train(&mut t, &mut drill);
        }
        if !owed || t.stock[0] > 260.0 {
            let n = hatch.min(t.stock[0] / 50.0).min(t.room).min(t.crowd - t.hands).max(0.0);
            t.stock[0] -= n * 50.0;
            t.hands += n;
            t.room -= n;
            hatch -= n;
        }
        // --- Planks: Houses, fields, Barracks, towns.
        let need = 3.0 + 2.0 * (t.barracks + t.towns) - t.room;
        if need > 0.0 {
            let n = need.min(25.0).min(t.stock[1].max(0.0) / 5.0);
            t.stock[1] -= n * 5.0;
            t.room += n;
        }
        let bare = t.hands * food_share - t.fields - t.wild;
        if bare > 0.0 {
            let n = bare.min(3.6).min(t.stock[1].max(0.0) / 60.0);
            t.stock[1] -= n * 60.0;
            t.fields += n;
        }
        if t.stock[1] > 175.0 && t.barracks < (t.hands / 9.0).clamp(3.0, 28.0) {
            t.stock[1] -= 175.0;
            t.barracks += 1.0;
        }
        if way.town && t.stock[1] > 300.0 && t.towns < (1.0 + t.hands / 24.0).min(6.0) {
            t.stock[1] -= 275.0;
            t.stock[2] -= 60.0;
            t.towns += 1.0;
            t.crowd = (t.crowd + 60.0).min(440.0);
        }
        if !owed {
            train(&mut t, &mut drill);
        }
        // --- Whoever is weaker than his neighbours pays for it, the sooner the dearer.
        let ahead = (i + 1) as f64 * part;
        let want =
            (foresight::usual(c.minute + ahead) * 0.95).max(c.foe * (1.0 + 0.05 * ahead));
        let gone = (want - t.men * steel).max(0.0);
        if ahead >= 1.0 {
            shame += gone * part * 0.2;
        }
    }
    let left = (t.stock[0].max(0.0) + t.stock[2].max(0.0)).min(2000.0) / 160.0
        + t.stock[1].clamp(0.0, 600.0) / 240.0;
    t.men * steel + 0.75 * t.hands + 1.5 * t.barracks + left - shame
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
        crown: Option<[f64; 2]>,
        crowned: bool,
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
        let (land, _) = self.wild_food(turn, home);
        let boats = turn.world.my_units(Some(U::FishingShip)).len() as f64;
        let s = eco.stockpile();
        let town = Town {
            hands: n,
            men: self.men.len() as f64,
            barracks: count(B::Barracks),
            towns: count(B::TownCenter).max(1.0),
            fields: count(B::Farm),
            wild: f64::from(land / 120).min(10.0) + boats,
            mine: self.gold_room as f64 + 2.0,
            stock: [f64::from(s.food), f64::from(s.wood), f64::from(s.gold)],
            room: f64::from(eco.free_population()),
            crowd: crowd as f64,
        };
        let climate = Climate {
            yields: self.yields,
            minute: turn.world.seconds() as f64 / 60.0,
            foe: self.foe_strength(None).min(400.0),
            // Without the price of the steel in it the plan sent too few to the gold: Long Swords
            // still fought at minute 80 of the first game.
            debt: if eco.age() == Age::Castle {
                [250.0, 200.0]
            } else {
                [200.0 + self.steel_due[0], 150.0 + self.steel_due[1]]
            },
            crown,
            crowned,
        };
        let crowns: &[bool] = if crown.is_some() { &[false, true] } else { &[false] };
        let mut best: Option<Course> = None;
        for wood in [0.16, 0.21, 0.26, 0.32, 0.40] {
            for gold in [0.05, 0.10, 0.15, 0.20, 0.27] {
                for men in [0.2, 0.33, 0.5, 0.7, 1.0, 1.5] {
                    for town_too in [false, true] {
                        for crown in crowns {
                            let mut way = Course {
                                wood, gold, men, crown: *crown, town: town_too, score: 0.0, until: 0,
                            };
                            way.score = run(town, &climate, &way);
                            if best.is_none_or(|b| way.score > b.score) {
                                best = Some(way);
                            }
                        }
                    }
                }
            }
        }
        let Some(mut best) = best else { return };
        if let Some(mut old) = self.course {
            old.crown &= crown.is_some();
            old.score = run(town, &climate, &old);
            if old.score * 1.015 + 0.3 > best.score {
                best = old;
            }
        }
        best.until = turn.now + 10 * turn.hz;
        self.course = Some(best);
    }
}
