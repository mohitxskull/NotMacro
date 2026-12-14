//! Flow-field pathing and move orders.

mod astar;
mod flowfield;
mod movement;

#[cfg(test)]
mod tests;

pub(crate) use astar::NEIGHBORS;
pub(crate) use flowfield::{ensure_flow_impl, FlowField};
