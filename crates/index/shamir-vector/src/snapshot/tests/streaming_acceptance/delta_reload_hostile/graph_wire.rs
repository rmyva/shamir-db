//! Parser for the vendored `hnsw_rs` v4 Full-mode dump wire format, walked
//! out of the REAL writer output (`dump_snapshot_with_gen`); every offset is
//! derived here, none hand-pinned. Layout reference (read-only, not edited):
//! `vendor/hnsw_rs/src/hnswio.rs` (`load_description`, `dump_point`,
//! `load_point_graph`, `load_point_data`).

#![cfg(test)]

const MAGICDESCR_4: u32 = 0x002a_6779;
const MAGICLAYER: u32 = 0x000a_676f;
const MAGICPOINT: u32 = 0x000a_678f;
const MAGICDATAP: u32 = 0xa67f_0000;
/// `vendor/hnsw_rs/src/hnsw.rs:42 pub(crate) const NB_LAYER_MAX: u8 = 16`.
const NB_LAYER_MAX: u8 = 16;
const USIZE: usize = std::mem::size_of::<usize>();

/// Parsed handles into the two section files. Mutations must be
/// length-preserving: the sidecar pins `graph_len`/`data_len`.
pub(super) struct GraphWire {
    pub(super) graph: Vec<u8>,
    pub(super) data: Vec<u8>,
    /// Description field `dimension` (usize, native endian).
    pub(super) dimension: usize,
    /// Layer-0 header field `nbpoints` (usize, native endian).
    pub(super) layer0_nb_points: usize,
    /// First layer-0 point: its declared number of neighbours (usize).
    pub(super) neighbor_count: usize,
    /// First neighbour of the first layer-0 point: its `p_id.0` layer (u8).
    pub(super) neighbor_layer: usize,
    /// First neighbour of the first layer-0 point: its `p_id.1` rank (i32).
    pub(super) neighbor_rank: usize,
    /// First data record: its `MAGICDATAP` magic (u32).
    pub(super) data_magic: usize,
    /// First data record: its origin id (u64).
    pub(super) data_origin: usize,
    /// First data record: its declared byte length (u64).
    pub(super) data_len: usize,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let end = self.pos + N;
        let slice = self.bytes.get(self.pos..end).unwrap_or_else(|| {
            panic!(
                "graph wire parser overran at {}/{}",
                self.pos,
                self.bytes.len()
            )
        });
        self.pos = end;
        slice.try_into().expect("fixed-width window")
    }
    fn u8(&mut self) -> u8 {
        u8::from_ne_bytes(self.take::<1>())
    }
    fn u32(&mut self) -> u32 {
        u32::from_ne_bytes(self.take::<4>())
    }
    fn usize(&mut self) -> usize {
        usize::from_ne_bytes(self.take::<USIZE>())
    }
    fn f64(&mut self) -> f64 {
        f64::from_ne_bytes(self.take::<8>())
    }
    fn i32(&mut self) -> i32 {
        i32::from_ne_bytes(self.take::<4>())
    }
    fn f32(&mut self) -> f32 {
        f32::from_ne_bytes(self.take::<4>())
    }
}

fn expect_u32(graph: &[u8], off: usize, magic: u32, what: &str) {
    let got = u32::from_ne_bytes(graph[off..off + 4].try_into().expect("window"));
    assert_eq!(got, magic, "parser model mismatch at {what}: got {got:#x}");
}

impl GraphWire {
    /// Walk the real writer output. Any assertion here is a PARSER bug, not
    /// a hostile-input outcome.
    pub(super) fn parse(graph: &[u8], data: &[u8]) -> GraphWire {
        let mut c = Cursor {
            bytes: graph,
            pos: 0,
        };
        assert_eq!(c.u32(), MAGICDESCR_4, "description magic must be v4");
        let dumpmode = c.u8();
        assert_eq!(dumpmode, 1, "seed must be a Full-mode dump (dumpmode=1)");
        let _max_nb_connection = c.u8();
        let _level_scale = c.f64();
        let descr_nb_layer = c.u8();
        assert_eq!(
            descr_nb_layer, NB_LAYER_MAX,
            "v4 dump pins nb_layer to NB_LAYER_MAX (hnswio.rs Description::dump)"
        );
        let _ef = c.usize();
        let _nb_point = c.usize();
        let dimension = c.pos;
        assert!(c.usize() > 0, "seed dimension must be positive");
        let dist_len = c.usize();
        assert!(
            dist_len <= 256,
            "v4 loader refuses name lengths above 256 before reading them"
        );
        c.pos += dist_len;
        let t_len = c.usize();
        assert!(
            t_len <= 256,
            "v4 loader refuses type-name lengths above 256"
        );
        c.pos += t_len;
        assert_eq!(
            u8::from_ne_bytes(graph[c.pos..c.pos + 1].try_into().expect("window")),
            NB_LAYER_MAX,
            "graph layer-count byte must match the description"
        );
        c.pos += 1;
        assert_eq!(c.u32(), MAGICLAYER, "layer-0 magic");
        let layer0_nb_points = c.pos;
        let nbpoints = c.usize();
        assert!(nbpoints >= 1, "seed layer-0 must hold the seed vectors");
        // First point record of layer 0.
        assert_eq!(c.u32(), MAGICPOINT, "first point magic");
        let _origin = c.usize();
        let _layer = c.u8();
        let _rank = c.i32();
        let neighbor_count = c.pos;
        let mut neighbor_layer = 0;
        let mut neighbor_rank = 0;
        let mut saw_neighbor = false;
        for layer in 0..usize::from(NB_LAYER_MAX) {
            let nbng = c.usize();
            if layer == 0 {
                assert!(nbng >= 1, "first layer-0 point must have a neighbour");
            }
            if layer == 0 && !saw_neighbor {
                // Full-mode neighbour record: d_id: usize, p_id.0: u8,
                // p_id.1: i32, distance: f32.
                let _d_id = c.usize();
                neighbor_layer = c.pos;
                let _ = c.u8();
                neighbor_rank = c.pos;
                let _ = c.i32();
                let _distance = c.f32();
                saw_neighbor = true;
            } else {
                c.pos += nbng * (USIZE + 1 + 4 + 4);
            }
        }
        expect_u32(data, 0, MAGICDATAP, "data record 0 magic");
        GraphWire {
            graph: graph.to_vec(),
            data: data.to_vec(),
            dimension,
            layer0_nb_points,
            neighbor_count,
            neighbor_layer,
            neighbor_rank,
            data_magic: 0,
            data_origin: 4,
            data_len: 4 + std::mem::size_of::<u64>(),
        }
    }
}

pub(super) fn poke_usize(bytes: &mut [u8], off: usize, value: usize) {
    bytes[off..off + USIZE].copy_from_slice(&value.to_ne_bytes());
}

pub(super) fn poke_u8(bytes: &mut [u8], off: usize, value: u8) {
    bytes[off] = value;
}

pub(super) fn poke_i32(bytes: &mut [u8], off: usize, value: i32) {
    bytes[off..off + 4].copy_from_slice(&value.to_ne_bytes());
}

pub(super) fn poke_u32(bytes: &mut [u8], off: usize, value: u32) {
    bytes[off..off + 4].copy_from_slice(&value.to_ne_bytes());
}
