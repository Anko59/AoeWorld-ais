//! The town. `tune` sets the Brain's plan for this decision; `first_needs` pays, before anybody
//! else may spend, for what the town cannot live without, in the order in which its lack kills.
use super::{
    Mind,
    ground::{beside, near},
};
use aoe_ai::{
    Config,
    blackboard::{Blackboard, Plan},
    candidate::Decision,
    config::Shares,
    context::{Context, OrderBudgetExhausted},
    geometry::dist2,
    play::{buildorder, constructor},
    view::Tile,
};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Order, ResourceKind, Tech, TileCoord, TradeResource, UnitKind,
    UnitTask, World,
};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct Realm {
    /// Building kinds without a site, or just ordered: not asked again before this tick.
    waits: BTreeMap<B, u64>,
    /// Drop-offs without room for another field.
    full: BTreeMap<Tile, u64>,
    barren: Vec<(Tile, u64)>,
    fed_at: u64,
    pub starving: bool,
    pub woodless: bool,
    farm_goal: usize,
    /// Since when Villagers hide in a Town Center, and until when they stay out.
    hidden: Option<u64>,
    out_until: u64,
    sites_missing: u32,
    pub age_ready: bool,
    /// Fewer soldiers than the town needs, and far fewer.
    bare: bool,
    naked: bool,
}

impl Realm {
    pub fn describe(&self) -> String {
        format!(
            "farms wanted {}{}{}{} no site {}",
            self.farm_goal,
            if self.naked { " NAKED" } else if self.bare { " BARE" } else { "" },
            if self.starving { " STARVING" } else { "" },
            if self.woodless { " WOODLESS" } else { "" },
            self.sites_missing
        )
    }
}

/// What never changes in the plan.
pub fn doctrine() -> Config {
    Config {
        orders_per_decision: 45,
        site_queries_per_decision: 10,
        land_queries_per_decision: 24,
        // Generals and Vassals cost what a whole wave costs; saving for them stops the Villagers.
        vassals: 0,
        generals: 0,
        save_for_management: false,
        castle_gold_boost: 0.0,
        castle_stone_share: 0.0,
        castle_worker_floors: [0.0; 4],
        upkeep_max_food_share: 0.0,
        expand_villagers: 24,
        expand_workers_per_center: 40,
        predator_worker_group: 7,
        predator_worker_radius: 8,
        market_interval_seconds: 3,
        feudal_villagers: 20,
        // In a "late economy" the Brain answers no question about ground outside the view: then
        // no seeker finds a way and no bridge is laid just when the last realm must be found.
        late_economy_min_villagers: 9999,
        ..Config::default()
    }
}

fn shares(w: [u32; 4]) -> Shares {
    w.map(|v| f64::from(v) / 100.0)
}

