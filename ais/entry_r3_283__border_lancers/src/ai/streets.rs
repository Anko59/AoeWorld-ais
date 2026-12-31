//! Many groups walk through the same districts. Index buildings once per
//! decision so that picking an unoccupied tile costs only a local search.
use super::{Ai, View, Known, around, key, GOAL, fort};
use aoe_sdk::{TileCoord, TileRect, Building};

#[derive(Default)]
pub struct Streets {
    cols: usize,
    rows: usize,
    lots: Vec<Vec<TileRect>>,
    pub forts: Vec<TileCoord>,
}

impl Streets {
    fn bounds(&self, area:TileRect) -> (usize,usize,usize,usize) {
        (area.min.x.max(0) as usize/16,area.min.y.max(0) as usize/16,
         ((area.max.x.max(0) as usize).div_ceil(16)).min(self.cols),
         ((area.max.y.max(0) as usize).div_ceil(16)).min(self.rows))
    }

    pub fn survey<'a>(&mut self, v:&View<'_>, known:impl Iterator<Item=&'a Known>){
        let (w,h)=v.w.map_size();
        self.cols=(w as usize).div_ceil(16);
        self.rows=(h as usize).div_ceil(16);
        let count=self.cols*self.rows;
        self.lots.resize_with(count,Vec::new);
        for lots in &mut self.lots {lots.clear();}
        self.forts.clear();
        let other=known.map(|k|{
            if fort(k.kind){self.forts.push(k.at());}
            k.area
        });
        let (cols,rows)=(self.cols,self.rows);
        for r in v.b.iter().map(Building::footprint).chain(other) {
            for y in r.min.y.max(0) as usize/16..(r.max.y.max(0) as usize).div_ceil(16).min(rows){
                for x in r.min.x.max(0) as usize/16..(r.max.x.max(0) as usize).div_ceil(16).min(cols){
                    self.lots[y*cols+x].push(r);
                }
            }
        }
    }
}

impl Ai {
    pub fn standable(&self, v:&View<'_>, tile:TileCoord)->TileCoord {
        let (w,h)=v.w.map_size();
        let tile=TileCoord::new(tile.x.clamp(2,w-3),tile.y.clamp(2,h-3));
        let area=around(tile,8);
        let mut rows=[0u32;17];
        let s=&self.streets;
        let (x0,y0,x1,y1)=s.bounds(area);
        for y in y0..y1 {
            for x in x0..x1 {
                for r in &s.lots[y*s.cols+x] {
                    let l=r.min.x.max(area.min.x)-area.min.x;
                    let h=r.max.x.min(area.max.x)-area.min.x;
                    if l>=h { continue; }
                    let mask=(1u32<<h)-(1u32<<l);
                    for i in r.min.y.max(area.min.y)..r.max.y.min(area.max.y){
                        rows[(i-area.min.y) as usize]|=mask;
                    }
                }
            }
        }
        for n in v.w.resources_in(None,area) {
            if area.contains(n.tile) {
                rows[(n.tile.y-area.min.y) as usize]|=1u32<<(n.tile.x-area.min.x);
            }
        }
        for r in 0..=8_i32 {
            for y in -r..=r {
                for x in -r..=r {
                    if x.abs().max(y.abs())!=r || rows[(y+8) as usize] & (1u32<<(x+8))!=0 {continue;}
                    let at=TileCoord::new(tile.x+x,tile.y+y);
                    if v.w.passable(at)==Some(true) && !self.banned(GOAL,key(at)) {return at;}
                }
            }
        }
        tile
    }
}
