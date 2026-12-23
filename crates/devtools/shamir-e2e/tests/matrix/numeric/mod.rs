//! Numeric body-codec E2E legs (wire-dict-5 / task #238): the numeric
//! request codec runs through real sockets — native plain TCP and native
//! WebSocket. Every transport keeps a named
//! control next to its numeric twin, byte-level assertions where the
//! test can tap the wire, and strict-invalid / unclassifiable body
//! handling. Named behaviour must stay byte-identical; a failing leg is
//! a real finding: no weakened assertions, no ignores, and no per-test
//! codec/request retry is added anywhere here.

#[path = "../legacy/mod.rs"]
mod legacy;

mod native;
mod native_wire;
mod status;
mod subscription;
mod subscription_frames;
mod wire_matrix;
