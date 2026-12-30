//! Several raids at once. The guard used to follow the strongest raid only, and towns far from it
//! fell to a handful of men although soldiers stood in their yards. Whoever is nearer to another
//! raid, and strong enough for it with the arrows of the town, meets that one.
use super::{Ai, Out, View, near};
use aoe_sdk::{TileCoord, Unit, distance_squared};

/// The arrows of a Town Center, in soldiers.
const ARROWS: f64 = 5.0;

impl Ai {
    /// Takes the men for the smaller raids out of the guard and sends them.
    pub fn split_guard<'a>(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        guard: &mut Vec<&'a Unit>,
        main: TileCoord,
        raids: &[(f64, TileCoord)],
    ) {
        let mut others: Vec<(f64, TileCoord)> = raids
            .iter()
            .copied()
            .filter(|(worth, at)| *worth >= 0.8 && !near(*at, main, 34))
            .collect();
        others.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for (worth, at) in others.into_iter().take(5) {
            let mut close: Vec<&'a Unit> = guard
                .iter()
                .copied()
                .filter(|u| {
                    let away = distance_squared(u.tile(), at);
                    !self.of(u.kind()).siege
                        && away <= 48 * 48
                        && away < distance_squared(u.tile(), main)
                })
                .collect();
            close.sort_by_key(|u| (distance_squared(u.tile(), at), u.id()));
            let arrows = if near(v.hold(at), at, 10) { ARROWS } else { 0.0 };
            let mut sum = 0.0;
            let mut party: Vec<&'a Unit> = Vec::new();
            for u in close {
                if sum > worth * 1.8 + 3.0 {
                    break;
                }
                sum += self.worth([u]);
                party.push(u);
            }
            if party.is_empty() || sum + arrows < worth * 0.9 {
                continue;
            }
            guard.retain(|u| !party.iter().any(|p| p.id() == u.id()));
            // Men who strike already need no order.
            party.retain(|u| u.state.attack_target.is_none());
            if !party.is_empty() {
                let to = self.standable(v, at);
                self.march(o, v.now, &party, to, 2, true);
            }
        }
    }
}
