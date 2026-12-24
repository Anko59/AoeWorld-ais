use aoe_ai::{candidate::Decision, context::Context, geometry::dist2, play::constructor};
use aoe_sdk::{BuildingKind, EntityId, Order, UnitKind};

/// Keep the first Town Center producing through housing and food stalls.
/// The steward takes over as soon as the opening has a working population.
pub fn keep_recruiting(ctx: &mut Context<'_>) -> Decision {
    if ctx.feudal()
        || ctx.villagers.len() >= 8
        || ctx.board.raid_until > ctx.tick as i64
        || ctx.board.cooling("opening-retry", ctx.tick)
    {
        return Ok(());
    }
    let Some(town) = ctx.center.as_ref().filter(|town| town.complete) else {
        return Ok(());
    };
    let (id, home) = (town.id, town.center());
    // Keep one Villager ready behind the current recruit. A Steward only
    // starts one after it sees the queue empty on its next pass.
    let can_queue = town.queue_length < 2 && town.queued_technologies.is_empty();
    let room = ctx.free_population();
    let villager = ctx.unit_price(UnitKind::Villager);
    ctx.board.cool("opening-retry", ctx.tick, 3 * ctx.hz());

    if room > 0 && can_queue && !ctx.hold_town_center && ctx.try_spend(villager)? {
        ctx.order_or_stop(
            "opening_recruit",
            Order::Train {
                building: EntityId(id),
                kind: UnitKind::Villager,
            },
        )?;
        ctx.queued += 1;
        ctx.board.bump("opening_recruits");
    }

    let house = BuildingKind::House;
    if ctx.free_population() <= 1
        && constructor::pending(ctx, house) == 0
        && let Some(builder) = constructor::builder_near(ctx, home)
        && constructor::place(ctx, house, builder.tile(), &[builder.id], Some(12), 1)?
    {
        ctx.board.bump("opening_houses");
    }
    Ok(())
}

/// Keep productive plots alive when military upkeep starts competing with
/// Villager training. Rebuild near a drop-off if the farms have already gone.
pub fn keep_farmland(ctx: &mut Context<'_>) -> Decision {
    let (Some(eco), Some(home)) = (&ctx.economy, ctx.home) else {
        return Ok(());
    };
    if !ctx.castle()
        || eco.food >= 150 + 3 * eco.food_upkeep_per_minute
        || ctx.board.raid_until > ctx.tick as i64
        || ctx.board.cooling("food-recovery", ctx.tick)
    {
        return Ok(());
    }

    let farm = BuildingKind::Farm;
    let cost = ctx.building_price(farm);
    if eco.wood < cost[1].saturating_mul(2) || !ctx.can_afford(cost) {
        return Ok(());
    }
    ctx.board.cool("food-recovery", ctx.tick, 8 * ctx.hz());

    let farms: Vec<_> = ctx
        .buildings
        .iter()
        .filter(|site| site.kind == farm && site.complete)
        .collect();
    let farm_count = farms.len();
    let mills: Vec<_> = ctx
        .buildings
        .iter()
        .filter(|site| site.kind == BuildingKind::Mill && site.complete)
        .collect();
    let mill = farms
        .iter()
        .filter_map(|plot| {
            mills
                .iter()
                .min_by_key(|mill| (dist2(mill.center(), plot.center()), mill.id))
        })
        .filter(|mill| mill.farm_reseeds == 0)
        .min_by_key(|mill| (dist2(mill.center(), home), mill.id))
        .map(|mill| mill.id);
    if let Some(id) = mill
        && ctx.try_spend(cost)?
    {
        ctx.order_or_stop(
            "food_reseed",
            Order::FarmReseed {
                building: EntityId(id),
                add: true,
            },
        )?;
    }

    if farm_count < ctx.villagers.len().div_ceil(4)
        && constructor::pending(ctx, farm) == 0
        && let Some(builder) = constructor::builder_near(ctx, home)
        && constructor::place(ctx, farm, home, &[builder.id], Some(10), 0)?
    {
        ctx.board.bump("food_recovery_farms");
    }
    Ok(())
}
