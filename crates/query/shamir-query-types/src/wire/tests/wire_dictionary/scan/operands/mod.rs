//! Operand-capable value-slot registry (task #2062, test-side only).
//!
//! Every REACHABLE snapshot edge (fixed-roots traversal via the scanner's
//! `reachable_syn`; explicitly unreachable snapshot entries such as the
//! decode-only helper `FieldRuleWire` are excluded) whose member type can
//! carry a marker-shaped operand value — any member whose wire type mentions
//! EITHER dynamic operand type, `QueryValue` OR `FilterValue` — is
//! classified as either a `Literal` slot (marker-shaped data is DATA) or an
//! `Executable` slot (marker-shaped data is GRAMMAR, decoded by the existing
//! runtime recognizers). Both dynamic value types share the same marker-map
//! wire shape and the same two-directional checker; no reachable snapshot
//! member type mentions both. Nothing here edits the snapshot, the ledger,
//! `QueryValue`, `FilterValue`, the planner or the SDK — this is the
//! classification inventory only;
//! publishing it into runtime conversion is a later round.

pub(super) mod operand_edges;
pub(super) mod operand_marker_slot_tests;
pub(super) mod operand_registry;
pub(super) mod operand_registry_tests;
