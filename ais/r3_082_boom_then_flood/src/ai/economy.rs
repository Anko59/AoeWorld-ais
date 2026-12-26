use super::{Ai, Ask, Turn, around, free_hand, near, trains};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech,
    TileCoord, TradeResource, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::BTreeSet;

pub(super) fn run(ai: &mut Ai, turn: &mut Turn<'_>, eco: &Economy) {
    let world = turn.world;
    let Some(home) = ai.home else { return };
    let buildings = world.my_buildings(None);
    let villagers = world.my_units(Some(U::Villager));
    let hidden = buildings.iter().flat_map(|b| b.garrison()).filter(|g| g.kind == U::Villager).count();
    let count = villagers.len() + hidden;
    let soldiers = world.my_units(None).iter().filter(|u| u.is_military() && !rules::unit_profile(u.kind()).naval).count();
    let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
    let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
    let studying = |tech: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
    let ready = |tech: Tech| rules::technologies().iter().find(|r| r.tech == tech).is_some_and(|r| {
        r.building_kinds.iter().filter(|k| done(**k) > 0).count() >= r.building_count
    });
    let stock = eco.stockpile();
    let castle = matches!(eco.age(), Age::Castle | Age::Imperial);
    let towns = total(B::TownCenter);
    let cap = match eco.age() {
        Age::Dark => 24,
        Age::Feudal => 70,
        _ => (220 + 40 * towns.saturating_sub(1)).min(400),
    };
    let age_wanted = match eco.age() {
        Age::Dark if count >= 19 => Some(Tech::FeudalAge),
        Age::Feudal if count >= 30 => Some(Tech::CastleAge),
        Age::Castle if count >= 70 && soldiers >= 24 => Some(Tech::ImperialAge),
        _ => None,
    };
    let age_ready = age_wanted.is_some_and(|tech| ready(tech));
    let age_queued = age_wanted.is_some_and(|tech| studying(tech));
    // Once prerequisites exist, reserve the age. Training still uses only the surplus, and
    // Villagers continue until the price is close; waiting for a 'near' price while soldiers
    // spend food is a deadlock, not a saving policy.
    let guard_floor = match eco.age() { Age::Dark => 0, Age::Feudal => 8, _ => 16 };
    let saving = age_ready && !age_queued && soldiers >= guard_floor;

    // Keep the Steward seated: on lake and closed starts its docks, fishing and animal work
    // are the recovery plan. Direct orders below only backstop its essential production.
    ai.manual_opening = false;
    ai.stewards(turn, &buildings, saving, count, cap, castle, age_wanted.is_some() && !age_ready);

    // An age clicks only into an empty queue. Villagers keep coming until its price is near;
    // then a short drain lets the click through instead of stopping the town for minutes.
    let age_price = age_wanted.filter(|_| age_ready && !age_queued).map(|tech| turn.tech_cost(tech));
    let mut age_clicked = false;
    if let (Some(tech), Some(cost)) = (age_wanted, age_price) {
        if saving {
            for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
                if town.state.production_queue.is_empty() && turn.pay(cost) {
                    ai.send(turn, Order::Research { building: town.id(), tech }, Ask::Other);
                    age_clicked = true;
                    break;
                }
            }
        }
    }

    let queued: usize = buildings.iter().map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count()).sum();
    for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
        if count + queued >= cap { break; }
        let queue = town.state.production_queue.len();
        let drain = saving && age_price.is_some_and(|c| turn.bank.food >= c.food.saturating_sub(220));
        if !drain && queue < 2 && turn.bank.food >= 50 && turn.pay(turn.unit_cost(U::Villager)) {
            ai.send(turn, Order::Train { building: town.id(), kind: U::Villager }, Ask::Other);
        }
    }
    if saving && !age_clicked && let Some(cost) = age_price { turn.save(cost); }

    let mut busy = BTreeSet::new();
    ai.finish_foundations(turn, &villagers, &buildings, &mut busy);
    let mut placed = false;
    let mut place = |ai: &mut Ai, kind: B, at: TileCoord, radius: i32, hands: usize| {
        if !placed { placed = ai.build(turn, kind, at, radius, hands, &villagers, &mut busy); }
    };

    // Core production and food come before discretionary houses, fields and extra schools.
    if towns == 0 { place(ai, B::TownCenter, home, 40, 7); }
    if count >= 4 && total(B::LumberCamp) == 0 {
        if let Some(node) = world.nearest_resource(R::Wood, home) { place(ai, B::LumberCamp, node.tile, 10, 2); }
    }
    if count >= 8 && total(B::Mill) == 0 { place(ai, B::Mill, home, 14, 1); }
    if (eco.age() != Age::Dark || count >= 14) && total(B::Barracks) == 0 {
        place(ai, B::Barracks, home, 32, 3);
    }
    if eco.age() != Age::Dark && done(B::Barracks) > 0 && total(B::ArcheryRange) == 0 {
        place(ai, B::ArcheryRange, home, 32, 3);
    }
    // Only a demonstrated dry start pays Market before the Range and farm floor.
    let farmless = world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
    let dry = stock.gold > 400 && eco.state.recent_deliveries[1] < (count * 2) as u64;
    if eco.age() != Age::Dark && total(B::Market) == 0 && done(B::Mill) > 0
        && (farmless || total(B::Farm) >= 4 && dry)
    { place(ai, B::Market, home, 32, 2); }
    if eco.age() != Age::Dark && total(B::MiningCamp) == 0 {
        if let Some(node) = world.nearest_resource(R::Gold, home).filter(|n| near(n.tile, home, 60)) {
            place(ai, B::MiningCamp, node.tile, 9, 2);
        }
    }
    if eco.age() != Age::Dark && done(B::ArcheryRange) > 0 && total(B::Blacksmith) == 0 {
        place(ai, B::Blacksmith, home, 30, 2);
    }
    if eco.age() != Age::Dark && total(B::Market) == 0 && done(B::Blacksmith) > 0 && total(B::Farm) >= 8 {
        place(ai, B::Market, home, 32, 2);
    }
    let open_houses = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
    let makers = done(B::TownCenter) + done(B::Barracks) + done(B::ArcheryRange) + done(B::Stable);
    if eco.free_population() + 5 * open_houses as u32 <= 3 + 2 * makers as u32 && open_houses < 5 {
        place(ai, B::House, home, 32, 2);
    }
    drop(place);

    // A direct field floor backs up the Steward before optional schools consume its wood.
    let farm_floor = match eco.age() { Age::Dark => 4, Age::Feudal => 12, _ => 18 + 5 * towns.saturating_sub(1) };
    if world.civilisation().is_none_or(|c| c.building_available(B::Farm))
        && total(B::Farm) < farm_floor.min(count / 2 + 3)
        && done(B::Mill) > 0
        && (stock.food < 500 || total(B::Farm) < 4)
        && ai.due("field", turn.now, 3 * turn.hz)
    {
        let at = buildings.iter().find(|b| b.complete() && matches!(b.kind(), B::Mill | B::TownCenter)).map_or(home, Building::center);
        ai.build(turn, B::Farm, at, 14, 1, &villagers, &mut busy);
    }

    // Buy emergency timber before soldiers spend its gold, and look far beyond the first woodline.
    ai.trade(turn, eco, &buildings, saving);
    if stock.wood < 150 && eco.state.recent_deliveries[1] < (count * 2) as u64
        && ai.due("wide_woodline", turn.now, 12 * turn.hz)
    {
        let towns_at: Vec<TileCoord> = buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).map(Building::center).collect();
        let node = towns_at.iter().flat_map(|town| world.resources_in(Some(R::Wood), around(*town, 125)))
            .filter(|n| towns_at.iter().any(|town| near(*town, n.tile, 125)) && !buildings.iter().any(|b| b.kind() == B::LumberCamp && near(b.center(), n.tile, 10)))
            .min_by_key(|n| (distance_squared(n.tile, home), n.id)).map(|n| n.tile);
        if let Some(at) = node { ai.build(turn, B::LumberCamp, at, 14, 3, &villagers, &mut busy); }
    }
    // Upgrades before more bodies: a larger lower-tier queue is not a counter army.
    ai.research(turn, eco, &buildings, count);
    ai.train(turn, eco, &buildings, count, soldiers);

    if castle {
        let mut placed = false;
        macro_rules! optional {
            ($kind:expr, $at:expr, $radius:expr, $hands:expr) => {
                if !placed { placed = ai.build(turn, $kind, $at, $radius, $hands, &villagers, &mut busy); }
            };
        }
        if total(B::Stable) == 0 && world.civilisation().is_none_or(|c| c.building_available(B::Stable)) {
            optional!(B::Stable, home, 32, 3);
        }
        if total(B::SiegeWorkshop) == 0 && soldiers >= 10 {
            optional!(B::SiegeWorkshop, home, 34, 3);
        }
        if total(B::University) == 0 && count >= 50 {
            optional!(B::University, home, 34, 3);
        }
        let military = total(B::Barracks) + total(B::ArcheryRange) + total(B::Stable);
        let wanted = (count / 11).clamp(4, 22);
        if military < wanted && turn.bank.wood >= 100 {
            let kind = [B::ArcheryRange, B::Barracks, B::Stable][military % 3];
            if world.civilisation().is_none_or(|c| c.building_available(kind)) {
                optional!(kind, home, 38, 3);
            }
        }
        let town_goal = match count { 0..=27 => 1, 28..=44 => 2, 45..=74 => 3, 75..=119 => 4, _ => 6 };
        if towns < town_goal && towns == done(B::TownCenter) && soldiers >= 8 && count >= 28 {
            let price = turn.building_cost(B::TownCenter);
            if stock.stone < price.stone { ai.buy_stone(turn, &buildings, price.stone); }
            if turn.bank.stone >= price.stone {
                let at = ai.expansion(turn, home, &buildings);
                optional!(B::TownCenter, at, 24, 7);
            }
        }
        // Settle a confirmed fallen enemy Town Center: production moves to the next front.
        if let Some(&(ruin, at)) = ai.fallen_towns.first() {
            if turn.now > at + 8 * turn.hz && soldiers >= 20 && towns < 8 {
                optional!(B::TownCenter, ruin, 12, 7);
            }
        }
        if count >= 80 && total(B::Castle) < towns.max(1) && turn.bank.stone >= 650 {
            optional!(B::Castle, toward_enemy(ai, home), 14, 6);
        }
    }

    ai.wildlife(turn, home, &villagers, &mut busy);
    ai.hands(turn, home, &villagers, &buildings, &mut busy);
    ai.shelter(turn, home, &buildings);
}

