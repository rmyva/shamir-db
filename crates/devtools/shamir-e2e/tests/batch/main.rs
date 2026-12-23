//! OQL end-to-end batch suites (Epic 01 sequencing, Epic 02 `$cond`,
//! Epic 03 `when`, Epic 04 `for_each`) and stored functions/validators —
//! one binary, five modules.

mod cond;
mod for_each;
mod sequencing;
mod stored;
mod util;
mod when;
