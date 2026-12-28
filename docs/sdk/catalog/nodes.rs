//! Public map nodes already encode their tile in the resource ID. Each
//! resource group can keep those IDs and amounts without a second copy of
//! the coordinates. Preserve literal nodes for other IDs or coordinates.
use super::{Node, ResourceKind, STARTING_ID_BASE, TileCoord};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Group {
    Map(Box<[MapNode]>),
    Literal(Box<[Node]>),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct MapNode {
    low: u32,
    initial: u16,
    kind: ResourceKind,
    high_and_blocked: u8,
}

const BLOCKED: u8 = 0x80;

impl MapNode {
    #[inline]
    fn tile(id: u64) -> TileCoord {
        // aoe_map::terrain::resource_id: [y:18][x:18][slot:1].
        TileCoord::new(((id >> 1) & 0x3_ffff) as i32, (id >> 19) as i32)
    }

    fn pack(node: &Node) -> Option<Self> {
        if node.id >= STARTING_ID_BASE || Self::tile(node.id) != node.tile {
            return None;
        }
        let high = (node.id >> 32) as u8;
        Some(Self {
            low: node.id as u32,
            initial: node.initial,
            kind: node.kind,
            high_and_blocked: high | if node.blocks_walk { BLOCKED } else { 0 },
        })
    }

    #[inline]
    fn expand(&self) -> Node {
        let high = u64::from(self.high_and_blocked & !BLOCKED);
        let id = (high << 32) | u64::from(self.low);
        Node {
            id,
            tile: Self::tile(id),
            kind: self.kind,
            initial: self.initial,
            blocks_walk: self.high_and_blocked & BLOCKED != 0,
        }
    }
}

impl Group {
    pub(super) fn pack(nodes: Vec<Node>) -> Self {
        match nodes.iter().map(MapNode::pack).collect::<Option<Vec<_>>>() {
            Some(packed) => Self::Map(packed.into_boxed_slice()),
            None => Self::Literal(nodes.into_boxed_slice()),
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = Node> + '_ {
        let (map, literal): (&[MapNode], &[Node]) = match self {
            Self::Map(nodes) => (nodes, &[]),
            Self::Literal(nodes) => (&[], nodes),
        };
        map.iter()
            .map(MapNode::expand)
            .chain(literal.iter().copied())
    }

    pub(super) fn storage_bytes(&self) -> usize {
        match self {
            Self::Map(nodes) => std::mem::size_of_val(&**nodes),
            Self::Literal(nodes) => std::mem::size_of_val(&**nodes),
        }
    }
}

impl Serialize for Group {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Group {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::deserialize(deserializer).map(Self::pack)
    }
}