impl Ai {
    fn stewards(&mut self, turn: &mut Turn<'_>, buildings: &[Building], saving: bool, count: usize, cap: usize, castle: bool, needs: bool) {
        let s = turn.world.economy().map(|e| e.stockpile()).unwrap_or(turn.bank);
        let weights = if needs || s.wood < 150 {
            [30, 60, 10, 0]
        } else if saving {
            [70, 22, 8, 0]
        } else if s.food < 250 && s.gold > 400 {
            [68, 24, 8, 0]
        } else if s.food > 2500 && s.gold < 600 {
            [15, 30, 53, 2]
        } else if s.wood > 1200 {
            [52, 10, 34, 4]
        } else if s.gold < 250 {
            [44, 28, 26, 2]
        } else {
            [46, 30, 22, 2]
        };
        let towns: Vec<&Building> = buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()).collect();
        for town in &towns {
            for seat in town.garrison() {
                if let Some(report) = seat.steward {
                    let training = !saving && count < cap;
                    if (report.weights != weights || report.training != training || report.cap != cap.min(255) as u8)
                        && self.due("steward_settings", turn.now, 2 * turn.hz)
                    {
                        self.send(turn, Order::StewardSettings { unit: seat.id, weights, cap: cap.min(255) as u8, training }, Ask::Other);
                    }
                }
            }
        }
        let empty: Vec<&&Building> = towns.iter().filter(|t| !t.garrison().iter().any(|g| g.kind == U::Steward)).collect();
        let roaming = turn.world.my_units(Some(U::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle()) {
            if let Some(town) = empty.iter().min_by_key(|t| distance_squared(t.center(), steward.tile())) {
                if self.due("seat", turn.now, 5 * turn.hz) {
                    self.send(turn, Order::Garrison { unit: steward.id(), building: town.id() }, Ask::Other);
                }
            }
        }
        let queued = buildings.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if castle && !empty.is_empty() && roaming.is_empty() && !queued && !saving && count >= 40 {
            let cost = turn.unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if turn.pay(cost) {
                    self.send(turn, Order::Train { building: town.id(), kind: U::Steward }, Ask::Other);
                } else if count >= 70 { turn.save(cost); }
            }
        }
    }

    fn build(&mut self, turn: &mut Turn<'_>, kind: B, at: TileCoord, radius: i32, hands: usize,
        villagers: &[Unit], busy: &mut BTreeSet<EntityId>) -> bool {
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
            || rules::building_required_age(kind) > turn.world.economy().map(|e| e.age()).unwrap_or(Age::Dark)
        { return false; }
        let cost = turn.building_cost(kind);
        if !turn.has(cost) { turn.save(cost); return false; }
        let avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(at, _)| *at).collect();
        let mut origin = turn.world.find_build_site(kind, at, radius, 1, &avoid);
        if origin.is_none() { origin = turn.world.find_build_site(kind, at, 60, 0, &avoid); }
        let Some(origin) = origin else {
            self.no_site.insert(kind, turn.now + 6 * turn.hz);
            return false;
        };
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(turn.world, villagers, origin, busy) {
                busy.insert(v.id());
                builders.push(v.id());
            }
        }
        if builders.is_empty() || !turn.pay(cost) { return false; }
        self.no_site.insert(kind, turn.now + 2 * turn.hz);
        self.send(turn, Order::Build { builders, kind, origin }, Ask::Site(kind, origin));
        true
    }

    fn finish_foundations(&mut self, turn: &mut Turn<'_>, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if !self.due("foundations", turn.now, 10 * turn.hz) { return; }
        let mut progress = std::collections::BTreeMap::new();
        for b in buildings.iter().filter(|b| !b.complete()) {
            let p = b.state.progress_permille;
            progress.insert(b.id(), p);
            if self.progress.get(&b.id()) != Some(&p) { continue; }
            let mut builders = Vec::new();
            for _ in 0..if b.kind() == B::TownCenter { 5 } else { 2 } {
                if let Some(v) = free_hand(turn.world, villagers, b.center(), busy) {
                    busy.insert(v.id()); builders.push(v.id());
                }
            }
            if !builders.is_empty() { self.send(turn, Order::Construct { builders, building: b.id() }, Ask::Other); }
        }
        self.progress = progress;
    }

    fn train(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], count: usize, soldiers: usize) {
        let known = turn.research.clone();
        let guard_floor = match eco.age() { Age::Dark => 0, Age::Feudal => 8, _ => 16 };
        let (riders, bows, blades) = self.foe_mix(turn.now, turn.hz);
        let remembered_stable = self.known.values().any(|k| k.kind == B::Stable);
        let rams = turn.world.my_units(None).iter().filter(|u| rules::unit_profile(u.kind()).siege).count();
        let own_skirmishers = turn.world.my_units(None).iter().filter(|u| rules::unit_profile(u.kind()).line == U::Skirmisher).count();
        let skirmisher_quota = (riders + blades / 2 + bows).min(soldiers / 3 + 4);
        let ram_wanted = (3 + soldiers / 40).min(14);
        let recent: Vec<(U, usize)> = {
            let mut counts = std::collections::BTreeMap::<U, usize>::new();
            for s in self.seen.values().filter(|s| turn.now < s.tick + 150 * turn.hz) {
                *counts.entry(s.kind).or_default() += 1;
            }
            counts.into_iter().collect()
        };
        let mut makers: Vec<&Building> = buildings.iter().filter(|b| b.complete() && matches!(b.kind(),
            B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop)).collect();
        makers.sort_by_key(|b| (b.state.production_queue.len(), b.id()));
        for b in makers {
            if eco.age() == Age::Dark && !(turn.now < self.home_hit + 15 * turn.hz && soldiers < 4) { continue; }
            let queue = b.state.production_queue.len();
            let deep = if turn.bank.food > 1200 && turn.bank.gold > 500 { 5 } else if turn.bank.food > 500 { 3 } else { 2 };
            if queue >= deep { continue; }
            let options = turn.world.civilisation().map_or_else(
                || rules::training_options(b.kind(), eco.age(), &known),
                |c| c.training_options(b.kind(), eco.age(), &known));
            let mut best: Option<(U, i64)> = None;
            for kind in options {
                let p = rules::unit_profile(kind);
                if p.naval || !p.armed && !p.siege || kind == U::Scout { continue; }
                if b.kind() == B::SiegeWorkshop {
                    if !p.siege || rams >= ram_wanted { continue; }
                } else if p.siege { continue; }
                if b.kind() == B::Barracks && !matches!(p.line, U::Militia | U::Spearman) { continue; }
                if b.kind() == B::ArcheryRange && !matches!(p.line, U::Archer | U::Skirmisher) { continue; }
                if b.kind() == B::Stable && p.line == U::Spearman { continue; }
                let mut score = 20_i64;
                if b.kind() == B::Barracks {
                    score += if p.line == U::Spearman {
                        30 * (riders + usize::from(remembered_stable)) as i64 - 8 * blades as i64
                    } else { 12 * blades as i64 + 8 * bows as i64 };
                    if turn.bank.gold < 40 && p.line == U::Militia { score += 50; }
                } else if b.kind() == B::ArcheryRange {
                    if p.line == U::Skirmisher {
                        score += 18 * riders as i64 + 12 * (blades + bows) as i64;
                        if own_skirmishers >= skirmisher_quota { score -= 100_000; }
                        else { score += 500; }
                        if turn.bank.gold < 35 { score += 200; }
                    } else {
                        score += 30 * bows as i64 + 20 * blades as i64 + 8 * riders as i64;
                        if own_skirmishers < skirmisher_quota { score -= 200; }
                    }
                } else if b.kind() == B::Stable {
                    if turn.bank.gold < 70 { score -= 100; }
                    if p.range >= 3 { score += 12 * blades as i64; }
                }
                if p.siege { score += 100; }
                for (foe, n) in &recent {
                    score += *n as i64 * (1 + 5 * i64::from(rules::unit_counter_bonus(kind, *foe))
                        - 3 * i64::from(rules::unit_counter_bonus(*foe, kind)));
                }
                // Buy the highest affordable tier; low banks naturally fall back to cheaper lines.
                let cost = turn.unit_cost(kind);
                if cost.gold > turn.bank.gold || cost.food > turn.bank.food { continue; }
                score += (cost.food + cost.wood + 2 * cost.gold) as i64 / 25;
                if best.is_none_or(|(old, old_score)| score > old_score || score == old_score && (kind as u16) < (old as u16)) {
                    best = Some((kind, score));
                }
            }
            let Some((kind, _)) = best else { continue };
            let cost = turn.unit_cost(kind);
            if eco.state.food_upkeep_shortage && soldiers > 25 && !rules::unit_profile(kind).siege { continue; }
            if count < 40 && soldiers >= guard_floor && turn.bank.food < cost.food + 50 { continue; }
            if turn.bank.food < cost.food { continue; }
            if queue > 0 && ((cost.gold > 0 && turn.bank.gold < 180) || (cost.food > 0 && turn.bank.food < 300)) { continue; }
            if turn.pay(cost) {
                self.send(turn, Order::Train { building: b.id(), kind }, Ask::Other);
            } else if b.kind() == B::SiegeWorkshop { turn.save(cost); }
        }
    }

    fn research(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], count: usize) {
        const WANTED: &[Tech] = &[
            Tech::DoubleBitAxe, Tech::HorseCollar, Tech::Fletching, Tech::Wheelbarrow,
            Tech::GoldMining, Tech::Forging, Tech::ScaleMailArmor, Tech::PaddedArcherArmor,
            Tech::Crossbowman, Tech::Arbalester, Tech::Bloodlines, Tech::BowSaw, Tech::HeavyPlow,
            Tech::BodkinArrow, Tech::IronCasting, Tech::ChainMailArmor, Tech::HandCart,
            Tech::GoldShaftMining, Tech::Cavalier, Tech::CappedRam,
            Tech::CropRotation, Tech::TwoHandedSwordsman, Tech::TwoManSaw, Tech::Halberdier,
            Tech::SiegeRam, Tech::PlateBardingArmor, Tech::BlastFurnace, Tech::Chemistry,
        ];
        if eco.age() == Age::Dark || count < 18 || !self.due("research", turn.now, 4 * turn.hz) { return; }
        let table = rules::technologies();
        for &tech in WANTED {
            if eco.has_researched(tech) || buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech)) { continue; }
            let Some(row) = table.iter().find(|r| r.tech == tech) else { continue };
            if row.age > eco.age() || row.prerequisite.is_some_and(|p| !eco.has_researched(p))
                || turn.world.civilisation().is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech)) { continue; }
            let Some(place) = buildings.iter().filter(|b| b.kind() == row.building && b.complete())
                .min_by_key(|b| (b.state.production_queue.len(), b.id())) else { continue };
            if turn.pay(turn.tech_cost(tech)) {
                self.send(turn, Order::Research { building: place.id(), tech }, Ask::Other);
                break;
            }
        }
    }

    fn buy_stone(&mut self, turn: &mut Turn<'_>, buildings: &[Building], wanted: u32) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else { return };
        let s = turn.world.economy().map(|e| e.stockpile()).unwrap_or(turn.bank);
        if s.stone < wanted && s.gold > 250 && self.due("buy_stone", turn.now, 2 * turn.hz) {
            self.send(turn, Order::MarketBuy { building: market.id(), resource: TradeResource::Stone }, Ask::Other);
            turn.bank.gold = turn.bank.gold.saturating_sub(180);
            turn.bank.stone = turn.bank.stone.saturating_add(100);
        }
    }

    fn trade(&mut self, turn: &mut Turn<'_>, eco: &Economy, buildings: &[Building], saving: bool) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else { return };
        if !self.due("market", turn.now, 2 * turn.hz) { return; }
        let s = turn.bank;
        let order = if s.wood < 175 && s.gold > if s.wood < 80 { 120 } else { 220 } {
            Some(Order::MarketBuy { building: market.id(), resource: TradeResource::Wood })
        } else if s.wood < 100 && s.food > 500 && s.gold < 220 {
            Some(Order::MarketSell { building: market.id(), resource: TradeResource::Food })
        } else if s.food < if saving { 850 } else { 300 } && s.gold > 350 {
            Some(Order::MarketBuy { building: market.id(), resource: TradeResource::Food })
        } else if s.stone > 750 {
            Some(Order::MarketSell { building: market.id(), resource: TradeResource::Stone })
        } else if s.food > 2200 && s.gold < 900 {
            Some(Order::MarketSell { building: market.id(), resource: TradeResource::Food })
        } else if s.wood > 1400 && s.gold < 700 {
            Some(Order::MarketSell { building: market.id(), resource: TradeResource::Wood })
        } else { None };
        if let Some(order) = order {
            match &order {
                Order::MarketBuy { resource, .. } => {
                    let prices = eco.market_prices();
                    let quoted = match resource { TradeResource::Wood => prices.wood, TradeResource::Food => prices.food, TradeResource::Stone => prices.stone, _ => 100 };
                    turn.bank.gold = turn.bank.gold.saturating_sub(u32::from(quoted) * 4 / 3 + 5);
                }
                Order::MarketSell { resource, .. } => {
                    match resource { TradeResource::Wood => turn.bank.wood = turn.bank.wood.saturating_sub(100), TradeResource::Food => turn.bank.food = turn.bank.food.saturating_sub(100), TradeResource::Stone => turn.bank.stone = turn.bank.stone.saturating_sub(100), _ => {} }
                    turn.bank.gold = turn.bank.gold.saturating_add(60);
                }
                _ => {}
            }
            self.send(turn, order, Ask::Other);
        }
    }

    fn expansion(&self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) -> TileCoord {
        let towns: Vec<TileCoord> = buildings.iter().filter(|b| b.kind() == B::TownCenter).map(Building::center).collect();
        turn.world.resources_in(Some(R::Wood), around(home, 70)).into_iter()
            .chain(turn.world.resources_in(Some(R::Gold), around(home, 70)))
            .filter(|n| towns.iter().all(|t| !near(*t, n.tile, 18))
                && self.known.values().all(|k| !near(k.at, n.tile, 28)))
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map_or(home, |n| n.tile)
    }

    fn wildlife(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit], busy: &mut BTreeSet<EntityId>) {
        let stock = turn.world.economy().map(|e| e.stockpile()).unwrap_or(turn.bank);
        let seated = turn.world.my_buildings(None).iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        if seated || !self.manual_opening && stock.food >= 150 { return; }
        if !self.due("wildlife", turn.now, 3 * turn.hz) { return; }
        let animals = turn.world.animals();
        // Walk our own flock to the Town Center instead of sending hunters after it.
        for a in animals.iter().filter(|a| a.kind == AnimalKind::Sheep && a.food_remaining > 0
            && a.owner == turn.world.me() && near(a.position.tile_floor(), home, 42))
        {
            let at = a.position.tile_floor();
            if self.animal_sent.get(&a.id).is_some_and(|(goal, tick)| near(*goal, at, 3) && turn.now < *tick + 12 * turn.hz) { continue; }
            let to = self.standable(turn.world, super::toward(at, home, 4));
            self.animal_sent.insert(a.id, (at, turn.now));
            self.send(turn, Order::Move { unit: a.id, to }, Ask::Goal(to));
        }
        let prey = animals.iter().filter(|a| {
            let at = a.position.tile_floor();
            if a.food_remaining == 0 || !near(at, home, 32) || self.bad_targets.contains_key(&a.id) { return false; }
            a.hp == 0 && a.kind != AnimalKind::Wolf
                || a.kind == AnimalKind::Sheep && near(at, home, 11)
                || a.kind == AnimalKind::Deer && villagers.len() >= 8
                || a.kind == AnimalKind::Boar && villagers.len() >= 12
        }).min_by_key(|a| {
            let at = a.position.tile_floor();
            (i64::from(a.hp > 0) * 500 + distance_squared(at, home), a.id)
        });
        let Some(prey) = prey else { return };
        if stock.food > 500 && villagers.len() >= 19 && prey.hp > 0 { return; }
        let hunting = villagers.iter().filter(|v| v.state.hunt_target == Some(prey.id)).count();
        let wanted = if prey.kind == AnimalKind::Boar && prey.hp > 0 { 6 }
            else if prey.hp > 0 { 4 } else { 3 };
        if hunting >= wanted { return; }
        let at = prey.position.tile_floor();
        let mut party: Vec<&Unit> = villagers.iter().filter(|v| {
            if busy.contains(&v.id()) || matches!(v.state.task, UnitTask::Building | UnitTask::Seeding | UnitTask::Farming)
                || v.state.hunt_target.is_some() || !near(v.tile(), home, 34) { return false; }
            if v.state.carried.is_some_and(|c| c.amount > 3) { return false; }
            v.idle() || stock.food < 180 && v.state.gathering == Some(R::Wood)
                || prey.hp == 0 && v.state.gathering != Some(R::Wood)
        }).collect();
        party.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), at), v.id()));
        let ids: Vec<EntityId> = party.into_iter().take(wanted - hunting).map(Unit::id).collect();
        if prey.kind == AnimalKind::Boar && prey.hp > 0 && ids.len() + hunting < 6 { return; }
        if !ids.is_empty() {
            busy.extend(ids.iter().copied());
            self.send(turn, Order::Hunt { units: ids, animal: prey.id }, Ask::Target(prey.id));
        }
    }

    fn hands(&mut self, turn: &mut Turn<'_>, home: TileCoord, villagers: &[Unit], buildings: &[Building], busy: &mut BTreeSet<EntityId>) {
        if !self.due("hands", turn.now, 5 * turn.hz) { return; }
        for v in villagers {
            let available = v.idle() || v.state.task == UnitTask::Moving && v.state.gathering.is_none() && v.state.hunt_target.is_none();
            if available { self.idle_since.entry(v.id()).or_insert(turn.now); }
            else { self.idle_since.remove(&v.id()); }
        }
        // Count farmers at the field, not everybody carrying food from a distant bush.
        let farmers: Vec<TileCoord> = villagers.iter().filter(|v| v.state.task == UnitTask::Farming).map(Unit::tile).collect();
        let fields: Vec<(EntityId, TileCoord)> = buildings.iter().filter(|b| b.kind() == B::Farm && b.complete()
            && !self.bad_targets.contains_key(&b.id())).map(|b| (b.id(), b.center())).collect();
        let mut assigned = 0;
        for (farm, at) in fields {
            if assigned >= 2 { break; }
            if farmers.iter().any(|f| near(*f, at, 3)) { continue; }
            let hand = villagers.iter().filter(|v| !busy.contains(&v.id()) && v.idle() && near(v.tile(), at, 35))
                .min_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            if let Some(v) = hand {
                busy.insert(v.id()); assigned += 1;
                self.bad_targets.insert(farm, turn.now + 15 * turn.hz);
                self.send(turn, Order::Farm { unit: v.id(), farm }, Ask::Target(farm));
            }
        }
        let seated = buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let patience = if seated { 10 * turn.hz } else { 0 };
        let idle: Vec<Unit> = villagers.iter().filter(|v| (v.idle() || v.state.task == UnitTask::Moving && v.state.gathering.is_none() && v.state.hunt_target.is_none()) && !busy.contains(&v.id())
            && self.idle_since.get(&v.id()).is_some_and(|t| turn.now >= *t + patience)).take(12).copied().collect();
        let s = turn.world.economy().map(|e| e.stockpile()).unwrap_or(turn.bank);
        for (i, v) in idle.iter().enumerate() {
            let first = if s.food < 300 { R::Food } else if s.wood < 250 { R::Wood } else if s.gold < 400 { R::Gold } else { R::Food };
            let kind = match i % 5 { 0 | 1 | 2 => first, 3 => R::Wood, _ => R::Gold };
            let node = [kind, R::Food, R::Wood].into_iter().find_map(|kind| {
                turn.world.resources_in(Some(kind), around(v.tile(), 70)).into_iter()
                    .filter(|n| !turn.world.known_water(n.tile) && !turn.world.animals().iter().any(|a| a.hp > 0 && matches!(a.kind, AnimalKind::Boar | AnimalKind::Wolf) && near(a.position.tile_floor(), n.tile, 4)))
                    .min_by_key(|n| (distance_squared(n.tile, v.tile()), n.id))
            });
            if let Some(node) = node {
                self.send(turn, Order::Gather { unit: v.id(), resource: node.id }, Ask::Other);
            }
        }
        let _ = home;
    }

    fn shelter(&mut self, turn: &mut Turn<'_>, home: TileCoord, buildings: &[Building]) {
        let raiders = turn.world.visible_enemies().iter().filter(|e| e.is_military() && near(e.tile(), home, 18)).count();
        let town = buildings.iter().find(|b| b.kind() == B::TownCenter && b.complete() && near(b.center(), home, 5));
        let Some(town) = town else { return };
        if raiders > 0 {
            self.quiet_since = 0;
            if !self.belled && self.due("bell", turn.now, 8 * turn.hz) {
                self.belled = true;
                self.send(turn, Order::TownBell { building: town.id() }, Ask::Other);
            }
        } else {
            if self.quiet_since == 0 { self.quiet_since = turn.now; }
            let hidden = town.garrison().iter().any(|g| g.kind == U::Villager);
            if hidden && turn.now > self.quiet_since + 6 * turn.hz && self.due("work", turn.now, 5 * turn.hz) {
                // Wildlife may keep the Steward's alert alive; never let it imprison the economy.
                self.send(turn, Order::BackToWork { building: town.id() }, Ask::Other);
                self.belled = false;
            }
        }
    }
}

fn toward_enemy(ai: &Ai, home: TileCoord) -> TileCoord {
    ai.known.values().map(|k| k.at).min_by_key(|at| distance_squared(*at, home))
        .map_or(home, |foe| super::toward(home, foe, 8))
}

#[allow(dead_code)]
fn _production_target(kind: B) -> bool { trains(kind) }
