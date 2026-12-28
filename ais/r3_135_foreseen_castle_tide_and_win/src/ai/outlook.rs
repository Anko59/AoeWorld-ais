//! The town played eight minutes ahead. Some two hundred ways to divide the hands and to weigh
//! soldiers against Villagers are run through on paper, each with the prices, queues, fields,
//! Houses and Barracks of the real town and with the yield that our own hands brought in the last
//! minute. The way that ends strongest, and is never weaker than the neighbours meanwhile, is
//! taken for the next ten seconds. Fixed shares left towns of a hundred Villagers without a plank
//! for forty minutes, and with half the army of the realm that came for them.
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
    /// An age or a study that is saved for: food and gold.
    debt: [f64; 2],
}

/// How many Town Centers so many Villagers keep busy.
pub fn towns_for(hands: usize) -> usize {
    match hands {
        0..=25 => 1,
        26..=39 => 2,
        40..=64 => 3,
        65..=104 => 4,
        105..=159 => 5,
        _ => 6,
    }
}

const STEP: f64 = 10.0;
const STEPS: usize = 48;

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
        // New mines are found with the years, one place in a few seconds.
        t.mine += 5.0 * part;

        // --- What is paid first.
        for (at, slot) in [(0, 0), (1, 2)] {
            if debt[at] > 0.0 {
                let pay = t.stock[slot].max(0.0).min(debt[at]) * 0.6;
                t.stock[slot] -= pay;
                debt[at] -= pay;
            }
        }
        let owed = t.men < way.men * t.hands;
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
        // --- Planks: Houses, fields, Barracks, towns, camps.
        let need = 3.0 + 2.0 * (t.barracks + t.towns) - t.room;
        if need > 0.0 {
            let n = need.min(25.0).min(t.stock[1].max(0.0) / 5.0);
            t.stock[1] -= n * 5.0;
            t.room += n;
        }
        let bare = t.hands * food_share - t.fields - t.wild;
        if bare > 0.0 {
            let n = bare.min(3.0).min(t.stock[1].max(0.0) / 60.0);
            t.stock[1] -= n * 60.0;
            t.fields += n;
        }
        if t.stock[1] > 175.0 && t.barracks < (t.hands / 9.0).clamp(3.0, 24.0) {
            t.stock[1] -= 175.0;
            t.barracks += 1.0;
        }
        if t.stock[1] > 300.0
            && t.towns < towns_for(t.hands as usize) as f64
        {
            t.stock[1] -= 275.0;
            t.towns += 1.0;
        }
        if t.hands > 40.0 {
            // A camp of a hundred planks for every fourteen new hands.
            t.stock[1] -= hatch.min(1.0) * 4.0;
        }
        if !owed {
            train(&mut t, &mut drill);
        }
        // --- Whoever is weaker than his neighbours pays for it, the sooner the dearer.
        let minute = c.minute + (i + 1) as f64 * part;
        let ahead = minute - c.minute;
        let want = (foresight::usual(minute) * 0.9).max(c.foe * (1.0 + 0.05 * ahead));
        let gone = (want - t.men).max(0.0);
        shame += gone * part * if ahead < 1.0 { 0.0 } else { 0.3 };
    }
    let left = (t.stock[0].max(0.0) + t.stock[2].max(0.0)).min(2000.0) / 160.0
        + t.stock[1].clamp(0.0, 600.0) / 240.0;
    // A hand of minute 30 has trained three swordsmen by minute 60, one of minute 90 none by the
    // end: eight minutes of play do not see that. (At 0.75 for ever the parent stood at 115
    // Villagers when its rivals had 175.)
    let hand = 0.7 + ((58.0 - c.minute) / 28.0).clamp(0.0, 1.0) * 0.8;
    t.men + hand * t.hands + 1.5 * t.barracks + 6.0 * (hand - 0.7) * t.towns + left - shame
}

impl Ai {
    /// Looks ahead every ten seconds; keeps its course unless another one is clearly better.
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
            let seen = if jobs[i] < 3.0 { usual[i] } else { seen.clamp(usual[i] * 0.5, usual[i] * 1.6) };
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
            room: eco.free_population() as f64,
            crowd: crowd as f64,
        };
        let climate = Climate {
            yields: self.yields,
            minute: turn.world.seconds() as f64 / 60.0,
            foe: self.foe_strength(None).min(400.0),
            debt: if eco.age() == Age::Castle { [debt[0].max(250.0), debt[1].max(200.0)] } else { [200.0, 150.0] },
        };
        let mut best: Option<Course> = None;
        for wood in [0.16, 0.20, 0.24, 0.28, 0.33, 0.38, 0.44] {
            for gold in [0.05, 0.09, 0.13, 0.17, 0.22, 0.27] {
                for men in [0.2, 0.33, 0.5, 0.7, 1.0] {
                    let mut way = Course { wood, gold, men, score: 0.0, until: 0 };
                    way.score = run(town, &climate, &way);
                    if best.is_none_or(|b| way.score > b.score) {
                        best = Some(way);
                    }
                }
            }
        }
        let Some(mut best) = best else { return };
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
