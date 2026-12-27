//! The straight road to the Castle Age. Until then the town buys nothing but Villagers, the few
//! buildings the ages ask for and fields; soldiers against somebody who comes, and a small watch
//! when a neighbour lives close by. (From Early Castle Tide, r3_091, r3_113 and r3_117.)
use super::{Ai, Ask, Turn, around, dangerous, near};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R, Tech, TileCoord,
    TradeResource, Unit, UnitKind as U, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

const FEUDAL_AT: usize = 19;
const CASTLE_AT: usize = 25;

type Busy = BTreeSet<EntityId>;

impl Ai {
    /// Runs the realm in the Dark and the Feudal Age of an ordinary start.
    #[allow(clippy::too_many_arguments)]
    pub fn run_boom(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        count: usize,
        soldiers: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let world = turn.world;
        let clock = world.seconds();
        let stock = eco.stockpile();
        let [fed, logs, ore] = [0, 1, 2].map(|i| eco.state.recent_deliveries[i] as usize);
        let dark = eco.age() == Age::Dark;
        let studying =
            |tech: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|t| t == tech));
        let total = |kind: B| buildings.iter().filter(|b| b.kind() == kind).count();
        let done = |kind: B| buildings.iter().filter(|b| b.kind() == kind && b.complete()).count();
        let can = |kind: B| world.civilisation().is_none_or(|c| c.building_available(kind));
        let ready = |tech: Tech| {
            super::table().iter().find(|row| row.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| done(**k) > 0).count() >= row.building_count
            })
        };
        let to_feudal = studying(Tech::FeudalAge);
        let to_castle = studying(Tech::CastleAge);

        // --- Who is at the gate, and how many men that asks for.
        let alarm = world
            .visible_enemies()
            .iter()
            .filter(|e| dangerous(world, e) && near(e.tile(), home, 40))
            .take(30)
            .count();
        let menace = self.start.under_threat(turn.now, turn.hz);
        let bleeding = self.worker_losses.len() >= 2;
        let close = self.start.foe.is_some_and(|d| d < 75);
        let screen = if dark {
            0
        } else if alarm > 1 || bleeding {
            (alarm + alarm / 3 + 3).min(24)
        } else if menace {
            6
        } else if alarm > 0 {
            // One man looking round is no raid: a dozen recruits are the price of the age.
            4
        } else if clock > 1500 {
            // Whoever is this late has neighbours with an army.
            10
        } else if clock > 1200 || (close && clock > 900) {
            4
        } else {
            0
        };
        let armed = soldiers >= screen;
        if !armed && (alarm > soldiers || bleeding) {
            self.train(turn, eco, buildings, soldiers, count, true);
        }

        // --- The next age: its whole price is put aside, but the town grows while it is far.
        let next_age = match eco.age() {
            Age::Dark if count >= FEUDAL_AT || (count >= 10 && stock.food >= 630) => {
                Some(Tech::FeudalAge)
            }
            Age::Feudal
                if (alarm <= soldiers + 2 || stock.food >= 950)
                    && (count >= CASTLE_AT || (count >= 18 && stock.food >= 700)) =>
            {
                Some(Tech::CastleAge)
            }
            _ => None,
        }
        .filter(|t| ready(*t) && !studying(*t) && !self.bad_techs.contains_key(&(*t as u8)));
        let saving = next_age.is_some();
        let market = done(B::Market) > 0;
        self.boom_steward(turn, eco, buildings, to_feudal || to_castle, saving, count, market);
        if !dark {
            self.boom_trade(turn, eco, buildings, saving);
        }

        // --- Villagers without a pause.
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let cap = if dark { FEUDAL_AT + 5 } else { 42 };
        let mut aged = false;
        for town in buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if dark
                && (10..FEUDAL_AT).contains(&count)
                && queue <= 1
                && !eco.has_researched(Tech::Loom)
                && !studying(Tech::Loom)
                && !self.bad_techs.contains_key(&(Tech::Loom as u8))
                && !self.lacks(turn, Tech::Loom)
                && turn.bank.food >= 100
                && turn.pay(turn.tech_cost(Tech::Loom))
            {
                let order = Order::Research { building: town.id(), tech: Tech::Loom };
                self.send(turn, order, Ask::Study(Tech::Loom));
                continue;
            }
            if let Some(tech) = next_age
                && !aged
            {
                aged = true;
                let cost = turn.tech_cost(tech);
                if queue == 0 && turn.pay(cost) {
                    eprintln!("{clock}s {tech:?} with {count} Villagers, {soldiers} soldiers");
                    self.send(turn, Order::Research { building: town.id(), tech }, Ask::Study(tech));
                    continue;
                }
                // While the price is far off another Villager pays for himself.
                let far = stock.food * 2 < cost.food && count < CASTLE_AT + 8;
                if !far {
                    turn.save(cost);
                    continue;
                }
            }
            if queue < 1 + usize::from(turn.bank.food > 150 && !saving)
                && count + queued < cap
                && turn.pay(turn.unit_cost(U::Villager))
            {
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other("villager"));
            }
        }

        // --- What the town cannot live without.
        self.finish_foundations(turn, villagers, buildings, busy);
        let open_house = buildings.iter().filter(|b| b.kind() == B::House && !b.complete()).count();
        let full = eco.free_population() == 0 && open_house == 0;
        let makers = done(B::TownCenter) + usize::from(!dark) * done(B::Barracks).min(2);
        // The third House ate the planks of the first camp, and then no wood came for either.
        let camp_first =
            total(B::LumberCamp) == 0 && total(B::Mill) > 0 && eco.free_population() >= 2;
        if eco.free_population() + 5 * (open_house as u32) < 2 + 2 * makers as u32
            && open_house < 2
            && !camp_first
        {
            let placed = self.build(turn, B::House, home, 20, if full { 2 } else { 1 }, villagers, busy);
            if !placed && full && count <= 12 && clock>=8
                && stock.wood>=turn.building_cost(B::House).wood {
                self.clearing(turn,home,villagers,busy);
            }
        }
        if !full || clock < 200 || stock.wood < 40 {
            self.boxed_since = turn.now;
        }
        self.boxed = turn.now > self.boxed_since + 45 * turn.hz;
        let weak_wood = logs < 70.max(count * 3) && stock.wood < 175;
        // Three Villagers who all build eat nothing: berries and their Mill come first.
        let berries = world
            .resources_in(Some(R::Food), around(home, 16))
            .into_iter()
            .filter(|n| !world.known_water(n.tile))
            .min_by_key(|n| (distance_squared(n.tile, home), n.id));
        let mill_at = if berries.is_some() { 5 } else { 8 };
        if total(B::LumberCamp) == 0 {
            let first = if berries.is_some() && total(B::Mill) == 0 { 7 } else { 5 };
            if count < first && clock < 240 {
                // Nothing yet: the trees by the Town Center are near enough for one or two.
            } else {
                // Five tiles from the Town Center a camp saves no step and may shut the only way
                // out of a narrow town: the first one belongs to a wood of its own.
                if self.grove.is_none() && self.due("first wood", turn.now, 10 * turn.hz) {
                    self.grove = self.near_grove(turn, home, buildings);
                }
                let at = self
                    .grove
                    .or_else(|| world.nearest_resource(R::Wood, home).map(|tree| tree.tile));
                if let Some(at) = at
                    && self.build(turn, B::LumberCamp, at, 5, 2, villagers, busy)
                {
                    self.grove = None;
                }
            }
        } else if weak_wood
            && count >= 14
            && done(B::Mill) > 0
            && total(B::LumberCamp) == done(B::LumberCamp)
            && total(B::LumberCamp) < 2 + count / 9
        {
            if self.due("near wood", turn.now, 20 * turn.hz) {
                self.grove = self.near_grove(turn, home, buildings);
            }
            if let Some(at) = self.grove
                && self.build(turn, B::LumberCamp, at, 5, 3, villagers, busy)
            {
                self.grove = None;
            }
        }
        if count >= mill_at && total(B::Mill) == 0 {
            let at = berries.map_or(home, |n| n.tile);
            self.build(turn, B::Mill, at, 8, 1, villagers, busy);
        }
        self.coast(turn, home, fed, villagers, buildings, busy);
        if self.starving && fed == 0 {
            self.rescue(turn, villagers, busy);
        }
        if self.boxed { self.open_up(turn,home,villagers,buildings,busy); }
        self.break_out(turn, eco, home, villagers, buildings, busy);

        // --- Fields that keep the Town Center busy come before the first school.
        let farms = total(B::Farm);
        let hungry = stock.food < 155 && fed < (count * 8).max(85);
        let established = done(B::Market) > 0 && done(B::Blacksmith) > 0;
        let seed = if dark || !established { count / 4 } else { count * 2 / 5 };
        if hungry && count >= 9 && done(B::Mill) > 0 && farms < seed && farms < done(B::Farm) + 2 {
            self.field(turn, home, villagers, buildings, busy);
        }

        // --- What the ages ask for.
        let stranded = dark && count >= 14 && !ready(Tech::FeudalAge);
        let market_first = !dark && (self.tight || weak_wood && stock.gold >= 250);
        if market_first && done(B::Mill) > 0 && total(B::Market) == 0 {
            self.build(turn, B::Market, home, 24, 3, villagers, busy);
        }
        if to_feudal || !dark || stranded || (self.tight && count >= 12) {
            if total(B::Barracks) == 0 {
                self.build(turn, B::Barracks, self.gate(home), 22, 3, villagers, busy);
            }
            if total(B::MiningCamp) == 0
                && let Some(gold) = self.near_gold(turn, home)
                && near(gold.tile, home, 45)
            {
                self.build(turn, B::MiningCamp, gold.tile, 5, 2, villagers, busy);
            }
        }
        if !dark {
            if can(B::Blacksmith) && total(B::Blacksmith) == 0 {
                self.build(turn, B::Blacksmith, home, 24, 3, villagers, busy);
            }
            if can(B::Market) && done(B::Mill) > 0 && total(B::Market) == 0 {
                self.build(turn, B::Market, home, 24, 3, villagers, busy);
            }
            // A people without a Smith or a Market needs another Feudal building.
            if !(can(B::Blacksmith) && can(B::Market)) {
                for kind in [B::ArcheryRange, B::Stable] {
                    if can(kind) && total(kind) == 0 && !ready(Tech::CastleAge) {
                        self.build(turn, kind, home, 24, 3, villagers, busy);
                        break;
                    }
                }
            }
        }

        // --- The Castle Age is paid: its Barracks and the timber of the second town.
        if !dark && total(B::ArcheryRange) == 0 && done(B::Barracks)>0 && (established || menace || alarm>1) {
            self.build(turn, B::ArcheryRange, self.gate(home), 16, 3, villagers, busy);
        }
        if to_castle {
            if total(B::ArcheryRange) == 0 {
                self.build(turn, B::ArcheryRange, self.gate(home), 25, 3, villagers, busy);
            }
            if soldiers >= 6 {
                turn.save(turn.building_cost(B::TownCenter));
            }
        }

        // --- Fields in step with the town.
        if done(B::Mill) > 0 && !dark {
            let berries: u32 = world
                .resources_in(Some(R::Food), around(home, 17))
                .iter()
                .filter(|n| !world.known_water(n.tile))
                .map(|n| u32::from(n.remaining))
                .sum();
            let share = if saving { 45 } else { 40 };
            let mut goal = (count * share / 100).saturating_sub((berries / 140) as usize);
            if stock.food > 600 && total(B::Market) == 0 {
                goal = 0;
            }
            self.farm_goal = goal;
            if farms < goal && farms < done(B::Farm) + 3 {
                self.field(turn, home, villagers, buildings, busy);
            }
        }
        if count >= 20 && self.due("new camps", turn.now, 24 * turn.hz) {
            self.near_camps(turn, eco, home, villagers, buildings, ore, busy);
        }

        // The axe and the collar that pay for themselves, from what the age leaves over.
        if !dark && established {
            self.learn_trades(turn, eco, buildings, !saving && !to_castle);
        }
        // While the Town Center studies, the whole harvest becomes the first men of the army.
        if !armed || (to_castle && soldiers < 12) {
            self.train(turn, eco, buildings, soldiers, count, !armed);
        }

        if stock.food < 400 {
            self.reap(turn, villagers, buildings, busy);
        }
        self.leash(turn, home, villagers, buildings, busy);
        self.crews(turn, eco, villagers, buildings, busy);
        self.hands(turn, home, villagers, buildings, dark, busy);
    }

    /// The nearest trees without a camp of ours: walking is what starved an older town, half of its
    /// Villagers were on the road between forests forty tiles apart.
    fn near_grove(
        &self,
        turn: &Turn<'_>,
        home: TileCoord,
        buildings: &[Building],
    ) -> Option<TileCoord> {
        let mut cells: BTreeMap<(i32, i32), (u32, TileCoord)> = BTreeMap::new();
        for n in turn.world.resources_in(Some(R::Wood), around(home, 48)) {
            if self.bad_nodes.contains_key(&n.id)
                || near(n.tile, home, 8)
                || buildings.iter().any(|b| b.kind() == B::LumberCamp && near(b.center(), n.tile, 7))
            {
                continue;
            }
            let cell = cells.entry((n.tile.x / 6, n.tile.y / 6)).or_insert((0, n.tile));
            cell.0 += u32::from(n.remaining);
            if distance_squared(n.tile, home) < distance_squared(cell.1, home) {
                cell.1 = n.tile;
            }
        }
        let mut spots: Vec<(i64, TileCoord)> = cells
            .into_values()
            .filter(|(left, at)| {
                *left >= 300 && !self.known.values().any(|k| near(k.center(), *at, 20))
            })
            .map(|(left, at)| (distance_squared(at, home) - i64::from(left.min(1500)) / 6, at))
            .collect();
        spots.sort_unstable();
        spots
            .into_iter()
            .take(16)
            .map(|(_, at)| at)
            .find(|at| super::land::approach(turn, home, *at))
    }

    /// Restart mining at a fresh patch near home before the old one is dug out.
    #[allow(clippy::too_many_arguments)]
    fn near_camps(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        ore: usize,
        busy: &mut Busy,
    ) {
        if eco.age() == Age::Dark
            || eco.stockpile().gold >= 340
            || ore >= villagers.len() * 3
            || turn.bank.wood < 100
            || buildings.iter().filter(|b| b.kind() == B::MiningCamp).count() >= 3
            || buildings.iter().any(|b| b.kind() == B::MiningCamp && !b.complete())
        {
            return;
        }
        let mut nodes = turn.world.resources_in(Some(R::Gold), around(home, 60));
        nodes.retain(|n| {
            !buildings.iter().any(|b| {
                matches!(b.kind(), B::MiningCamp | B::TownCenter) && near(b.center(), n.tile, 8)
            }) && !self.known.values().any(|k| near(k.center(), n.tile, 20))
        });
        nodes.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
        let at = nodes
            .iter()
            .step_by(3)
            .take(12)
            .map(|n| n.tile)
            .find(|at| super::land::approach(turn, home, *at));
        if let Some(at) = at {
            self.build(turn, B::MiningCamp, at, 5, 4, villagers, busy);
        }
    }

    /// What the Steward sends his Villagers to.
    #[allow(clippy::too_many_arguments)]
    fn boom_steward(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        advancing: bool,
        saving: bool,
        count: usize,
        market: bool,
    ) {
        let s = eco.stockpile();
        let flow = eco.state.recent_deliveries;
        let dark = eco.age() == Age::Dark;
        let wood_short = s.wood < 175 && flow[1] < 110 && (!dark || count >= 12);
        let dry_gold = s.gold < 250 && flow[2] < (count as u64 * 3).clamp(70, 260);
        let dry_food = s.food < 235 && flow[0] < (count as u64 * 8).max(140);
        let weights: [u8; 4] = if self.tight && !dark { [20,65,15,0] } else if dark {
            if advancing {
                [38, 48, 14, 0]
            } else if saving {
                [74, 26, 0, 0]
            } else if turn.world.seconds() >= 180 && s.food < 100 && flow[0] < 30 {
                [28, 72, 0, 0]
            } else {
                [60, 40, 0, 0]
            }
        } else if !market && wood_short {
            [30, 55, 15, 0]
        } else if dry_food && s.gold > 300 {
            [63, 26, 11, 0]
        } else if dry_gold && !wood_short {
            [43, 26, 31, 0]
        } else if wood_short {
            [39, 43, 18, 0]
        } else if saving {
            [57, 27, 16, 0]
        } else {
            [49, 35, 16, 0]
        };
        if !self.due("steward", turn.now, 4 * turn.hz) {
            return;
        }
        for seat in buildings.iter().filter(|b| b.kind() == B::TownCenter).flat_map(|t| t.garrison())
        {
            if let Some(report) = seat.steward
                && (report.weights != weights || report.training || report.cap != 100)
            {
                let order =
                    Order::StewardSettings { unit: seat.id, weights, cap: 100, training: false };
                self.send(turn, order, Ask::Other("steward"));
            }
        }
    }

    /// The Market of a town that saves for the Castle Age: whatever lies idle becomes the price.
    fn boom_trade(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        buildings: &[Building],
        saving: bool,
    ) {
        let Some(market) = buildings.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        if !self.due("market", turn.now, 3 * turn.hz) {
            return;
        }
        let s = eco.stockpile();
        let flow = eco.state.recent_deliveries;
        let prices = eco.market_prices();
        let building = market.id();
        let price = |base: u16| u32::from(base) * 130 / 100;
        let castle_ready = saving && s.food >= 750 && s.gold >= 190;
        let food_goal = if saving { 800 } else { 350 };
        let scarce_food = flow[0] < 130 || s.food < 110;
        let order = if s.wood < 130 && s.gold >= price(prices.wood) + if self.dry {0} else {210} && !castle_ready {
            turn.bank.gold = turn.bank.gold.saturating_sub(price(prices.wood));
            Order::MarketBuy { building, resource: TradeResource::Wood }
        } else if s.food < food_goal
            && scarce_food
            && !castle_ready
            && s.gold >= price(prices.food) + 210
        {
            turn.bank.gold = turn.bank.gold.saturating_sub(price(prices.food));
            Order::MarketBuy { building, resource: TradeResource::Food }
        } else if s.wood > (if s.gold < 120 && flow[2] < 60 { 275 } else { 750 })
            && s.gold < 900
            && prices.wood >= 20
        {
            turn.bank.wood = turn.bank.wood.saturating_sub(100);
            Order::MarketSell { building, resource: TradeResource::Wood }
        } else if s.stone >= 200 && s.gold < 410 && s.wood < 160 {
            // The other hundred is the second Town Center's.
            turn.bank.stone = turn.bank.stone.saturating_sub(100);
            Order::MarketSell { building, resource: TradeResource::Stone }
        } else if (s.food > 1500 || (s.food > 900 && flow[0] > 420))
            && s.gold < 200
            && prices.food > 30
        {
            turn.bank.food = turn.bank.food.saturating_sub(100);
            Order::MarketSell { building, resource: TradeResource::Food }
        } else {
            return;
        };
        self.send(turn, order, Ask::Other("trade"));
    }
}

