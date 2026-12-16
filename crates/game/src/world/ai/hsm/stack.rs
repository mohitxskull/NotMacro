//! Behaviour-stack stepping: plan selection, resume and leaf execution.

use super::super::metrics::{choose_plan, run_leaf, Step};
use super::super::plan::{AiPlan, AiState};
use super::{AiManager, AiStep, AiWorld};

/// Safety bound on transitions handled in one decision cycle.
const AI_MAX_STEPS: usize = 32;

impl AiManager {
    /// Runs one decision cycle against a disjoint-field view.
    ///
    /// Returns the leaf state left on top of the stack.
    pub(in crate::world::ai) fn update_world(&mut self, world: &mut AiWorld<'_>) -> AiState {
        for _ in 0..AI_MAX_STEPS {
            if self.stack.is_empty() {
                self.begin_plan(world);
            }
            let top = match self.stack.last().copied() {
                Some(top) => top,
                None => break,
            };
            match top {
                AiStep::Leaf { state, timer } => {
                    // `timer` is the number of decision cycles the leaf still
                    // persists, including the cycle that finishes it: a fresh
                    // `Wait` (timer == AI_WAIT_CYCLES) runs exactly that many
                    // updates, not one more.
                    if timer > 1 {
                        self.set_leaf_timer(timer - 1);
                        break;
                    }
                    let plan = self.current_plan().unwrap_or(AiPlan::Expand);
                    match run_leaf(world, self.team, plan, state) {
                        Step::Running => break,
                        Step::Done => {
                            self.stack.pop();
                        }
                    }
                }
                AiStep::Sub { sub, state } => {
                    self.stack.pop();
                    if let Some(next) = sub.next_state(state) {
                        self.stack.push(AiStep::Sub { sub, state: next });
                        self.stack.push(AiStep::Leaf {
                            state: next,
                            timer: next.timer(),
                        });
                    }
                }
                AiStep::Plan { plan, sub } => {
                    self.stack.pop();
                    if let Some(next) = plan.next_sub(sub) {
                        self.stack.push(AiStep::Plan { plan, sub: next });
                        let state = next.states()[0];
                        self.stack.push(AiStep::Sub { sub: next, state });
                        self.stack.push(AiStep::Leaf {
                            state,
                            timer: state.timer(),
                        });
                    }
                }
            }
        }
        self.current_state().unwrap_or(AiState::Wait)
    }

    /// Selects a plan and pushes its first sub/state triple.
    fn begin_plan(&mut self, world: &AiWorld<'_>) {
        let plan = choose_plan(world, self.team);
        let sub = plan.subs()[0];
        let state = sub.states()[0];
        self.stack.push(AiStep::Plan { plan, sub });
        self.stack.push(AiStep::Sub { sub, state });
        self.stack.push(AiStep::Leaf {
            state,
            timer: state.timer(),
        });
    }

    fn set_leaf_timer(&mut self, timer: u32) {
        if let Some(AiStep::Leaf { timer: slot, .. }) = self.stack.last_mut() {
            *slot = timer;
        }
    }

    fn current_plan(&self) -> Option<AiPlan> {
        self.stack.iter().find_map(|step| match step {
            AiStep::Plan { plan, .. } => Some(*plan),
            _ => None,
        })
    }

    fn current_state(&self) -> Option<AiState> {
        self.stack.iter().rev().find_map(|step| match step {
            AiStep::Leaf { state, .. } => Some(*state),
            _ => None,
        })
    }
}
