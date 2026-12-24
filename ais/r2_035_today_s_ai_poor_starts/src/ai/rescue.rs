//! Out of a standstill. A foundation nobody works on can hold the whole realm at five heads, and
//! a town on closed ground stands idle for ever: finish or clear the first, cut or bridge a way
//! out of the second.
use super::{
    ground::{beside, near},
    war::{War, ford},
};
use aoe_ai::{candidate::Decision, context::Context, geometry::dist2, view::Tile};
use aoe_sdk::{BuildingKind as B, EntityId, Order, ResourceKind, UnitTask};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct Rescue {
    /// Foundations without a builder: since when, and how often hands were sent.
    idle: BTreeMap<u32, (u64, u32)>,
    /// Since when nothing worth naming comes in.
    barren: Option<u64>,
    turns: usize,
    pub rescued: u32,
}

impl Rescue {
    pub fn foundations(&mut self, ctx: &mut Context<'_>) -> Decision {
        let (tick, hz) = (ctx.tick, ctx.hz());
        let open: Vec<(u32, B, Tile)> = ctx
            .buildings
            .iter()
            // Ships build the fish traps.
            .filter(|b| !b.complete && !matches!(b.kind, B::Bridge | B::FishTrap))
            .map(|b| (b.id, b.kind, b.center()))
            .collect();
        self.idle.retain(|id, _| open.iter().any(|o| o.0 == *id));
        for (id, kind, at) in open {
            let worked =
                ctx.villagers.iter().any(|v| v.task == UnitTask::Building && near(v.tile(), at, 6));
            let entry = self.idle.entry(id).or_insert((tick, 0));
            if worked {
                *entry = (tick, 0);
                continue;
            }
            if tick < entry.0 + 15 * hz {
                continue;
            }
            entry.0 = tick;
            entry.1 += 1;
            let tries = entry.1;
            if tries > 5 {
                self.idle.remove(&id);
                ctx.order_or_stop("clear", Order::Delete { entities: vec![EntityId(id)] })?;
                continue;
            }
            let mut hands: Vec<(i64, u32)> = ctx
                .villagers
                .iter()
                .filter(|v| {
                    !matches!(v.task, UnitTask::Building | UnitTask::Seeding)
                        && !ctx.busy.contains(&v.id)
                })
                .map(|v| (dist2(v.tile(), at), v.id))
                .collect();
            hands.sort_unstable();
            // Another one each time: the nearest may stand on the wrong side of the trees.
            let skip = (tries as usize - 1).min(hands.len().saturating_sub(1));
            let count = if kind == B::House { 1 } else { 2 };
            let builders: Vec<EntityId> =
                hands.iter().skip(skip).take(count).map(|h| EntityId(h.1)).collect();
            if !builders.is_empty() {
                self.rescued += 1;
                ctx.busy.extend(builders.iter().map(|b| b.0));
                ctx.order_or_stop("rescue", Order::Construct { builders, building: EntityId(id) })?;
            }
        }
        Ok(())
    }

    /// Hardly anything comes in for a minute: every idle hand to a tree it can reach, for a felled
    /// one opens a way, and bridges to every side where there is none.
    pub fn way_out(
        &mut self,
        ctx: &mut Context<'_>,
        war: &mut War,
        income: [u32; 4],
        home: Tile,
    ) -> Decision {
        let (tick, hz) = (ctx.tick, ctx.hz());
        let count = ctx.villagers.len();
        let idle: Vec<(u32, Tile)> = ctx
            .villagers
            .iter()
            .filter(|v| v.idle && !ctx.busy.contains(&v.id))
            .map(|v| (v.id, v.tile()))
            .collect();
        if tick < 300 * hz
            || income.iter().sum::<u32>() as usize > count * 2
            || idle.len() * 3 < count
            || idle.is_empty()
        {
            self.barren = None;
            return Ok(());
        }
        let since = *self.barren.get_or_insert(tick);
        if tick < since + 45 * hz || ctx.board.cooling("way out", tick) {
            return Ok(());
        }
        ctx.board.cool("way out", tick, 12 * hz);
        self.turns += 1;
        let mut sent = 0;
        for (n, (id, from)) in idle.iter().copied().enumerate() {
            if sent >= 5 {
                break;
            }
            let mut found = None;
            for kind in [ResourceKind::Wood, ResourceKind::Food, ResourceKind::Gold] {
                let mut nodes = ctx.resources_near(kind, from, 30);
                nodes.retain(|r| !ctx.world.known_water(r.tile()));
                nodes.sort_by_key(|r| (dist2(r.tile(), from), r.id));
                let shift = (n + self.turns) % 4;
                let near_ones: Vec<_> =
                    nodes.iter().skip(shift).take(3).map(|r| (r.id, r.tile())).collect();
                found = near_ones.into_iter().find(|(_, at)| beside(ctx, from, *at));
                if found.is_some() {
                    break;
                }
            }
            if let Some((resource, _)) = found {
                sent += 1;
                ctx.busy.insert(id);
                ctx.order_or_stop("way_out", Order::Gather { unit: EntityId(id), resource })?;
            }
        }
        // One side after the other; the land beyond the water has what this side lacks.
        let side = [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (-1, -1), (1, -1)]
            [self.turns % 8];
        let (w, h) = ctx.world.map_size();
        let goal =
            ((home.0 + side.0 * 45).clamp(3, w - 4), (home.1 + side.1 * 45).clamp(3, h - 4));
        let from = idle[0].1;
        if ctx.land_access(from, goal) == Some(false) {
            ford(ctx, war, from, goal)?;
        }
        if self.turns.is_multiple_of(10) {
            eprintln!("{}s way out: {} idle of {count}, {sent} sent", tick / hz, idle.len());
        }
        Ok(())
    }
}
