//! A public chunk repeats the same handful of height and surface pairs.
//! Keep one value for flat chunks, otherwise one byte per cell indexing
//! a small table. A chunk with a wide height range can stay literal.
use super::Ground;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum GroundChunk {
    Flat(Ground),
    Indexed {
        cells: Box<[u8; 1024]>,
        values: Box<[Ground]>,
    },
    Literal(Box<[Ground; 1024]>),
}

impl GroundChunk {
    pub(super) fn pack(ground: [Ground; 1024]) -> Self {
        if ground.iter().all(|cell| *cell == ground[0]) {
            return Self::Flat(ground[0]);
        }
        // Five low height bits and three flags give a direct lookup on
        // ordinary terrain. Compare the full value before reusing a code.
        let mut table = [u8::MAX; 256];
        let mut cells = Box::new([0; 1024]);
        let mut values = Vec::new();
        for (code, &cell) in cells.iter_mut().zip(&ground) {
            let at = usize::from((cell.height[0] << 3) | cell.flags);
            let held = &mut table[at];
            if *held == u8::MAX {
                if values.len() == usize::from(u8::MAX) {
                    return Self::Literal(Box::new(ground));
                }
                *held = values.len() as u8;
                values.push(cell);
            } else if values[usize::from(*held)] != cell {
                return Self::Literal(Box::new(ground));
            }
            *code = *held;
        }
        Self::Indexed {
            cells,
            values: values.into_boxed_slice(),
        }
    }

    pub(super) fn storage_bytes(&self) -> usize {
        match self {
            Self::Flat(_) => 0,
            Self::Indexed { cells, values } => cells.len() + std::mem::size_of_val(&**values),
            Self::Literal(values) => std::mem::size_of_val(&**values),
        }
    }
}

impl std::ops::Index<usize> for GroundChunk {
    type Output = Ground;

    #[inline]
    fn index(&self, cell: usize) -> &Ground {
        match self {
            Self::Flat(value) => value,
            Self::Indexed { cells, values } => &values[usize::from(cells[cell])],
            Self::Literal(values) => &values[cell],
        }
    }
}

// Observations describe the cells in row order, independent of storage.
impl Serialize for GroundChunk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq((0..1024).map(|at| self[at]))
    }
}

impl<'de> Deserialize<'de> for GroundChunk {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let ground = Vec::<Ground>::deserialize(deserializer)?
            .try_into()
            .map_err(|_| serde::de::Error::custom("expected 1024 terrain cells"))?;
        Ok(Self::pack(ground))
    }
}
