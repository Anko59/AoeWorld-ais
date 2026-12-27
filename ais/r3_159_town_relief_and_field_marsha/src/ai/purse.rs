//! What is paid before recruits and fields: tools that repay themselves (War Council, r3_103) and
//! the rams of the hosts (r3_117: one ram in 115 minutes while they stood last in line).
use super::{Ai, Ask, Turn, table};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, Tech, UnitKind as U,
    distance_squared, rules,
};

impl Ai {
    /// The tool that repays its price best within eight minutes is bought before the next field;
    /// `hold` puts its price aside.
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
            (Tech::DoubleBitAxe, r[1].max(130.) * 0.32),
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

    /// The price of the next ram is paid or put aside before recruits, fields and camps.
    pub fn open_forts(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        soldiers: usize,
    ) {
        let front = self.war.spearhead(20);
        let shop = buildings
            .iter()
            .filter(|b| {
                b.kind() == B::SiegeWorkshop
                    && b.complete()
                    && b.state.production_queue.is_empty()
            })
            .min_by_key(|b| (front.map_or(0, |f| distance_squared(b.center(), f)), b.id()));
        let Some(shop) = shop else { return };
        let known: Vec<Tech> = eco.researched().collect();
        let siege = match turn.world.civilisation() {
            Some(c) => c.training_options(B::SiegeWorkshop, eco.age(), &known),
            None => rules::training_options(B::SiegeWorkshop, eco.age(), &known),
        };
        let ram = siege
            .iter()
            .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
            .or_else(|| siege.iter().find(|k| rules::unit_profile(**k).range <= 2))
            .copied();
        let Some(kind) = ram else { return };
        let mut rams = 0;
        let queued = buildings.iter().flat_map(|b| b.state.queued_units());
        for k in self.men.clone().into_iter().chain(queued) {
            rams += usize::from(self.profile(k).siege);
        }
        if rams >= (soldiers / 40 + 2).min(8) {
            return;
        }
        let price = turn.unit_cost(kind);
        if turn.pay(price) {
            let order = Order::Train { building: shop.id(), kind };
            self.send(turn, order, Ask::Other("first ram"));
        } else {
            turn.save(price);
        }
    }
}
