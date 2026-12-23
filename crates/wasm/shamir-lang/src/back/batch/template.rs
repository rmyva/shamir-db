//! Static numeric DTO templates of the typed builder intrinsics.
//!
//! The batch plan is an in-memory `Batch` cell (tag 11): cell 0 is the plan
//! root dynamic map (keys 0/2/7/8/10 -> request id, transactional, queries,
//! return_all, limits) and cell 1 is the alias registry LIST. The generic
//! protocol encoder turns the plan root into the exact numeric `BatchRequest`.

use crate::back::ir::{cell_tag, IrBuilder, IrError};

/// `BatchLimits` defaults in key order (design section 4).
const DEFAULT_LIMITS: [u64; 10] = [
    50, 10, 30, 10_485_760, 4, 1_000, 10_000, 1_000_000, 100_000, 1_000_000,
];

/// A static cell as `(tag, aux, payload)`.
type Cell = (u32, u32, u64);

/// Absolute addresses of the static builder templates.
pub(crate) struct BatchStatics {
    /// The base in-memory Batch cell (transactional false).
    pub batch_cell: u32,
    /// The constant `select` template (`{0: [0], 1: false}`).
    pub select_cell: u32,
    pub true_cell: u32,
    /// The base plan pairs (key/value cell tuples in wire order).
    plan_pairs: [Cell; 10],
    /// The transactional Batch cell, baked only on first use.
    transactional_batch_cell: Option<u32>,
}

fn i64_cell(value: u64) -> Cell {
    (cell_tag::I64, 0, value)
}

fn bool_cell(value: bool) -> Cell {
    (cell_tag::BOOL, 0, u64::from(value))
}

/// A DYNAMIC_MAP cell over the flattened key/value `cells`.
fn map_cell(builder: &mut IrBuilder, cells: &[Cell]) -> Result<Cell, IrError> {
    let pairs = builder.static_region(cells)?;
    let count = u32::try_from(cells.len() / 2)
        .map_err(|_| IrError::Internal("lower: map pair overflow"))?;
    Ok((cell_tag::DYNAMIC_MAP, count, u64::from(pairs)))
}

/// Bakes one in-memory Batch cell over the given plan pairs; the alias
/// registry starts empty.
fn batch_cell_for(builder: &mut IrBuilder, pairs: &[Cell]) -> Result<u32, IrError> {
    let plan_region = builder.static_region(pairs)?;
    let plan = (cell_tag::DYNAMIC_MAP, 5, u64::from(plan_region));
    let region = builder.static_region(&[plan, (cell_tag::LIST, 0, 0)])?;
    builder.static_cell(cell_tag::BATCH, 0, u64::from(region))
}

impl BatchStatics {
    /// Bakes the numeric templates; byte layout is deterministic.
    pub(crate) fn bake(builder: &mut IrBuilder) -> Result<Self, IrError> {
        // select: {0: [0], 1: false} (bare uint 0 is SelectItem::All)
        let items_region = builder.static_region(&[i64_cell(0)])?;
        let select_region = builder.static_region(&[
            i64_cell(0),
            (cell_tag::LIST, 1, u64::from(items_region)),
            i64_cell(1),
            bool_cell(false),
        ])?;
        let select_cell =
            builder.static_cell(cell_tag::DYNAMIC_MAP, 2, u64::from(select_region))?;
        // limits: ten I64 key/value pairs, keys 0..9
        let mut limits = Vec::with_capacity(DEFAULT_LIMITS.len() * 2);
        for (index, value) in DEFAULT_LIMITS.iter().enumerate() {
            let index =
                u32::try_from(index).map_err(|_| IrError::Internal("lower: limit key overflow"))?;
            limits.push(i64_cell(u64::from(index)));
            limits.push(i64_cell(*value));
        }
        let limits_cell = map_cell(builder, &limits)?;
        let plan_pairs = [
            i64_cell(0),
            i64_cell(0),
            i64_cell(2),
            bool_cell(false),
            i64_cell(7),
            (cell_tag::DYNAMIC_MAP, 0, 0),
            i64_cell(8),
            bool_cell(true),
            i64_cell(10),
            limits_cell,
        ];
        let batch_cell = batch_cell_for(builder, &plan_pairs)?;
        Ok(Self {
            batch_cell,
            select_cell,
            true_cell: builder.static_cell(cell_tag::BOOL, 0, 1)?,
            plan_pairs,
            transactional_batch_cell: None,
        })
    }

    /// The second Batch template; only pair 1 (`transactional`) differs.
    pub(crate) fn transactional_batch_cell(
        &mut self,
        builder: &mut IrBuilder,
    ) -> Result<u32, IrError> {
        if let Some(cell) = self.transactional_batch_cell {
            return Ok(cell);
        }
        let mut pairs = self.plan_pairs;
        pairs[3] = bool_cell(true);
        let cell = batch_cell_for(builder, &pairs)?;
        self.transactional_batch_cell = Some(cell);
        Ok(cell)
    }
}
