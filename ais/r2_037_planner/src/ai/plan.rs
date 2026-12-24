//! The plan. Everything the realm will buy stands on one agenda, each goal with its date and its
//! price: Villagers and soldiers follow a curve over time, ages and buildings are dated from the
//! age before them, so a late age moves all that follows it.
//!
//! - Buying looks ahead. A goal is bought as soon as no goal with an earlier date becomes late by
//!   it: what will be earned until a date need not lie in the store today. So nothing waits, and
//!   nothing eats the price of what matters more.
//! - Working looks ahead. What the next minutes cost, divided by what a pair of hands earns, says
//!   how many hands each resource needs. The Stewards get that as their aim, and hands in the
//!   wrong place are set free.
//! - Scouting moves the dates: a close neighbour or an army on its way brings the soldiers forward
//!   and the Town Centers back, and says how strong the first strike has to be.
use super::{Ai, Ask, Turn, near};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, Order, ResourceKind, Stockpile, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, UnitTask, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Points of a curve: at this second that many heads.
type Curve = [(i64, usize)];

/// Villagers in the Dark Age, in seconds of the game.
const YOUNG: &Curve = &[(0, 4), (540, 21), (720, 24)];
/// Villagers after the Feudal Age is reached, and after the Castle Age is.
const FEUDAL: &Curve = &[(0, 23), (200, 31), (420, 38), (900, 56)];
const CASTLE: &Curve =
    &[(0, 34), (300, 54), (600, 82), (900, 112), (1500, 175), (2100, 235), (3600, 380)];
/// Soldiers after the Feudal Age is reached, and after the Castle Age is.
const GUARD: &Curve = &[(90, 0), (270, 6), (600, 11), (1200, 30)];
const HOST: &Curve =
    &[(0, 7), (240, 16), (480, 34), (780, 62), (1200, 110), (1800, 200), (3600, 600)];

/// What one pair of hands earns in a second, walks included: food, wood, gold, stone.
const HANDS: [f64; 4] = [0.29, 0.31, 0.33, 0.30];
/// How far ahead work is planned, in seconds.
const AHEAD: f64 = 150.0;

#[derive(Clone, Copy, PartialEq)]
pub enum For {
    All,
    Lance,
    Sword,
}

/// Studies: seconds after the Castle Age (negative: after the Feudal Age, counted from -1000),
/// fewest Villagers, fewest soldiers, for whom.
const STUDIES: [(Tech, i64, usize, usize, For); 42] = [
    (Tech::DoubleBitAxe, -960, 18, 0, For::All),
    (Tech::HorseCollar, -850, 22, 0, For::All),
    (Tech::Fletching, -640, 24, 6, For::All),
    (Tech::GoldMining, 30, 28, 0, For::All),
    (Tech::Crossbowman, 60, 0, 6, For::All),
    (Tech::Wheelbarrow, 90, 36, 0, For::All),
    (Tech::BowSaw, 100, 36, 0, For::All),
    (Tech::Bloodlines, 200, 0, 10, For::Lance),
    (Tech::HeavyPlow, 210, 45, 0, For::All),
    (Tech::BodkinArrow, 240, 0, 10, For::All),
    (Tech::ScaleBardingArmor, 330, 0, 16, For::Lance),
    (Tech::Forging, 340, 0, 16, For::Lance),
    (Tech::HandCart, 420, 62, 0, For::All),
    (Tech::Husbandry, 480, 0, 24, For::Lance),
    (Tech::GoldShaftMining, 520, 60, 16, For::All),
    (Tech::PaddedArcherArmor, 560, 0, 24, For::All),
    (Tech::IronCasting, 600, 0, 28, For::Lance),
    (Tech::ChainBardingArmor, 620, 0, 28, For::Lance),
    (Tech::ManAtArms, 300, 50, 16, For::Sword),
    (Tech::LongSwordsman, 500, 55, 24, For::Sword),
    (Tech::LightCavalry, 560, 66, 16, For::Lance),
    (Tech::EliteSkirmisher, 900, 60, 34, For::All),
    (Tech::Pikeman, 900, 60, 34, For::All),
    (Tech::LeatherArcherArmor, 960, 0, 34, For::All),
    (Tech::Cavalier, 1200, 0, 14, For::Lance),
    (Tech::Arbalester, 1220, 0, 14, For::All),
    (Tech::Bracer, 1300, 0, 25, For::All),
    (Tech::PlateBardingArmor, 1320, 0, 30, For::Lance),
    (Tech::BlastFurnace, 1340, 0, 30, For::Lance),
    (Tech::CappedRam, 1300, 0, 30, For::All),
    (Tech::TwoManSaw, 1400, 90, 20, For::All),
    (Tech::CropRotation, 1400, 90, 20, For::All),
    (Tech::Paladin, 1600, 0, 50, For::Lance),
    (Tech::SiegeRam, 1650, 60, 50, For::All),
    (Tech::Hussar, 1700, 120, 60, For::Lance),
    (Tech::RingArcherArmor, 1600, 0, 50, For::All),
    (Tech::Halberdier, 1800, 90, 60, For::All),
    (Tech::Chemistry, 1800, 90, 60, For::All),
    (Tech::Ballistics, 1500, 70, 50, For::All),
    (Tech::TwoHandedSwordsman, 1300, 80, 40, For::Sword),
    (Tech::Champion, 1600, 90, 60, For::Sword),
    (Tech::Loom, -1400, 14, 0, For::All),
];