pub fn tune(cfg: &mut Config, board: &Blackboard, world: &World, mind: &mut Mind) {
    let Some(eco) = world.economy() else { return };
    let s = eco.stockpile();
    let buildings = world.my_buildings(None);
    let done = |k: B| buildings.iter().filter(|b| b.kind() == k && b.complete()).count();
    let total = |k: B| buildings.iter().filter(|b| b.kind() == k).count();
    let hidden = buildings
        .iter()
        .flat_map(|b| b.garrison())
        .filter(|g| g.kind == UnitKind::Villager)
        .count();
    let count = world.my_units(Some(UnitKind::Villager)).len() + hidden;
    let units = world.my_units(None);
    let army = units.iter().filter(|u| u.is_military() && u.kind() != UnitKind::Scout).count();
    let age = eco.age();
    let castle = matches!(age, Age::Castle | Age::Imperial);
    let farmless = world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
    let raided = board.raid_until > world.tick() as i64;
    let studies = |t: Tech| buildings.iter().any(|b| b.state.queued_technologies().any(|q| q == t));

    // --- The Castle Age: the Brain stops all Villagers at 28 until it is bought. Here the town
    // grows until the price is in sight, and only then saves for it.
    let kinds = buildorder::CASTLE_REQUIREMENT.iter().filter(|k| done(**k) > 0).count();
    let price = world.civilisation().map_or_else(
        || aoe_sdk::rules::tech_cost(Tech::CastleAge),
        |c| {
            let known: Vec<Tech> = eco.researched().collect();
            c.tech_cost(Tech::CastleAge, &known)
        },
    );
    let ready = age == Age::Feudal
        && kinds >= 2
        && count >= 26
        && (army >= 5 || count >= 40)
        && !(raided && army < 8)
        && s.food * 20 >= price.food * if mind.realm.age_ready { 8 } else { 11 }
        && s.gold * 2 >= price.gold;
    mind.realm.age_ready = ready;
    cfg.castle_villagers = if ready { 1 } else { 999 };
    cfg.castle_army_min = if ready { 0 } else { 8 };
    // Imperial once the town is big and guarded.
    cfg.imperial_villagers = if count >= 85 && army >= 36 { 80 } else { 999 };
    cfg.imperial_army_min = 24;

    // --- Who works where. Weights are proportions of the stock the Steward aims at.
    let farms = total(B::Farm);
    let goal = mind.realm.farm_goal;
    let g = &mind.ground;
    let stoneless = castle && s.stone < 100 && total(B::TownCenter) < 4;
    let w: [u32; 4] = match age {
        Age::Dark if studies(Tech::FeudalAge) => [22, 62, 16, 0],
        // He would send them after food that nobody can reach: planks for fields and a Dock.
        Age::Dark if mind.realm.starving && s.wood < 100 => [30, 70, 0, 0],
        // Without a camp, or with one that brings nothing: planks before everything but bread.
        Age::Dark if count >= 6 && s.wood < 100 && total(B::LumberCamp) == 0 => [48, 52, 0, 0],
        Age::Dark if mind.realm.woodless => [40, 60, 0, 0],
        Age::Dark if count >= 18 => [66, 34, 0, 0],
        // Today's opening is the fastest there is.
        Age::Dark => [62, 34, 4, 0],
        _ if farmless => [20, 38, 42, 0],
        _ if mind.realm.woodless && s.food > 150 => [14, 78, 8, 0],
        // Nobody can farm fields that are not there: hunger is a lack of wood then.
        _ if s.wood < 150 && farms * 2 < goal => [24, 70, if s.gold > 600 { 0 } else { 6 }, 0],
        Age::Feudal if done(B::ArcheryRange) == 0 && s.food > 60 => [26, 58, 16, 0],
        _ if s.food < 200 && s.gold > 600 => [72, 26, 2, 0],
        Age::Feudal if kinds < 2 && s.food > 300 => [26, 52, 22, 0],
        Age::Feudal if ready => [60, 20, 20, 0],
        Age::Feudal => [42, 37, 21, 0],
        _ if s.food > 4000 => [4, if s.wood > 2000 { 4 } else { 30 }, 64, 2],
        _ if s.wood > 900 => [46, 8, 44, 2],
        _ if s.gold > 1500 && s.food < 600 => [65, 27, 6, 2],
        _ if s.food > 1300 && s.gold < 500 => [18, if s.wood < 200 { 32 } else { 24 }, 50, 0],
        _ if stoneless => [41, 27, 24, 8],
        _ => [43, 26, 30, 1],
    };
    // --- A town of 120 with 14 soldiers was razed by a smaller one with 40: the army has a floor
    // that grows with the town, and below it soldiers come before fields, towns and Villagers.
    let floor = match count {
        0..=27 => 0,
        28..=44 => count / 4,
        _ => count * 2 / 5,
    }
    .min(90);
    let feudal = age != Age::Dark;
    let bare = feudal && done(B::ArcheryRange) > 0 && army < floor;
    mind.realm.bare = bare;
    // Half the floor is an emergency, and so is a raid that finds too few.
    mind.realm.naked = bare && count >= 40 && (army * 2 < floor || raided);
    let w = if bare && s.food > 80 && !mind.realm.woodless && !farmless {
        if s.gold < 300 { [34, 32, 34, 0] } else { [38, 38, 24, 0] }
    } else {
        w
    };
    let mix = shares(w);
    cfg.dark_shares = mix;
    cfg.feudal_shares = mix;
    cfg.castle_shares = mix;
    cfg.imperial_shares = mix;

    // --- The Market turns what lies about into what is missing.
    let towns = total(B::TownCenter);
    cfg.market_gold_reserve = if castle { 700 } else { 350 };
    cfg.market_wood_reserve = if castle { 500 } else { 260 };
    cfg.market_food_reserve = if castle { 900 } else { 1000 };
    cfg.market_stone_gold_floor = if towns < 3 { 150 } else { 700 };
    cfg.market_stone_reserve = 700;

    // --- Towns and Castles.
    cfg.town_centers = if count >= 130 { 5 } else if count >= 85 { 4 } else { 3 };
    cfg.castles = if count >= 80 && towns >= 3 { towns as u32 } else { 0 };

    // --- Schools and soldiers. A weight of nothing switches a line off.
    let rich = s.food > 1200 && s.gold > 800;
    cfg.army_training_queue = if rich { 5 } else if bare { 3 } else { 2 };
    cfg.army_train_orders = 16;
    cfg.max_barracks = if count >= 90 { 3 } else { 1 };
    cfg.max_ranges = if castle { (count as u32 / 13).clamp(2, 12) } else { 2 };
    cfg.army_min_villagers = 12;
    let rams = mind.war.rams as usize;
    let riders = mind.war.riders_seen;
    let spears = mind.war.spears;
    let guards_wanted = if g.no_gold() || s.gold < if bare { 150 } else { 60 } { 4.0 } else { 1.0 };
    // Food is for Villagers and the age until the Castle Age stands.
    let foot = if riders >= 2 && spears < riders * 3 / 2 + 2 {
        5.0
    } else if raided && army < 10 || (s.food > 900 && army * 3 < count) {
        1.5
    } else {
        0.0
    };
    let hungry = !castle && s.food < 250 && !raided && !bare;
    let riders_out = units.iter().filter(|u| u.state.can_auto_scout).count();
    let lance = castle && (count >= 55 || s.food > 900);
    cfg.army_mix = vec![
        (UnitKind::Spearman, foot),
        (UnitKind::Militia, if s.food > 1500 || (raided && s.wood < 40) { 1.0 } else { 0.0 }),
        (UnitKind::Archer, if s.gold < 45 { 0.1 } else { 5.0 }),
        (UnitKind::Skirmisher, if hungry { 0.2 } else { guards_wanted }),
        // Riders that explore by themselves, as long as nobody is known.
        (UnitKind::Scout, if mind.war.blind() && riders_out < 5 { 3.0 } else { 0.0 }),
        (UnitKind::BatteringRam, if rams < 3 + army / 14 { 6.0 } else { 0.0 }),
        (UnitKind::Mangonel, 0.0),
        (UnitKind::Scorpion, 0.0),
        (UnitKind::Knight, 0.0),
    ];
    cfg.castle_knight_weight = if lance { 5.0 } else { 0.0 };
}

