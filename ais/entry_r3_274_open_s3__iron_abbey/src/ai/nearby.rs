//! An index for repeated local queries in the same decision. Use the
//! original slice for a small view and a grid for dispersed empires.
use super::{View, near, middle};
use aoe_sdk::{TileCoord, TileRect, Unit};
use std::collections::BTreeMap;

const SIDE:i32=24;
pub struct Local<T> {
    bins:BTreeMap<(i32,i32),Vec<T>>,
    all:Vec<T>,
}

impl<T> Local<T> {
    pub fn new(objects:impl Iterator<Item=(TileCoord,T)>,many:bool)->Self {
        let mut out=Self{bins:BTreeMap::new(),all:Vec::new()};
        for (t,obj) in objects {
            if many {
                out.bins.entry((t.x.div_euclid(SIDE),t.y.div_euclid(SIDE))).or_default().push(obj);
            } else {
                out.all.push(obj);
            }
        }
        out
    }

    pub fn around(&self,at:TileCoord,r:i32)->impl Iterator<Item=&T> {
        let x=(at.x-r).div_euclid(SIDE)..=(at.x+r).div_euclid(SIDE);
        let y=(at.y-r).div_euclid(SIDE)..=(at.y+r).div_euclid(SIDE);
        let cells=x.flat_map(move |i|y.clone().map(move |j|(i,j)));
        self.all.iter().chain(cells.take(if self.bins.is_empty() {0} else {usize::MAX})
            .filter_map(|k|self.bins.get(&k)).flatten())
    }
}

impl View<'_> {
    pub fn opponents(&self,at:TileCoord,r:i32)->impl Iterator<Item=&Unit> {
        self.foe_grid.around(at,r).map(|&i|&self.foes[i])
            .filter(move |u|near(u.tile(),at,r))
    }
    pub fn structures(&self,at:TileCoord,r:i32)->impl Iterator<Item=&(TileRect,bool)> {
        self.obstacles.around(at,r+6).filter(move |b| {
            let t=middle(b.0);
            (t.x-at.x).abs()<=r+6 && (t.y-at.y).abs()<=r+6
        })
    }
}
