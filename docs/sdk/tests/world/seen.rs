//! An independent full scan of what a seat has learned. Compare the in-process
//! deliveries with it, including the first views after restoring a game.
use super::*;
use aoe_server::{HeadlessMatch, HeadlessPlan};
use std::collections::BTreeSet;

type Chunk = (i32, i32);

struct Scan {
    side: i32,
    tiles: BTreeSet<TileCoord>,
    pixels: BTreeSet<i32>,
}

impl Scan {
    fn new(side: i32) -> Self {
        Self {
            side,
            tiles: BTreeSet::new(),
            pixels: BTreeSet::new(),
        }
    }

    fn update(&mut self, view: &FogState) -> (BTreeSet<Chunk>, Vec<Chunk>) {
        let mut changed = BTreeSet::new();
        let mut chunks = BTreeSet::new();
        let region = view.region;
        self.pixels
            .extend(view.overview.iter().map(|p| i32::from(p.0)));
        if view.disabled {
            let mut all = Vec::new();
            for y in region.min.y / 32..=(region.max.y - 1) / 32 {
                for x in region.min.x / 32..=(region.max.x - 1) / 32 {
                    all.push((x, y));
                }
            }
            return (changed, all);
        }
        for (i, state) in view.tiles.iter().enumerate() {
            if *state != 0 {
                let x = region.min.x + i as i32 % region.width();
                let y = region.min.y + i as i32 / region.width();
                chunks.insert((x / 32, y / 32));
                if self.tiles.insert(TileCoord::new(x, y)) {
                    changed.insert((x / 32, y / 32));
                }
            }
        }
        let span = |p: i32| p * self.side / 256..=((p + 1) * self.side - 1) / 256;
        for &pixel in &self.pixels {
            for y in span(pixel / 256) {
                for x in span(pixel % 256) {
                    chunks.insert((x / 32, y / 32));
                }
            }
        }
        (changed, chunks.into_iter().collect())
    }

    fn check(&self, view: &FogState, fog: &crate::FogMemory, chunks: &[Chunk]) {
        assert_eq!(fog.overview(), view.overview);
        assert_eq!(fog.known_chunks_for_test(), chunks);
        for (i, &last) in chunks.iter().enumerate() {
            assert!(
                fog.known_chunks(Some(last))
                    .eq(chunks[i + 1..].iter().copied())
            );
        }
        let bounds = if view.disabled {
            Some(TileRect::from_xywh(0, 0, self.side, self.side))
        } else {
            let x = || self.tiles.iter().map(|t| t.x);
            let y = || self.tiles.iter().map(|t| t.y);
            x().min().map(|left| {
                TileRect::new(
                    TileCoord::new(left, y().min().unwrap()),
                    TileCoord::new(x().max().unwrap() + 1, y().max().unwrap() + 1),
                )
            })
        };
        assert_eq!(fog.explored_bounds(), bounds);
        let pixel = |v| (2 * v + 1) * 128 / self.side;
        let rect = view.region;
        for y in 0..self.side {
            for x in 0..self.side {
                let at = TileCoord::new(x, y);
                let exact = self.tiles.contains(&at);
                assert_eq!(fog.explored_exactly(at), view.disabled || exact, "{at:?}");
                let expected = if view.disabled {
                    Visibility::Visible
                } else if rect.contains(at) {
                    let i = (y - rect.min.y) * rect.width() + x - rect.min.x;
                    match view.tiles[i as usize] {
                        2 => Visibility::Visible,
                        1 => Visibility::Explored,
                        _ => Visibility::Unexplored,
                    }
                } else if exact || self.pixels.contains(&(pixel(y) * 256 + pixel(x))) {
                    Visibility::Explored
                } else {
                    Visibility::Unexplored
                };
                assert_eq!(fog.visibility(at), expected, "{at:?}");
            }
        }
    }
}

