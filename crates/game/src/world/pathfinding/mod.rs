//! Flow-field pathing and move orders.

mod flowfield;
mod graph;
mod movement;
mod neighbors;

#[cfg(test)]
mod tests;

pub(crate) use flowfield::{ensure_flow_in, FlowField};
pub(crate) use graph::ComponentGraph;
pub use movement::TravelOutcome;
pub(crate) use neighbors::NEIGHBORS;