#[derive(Clone, Copy, Debug)]
pub enum Act {
    Villagers,
    Age(Tech),
    Build { kind: B, at: TileCoord, reach: i32, hands: usize },
    Field,
    Soldiers,
    Study(Tech),
    Steward,
    Boat,
}

#[derive(Clone, Copy, Debug)]
pub struct Goal {
    /// Second of the game when it should be bought.
    pub due: i64,
    pub act: Act,
    pub cost: Stockpile,
}

/// What a decision knows of the town.
pub struct Town {
    pub home: TileCoord,
    pub buildings: Vec<Building>,
    pub villagers: Vec<Unit>,
    pub count: usize,
    pub soldiers: usize,
    pub age: Age,
    pub stock: Stockpile,
    pub raided: bool,
    /// Knights are to be had and the town can feed them.
    pub lance: bool,
    pub farmless: bool,
}

impl Town {
    pub fn total(&self, kind: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind).count()
    }
    pub fn done(&self, kind: B) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind && b.complete()).count()
    }
    pub fn studying(&self, tech: Tech) -> bool {
        self.buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
    }
    pub fn castle(&self) -> bool {
        matches!(self.age, Age::Castle | Age::Imperial)
    }
}

#[derive(Default)]
pub struct Plan {
    /// When the ages were reached, in seconds.
    feudal: Option<i64>,
    castle: Option<i64>,
    /// Income per second, smoothed.
    pub income: [f64; 4],
    /// What the next minutes cost.
    pub demand: [f64; 4],
    /// What must stay in the store now for goals that are not bought yet.
    pub hold: [f64; 4],
    /// The worth an army needs for the first strike.
    pub strike: f64,
    /// Enemy worth close to home now.
    pub threat: f64,
    /// How early soldiers are wanted: a near neighbour above 1.
    pub haste: f64,
    weights: [u8; 4],
    moved: u32,
    late: Vec<String>,
}

impl Plan {
    pub fn describe(&self) -> String {
        format!(
            "plan F{:?} C{:?} income {:.1?} demand {:.0?} hold {:.0?} weights {:?} moved {} strike {:.0} threat {:.0} haste {:.1} waits for {}",
            self.feudal,
            self.castle,
            self.income,
            self.demand,
            self.hold,
            self.weights,
            self.moved,
            self.strike,
            self.threat,
            self.haste,
            self.late.join(", ")
        )
    }
}

/// The second at which a curve reaches `n` heads; beyond its end it goes on straight.
fn date_of(curve: &Curve, n: usize) -> i64 {
    let n = n as f64;
    let mut a = curve[0];
    let mut b = curve[1];
    for pair in curve.windows(2) {
        (a, b) = (pair[0], pair[1]);
        if (b.1 as f64) >= n {
            break;
        }
    }
    let slope = (b.0 - a.0) as f64 / (b.1 as f64 - a.1 as f64).max(1.0);
    a.0 + ((n - a.1 as f64) * slope) as i64
}

fn array(s: Stockpile) -> [f64; 4] {
    [f64::from(s.food), f64::from(s.wood), f64::from(s.gold), f64::from(s.stone)]
}

fn stockpile(a: [f64; 4]) -> Stockpile {
    let n = |x: f64| x.max(0.0) as u32;
    Stockpile { food: n(a[0]), wood: n(a[1]), gold: n(a[2]), stone: n(a[3]) }
}

impl Ai {
    /// Measures where we stand on the way: ages, income, the enemy.
    pub fn survey(&mut self, turn: &Turn<'_>, eco: &Economy, town: &Town) {
        let now = turn.world.seconds() as i64;
        if town.age >= Age::Feudal {
            self.plan.feudal.get_or_insert(now);
        }
        if town.castle() {
            self.plan.castle.get_or_insert(now);
        }
        for r in 0..4 {
            let fresh = eco.state.recent_deliveries[r] as f64 / 60.0;
            self.plan.income[r] = 0.96 * self.plan.income[r] + 0.04 * fresh;
        }
        let home = town.home;
        self.plan.threat = self
            .foes
            .values()
            .filter(|f| turn.now < f.at + 45 * turn.hz && near(f.tile, home, 70))
            .map(|f| f.worth)
            .sum();
        // A neighbour close by is the danger of the first half hour.
        let closest = self
            .known
            .values()
            .filter(|k| super::war::trains(k.kind))
            .map(|k| super::gap(k.center(), home))
            .fold(f64::MAX, f64::min);
        self.plan.haste =
            if closest == f64::MAX { 1.0 } else { (1.55 - closest / 260.0).clamp(0.85, 1.35) };
        // Who was never counted is taken for an ordinary realm of this minute.
        let minute = now as f64 / 60.0;
        let guess = (6.0 + 1.3 * (minute - 18.0)).clamp(8.0, 90.0);
        let seen = self.foe_strength(None);
        self.plan.strike = (1.3 * seen.max(guess)).clamp(38.0, 170.0);
    }