#[tokio::test]
async fn whole_game_views_match_a_full_scan_before_and_after_a_load() {
    let dir = tempfile::tempdir().unwrap();
    let plan = HeadlessPlan {
        package_directory: dir.path().to_owned(),
        map_hash: HeadlessMatch::store_square_package(dir.path(), 192, 3).unwrap(),
        seats: 2,
        seed: 3,
        late_game_percent: None,
        record_orders: false,
        human: false,
    };
    let mut game = HeadlessMatch::start(&plan).await.unwrap();
    for restored in [false, true] {
        if restored {
            let bytes = game.snapshot_bytes().await.unwrap();
            drop(game);
            game = HeadlessMatch::from_snapshot(&plan, &bytes, None, None)
                .await
                .unwrap();
        }
        let mut scan = Scan::new(192);
        let mut fog = crate::FogMemory::default();
        // Cover every possible start. Hold an unaligned window, then
        // cross both axes before returning to the first corner.
        for (x, y) in [
            (0, 0),
            (29, 15),
            (29, 15),
            (64, 0),
            (64, 69),
            (0, 69),
            (0, 0),
        ] {
            for _ in 0..5 {
                game.tick().await.unwrap();
            }
            let region = TileRect::from_xywh(x, y, 128, 123);
            let player = PlayerId(0);
            let view = game
                .gameplay()
                .inspect_scale_world(|world| FogState {
                    revision: 1,
                    tick: world.tick(),
                    region,
                    disabled: false,
                    tiles: world.visibility_tiles(player, region),
                    overview: world.vision_overview(player),
                })
                .await;
            let (changed, chunks) = scan.update(&view);
            assert_eq!(
                fog.apply(view.clone(), (192, 192))
                    .into_keys()
                    .collect::<BTreeSet<_>>(),
                changed
            );
            scan.check(&view, &fog, &chunks);
        }
        assert!(!scan.tiles.is_empty());
        assert!(!scan.pixels.is_empty());
    }
}

#[test]
fn remembered_pixels_and_live_only_tiles_survive_different_changes() {
    let mut scan = Scan::new(99);
    let mut fog = crate::FogMemory::default();
    let mut previous: Option<FogState> = None;
    for n in 0..14 {
        let region = TileRect::from_xywh(29, 3, 70, 95);
        let mut view = FogState {
            revision: 1,
            tick: Tick(n),
            region,
            disabled: n == 9,
            tiles: vec![0; 70 * 95],
            overview: vec![],
        };
        if view.disabled {
            view.tiles.clear();
        } else if n % 4 != 2 {
            view.tiles[69] = 2;
            view.tiles[70 * 94] = 1;
            view.tiles[70 * 94 + 69] = 2;
        }
        if n % 3 == 0 && !view.disabled {
            view.overview = vec![(63, 2), (64, 1), (8192, 1), (u16::MAX, 1)];
        }
        let (expected, chunks) = scan.update(&view);
        let delta = previous.as_ref().and_then(|held| held.delta_to(&view));
        let changed = match delta {
            Some(delta) if n % 2 == 0 => fog.apply_delta(&delta).unwrap(),
            _ => fog.apply(view.clone(), (99, 99)),
        };
        assert_eq!(
            changed.into_keys().collect::<BTreeSet<_>>(),
            expected,
            "step {n}"
        );
        scan.check(&view, &fog, &chunks);
        previous = Some(view);
    }
}

#[test]
fn strategic_pixels_cover_every_intersected_chunk_on_large_and_rectangular_maps() {
    // At the scale of the 200-realm game a single pixel spans about 50
    // tiles in each direction. Ask each chunk if its area intersects a
    // remembered pixel, independently of the projection of pixel endpoints.
    let mut fog = crate::FogMemory::default();
    let mut seen = BTreeSet::new();
    for (width, height, fresh) in [
        (12802, 12802, vec![0, 257, 32767, 32768, 65535]),
        (12802, 12802, vec![257, 8192, 16383, 65534]),
        (2048, 1517, vec![]),
        (254, 903, vec![233, 234]),
    ] {
        let view = FogState {
            revision: 1,
            tick: Tick(1),
            region: TileRect::from_xywh(0, 0, 1, 1),
            disabled: false,
            tiles: vec![0],
            overview: fresh.iter().map(|&p| (p, 1)).collect(),
        };
        seen.extend(fresh.into_iter().map(i32::from));
        let overlaps = |chunk: i32, pixel: i32, axis: i32| {
            32 * chunk * 256 < (pixel + 1) * axis && 32 * (chunk + 1) * 256 > pixel * axis
        };
        let mut wanted = Vec::new();
        for x in 0..=(width - 1) / 32 {
            for y in 0..=(height - 1) / 32 {
                if seen
                    .iter()
                    .any(|&p| overlaps(x, p % 256, width) && overlaps(y, p / 256, height))
                {
                    wanted.push((x, y));
                }
            }
        }
        assert!(fog.apply(view, (width, height)).is_empty());
        assert_eq!(fog.known_chunks_for_test(), wanted);
        for (i, &last) in wanted.iter().enumerate() {
            assert!(
                fog.known_chunks(Some(last))
                    .eq(wanted[i + 1..].iter().copied())
            );
        }
    }
}
