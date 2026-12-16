//! Unit tests for the input buffer, confirmation cursor and prediction.

use super::{FrameInputs, InputBuffer, PlayerId, INPUT_HORIZON};
use crate::lockstep::LockstepError;

fn players() -> [PlayerId; 2] {
    [PlayerId::new(0), PlayerId::new(1)]
}

#[test]
fn a_tick_confirms_only_when_every_player_is_known() {
    let mut buffer = InputBuffer::new(PlayerId::new(0), players()).unwrap();
    buffer.submit_local(0, [1u8]).unwrap();
    assert!(!buffer.is_confirmed(0));
    buffer.submit_remote(0, PlayerId::new(1), [2u8]).unwrap();
    assert!(buffer.is_confirmed(0));
    assert_eq!(buffer.confirmed_tick(), 1);
}

#[test]
fn missing_inputs_repeat_the_last_known_value() {
    let mut buffer = InputBuffer::new(PlayerId::new(0), players()).unwrap();
    buffer.submit_local(0, [7u8]).unwrap();
    buffer.submit_remote(0, PlayerId::new(1), [9u8]).unwrap();
    buffer.submit_local(1, [8u8]).unwrap();
    let frame = buffer.inputs_for(1);
    assert_eq!(frame.get(PlayerId::new(0)), &[8]);
    assert_eq!(
        frame.get(PlayerId::new(1)),
        &[9],
        "remote input is predicted"
    );
}

#[test]
fn prediction_keeps_each_players_last_confirmed_input() {
    // Regression: the newest remote frame belongs to p2, but p1's last
    // confirmed input is older and must still be predicted.
    let players = [PlayerId::new(0), PlayerId::new(1), PlayerId::new(2)];
    let mut buffer = InputBuffer::new(PlayerId::new(0), players).unwrap();
    buffer.submit_remote(0, PlayerId::new(1), [11u8]).unwrap();
    buffer.submit_remote(5, PlayerId::new(2), [22u8]).unwrap();

    let frame = buffer.inputs_for(6);
    assert_eq!(
        frame.get(PlayerId::new(1)),
        &[11],
        "p1 repeats its tick-0 input even though tick 5 is newer"
    );
    assert_eq!(frame.get(PlayerId::new(2)), &[22]);
}

#[test]
fn prediction_outlives_pruning() {
    // Regression: pruning used to drop the newest input, so a peer that pruned
    // more rollback history predicted an empty payload instead of repeating it.
    let mut buffer = InputBuffer::new(PlayerId::new(0), players()).unwrap();
    buffer.submit_local(0, [7u8]).unwrap();
    buffer.submit_remote(0, PlayerId::new(1), [9u8]).unwrap();
    buffer.prune_before(1);

    let frame = buffer.inputs_for(3);
    assert_eq!(frame.get(PlayerId::new(0)), &[7]);
    assert_eq!(frame.get(PlayerId::new(1)), &[9]);
}

#[test]
fn prediction_is_independent_of_prune_history() {
    fn seeded() -> InputBuffer {
        let mut buffer = InputBuffer::new(PlayerId::new(0), players()).unwrap();
        buffer.submit_local(0, [7u8]).unwrap();
        buffer.submit_remote(0, PlayerId::new(1), [9u8]).unwrap();
        buffer.submit_remote(1, PlayerId::new(1), [8u8]).unwrap();
        buffer
    }

    // One peer keeps tick 1, the other has pruned it: both must predict the
    // same tick-1 payload for tick 5.
    let mut shallow = seeded();
    shallow.prune_before(1);
    let mut deep = seeded();
    deep.prune_before(2);

    assert_eq!(shallow.inputs_for(5), deep.inputs_for(5));
    assert_eq!(shallow.inputs_for(5).get(PlayerId::new(1)), &[8]);
}

#[test]
fn duplicate_players_are_rejected() {
    // Regression: players were de-duplicated before validation, so the
    // documented `DuplicatePlayer` error was unreachable.
    let listed = [PlayerId::new(0), PlayerId::new(1), PlayerId::new(1)];
    assert_eq!(
        InputBuffer::new(PlayerId::new(0), listed).unwrap_err(),
        LockstepError::DuplicatePlayer(PlayerId::new(1))
    );
}

#[test]
fn inputs_beyond_the_horizon_are_rejected() {
    let mut buffer = InputBuffer::new(PlayerId::new(0), players()).unwrap();
    // `confirmed_tick` is zero, so `INPUT_HORIZON` is the highest accepted tick.
    buffer
        .submit_remote(INPUT_HORIZON, PlayerId::new(1), [1u8])
        .unwrap();
    assert_eq!(
        buffer.submit_remote(INPUT_HORIZON + 1, PlayerId::new(1), [1u8]),
        Err(LockstepError::InputTooFar {
            tick: INPUT_HORIZON + 1,
            horizon: INPUT_HORIZON,
        })
    );
    assert_eq!(
        buffer.submit_local(INPUT_HORIZON + 1, [1u8]),
        Err(LockstepError::InputTooFar {
            tick: INPUT_HORIZON + 1,
            horizon: INPUT_HORIZON,
        })
    );
}

#[test]
fn conflicting_inputs_are_rejected() {
    let mut buffer = InputBuffer::new(PlayerId::new(0), players()).unwrap();
    buffer.submit_remote(0, PlayerId::new(1), [1u8]).unwrap();
    assert_eq!(
        buffer.submit_remote(0, PlayerId::new(1), [2u8]),
        Err(LockstepError::ConflictingInput {
            tick: 0,
            player: PlayerId::new(1)
        })
    );
    assert!(buffer.submit_remote(0, PlayerId::new(1), [1u8]).is_ok());
}

#[test]
fn frame_inputs_are_ordered_and_default_empty() {
    let mut frame = FrameInputs::new();
    frame.insert(PlayerId::new(2), [2u8]);
    frame.insert(PlayerId::new(0), [0u8]);
    let order: Vec<u16> = frame.iter().map(|(player, _)| player.get()).collect();
    assert_eq!(order, vec![0, 2]);
    assert_eq!(frame.get(PlayerId::new(9)), &[] as &[u8]);
}

#[test]
fn confirmed_cursor_stops_at_the_max_tick() {
    // Regression: `saturating_add` kept the cursor at `u64::MAX` forever once
    // that tick was confirmed.
    let mut buffer = InputBuffer::new(PlayerId::new(0), players()).unwrap();
    buffer.confirmed_tick = u64::MAX - 1;
    buffer.submit_local(u64::MAX - 1, [1u8]).unwrap();
    buffer
        .submit_remote(u64::MAX - 1, PlayerId::new(1), [2u8])
        .unwrap();
    buffer.submit_local(u64::MAX, [1u8]).unwrap();
    buffer
        .submit_remote(u64::MAX, PlayerId::new(1), [2u8])
        .unwrap();
    assert_eq!(buffer.confirmed_tick, u64::MAX);
}