// The SDK deliberately leaves streets even at gap zero. On a shelf,
// the only legal House can be against the TC. Look at each square of
// the footprint, and cut an opening when only trees are in the way.
impl Ai {
    fn clearing(&mut self, t: &mut Turn<'_>, home: TileCoord, v: &[Unit], busy: &mut Busy) {
        if !self.due("clearing",t.now,4*t.hz) || v.is_empty() {return;}
        let w = t.world;
        let nodes: BTreeMap<_,_> = w.resources_in(None,around(home,15)).into_iter()
            .map(|r|(r.tile,r)).collect();
        // Cut the trees closest to our side of the centre first. A tree
        // inside a perfect site on the opposite bank may be unreachable.
        if self.due("pocket wood",t.now,12*t.hz) {
            let mut jobs=BTreeMap::new();
            for u in v.iter().take(5) {
                if busy.contains(&u.id()) || u.state.gathering==Some(R::Wood) {continue;}
                let Some(node)=nodes.values().filter(|n|!self.bad_nodes.contains_key(&n.id)
                    && n.kind==R::Wood && jobs.get(&n.id).copied().unwrap_or(0)<2)
                    .min_by_key(|n|(distance_squared(n.tile,u.tile()),n.id)) else {continue;};
                *jobs.entry(node.id).or_insert(0)+=1;
                self.send(t,Order::Gather{unit:u.id(),resource:node.id},Ask::Node(node.id));
                busy.insert(u.id());
            }
        }
        // If a blocked start has an idle Scout, his population space can
        // train a builder on the other side. Aim his exit at the refused site.
        if (101..210).contains(&w.seconds()) && v.len()<=3
            && let Some(scout)=w.my_units(Some(U::Scout)).into_iter().find(|u|u.idle() && near(u.tile(),home,15))
            && let Some(town)=w.town_center()
            && let Some((at,_))=self.bad_sites.iter().find(|(q,_)|near(home,*q,7))
            && let Ok(pos)=aoe_sdk::WorldPosition::from_tile_center(*at) {
            let goal = *at;
            self.send(t,Order::SetRally{building:town.id(),target:aoe_sdk::RallyTarget::Ground(pos)},Ask::Other("exit"));
            self.send(t,Order::Delete{entities:vec![scout.id()]},Ask::Other("free place"));
            // Try the same site once the new builder has emerged.
            for (p,until) in &mut self.bad_sites {
                if *p==goal { *until=t.now+32*t.hz; }
            }
        }
        let mut choices=Vec::new();
        for y in home.y-13..=home.y+12 {
            'site: for x in home.x-13..=home.x+12 {
                let origin=TileCoord::new(x,y);
                if self.bad_sites.iter().any(|(q,_)|*q==origin) {continue;}
                let mut trees=Vec::new();
                for i in 0..4 {
                    let p=TileCoord::new(x+i/2,y+i%2);
                    if w.visibility(p)==aoe_sdk::Visibility::Unexplored || w.known_water(p)
                        || self.plots.iter().any(|r|r.contains(p)) {continue 'site;}
                    if let Some(node)=nodes.get(&p) {
                        if node.kind==R::Gold || node.kind==R::Stone {continue 'site;}
                        trees.push(node.id);
                    } else if w.passable(p)!=Some(true) {continue 'site;}
                }
                let hand=v.iter().filter(|u|!busy.contains(&u.id()))
                    .min_by_key(|u|distance_squared(u.tile(),origin));
                let Some(u)=hand else {continue;};
                if !near(u.tile(),origin,13) {continue;}
                let score=distance_squared(u.tile(),origin)+trees.len() as i64*130
                    +if near(origin,home,3) {35}else{0};
                choices.push((score,origin,u.id(),trees));
            }
        }
        choices.sort_unstable();
        for (_,origin,id,trees) in choices.into_iter().take(24) {
            let Some(u)=w.unit(id) else { continue; };
            if !super::land::approach(t,u.tile(),origin) {continue;}
            if trees.is_empty() {
                if t.pay(t.building_cost(B::House)) {
                    busy.insert(id);
                    self.send(t,Order::Build{builders:vec![id],kind:B::House,origin},Ask::Site(B::House,origin));
                }
                return;
            }
            if trees.iter().any(|id|self.bad_nodes.contains_key(id)) {continue;}
            if self.due("axe",t.now,24*t.hz) {
                for (i,u) in v.iter().filter(|u|u.state.gathering!=Some(R::Wood)).take(3).enumerate() {
                    let resource=trees[i%trees.len()];
                    if !self.bad_nodes.contains_key(&resource) && busy.insert(u.id()) {
                        self.send(t,Order::Gather{unit:u.id(),resource},Ask::Node(resource));
                    }
                }
            }
            return;
        }
    }
}
