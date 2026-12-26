//! The economy planned two minutes ahead: what will be trained, sown, built and studied has a
//! price in each resource, what lies in store is taken off, and the hands are divided by the rest.
use aoe_sdk::Stockpile;

/// How far the town may grow beside an army of this size: past 110 Villagers each further one
/// wants a soldier, or the town is a gift to its neighbours.
pub fn room(soldiers: usize) -> usize {
    (110 + soldiers * 5 / 4).min(260)
}

pub struct Outlook {
    pub stock: Stockpile,
    /// Finished Barracks.
    pub schools: usize,
    /// Town Centers that will train Villagers.
    pub towns: usize,
    pub fields: usize,
    pub climbing: bool,
}

/// Food, wood, gold and stone shares for the Stewards from the Castle Age on.
pub fn shares(o: Outlook) -> [u8; 4] {
    let schools = o.schools.min(16) as f64;
    let towns = o.towns.min(6) as f64;
    let age = if o.climbing { (1000.0, 800.0) } else { (300.0, 250.0) };
    // Two minutes of queues, then the next big price.
    let food = towns * 220.0 + schools * 240.0 + age.0;
    let wood = 500.0 + o.fields as f64 * 16.0 + schools * 25.0;
    let gold = schools * 85.0 + age.1;
    // What is in store counts, but a full store never stops a line of work for good.
    let need = |want: f64, have: u32| (want - f64::from(have)).max(want * 0.12);
    // A farmer brings less in a minute than a woodcutter or a miner.
    let hands = [
        need(food, o.stock.food) / 17.0,
        need(wood, o.stock.wood) / 22.0,
        need(gold, o.stock.gold) / 21.0,
    ];
    let all: f64 = hands.iter().sum::<f64>().max(1.0);
    let part = |i: usize| hands[i] / all * 98.0;
    let wood = part(1).clamp(10.0, 45.0).round() as u8;
    let gold = part(2).clamp(6.0, 36.0).round() as u8;
    [98 - wood - gold, wood, gold, 2]
}
