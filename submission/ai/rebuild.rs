//! What raiders burn is raised again. A camp that stood had its trees or its ore and a road to it;
//! looking for a new site costs minutes, and near fresh graves the search refuses every one. So each
//! finished camp is remembered, and when it falls it is rebuilt as soon as nobody armed is near.
use super::{Ai, KIND, Out, View, around, near};
use aoe_sdk::{BuildingKind as B, EntityId, ResourceKind as R, TileCoord};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Ruins {
    standing: BTreeMap<EntityId, (B, TileCoord)>,
    lost: Vec<(B, TileCoord, u64)>,
    pub raised: usize,
}

impl Ai {
    fn note_ruins(&mut self, v: &View<'_>) {
        let now: BTreeMap<EntityId, (B, TileCoord)> = v
            .b
            .iter()
            .filter(|b| {
                b.complete() && matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::Mill)
            })
            .map(|b| (b.id(), (b.kind(), b.center())))
            .collect();
        for (id, &(kind, at)) in &self.ruins.standing {
            if !now.contains_key(id) {
                self.ruins.lost.push((kind, at, v.now));
            }
        }
        self.ruins.standing = now;
        self.ruins.lost.retain(|(kind, at, since)| {
            v.now < since + 900 && !v.b.iter().any(|b| b.kind() == *kind && near(b.center(), *at, 6))
        });
        if self.ruins.lost.len() > 40 {
            self.ruins.lost.remove(0);
        }
    }

    /// One ruin at a time. The price is put aside only while the trade it served is short.
    pub fn rebuild(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !super::ledger::REBUILD {
            return;
        }
        if self.due("ruins", v.now, 4) {
            self.note_ruins(v);
        }
        if self.ruins.lost.is_empty() || v.count < 12 {
            return;
        }
        let n = v.count as u64;
        let r = v.eco.state.recent_deliveries;
        let s = v.eco.stockpile();
        let mut pick = None;
        for &(kind, at, since) in self.ruins.lost.iter().rev().take(12) {
            let short = match kind {
                B::LumberCamp => s.wood < 700 && r[1] < n * 5,
                B::MiningCamp => s.gold < 900 && r[2] < n * 4,
                _ => v.done(B::Mill) == 0 || v.total(B::Mill) * 9 < v.total(B::Farm),
            };
            if !short || v.now < since + 12 || self.banned(KIND, kind as u64)
                || v.total(kind) > v.done(kind) + 1 + v.count / 90
                || self.covered(at, 13) || !v.towns.iter().any(|t| near(*t, at, 62))
                || v.foes.iter().take(150).any(|e| self.armed(v, e) && near(e.tile(), at, 15))
            {
                continue;
            }
            let left: u32 = match kind {
                B::LumberCamp => self.left(v, R::Wood, at),
                B::MiningCamp => self.left(v, R::Gold, at).max(self.left(v, R::Stone, at)),
                _ => 1000,
            };
            if left >= if kind == B::LumberCamp { 350 } else { 300 } {
                pick = Some((kind, at));
                break;
            }
        }
        let Some((kind, at)) = pick else { return };
        let aim = TileCoord::new(at.x - kind.side() / 2, at.y - kind.depth() / 2);
        if self.build(v, o, kind, aim, 5, 2) {
            self.ruins.raised += 1;
            self.ruins.lost.retain(|l| l.0 != kind || l.1 != at);
            eprintln!("{}s {kind:?} raised again at {at:?}", v.now);
        } else if self.land.no_site {
            self.ruins.lost.retain(|l| l.0 != kind || l.1 != at);
        }
    }

    fn left(&self, v: &View<'_>, kind: R, at: TileCoord) -> u32 {
        v.w.resources_in(Some(kind), around(at, 8))
            .iter()
            .filter(|p| !self.banned(super::NODE, p.id))
            .map(|p| u32::from(p.remaining))
            .sum()
    }
}