type Done = Result<bool, OrderBudgetExhausted>;

/// Raise one building, or put its whole price aside: a part of a price never becomes the rest.
fn raise(
    ctx: &mut Context<'_>,
    realm: &mut Realm,
    kind: B,
    at: Tile,
    reach: i32,
    hands: usize,
) -> Done {
    if !ctx.building_available(kind) || ctx.board.cooling("world-limit:build", ctx.tick) {
        return Ok(false);
    }
    let price = ctx.building_price(kind);
    let waiting = realm.waits.get(&kind).is_some_and(|until| *until > ctx.tick);
    if waiting {
        return Ok(false);
    }
    if !ctx.can_afford(price) {
        ctx.reserve(price);
        return Ok(false);
    }
    let crew = constructor::crew_near(ctx, at, hands);
    let Some(first) = crew.first().map(|v| v.tile()) else {
        return Ok(false);
    };
    let layers: &[(i32, i32)] = match kind {
        B::Farm => &[(0, 0), (2, 0)],
        B::LumberCamp | B::MiningCamp => &[(0, 0), (4, 0)],
        B::TownCenter => &[(0, 1), (6, 0)],
        _ => &[(0, 1), (12, 0), (40, 0)],
    };
    let mut site = None;
    'search: for (more, gap) in layers {
        for _ in 0..2 {
            let Some(found) = ctx.find_build_site(kind, at, reach + more, *gap) else { break };
            let (w, h) = (kind.side(), kind.depth());
            let sides = [
                (found.0 - 1, found.1),
                (found.0 + w, found.1),
                (found.0, found.1 - 1),
                (found.0, found.1 + h),
            ];
            // Unknown ground is the server's to judge; known ground must have a walk to it.
            let open = !ctx.knows_land(first)
                || sides.iter().any(|t| ctx.land_access(first, *t).unwrap_or(true));
            if open {
                site = Some(found);
                break 'search;
            }
            let key = (format!("{kind:?}"), found.0, found.1);
            let until = ctx.tick + 90 * ctx.hz();
            ctx.board.bad_site_expiry.insert(key.clone(), until);
            ctx.board.bad_sites.insert(key);
        }
    }
    let Some(tile) = site else {
        realm.sites_missing += 1;
        realm.waits.insert(kind, ctx.tick + 12 * ctx.hz());
        return Ok(false);
    };
    ctx.spend(price)?;
    ctx.order_or_stop(
        "build",
        Order::Build {
            builders: crew.iter().map(|v| EntityId(v.id)).collect(),
            kind,
            origin: TileCoord::new(tile.0, tile.1),
        },
    )?;
    let tick = ctx.tick;
    ctx.board.plans.push(Plan { kind, tile, tick });
    for v in &crew {
        ctx.board.builders.insert(v.id, (format!("{kind:?}"), tile));
    }
    realm.waits.insert(kind, tick + 2 * ctx.hz());
    Ok(true)
}

