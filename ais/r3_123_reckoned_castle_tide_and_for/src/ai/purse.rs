//! Axes, collars and barrows are bought when they pay for themselves (from War Council, r3_103, by
//! way of r3_117). A fixed list learnt the Double-Bit Axe at minute 49 in one game; the realm that
//! won had it at 18 and earned twice as much.
use super::{Ai, Ask, Turn, table};
use aoe_sdk::{Age, Building, BuildingKind as B, Economy, EntityId, Order, Tech};

impl Ai {
    /// What repays its price within eight minutes comes before the next field. The best one is put
    /// aside for, one at a time. `hold` is false while an age is saved for.
    pub fn learn_trades(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        hold: bool,
    ) {
        if eco.age() == Age::Dark {
            return;
        }
        let r = eco.state.recent_deliveries.map(|d| d as f64);
        let total: f64 = r.iter().sum();
        let farms = buildings.iter().filter(|b| b.kind() == B::Farm).count() as f64;
        let list: [(Tech, f64); 11] = [
            (Tech::DoubleBitAxe, r[1].max(60.) * 0.2),
            (Tech::HorseCollar, farms * 60. / 9. * 0.3),
            (Tech::Wheelbarrow, total * 0.09),
            (Tech::BowSaw, r[1] * 0.18),
            (Tech::HeavyPlow, farms * 60. / 11. * 0.3 + farms * 0.8),
            (Tech::GoldMining, r[2] * 0.15),
            (Tech::HandCart, total * 0.08),
            (Tech::GoldShaftMining, r[2] * 0.13),
            (Tech::TwoManSaw, r[1] * 0.1),
            (Tech::CropRotation, farms * 60. / 13. * 0.3),
            (Tech::StoneMining, r[3] * 0.1),
        ];
        let mut best: Option<(f64, Tech, EntityId)> = None;
        for (tech, gain) in list {
            if eco.has_researched(tech)
                || self.bad_techs.contains_key(&(tech as u8))
                || self.lacks(turn, tech)
                || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
            {
                continue;
            }
            let Some(row) = table().iter().find(|row| row.tech == tech) else { continue };
            if row.age > eco.age() || row.prerequisite.is_some_and(|p| !eco.has_researched(p)) {
                continue;
            }
            let Some(place) = buildings
                .iter()
                .filter(|b| b.kind() == row.building && b.complete())
                .min_by_key(|b| (b.state.production_queue.len(), b.id()))
                .filter(|b| b.state.production_queue.len() < 3)
            else {
                continue;
            };
            let c = turn.tech_cost(tech);
            let price = f64::from(c.food + c.wood + c.gold + c.stone).max(1.);
            let worth = gain * 8. / price;
            if worth > 1. && best.is_none_or(|b| worth > b.0) {
                best = Some((worth, tech, place.id()));
            }
        }
        let Some((worth, tech, building)) = best else { return };
        let cost = turn.tech_cost(tech);
        if turn.pay(cost) {
            eprintln!("{}s learns {tech:?}, worth {worth:.1}", turn.world.seconds());
            self.send(turn, Order::Research { building, tech }, Ask::Study(tech));
        } else if hold && worth > 1.25 {
            turn.save(cost);
        }
    }
}
