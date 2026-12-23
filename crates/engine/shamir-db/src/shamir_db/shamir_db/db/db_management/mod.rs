//! Database and repository lifecycle — module manifest.

mod catalogue_repair;
mod database;
mod flush;
mod lifecycle_error;
mod reclaim;
mod repository;

pub(in crate::shamir_db::shamir_db) use reclaim::Reclaimer;