    /// Every goal of the realm with its date and price, the earliest first.
    pub fn agenda(&mut self, turn: &Turn<'_>, eco: &Economy, town: &Town) -> Vec<Goal> {
        let world = turn.world;
        let now = world.seconds() as i64;
        let (home, count, soldiers) = (town.home, town.count, town.soldiers);
        let castle = town.castle();
        let dark = town.age == Age::Dark;
        let feudal_at = self.plan.feudal.unwrap_or(740.max(now + 60));
        let castle_at = self.plan.castle.unwrap_or((feudal_at + 400).max(now + 100));
        let can = |kind: B| world.civilisation().is_none_or(|c| c.building_available(kind));
        let ready = |tech: Tech| {
            rules::technologies().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| town.done(**k) > 0).count()
                    >= row.building_count
            })
        };
        let towns = town.total(B::TownCenter);
        let mut goals: Vec<Goal> = Vec::new();
        let mut add = |due: i64, act: Act, cost: Stockpile| goals.push(Goal { due, act, cost });
        let place = |kind: B, reach: i32, hands: usize| Act::Build { kind, at: home, reach, hands };
        let price = |kind: B| turn.building_cost(kind);

        // --- Villagers, without a pause.
        let more = count + 1;
        let born = if dark {
            date_of(YOUNG, more)
        } else if castle {
            castle_at + date_of(CASTLE, more)
        } else {
            feudal_at + date_of(FEUDAL, more)
        };
        let born = if dark && count < 20 { -100 } else { born };
        if count < super::town::crowd(town.done(B::TownCenter)) {
            add(born, Act::Villagers, turn.unit_cost(U::Villager));
        }

        // --- Ages.
        let age = match town.age {
            Age::Dark if count >= 17 => Some((Tech::FeudalAge, 585)),
            Age::Feudal if count >= 25 => Some((Tech::CastleAge, feudal_at + 200)),
            Age::Castle if count >= 90 && soldiers >= 36 => {
                Some((Tech::ImperialAge, castle_at + 1000))
            }
            _ => None,
        };
        if let Some((tech, due)) = age
            && ready(tech)
            && !town.studying(tech)
            && !self.bad_techs.contains_key(&(tech as u8))
        {
            // With an army at the gate the soldiers come first.
            let due = if self.plan.threat > 0.8 * soldiers as f64 + 2.0 { now + 60 } else { due };
            add(due, Act::Age(tech), turn.tech_cost(tech));
        }

        // --- Room for whoever is born while a House is built.
        let open = town.buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let schools = town.done(B::ArcheryRange) + town.done(B::Stable) + town.done(B::Barracks);
        let rich = town.stock.food > 1500 && town.stock.gold > 1000;
        let births = 1 + 2 * town.done(B::TownCenter) + schools * if rich { 5 } else { 1 };
        if (eco.free_population() as usize) + 5 * open < births
            && open < if rich { 9 } else { 1 + town.done(B::TownCenter).max(count / 25) }
        {
            let bases = &self.war.bases;
            let at = if castle && bases.len() > 1 { bases[now as usize % bases.len()] } else { home };
            let act = Act::Build { kind: B::House, at, reach: 20, hands: 1 };
            add(now - 400, act, price(B::House));
        }

        // --- Drop-offs.
        if town.total(B::LumberCamp) == 0
            && count >= 4
            && let Some(tree) = world.nearest_resource(ResourceKind::Wood, home)
        {
            let hands = if count < 6 { 1 } else { 2 };
            let act = Act::Build { kind: B::LumberCamp, at: tree.tile, reach: 6, hands };
            add(60, act, price(B::LumberCamp));
        } else if let Some(at) = self.wood_spot(turn, town) {
            let act = Act::Build { kind: B::LumberCamp, at, reach: 5, hands: 3 };
            // A long walk to the trees costs two thirds of the wood: the camp pays for the rest.
            let due = if self.woodless { now - 1500 } else { now - 300 };
            add(due, act, price(B::LumberCamp));
        }
        let hungry = self.starving && town.done(B::Mill) == 0 && town.total(B::Mill) < 4;
        if ((count >= 7 || (count >= 6 && town.stock.food < 60)) && town.total(B::Mill) == 0)
            || (hungry && self.due("mill again", turn.now, 45 * turn.hz))
        {
            let at = self.mill_spot(turn, town, hungry);
            let act = Act::Build { kind: B::Mill, at, reach: 8, hands: 1 };
            add(150, act, price(B::Mill));
        }
        let advancing = town.studying(Tech::FeudalAge);
        // Without two kinds of buildings there is no Feudal Age.
        let stranded = dark && count >= 15 && !ready(Tech::FeudalAge);
        if (!dark || advancing) && town.total(B::MiningCamp) == 0
            && let Some(gold) = world.nearest_resource(ResourceKind::Gold, home)
            && near(gold.tile, home, 45)
        {
            let act = Act::Build { kind: B::MiningCamp, at: gold.tile, reach: 5, hands: 2 };
            add(feudal_at - 70, act, price(B::MiningCamp));
        } else if !dark && let Some(at) = self.gold_spot(turn, town) {
            let act = Act::Build { kind: B::MiningCamp, at, reach: 5, hands: 3 };
            add(now - 300, act, price(B::MiningCamp));
        }
        if self.wants_dock(turn, town)
            && let Some(at) = self.fish_spot(turn, home)
        {
            add(200, Act::Build { kind: B::Dock, at, reach: 9, hands: 3 }, price(B::Dock));
        }
        if self.wants_boat(turn, town) {
            add(260, Act::Boat, turn.unit_cost(U::FishingShip));
        }

        // --- Fields: as many as the food of the coming minutes needs.
        self.farm_goal = self.farms_wanted(turn, town).min(95);
        let farms = town.total(B::Farm);
        if farms < self.farm_goal {
            let due = match farms {
                0..=2 => feudal_at - 160 + 20 * farms as i64,
                3..=9 => feudal_at - 40 + 30 * farms as i64,
                _ => now - 10,
            };
            let due = if self.starving { now - 900 } else { due.min(now + 20) };
            add(due, Act::Field, price(B::Farm));
        }

        // --- Soldiers after their curve, faster with a neighbour or an army in sight.
        let next = ((soldiers + 1) as f64 / self.plan.haste) as usize;
        let mut armed = if castle {
            castle_at + date_of(HOST, next)
        } else {
            feudal_at + date_of(GUARD, next)
        };
        let guard = soldiers as f64 * 1.1;
        if (self.plan.threat > 2.0 && self.plan.threat > 0.8 * guard)
            || (town.raided && soldiers < 10)
        {
            armed = armed.min(now - 700);
        } else if self.foe_strength(None) > 1.2 * guard && soldiers < 100 {
            armed = armed.min(now - 60);
        }
        if schools > 0 {
            let kind = if town.lance { U::Knight } else { U::Archer };
            add(armed, Act::Soldiers, turn.unit_cost(kind));
        }

        // --- Buildings, each dated from the age that allows it.
        let mut dated: Vec<(B, usize, i64, i32, usize)> = Vec::new();
        if advancing || stranded || !dark {
            dated.push((B::Barracks, 1, if stranded { now } else { feudal_at - 110 }, 22, 3));
        }
        if !dark && town.done(B::Barracks) > 0 {
            // The Market turns what lies idle into what is late, so a poor town has it first.
            let poor = town.farmless
                || (town.stock.gold > 350 && self.plan.income[1] < count as f64 * 0.045);
            dated.push((B::ArcheryRange, 1, feudal_at + if poor { 90 } else { 10 }, 24, 3));
            dated.push((B::Market, 1, feudal_at + if poor { 0 } else { 80 }, 26, 3));
            dated.push((B::Blacksmith, 1, feudal_at + if can(B::Market) { 330 } else { 90 }, 24, 2));
            if self.plan.threat > 6.0 || self.plan.haste > 1.2 {
                dated.push((B::ArcheryRange, 2, feudal_at + 200, 24, 3));
            }
            if self.riders_seen() >= 5 {
                dated.push((B::Barracks, 2, now, 24, 3));
            }
        }
        if castle {
            let riding = self.riders == Some(true);
            if riding {
                dated.push((B::Stable, 1, castle_at + 30, 28, 3));
                dated.push((B::Stable, 2, castle_at + 260, 28, 3));
            } else {
                dated.push((B::ArcheryRange, 2, castle_at + 40, 26, 3));
            }
            dated.push((B::SiegeWorkshop, 1, castle_at + 300, 28, 4));
            dated.push((B::ArcheryRange, 3, castle_at + 420, 30, 3));
            if count >= 60 {
                dated.push((B::Barracks, if riding { 2 } else { 4 }, castle_at + 800, 30, 2));
                dated.push((B::University, 1, castle_at + 900, 30, 3));
            }
            if count >= 90 {
                dated.push((B::SiegeWorkshop, 2, castle_at + 900, 30, 3));
                dated.push((B::Blacksmith, 2, castle_at + 1000, 30, 2));
            }
            // Gold is capped by its tiles. What the fields give beyond it becomes foot soldiers.
            if town.stock.food > 2000 && town.stock.wood > 300 && !self.rests(&town.buildings, B::Barracks) {
                dated.push((B::Barracks, (count / 20).clamp(3, 10), now, 36, 3));
            }
            // As many schools as the income can keep at work, and more while a treasure lies idle.
            let gold = self.plan.income[2] + f64::from(town.stock.gold) / 240.0;
            let food = self.plan.income[0] * 0.7 + f64::from(town.stock.food) / 240.0;
            let resting = |kind: B| self.rests(&town.buildings, kind);
            if town.lance {
                let stables = (0.75 * gold / 2.5).min(food / 2.0) as usize;
                if !resting(B::Stable) {
                    dated.push((B::Stable, stables.clamp(2, 18), now, 36, 3));
                }
                if !resting(B::ArcheryRange) {
                    dated.push((B::ArcheryRange, ((0.3 * gold / 1.3) as usize).clamp(2, 10), now, 36, 2));
                }
            } else if !resting(B::ArcheryRange) {
                dated.push((B::ArcheryRange, ((gold / 1.3) as usize).clamp(2, 18), now, 36, 3));
            }
        }
        let mut planned: BTreeSet<B> = BTreeSet::new();
        for (kind, wanted, due, reach, hands) in dated {
            let have = town
                .buildings
                .iter()
                .filter(|b| b.kind() == kind && near(b.center(), home, 48))
                .count();
            if have < wanted && can(kind) && planned.insert(kind) {
                add(due, place(kind, reach, hands), price(kind));
            }
        }

        // --- Town Centers: the second and third are what makes a realm big at minute 45.
        if towns == 0 {
            let at = town.villagers.first().map_or(home, Unit::tile);
            let act = Act::Build { kind: B::TownCenter, at, reach: 30, hands: 8 };
            add(now - 3000, act, price(B::TownCenter));
        } else if castle
            && towns < if count >= 90 { 4 } else { 3 }
            && self.trek.is_none()
            && towns == town.done(B::TownCenter)
            && !town.raided
            && self.plan.threat < 0.8 * guard + 3.0
        {
            let due = castle_at + [0, 5, 200, 640][towns.min(3)];
            let at = self.expansion(turn, town);
            let act = Act::Build { kind: B::TownCenter, at, reach: 16, hands: 6 };
            add(due, act, price(B::TownCenter));
        }
        let castles = town.total(B::Castle);
        if castle
            && count >= 75
            && castles < town.done(B::TownCenter).max(1) + 2 * usize::from(rich)
            && castles == town.done(B::Castle)
        {
            let at = self.fort_spot(town);
            let act = Act::Build { kind: B::Castle, at, reach: 12, hands: 8 };
            add(castle_at + 720 + 260 * castles as i64, act, price(B::Castle));
        }
        // One Steward leads a hundred: the next is bought at once when they are nearly full, and
        // not a minute earlier, for his price is that of fifteen Knights.
        let seats = town
            .buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Steward)
            .count();
        if castle
            && count + 18 >= 100 * seats
            && self.plan.threat < 0.8 * guard + 3.0
            && self.wants_steward(turn, town)
        {
            add(now - 2000, Act::Steward, turn.unit_cost(U::Steward));
        }

        // --- Studies.
        let table = rules::technologies();
        for (tech, after, hands, army, whom) in STUDIES {
            if count < hands
                || soldiers < army
                || (whom == For::Lance && !town.lance)
                || (whom == For::Sword && self.riders != Some(false))
                || eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || town.studying(tech)
                || self.lacks(turn, tech)
            {
                continue;
            }
            let Some(row) = table.iter().find(|r| r.tech == tech) else { continue };
            if row.age > town.age
                || row.prerequisite.is_some_and(|p| !eco.has_researched(p))
                || town.done(row.building) == 0
                // Loom is for the wait before the Feudal Age, never instead of a Villager.
                || (tech == Tech::Loom && dark && !(count >= 20 && town.stock.food < 420))
            {
                continue;
            }
            let mut due = if after < 0 { feudal_at + 1000 + after } else { castle_at + after };
            // What makes forty soldiers better is worth more than the next five.
            if soldiers >= 40 && due <= now && sharpens(tech, town.lance) {
                due = now - 2500;
            }
            add(due, Act::Study(tech), turn.tech_cost(tech));
        }
        goals.sort_by_key(|g| g.due);
        goals
    }

    /// Goes down the agenda. What must be kept for a goal is its price and that of all earlier
    /// ones, less what will be earned until its date.
    pub fn execute(
        &mut self,
        turn: &mut Turn<'_>,
        town: &Town,
        goals: &[Goal],
        busy: &mut BTreeSet<aoe_sdk::EntityId>,
    ) {
        let now = turn.world.seconds() as i64;
        let mut left = array(turn.bank);
        let mut owed = [0.0_f64; 4];
        let mut hold = [0.0_f64; 4];
        self.plan.late.clear();
        for goal in goals {
            let mut free = [0.0; 4];
            for r in 0..4 {
                free[r] = left[r] - hold[r];
            }
            turn.bank = stockpile(free);
            let before = array(turn.bank);
            let bought = match goal.act {
                Act::Villagers => self.raise(turn, town, goal.due <= now + 30),
                Act::Age(tech) => self.advance(turn, town, tech),
                Act::Build { kind, at, reach, hands } => {
                    self.build(turn, kind, at, reach, hands, &town.villagers, busy)
                }
                Act::Field => self.field(turn, town, busy),
                Act::Soldiers => {
                    self.train(turn, town);
                    true
                }
                Act::Study(tech) => self.study(turn, town, tech),
                Act::Steward => self.hire(turn, town),
                Act::Boat => self.launch_boat(turn, town),
            };
            if bought {
                let after = array(turn.bank);
                for r in 0..4 {
                    left[r] -= (before[r] - after[r]).max(0.0);
                }
                if !matches!(goal.act, Act::Soldiers) {
                    continue;
                }
            }
            // What cannot be placed or paid for reasons other than its price keeps nothing back,
            // and a luxury that is long overdue waits for a rich day.
            let lead = (goal.due - now).max(0) as f64;
            let keeps = match goal.act {
                Act::Build { kind, .. } => self.no_site.get(&kind).is_none_or(|t| *t <= turn.now),
                Act::Study(tech) => {
                    (goal.due <= now + 60 && goal.due > now - 150)
                        || (goal.due <= now - 2500 && sharpens(tech, town.lance))
                }
                Act::Soldiers => goal.due <= now,
                Act::Field => self.no_site.get(&B::Farm).is_none_or(|t| *t <= turn.now),
                // While an age is far off a Villager pays for himself before it comes: saving
                // begins when the rest of the price is a minute and a half away.
                Act::Age(_) if town.count < if town.age == Age::Dark { 24 } else { 36 } => {
                    let price = array(goal.cost);
                    (0..4).all(|r| {
                        price[r] - left[r] <= 90.0 * self.plan.income[r].max(0.3)
                    })
                }
                _ => true,
            };
            if !keeps {
                continue;
            }
            let cost = array(goal.cost);
            for r in 0..4 {
                if cost[r] > 0.0 {
                    owed[r] += cost[r];
                    hold[r] = hold[r].max(owed[r] - 0.8 * self.plan.income[r] * lead);
                }
            }
            if self.plan.late.len() < 6 && goal.due < now + 60 {
                let name = match goal.act {
                    Act::Build { kind, .. } => format!("{kind:?}"),
                    act => format!("{act:?}"),
                };
                self.plan.late.push(format!("{name} {}", goal.due - now));
            }
        }
        for r in 0..4 {
            left[r] -= hold[r];
        }
        turn.bank = stockpile(left);
        self.plan.hold = hold;
    }

    /// What the coming minutes cost: the goals dated in them, and what goes on all the time.
    pub fn foresee(&mut self, turn: &Turn<'_>, town: &Town, goals: &[Goal]) {
        let now = turn.world.seconds() as i64;
        let mut need = [0.0_f64; 4];
        let mut put = |cost: Stockpile, times: f64| {
            for (sum, c) in need.iter_mut().zip(array(cost)) {
                *sum += c * times;
            }
        };
        for g in goals {
            let part = match g.act {
                // Those go on: counted below.
                Act::Villagers | Act::Soldiers => 0.0,
                Act::Field => (self.farm_goal.saturating_sub(town.total(B::Farm))).min(5) as f64,
                Act::Study(_) if g.due < now - 200 => 0.3,
                _ => (1.0 - (g.due - now) as f64 / (1.6 * AHEAD)).clamp(0.0, 1.0),
            };
            put(g.cost, part);
        }
        // The Feudal Age comes after the Villagers who pay for it: its food is planned early.
        if town.age == Age::Dark && !town.studying(Tech::FeudalAge) && now > 330 {
            put(turn.tech_cost(Tech::FeudalAge), if town.count < 17 { 0.6 } else { 0.0 });
        }
        // What the Feudal Age needs at once is cut in the Dark Age, or its first minutes are lost.
        if town.age == Age::Dark && now > 300 && town.total(B::Barracks) == 0 {
            for kind in [B::Barracks, B::MiningCamp, B::ArcheryRange] {
                put(turn.building_cost(kind), 0.6);
            }
        }
        if town.age == Age::Feudal && town.count < 25 {
            put(turn.tech_cost(Tech::CastleAge), 0.5);
        }
        let towns = town.done(B::TownCenter) as f64;
        if town.count < super::town::crowd(town.done(B::TownCenter)) {
            put(turn.unit_cost(U::Villager), towns * AHEAD / 26.0);
        }
        let knight = turn.unit_cost(U::Knight);
        let archer = turn.unit_cost(U::Archer);
        if town.lance {
            put(knight, town.done(B::Stable) as f64 * AHEAD / 32.0);
        }
        put(archer, town.done(B::ArcheryRange) as f64 * AHEAD / 38.0);
        // Fields wear out: 60 wood for 140 food; soldiers eat one food a minute.
        put(turn.building_cost(B::Farm), town.total(B::Farm) as f64 * AHEAD / 430.0);
        need[0] += town.soldiers as f64 * AHEAD / 60.0;
        self.plan.demand = need;
    }

    /// Aims the Stewards at what the plan needs, and frees hands that stand in the wrong place.
    pub fn steer(&mut self, turn: &mut Turn<'_>, town: &Town, busy: &mut BTreeSet<aoe_sdk::EntityId>) {
        let need = self.plan.demand;
        let stock = array(town.stock);
        let dark = town.age == Age::Dark;
        let advancing = town.studying(Tech::FeudalAge);
        let mut aim = need;
        // Glut asks for nobody: more than two such spans in the store.
        for r in 0..4 {
            if stock[r] > 2.0 * need[r] + 600.0 {
                aim[r] *= 0.35;
            }
            if stock[r] > 3000.0 {
                aim[r] *= if r == 0 { 0.0 } else { 0.25 };
            }
        }
        if dark && !advancing {
            aim[2] = 0.0;
        }
        if stock[3] >= need[3] {
            aim[3] = 0.0;
        }
        let top = aim.iter().copied().fold(1.0, f64::max);
        let mut weights = [0_u8; 4];
        for r in 0..4 {
            let floor = match r {
                // He plants fields with the last plank as long as he is asked for any food.
                0 if stock[0] > 2500.0 => 0.0,
                0 | 1 => 8.0,
                2 if !dark => 6.0,
                _ => 0.0,
            };
            let part = (100.0 * aim[r] / top).max(floor);
            weights[r] = ((part / 5.0).ceil() * 5.0).min(100.0) as u8;
        }
        if town.count < 9 {
            weights = [80, 20, 0, 0];
        } else if dark && town.stock.wood < 250 {
            weights[1] = weights[1].max(if town.count < 13 { 40 } else { 50 });
        }
        // Food that nobody can walk to: wood, and fields from it.
        if self.starving && self.plan.income[0] < 0.1 {
            weights = [5, 95, 0, 0];
        } else if self.woodless && town.stock.food > 120 {
            weights = [if town.stock.food > 700 { 0 } else { 12 }, 82, 6, 0];
        } else if town.stock.wood < 60
            && town.total(B::Farm) * 2 < self.farm_goal
            && town.stock.food < 200
            && !dark
        {
            // He cannot plant without wood, so hunger is a lack of wood.
            weights = [30, 66, 4, 0];
        }
        let far = weights
            .iter()
            .zip(self.plan.weights)
            .any(|(a, b)| a.abs_diff(b) >= 10 || (*a == 0) != (b == 0));
        if far {
            self.plan.weights = weights;
        }
        let weights = self.plan.weights;
        let mut seated = false;
        for b in town.buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            for seat in b.garrison() {
                if let Some(report) = seat.steward {
                    seated = true;
                    // Villagers are on the agenda; he only spreads and houses them.
                    if (report.weights != weights || report.training || report.cap != 100)
                        && self.due("steward", turn.now, 2 * turn.hz)
                    {
                        let order = Order::StewardSettings {
                            unit: seat.id,
                            weights,
                            cap: 100,
                            training: false,
                        };
                        self.send(turn, order, Ask::Other("steward"));
                    }
                }
            }
        }
        if !seated || town.count < 12 || town.raided || !self.due("shift", turn.now, 7 * turn.hz) {
            return;
        }
        // How many hands each resource needs for its part.
        let mut want = [0.0_f64; 4];
        for r in 0..4 {
            want[r] = (f64::from(weights[r]) / 100.0 * top - 0.6 * stock[r]).max(0.0) / HANDS[r];
        }
        let sum: f64 = want.iter().sum();
        if sum < 1.0 {
            return;
        }
        let mut on = [0.0_f64; 4];
        for v in &town.villagers {
            if let Some(kind) = v.state.gathering {
                on[slot(kind)] += 1.0;
            } else if v.state.hunt_target.is_some() || v.state.task == UnitTask::Farming {
                on[0] += 1.0;
            }
        }
        let all: f64 = on.iter().sum();
        let lack = |r: usize| want[r] / sum * all - on[r];
        // Food needs a field for each hand: nobody is sent where none is free.
        let farmers =
            town.villagers.iter().filter(|v| v.state.task == UnitTask::Farming).count();
        let room = town.done(B::Farm) > farmers + 1;
        let to = [0_usize, 1, 2]
            .into_iter()
            .filter(|r| *r != 0 || room)
            .max_by(|a, b| lack(*a).total_cmp(&lack(*b)))
            .unwrap_or(1);
        let from = (0..4)
            .filter(|r| *r != to)
            .min_by(|a, b| lack(*a).total_cmp(&lack(*b)))
            .unwrap_or(0);
        let least = (all * 0.10).max(2.0);
        if lack(to) < least || -lack(from) < least {
            return;
        }
        let many = lack(to).min(-lack(from)).min(2.0 + all / 25.0) as usize;
        let mut free: Vec<&Unit> = town
            .villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && v.state.gathering.is_some_and(|k| slot(k) == from)
                    && v.state.hunt_target.is_none()
                    && v.state.carried.is_none_or(|c| c.amount < 3)
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    // A field without its farmer is wasted wood.
                    && (v.state.task != UnitTask::Farming || stock[0] > 3000.0)
            })
            .collect();
        free.sort_by_key(|v| v.id());
        for v in free.into_iter().take(many) {
            busy.insert(v.id());
            self.plan.moved += 1;
            self.send(turn, Order::Stop { unit: v.id() }, Ask::Other("shift"));
        }
    }

    /// The Market pays what the plan lacks with what it has too much of.
    pub fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, town: &Town) {
        let Some(market) = town.buildings.iter().find(|b| b.kind() == B::Market && b.complete())
        else {
            return;
        };
        if !self.due("market", turn.now, turn.hz) {
            return;
        }
        let building = market.id();
        let prices = eco.market_prices();
        let price = [prices.food, prices.wood, 100, prices.stone].map(f64::from);
        let stock = array(town.stock);
        // What will be over at the end of the span.
        let mut over = [0.0; 4];
        for r in 0..4 {
            over[r] = stock[r] + 0.8 * self.plan.income[r] * AHEAD - self.plan.demand[r];
        }
        let wares = [TradeResource::Food, TradeResource::Wood, TradeResource::Stone];
        let place = [0_usize, 1, 3];
        // Buy what is short now and will stay short.
        let short = (0..3)
            .filter(|i| {
                let r = place[*i];
                let floor = if r == 3 { self.plan.demand[3] } else { self.plan.hold[r].max(120.0) };
                stock[r] < floor && over[r] < 0.0
            })
            .min_by(|a, b| {
                let part = |i: usize| over[place[i]] / (self.plan.demand[place[i]] + 1.0);
                part(*a).total_cmp(&part(*b))
            });
        if let Some(i) = short {
            let r = place[i];
            let cost = 1.35 * price[r];
            let purse = stock[2] - self.plan.hold[2].min(stock[2] * 0.6);
            let need = if r == 3 { over[2] > 0.0 || stock[2] > 700.0 } else { true };
            // Without a plank nothing goes on: then any price is right, and it comes first.
            let dry = r == 1 && stock[1] < 100.0 && self.woodless;
            if (purse > cost + 30.0 && need && (cost < 330.0 || stock[2] > 1500.0))
                || (dry && stock[2] > cost + 5.0)
            {
                let order = Order::MarketBuy { building, resource: wares[i] };
                self.send(turn, order, Ask::Other("trade"));
                return;
            }
        }
        if stock[2] > 2500.0 {
            return;
        }
        let spare = (0..3)
            .filter(|i| {
                let r = place[*i];
                let gold = over[2] < 0.0 || stock[2] < 200.0;
                (over[r] > 500.0 && stock[r] > 600.0 && gold) || stock[r] > 2200.0
            })
            // Mountains go at any price.
            .filter(|i| price[place[*i]] > 22.0 || stock[place[*i]] > 3500.0)
            .max_by(|a, b| over[place[*a]].total_cmp(&over[place[*b]]));
        if let Some(i) = spare {
            let lots = if stock[place[i]] > 3000.0 { 3 } else { 1 };
            let order = Order::MarketTrade { building, resource: wares[i], buy: false, lots };
            self.send(turn, order, Ask::Other("trade"));
        }
    }

    /// Fields for the food of the coming minutes, less what berries and animals still give.
    fn farms_wanted(&mut self, turn: &Turn<'_>, town: &Town) -> usize {
        let count = town.count;
        if town.farmless {
            return 0;
        }
        if self.starving {
            return (count / 3 + 1).max(2);
        }
        if count < 12 || town.stock.food > 5000 {
            return 0;
        }
        let (wild, _) = self.wild_food(turn, town.home);
        let fed = f64::from(wild / 90).min(14.0);
        let work: Vec<f64> =
            (0..4).map(|r| self.plan.demand[r] / HANDS[r]).collect();
        let sum: f64 = work.iter().sum::<f64>().max(1.0);
        let mut share = (work[0] / sum).clamp(0.34, 0.56);
        if town.stock.food > 1800 {
            share = 0.28;
        }
        (count as f64 * share - fed).max(0.0) as usize
    }
}

/// Studies that a standing army waits for.
fn sharpens(tech: Tech, lance: bool) -> bool {
    match tech {
        Tech::Crossbowman | Tech::Arbalester | Tech::BodkinArrow | Tech::Bracer => true,
        Tech::Bloodlines | Tech::Cavalier | Tech::Forging | Tech::IronCasting => lance,
        _ => false,
    }
}

fn slot(kind: ResourceKind) -> usize {
    match kind {
        ResourceKind::Food => 0,
        ResourceKind::Wood => 1,
        ResourceKind::Gold => 2,
        ResourceKind::Stone => 3,
    }
}

/// Counts by line, for the choice of soldiers.
pub type Lines = BTreeMap<u16, usize>;
