//! Bringing the listener up and taking it down.

mod bind;
mod gate;
#[cfg(test)]
mod seams;
mod services;

#[cfg(test)]
pub(in crate::engine::server) use bind::bind_jack_listener;

pub(in crate::engine::server) use bind::bind_jack_listener_with_metrics_gate;
pub(in crate::engine::server) use bind::register_zero_metrics;
#[cfg(test)]
pub(in crate::engine::server::jack) use bind::serve_after_metrics_ready;
#[cfg(test)]
pub(in crate::engine::server::jack) use seams::{Seam, Seams};
pub(in crate::engine::server) use services::JackServices;
