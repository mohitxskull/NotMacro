//! Audio-facing events and the event queues.

use super::production::QueueOutcome;
use super::{Game, UnitKind};

/// Audio-facing events. Positions are world/tile coordinates converted to
/// `f32` purely for stereo panning.
#[derive(Clone, Debug, PartialEq)]
pub enum GameEvent {
    /// A shot was fired. `kind` is `0` for infantry, `1` for tank.
    Shoot { x: f32, y: f32, kind: u8 },
    /// A projectile hit a target.
    Explosion { x: f32, y: f32 },
    /// A selection rectangle was resolved to at least one unit.
    Select { x: f32, y: f32 },
    /// A unit was destroyed.
    UnitDied { x: f32, y: f32 },
}

/// Build/production facing events.
///
/// Kept separate from [`GameEvent`] so the existing audio match in the app
/// keeps working unchanged; a later HUD pass can drain this queue for
/// production feedback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BuildEvent {
    /// A unit was accepted into a team's production queue.
    UnitQueued { team: u8, kind: u8 },
    /// A queued unit finished and was spawned.
    UnitProduced { team: u8, x: f32, y: f32, kind: u8 },
    /// A building was destroyed.
    BuildingDestroyed { team: u8, x: f32, y: f32, kind: u8 },
    /// A queue request was rejected. `reason` is never
    /// [`QueueOutcome::Queued`]; `kind` is the unit that was requested.
    QueueRejected {
        team: u8,
        reason: QueueOutcome,
        kind: UnitKind,
    },
    /// The front production order was cancelled and its full cost refunded.
    ///
    /// Orders queued behind it are unaffected.
    ProductionCancelled { team: u8, kind: UnitKind },
}

impl Game {
    /// Takes all queued audio events. The queue is empty afterwards.
    ///
    /// Allocates on the next event: prefer [`Game::drain_events_into`] in a
    /// per-frame loop.
    pub fn drain_events(&mut self) -> Vec<GameEvent> {
        std::mem::take(&mut self.events)
    }

    /// Moves all queued audio events into `out`, keeping one reusable buffer.
    ///
    /// `out` is cleared and swapped with the queue, so the queue keeps `out`'s
    /// previous capacity: a caller that reuses `out` every frame never
    /// allocates for events.
    pub fn drain_events_into(&mut self, out: &mut Vec<GameEvent>) {
        out.clear();
        std::mem::swap(out, &mut self.events);
    }

    /// Takes all queued build/production events. The queue is empty afterwards.
    ///
    /// Allocates on the next event: prefer [`Game::drain_build_events_into`].
    pub fn drain_build_events(&mut self) -> Vec<BuildEvent> {
        std::mem::take(&mut self.build_events)
    }

    /// Moves all queued build/production events into `out`, keeping one
    /// reusable buffer (see [`Game::drain_events_into`]).
    pub fn drain_build_events_into(&mut self, out: &mut Vec<BuildEvent>) {
        out.clear();
        std::mem::swap(out, &mut self.build_events);
    }
}