/// One more field beside a Mill or Town Center, or the next Mill when all are full.
fn field(ctx: &mut Context<'_>, realm: &mut Realm, home: Tile) -> Done {
    if constructor::pending(ctx, B::Farm) >= 4 || ctx.count(B::Mill, true) == 0 {
        return Ok(false);
    }
    let tick = ctx.tick;
    realm.full.retain(|_, until| *until > tick);
    let plots: Vec<Tile> =
        ctx.buildings.iter().filter(|b| b.kind == B::Farm).map(|b| b.center()).collect();
    let mut drops: Vec<Tile> = ctx
        .buildings
        .iter()
        .filter(|b| b.complete && matches!(b.kind, B::TownCenter | B::Mill))
        .map(|b| b.center())
        .filter(|d| {
            !realm.full.contains_key(d) && plots.iter().filter(|p| near(**p, *d, 8)).count() < 8
        })
        .collect();
    drops.sort_by_key(|d| (dist2(*d, home), *d));
    if let Some(at) = drops.first().copied() {
        let missing = realm.sites_missing;
        let placed = raise(ctx, realm, B::Farm, at, 6, 1)?;
        if realm.sites_missing > missing {
            realm.full.insert(at, tick + 120 * ctx.hz());
            realm.waits.remove(&B::Farm);
        }
        return Ok(placed);
    }
    if constructor::pending(ctx, B::Mill) == 0 && constructor::total(ctx, B::Mill) < 14 {
        let ring =
            [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
        let turn = (tick / (6 * ctx.hz())) as usize;
        let from = ctx.centers.get(turn / 8 % ctx.centers.len().max(1)).copied().unwrap_or(home);
        let d = ring[turn % ring.len()];
        return raise(ctx, realm, B::Mill, (from.0 + d.0, from.1 + d.1), 8, 1);
    }
    Ok(false)
}

/// Whoever hides too long starves the realm: out again as soon as the gate is clear, and after a
/// minute in any case, for a town that earns nothing is lost anyway.
fn shelter(ctx: &mut Context<'_>, realm: &mut Realm) -> Decision {
    let hiding: Vec<(u32, Tile)> = ctx
        .buildings
        .iter()
        .filter(|b| b.complete && b.garrison.iter().any(|g| g.1 == UnitKind::Villager))
        .map(|b| (b.id, b.center()))
        .collect();
    let Some((_, at)) = hiding.first().copied() else {
        realm.hidden = None;
        return Ok(());
    };
    let since = *realm.hidden.get_or_insert(ctx.tick);
    let blades = ctx.enemies.iter().filter(|e| e.alive && e.military && near(e.tile(), at, 13)).count();
    let hz = ctx.hz();
    let clear = blades == 0 && ctx.tick > since + 5 * hz;
    let bows = ctx.army.iter().filter(|u| near(u.tile(), at, 20)).count();
    if (clear || bows > blades || ctx.tick > since + 60 * hz) && ctx.tick >= realm.out_until {
        realm.out_until = ctx.tick + 12 * hz;
        realm.hidden = None;
        for (id, _) in hiding {
            ctx.order_or_stop("back_to_work", Order::BackToWork { building: EntityId(id) })?;
        }
    }
    Ok(())
}

/// The realm without a Town Center: whatever there is becomes the stone for a new one.
fn stones(ctx: &mut Context<'_>) -> Decision {
    let market = ctx.buildings.iter().find(|b| b.kind == B::Market && b.complete).map(|b| b.id);
    let (Some(id), Some(eco)) = (market, ctx.economy.clone()) else {
        return Ok(());
    };
    let price = ctx.building_price(B::TownCenter);
    if ctx.board.cooling("stones", ctx.tick) {
        return Ok(());
    }
    let building = EntityId(id);
    let order = if eco.stone < price[3] {
        if eco.gold > u32::from(eco.stone_price) * 13 / 10 {
            Order::MarketBuy { building, resource: TradeResource::Stone }
        } else if eco.food > 200 {
            Order::MarketSell { building, resource: TradeResource::Food }
        } else if eco.wood > price[1] + 100 {
            Order::MarketSell { building, resource: TradeResource::Wood }
        } else {
            return Ok(());
        }
    } else if eco.wood < price[1] && eco.gold > u32::from(eco.wood_price) * 13 / 10 {
        Order::MarketBuy { building, resource: TradeResource::Wood }
    } else {
        return Ok(());
    };
    ctx.board.cool("stones", ctx.tick, 2 * ctx.hz());
    ctx.order_or_stop("stones", order)?;
    Ok(())
}

/// Fields the town should have: the hands that food needs, less those whom wild food still feeds.
fn fields_wanted(ctx: &Context<'_>, mind: &Mind) -> usize {
    let count = ctx.villagers.len();
    let food = ctx.economy.as_ref().map_or(0, |e| e.food);
    if !ctx.building_available(B::Farm) || food > 5000 {
        return 0;
    }
    if mind.realm.starving {
        return (count / 3 + 1).max(2);
    }
    if count < 12 {
        return 0;
    }
    let boats = ctx.units.iter().filter(|u| u.kind == UnitKind::FishingShip).count();
    let fed = (mind.ground.wild / 90).min(14) as usize + boats;
    let share = if ctx.castle() {
        if food > 2000 { 25 } else { 46 }
    } else if ctx.feudal() {
        if food > 600 { 34 } else { 47 }
    } else {
        48
    };
    (count * share / 100).saturating_sub(fed).min(90)
}

pub fn first_needs(ctx: &mut Context<'_>, mind: &mut Mind) -> Decision {
    let (Some(eco), Some(home)) = (ctx.economy.clone(), ctx.home) else {
        return Ok(());
    };
    let hz = ctx.hz();
    let count = ctx.villagers.len();
    mind.ground.survey(ctx, home);

    // A Steward for a second office costs 1,000 food and gold; one leads a hundred well.
    if !(count >= 90 && eco.food >= 1400 && eco.gold >= 1400) {
        let towns: Vec<u32> =
            ctx.buildings.iter().filter(|b| b.kind == B::TownCenter).map(|b| b.id).collect();
        ctx.draining.extend(towns);
    }
    // Two hundred feed any army the realm can lead; and nobody more to guard while guards lack.
    // With food to spare Villagers take nothing from the soldiers.
    if count > 210 || (mind.realm.naked && eco.food < 250) {
        ctx.board.hold_villagers_tick = ctx.tick as i64;
    }

    // --- What is missing, told by what comes in and not by what lies there.
    // In the first minutes every load becomes a Villager at once: an empty larder means nothing.
    if mind.income[0] >= 20 || eco.food >= 120 || mind.seconds < 200 {
        mind.realm.fed_at = ctx.tick;
    }
    mind.realm.starving = ctx.tick > mind.realm.fed_at + 30 * hz;
    mind.realm.woodless = count >= 12
        && mind.seconds > 420
        && eco.wood < 130
        && (mind.income[1] as usize) < count * 3 / 2;
    mind.realm.farm_goal = fields_wanted(ctx, mind);
    // Soldiers first: the next field waits unless hunger is near.
    let goal = if mind.realm.bare && eco.food > 150 {
        mind.realm.farm_goal.min(count / 4)
    } else {
        mind.realm.farm_goal
    };

    shelter(ctx, &mut mind.realm)?;
    if ctx.board.raid_until <= ctx.tick as i64 {
        mind.rescue.foundations(ctx)?;
        mind.rescue.way_out(ctx, &mut mind.war, mind.income, home)?;
    }
    if ctx.count(B::TownCenter, false) == 0 {
        stones(ctx)?;
        // The Brain founds it where the people are; nothing else is worth a plank until then.
        ctx.reserve(ctx.building_price(B::TownCenter));
        return Ok(());
    }

    let raided = ctx.board.raid_until > ctx.tick as i64;
    let farms = constructor::total(ctx, B::Farm);
    let studying = |ctx: &Context<'_>, tech: Tech| {
        ctx.buildings.iter().any(|b| b.queued_technologies.contains(&tech))
    };
    let realm = &mut mind.realm;

    // --- Room to live. The Steward builds Houses too, but not before wood is spent elsewhere.
    if ctx.free_population() <= 1 && constructor::pending(ctx, B::House) == 0 {
        raise(ctx, realm, B::House, home, 14, 2)?;
    }

    // --- Wood first: without it there are no camps to get wood with.
    let camps = constructor::total(ctx, B::LumberCamp);
    let open_camp = constructor::pending(ctx, B::LumberCamp) > 0;
    let slow = count >= 13 && eco.wood < 400 && (mind.income[1] as usize) < count * 3;
    // The first one out of the starting stock, before Houses, Dock and boats eat it: later its
    // price never comes together. Only trees at the very door can wait for it.
    let first = camps == 0 && (count >= 5 || mind.ground.thin_wood() && count >= 4);
    // Training is never stopped to save for it: a hold renewed each decision has no end, and a
    // town that waited like that for its Market stood at 23 Villagers for a quarter of an hour.
    let room = camps < count / 7 + 1;
    if !open_camp && (first || camps > 0 && room && (realm.woodless || slow)) {
        // A camp that still has its forest needs hands, not a neighbour.
        let sites: Vec<Tile> =
            ctx.buildings.iter().filter(|b| b.kind == B::LumberCamp).map(|b| b.center()).collect();
        let mut full = 0;
        for at in sites {
            full += usize::from(ctx.resources_near(ResourceKind::Wood, at, 6).len() >= 6);
        }
        let enough = full * 14 > count.min(90) || (full * 9 > count && !realm.woodless);
        if !enough || camps == 0 {
            let few = if realm.woodless || camps == 0 { 2 } else { 6 };
            let near_one = mind.ground.forest(ctx, home, 40, few);
            let at = near_one.or_else(|| mind.ground.forest(ctx, home, 85, 5));
            if let Some(at) = at {
                raise(ctx, realm, B::LumberCamp, at, 4, if count < 8 { 1 } else { 3 })?;
            }
        }
    }

    // --- The first Mill, and fields when nothing wild is left to eat.
    if constructor::total(ctx, B::Mill) == 0 && (count >= 9 || (count >= 6 && eco.food < 60)) {
        let mut berries = ctx.resources_near(ResourceKind::Food, home, 16);
        berries.retain(|n| !ctx.world.known_water(n.tile()));
        berries.sort_by_key(|n| (dist2(n.tile(), home), n.id));
        let at = berries
            .iter()
            .take(6)
            .map(|n| n.tile())
            .find(|at| beside(ctx, home, *at))
            .unwrap_or(home);
        raise(ctx, realm, B::Mill, at, 7, 1)?;
    }
    if realm.starving && farms < goal {
        field(ctx, realm, home)?;
    }

    let feudal = ctx.feudal();
    let castle = ctx.castle();
    if !feudal {
        if studying(ctx, Tech::FeudalAge) || (count >= 16 && buildorder::requirement_kinds(ctx) < 2) {
            if constructor::total(ctx, B::Barracks) == 0 {
                raise(ctx, realm, B::Barracks, home, 18, 3)?;
            }
        } else if farms < goal.min(4) && count >= 14 {
            field(ctx, realm, home)?;
        }
        return Ok(());
    }

    // --- Feudal. A poor start gets its Market before its soldiers, a threatened one its Range.
    if constructor::total(ctx, B::Barracks) == 0 {
        raise(ctx, realm, B::Barracks, home, 18, 3)?;
    }
    let ranges = constructor::total(ctx, B::ArcheryRange);
    let market = constructor::total(ctx, B::Market);
    let farmless = !ctx.building_available(B::Farm);
    let poor = mind.ground.thin_wood() || farmless || (realm.woodless && eco.gold > 250);    if ctx.count(B::Barracks, true) > 0 {
        let first = if poor && !raided && !mind.ground.close_foe() {
            [(B::Market, 1), (B::ArcheryRange, 1)]
        } else {
            [(B::ArcheryRange, 1), (B::ArcheryRange, 1)]
        };
        for (kind, wanted) in first {
            if constructor::total(ctx, kind) < wanted {
                raise(ctx, realm, kind, home, 20, 3)?;
            }
        }
    }
    if constructor::total(ctx, B::MiningCamp) == 0 {
        let mut gold = ctx.resources_near(ResourceKind::Gold, home, 60);
        gold.sort_by_key(|n| (dist2(n.tile(), home), n.id));
        let at = gold.iter().take(8).map(|n| n.tile()).find(|at| beside(ctx, home, *at));
        if let Some(at) = at {
            raise(ctx, realm, B::MiningCamp, at, 5, 2)?;
        }
    }
    if farms < goal.min(6) && ranges > 0 {
        field(ctx, realm, home)?;
    }
    if !castle {
        if ranges > 0 && count >= 20 {
            let next = [
                (B::Market, eco.gold > 300 || market > 0),
                (B::Blacksmith, true),
                (B::Market, true),
            ];
            let kinds = buildorder::castle_requirement_kinds(ctx);
            let placed = [B::ArcheryRange, B::Stable, B::Blacksmith, B::Market]
                .iter()
                .filter(|k| constructor::total(ctx, **k) > 0)
                .count();
            if kinds < 2 && placed < 2 {
                for (kind, now) in next {
                    if now && ctx.building_available(kind) && constructor::total(ctx, kind) == 0 {
                        raise(ctx, realm, kind, home, 22, 3)?;
                        break;
                    }
                }
            }
        }
        if farms < goal {
            field(ctx, realm, home)?;
        }
        if ranges < 2 && count >= 24 {
            raise(ctx, realm, B::ArcheryRange, home, 22, 2)?;
        }
        if market == 0 && count >= 24 {
            raise(ctx, realm, B::Market, home, 24, 2)?;
        }
        return Ok(());
    }

    // --- Castle Age: the second town where the missing resource lies, then schools and fields.
    let towns = constructor::total(ctx, B::TownCenter);
    let wanted = ctx.config.town_centers as usize;
    let tick = ctx.tick;
    realm.barren.retain(|(_, until)| *until > tick);
    let stone = ctx.building_price(B::TownCenter)[3];
    if towns < wanted
        && constructor::pending(ctx, B::TownCenter) == 0
        && !raided
        && !(realm.naked && towns > 0)
        && eco.stone >= stone
        && !ctx.board.cooling("homestead", tick)
    {
        let barren: Vec<Tile> = realm.barren.iter().map(|(t, _)| *t).collect();
        // The Brain's own expansion waits: it looks for room, not for riches.
        ctx.board.cool("expand", tick, 6 * hz);
        if let Some(at) = mind.ground.homestead(ctx, home, &barren) {
            let missing = realm.sites_missing;
            if raise(ctx, realm, B::TownCenter, at, 9, 7)? {
                eprintln!("{}s town {} at {at:?}", mind.seconds, towns + 1);
                ctx.board.cool("homestead", tick, 20 * hz);
            } else if realm.sites_missing > missing {
                realm.barren.push((at, tick + 600 * hz));
                realm.waits.remove(&B::TownCenter);
            }
        } else {
            // Nothing rich in sight: the Brain takes any room there is.
            ctx.board.cool("homestead", tick, 60 * hz);
            ctx.board.cooldowns.remove("expand");
        }
    }
    let soldiers = ctx.army.len();
    if soldiers >= 8 && constructor::total(ctx, B::Blacksmith) == 0 {
        raise(ctx, realm, B::Blacksmith, home, 24, 3)?;
    }
    if soldiers >= 8 && constructor::total(ctx, B::SiegeWorkshop) == 0 && ctx.count(B::Blacksmith, true) > 0
    {
        raise(ctx, realm, B::SiegeWorkshop, home, 26, 4)?;
    }
    if farms < (goal * 3 / 4).max(10).min(goal) {
        field(ctx, realm, home)?;
    }
    if constructor::total(ctx, B::Market) == 0 {
        raise(ctx, realm, B::Market, home, 24, 2)?;
    }
    // More schools only while the ones that stand are busy.
    let idle = |ctx: &Context<'_>, kind: B| {
        ctx.buildings.iter().filter(|b| b.kind == kind && b.complete && b.queue_length == 0).count()
    };
    let spare = (eco.food.min(eco.gold) / 900).min(12) as usize;
    let base = |i: usize| ctx.centers.get(i % ctx.centers.len().max(1)).copied().unwrap_or(home);
    let turn = (tick / (7 * hz)) as usize;
    let at = base(turn);
    let plans = [
        (B::Stable, (count / 18).clamp(0, 8) + spare),
        (B::ArcheryRange, (count / 14).clamp(2, 9) + spare / 2),
        (B::SiegeWorkshop, if count >= 90 { 2 } else { 1 }),
    ];
    for (kind, wanted) in plans {
        if constructor::total(ctx, kind) < wanted
            && constructor::pending(ctx, kind) < 2
            && idle(ctx, kind) < 2
            && ctx.building_available(kind)
        {
            raise(ctx, realm, kind, at, 22, 3)?;
            break;
        }
    }
    if farms < goal {
        field(ctx, realm, home)?;
    }

    // --- Gold is capped by tiles, not by miners: five to a tile, so open the next mine.
    if eco.gold < 700
        && (mind.income[2] as usize) < count * 5
        && constructor::pending(ctx, B::MiningCamp) == 0
        && constructor::total(ctx, B::MiningCamp) < (count / 12).clamp(2, 12)
        && !ctx.board.cooling("mine", tick)
    {
        ctx.board.cool("mine", tick, 15 * hz);
        let mines: Vec<Tile> =
            ctx.buildings.iter().filter(|b| b.kind == B::MiningCamp).map(|b| b.center()).collect();
        let foes: Vec<Tile> = ctx.enemy_buildings().iter().map(|b| b.center()).collect();
        let mut gold = Vec::new();
        for town in ctx.centers.clone() {
            gold.extend(ctx.resources_near(ResourceKind::Gold, town, 50).into_iter().map(|n| {
                (dist2(n.tile(), town), n.id, n.tile())
            }));
        }
        gold.retain(|(_, _, t)| {
            !mines.iter().any(|m| near(*m, *t, 7)) && !foes.iter().any(|f| near(*f, *t, 24))
        });
        gold.sort_unstable();
        let next = gold.iter().take(6).map(|g| g.2).find(|t| beside(ctx, home, *t));
        if let Some(next) = next {
            raise(ctx, realm, B::MiningCamp, next, 5, 3)?;
        }
    }
    // The Steward leaves miners where they are, however much gold lies about without a plank.
    if eco.gold > 1000 && eco.wood < 150 && !ctx.board.cooling("glut", tick) {
        ctx.board.cool("glut", tick, 8 * hz);
        let miners: Vec<(u32, Tile)> = ctx
            .villagers
            .iter()
            .filter(|v| {
                v.gathering == Some(ResourceKind::Gold)
                    && v.carrying.is_none_or(|c| c.1 < 4)
                    && !matches!(v.task, UnitTask::Building)
            })
            .take(4)
            .map(|v| (v.id, v.tile()))
            .collect();
        for (id, from) in miners {
            let mut trees = ctx.resources_near(ResourceKind::Wood, from, 24);
            trees.sort_by_key(|n| (dist2(n.tile(), from), n.id));
            let tree = trees
                .iter()
                .skip(id as usize % 4)
                .take(4)
                .map(|n| (n.id, n.tile()))
                .find(|(_, at)| beside(ctx, from, *at));
            if let Some((resource, _)) = tree {
                ctx.order_or_stop("glut", Order::Gather { unit: EntityId(id), resource })?;
            }
        }
    }
    Ok(())
}
