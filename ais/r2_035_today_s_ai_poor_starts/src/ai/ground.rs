//! What the land around the town gives, and where the next town belongs.
use aoe_ai::{
    context::Context,
    geometry::dist2,
    view::{Node, Tile},
};
use aoe_sdk::{AnimalKind, BuildingKind as B, ResourceKind};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct Ground {
    /// Wood within 24 tiles of home, gold within 40, food nobody planted within 18.
    pub wood: u32,
    pub gold: u32,
    pub wild: u32,
    /// The nearest known enemy building, in tiles.
    pub foe: Option<i32>,
    next: u64,
}

pub fn near(a: Tile, b: Tile, reach: i32) -> bool {
    dist2(a, b) <= i64::from(reach) * i64::from(reach)
}

/// A tile beside a node that a walk from `home` reaches; trees and mines block their own tile.
pub fn beside(ctx: &mut Context<'_>, home: Tile, at: Tile) -> bool {
    if !ctx.knows_land(home) {
        return true;
    }
    for d in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let tile = (at.0 + d.0, at.1 + d.1);
        if ctx.knows_land(tile) && ctx.world.passable(tile) != Some(false) {
            match ctx.land_access(home, tile) {
                Some(true) | None => return true,
                Some(false) => {}
            }
        }
    }
    false
}

impl Ground {
    pub fn describe(&self) -> String {
        let foe = self.foe.map_or("-".to_owned(), |d| d.to_string());
        format!("land wood {} gold {} wild {} foe {foe}", self.wood, self.gold, self.wild)
    }

    pub fn thin_wood(&self) -> bool {
        self.next > 0 && self.wood < 2500
    }

    pub fn no_gold(&self) -> bool {
        self.next > 0 && self.gold == 0
    }

    pub fn close_foe(&self) -> bool {
        self.foe.is_some_and(|d| d < 75)
    }

    pub fn survey(&mut self, ctx: &mut Context<'_>, home: Tile) {
        if ctx.tick < self.next {
            return;
        }
        self.next = ctx.tick + 6 * ctx.hz();
        let sum = |nodes: Vec<Node>, reach: i32| -> u32 {
            nodes.iter().filter(|n| near(n.tile(), home, reach)).map(|n| u32::from(n.remaining)).sum()
        };
        self.wood = sum(ctx.resources_near(ResourceKind::Wood, home, 24), 24);
        self.gold = sum(ctx.resources_near(ResourceKind::Gold, home, 40), 40);
        let mut berries = ctx.resources_near(ResourceKind::Food, home, 18);
        berries.retain(|n| !ctx.world.known_water(n.tile()));
        self.wild = sum(berries, 18);
        for a in ctx.world.animals() {
            if near(a.tile(), home, 14) && (a.kind == AnimalKind::Sheep || a.hp == 0) {
                self.wild += u32::from(a.food_remaining);
            }
        }
        self.foe = ctx
            .enemy_buildings()
            .iter()
            .map(|b| (dist2(b.center(), home) as f64).sqrt() as i32)
            .min();
    }

    /// The best forest for a Lumber Camp: many trees, no camp there yet, no enemy, near.
    pub fn forest(&self, ctx: &mut Context<'_>, home: Tile, reach: i32, few: usize) -> Option<Tile> {
        let camps: Vec<Tile> = ctx
            .buildings
            .iter()
            .filter(|b| b.kind == B::LumberCamp)
            .map(|b| b.center())
            .chain(ctx.board.plans.iter().filter(|p| p.kind == B::LumberCamp).map(|p| p.tile))
            .collect();
        let foes: Vec<Tile> = ctx.enemy_buildings().iter().map(|b| b.center()).collect();
        let mut cells: BTreeMap<Tile, (usize, Tile)> = BTreeMap::new();
        for t in ctx.resources_near(ResourceKind::Wood, home, reach) {
            let entry = cells
                .entry((t.x.div_euclid(7), t.y.div_euclid(7)))
                .or_insert((0, t.tile()));
            entry.0 += 1;
            if dist2(t.tile(), home) < dist2(entry.1, home) {
                entry.1 = t.tile();
            }
        }
        let mut spots: Vec<(i64, Tile)> = cells
            .into_values()
            .filter(|(size, at)| {
                *size >= few
                    && !camps.iter().any(|c| near(*c, *at, 8))
                    && !foes.iter().any(|f| near(*f, *at, 22))
            })
            .map(|(size, at)| {
                let walk = (dist2(at, home) as f64).sqrt() as i64;
                (walk * 4 - size.min(24) as i64 * 2, at)
            })
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(5).map(|(_, at)| at).find(|at| beside(ctx, home, *at))
    }

    /// Where the next Town Center goes: beside what the realm lacks most, outside the reach of
    /// its other towns and of every enemy.
    pub fn homestead(&self, ctx: &mut Context<'_>, home: Tile, barren: &[Tile]) -> Option<Tile> {
        let towns: Vec<Tile> = ctx
            .buildings
            .iter()
            .filter(|b| b.kind == B::TownCenter)
            .map(|b| b.center())
            .collect();
        let foes: Vec<Tile> = ctx
            .enemy_buildings()
            .iter()
            .filter(|b| b.kind != B::Farm && !b.kind.is_wall())
            .map(|b| b.center())
            .collect();
        let far = if self.thin_wood() || self.no_gold() { 80 } else { 60 };
        // Riches per cell of 12 tiles: wood, gold.
        let mut cells: BTreeMap<Tile, ([u32; 2], Tile)> = BTreeMap::new();
        for (slot, kind) in [ResourceKind::Wood, ResourceKind::Gold].into_iter().enumerate() {
            for n in ctx.resources_near(kind, home, far) {
                let cell = (n.x.div_euclid(12), n.y.div_euclid(12));
                let entry = cells.entry(cell).or_insert(([0; 2], n.tile()));
                entry.0[slot] += u32::from(n.remaining);
            }
        }
        let riches = |cell: Tile| {
            let mut sum = [0u32; 2];
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if let Some((r, _)) = cells.get(&(cell.0 + dx, cell.1 + dy)) {
                        sum[0] += r[0];
                        sum[1] += r[1];
                    }
                }
            }
            sum
        };
        let (want_wood, want_gold) =
            (if self.thin_wood() { 60 } else { 25 }, if self.no_gold() { 60 } else { 35 });
        let mut spots: Vec<(i64, Tile)> = cells
            .iter()
            .filter(|(_, (_, at))| {
                !towns.iter().any(|t| near(*t, *at, 24))
                    && !foes.iter().any(|f| near(*f, *at, 34))
                    && !barren.iter().any(|b| near(*b, *at, 9))
            })
            .map(|(cell, (_, at))| {
                let [wood, gold] = riches(*cell);
                let worth = i64::from(want_wood * wood.min(4000) / 4000)
                    + i64::from(want_gold * gold.min(3000) / 3000);
                let walk = towns.iter().map(|t| dist2(*t, *at)).min().unwrap_or(0) as f64;
                (walk.sqrt() as i64 - worth, *at)
            })
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(4).map(|(_, at)| at).find(|at| beside(ctx, home, *at))
    }
}
