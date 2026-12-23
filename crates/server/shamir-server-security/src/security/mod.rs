//! Security and platform surface: TLS, the user directory, response byte
//! budgeting, observability endpoints and OS service management.

pub mod auth_keys;
pub mod backup_metrics;
pub mod observability;
mod perimeter;
pub mod service;
pub mod user_directory;

pub use perimeter::{byte_budget, http_ws, tls};
