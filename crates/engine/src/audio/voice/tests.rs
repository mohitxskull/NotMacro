use super::*;
use crate::audio::priority;

fn slot(active: bool, priority: u32, age: u32) -> VoiceSlot {
    VoiceSlot {
        active,
        priority,
        age,
    }
}

#[test]
fn free_slot_is_preferred_over_stealing() {
    let slots = [slot(true, 9999, 0), slot(false, 0, 0), slot(false, 0, 0)];
    assert_eq!(select_voice(&slots, 0), VoiceChoice::Play(1));
}

#[test]
fn steals_lowest_priority_when_full() {
    let slots = [slot(true, 2000, 1), slot(true, 500, 2), slot(true, 1500, 3)];
    // 500 is the least important, even though slot 0 is younger.
    assert_eq!(select_voice(&slots, 3000), VoiceChoice::Play(1));
}

#[test]
fn never_steals_more_important_voice() {
    let slots = [slot(true, 2000, 0), slot(true, 2100, 0)];
    // Incoming is less important than every active voice: drop it.
    assert_eq!(select_voice(&slots, 1999), VoiceChoice::Drop);
}

#[test]
fn equal_priority_may_steal() {
    let slots = [slot(true, 1000, 0)];
    assert_eq!(select_voice(&slots, 1000), VoiceChoice::Play(0));
}

#[test]
fn ties_break_by_age_then_index() {
    // Same priority: the oldest voice wins.
    let slots = [
        slot(true, 1000, 5),
        slot(true, 1000, 9),
        slot(true, 1000, 1),
    ];
    assert_eq!(select_voice(&slots, 1000), VoiceChoice::Play(1));

    // Same priority and age: the lowest index wins.
    let slots = [slot(true, 1000, 7), slot(true, 1000, 7)];
    assert_eq!(select_voice(&slots, 1000), VoiceChoice::Play(0));
}

#[test]
fn importance_dominates_distance() {
    // A nearby ambient voice still ranks below a distant world sound.
    let near_ambient = effective_priority(priority::AMBIENT, 0.0);
    let far_world = effective_priority(priority::WORLD, f32::MAX);
    assert!(near_ambient < far_world);

    // ...and below a distant critical sound.
    let far_critical = effective_priority(priority::CRITICAL, f32::MAX);
    assert!(far_world < far_critical);
}

#[test]
fn proximity_breaks_ties_within_importance() {
    let near = effective_priority(priority::WORLD, 0.0);
    let mid = effective_priority(priority::WORLD, 100.0);
    let far = effective_priority(priority::WORLD, 10_000.0);
    assert!(near > mid);
    assert!(mid > far);
}
