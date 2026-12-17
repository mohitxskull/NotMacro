//! Unit tests for the HUD cache and screen-derived help text.

use super::*;
use crate::app::screen::{HelpMode, Screen};

fn inputs(
    selected: usize,
    order: Option<(bool, i32, i32)>,
    queue_note: Option<QueueNote>,
) -> HudInputs {
    HudInputs {
        minerals: 100,
        queue: 0,
        buildings: 1,
        barracks: 1,
        production: None,
        selected,
        order,
        queue_note,
        build_mode: None,
    }
}

#[test]
fn hud_lines_rebuild_only_when_their_inputs_change() {
    let mut cache = HudCache::default();
    let first = cache.hud(inputs(3, None, None)).0.to_string();
    let unchanged = cache.hud(inputs(3, None, None)).0.to_string();
    assert_eq!(first, unchanged, "the cached string must be reused");
    assert!(first.contains("SEL: 3"));

    let changed = cache.hud(inputs(4, None, None)).0.to_string();
    assert!(changed.contains("SEL: 4"));
    assert_ne!(first, changed, "a new selection count must rebuild");
}

#[test]
fn order_line_prefers_queue_notes_and_shows_move_kind() {
    let mut cache = HudCache::default();
    let moved = cache
        .hud(inputs(1, Some((false, 7, 8)), None))
        .2
        .to_string();
    assert_eq!(moved, "ORDER: MOVE (7,8)");

    let attacked = cache.hud(inputs(1, Some((true, 7, 8)), None)).2.to_string();
    assert_eq!(attacked, "ORDER: ATTACK-MOVE (7,8)");

    let queued = cache
        .hud(inputs(1, Some((true, 7, 8)), Some(QueueNote::Accepted)))
        .2
        .to_string();
    assert_eq!(queued, "QUEUE: ACCEPTED", "a queue outcome wins the line");

    let rejected = cache
        .hud(inputs(1, None, Some(QueueNote::NeedMinerals(20))))
        .2
        .to_string();
    assert_eq!(rejected, "QUEUE: NEED 20 MINERALS");

    let idle = cache.hud(inputs(1, None, None)).2.to_string();
    assert_eq!(idle, "ORDER: NONE");
}

#[test]
fn help_text_changes_with_the_screen() {
    let play = HelpMode::for_screen(Screen::Playing).text();
    let replay = HelpMode::for_screen(Screen::Replay).text();
    let paused = HelpMode::for_screen(Screen::Paused).text();

    assert_ne!(play, replay);
    assert_ne!(replay, paused);
    assert!(play.contains("RMB MOVE"), "live play advertises commands");
    assert!(
        replay.contains("ESC EXIT") && !replay.contains("RMB MOVE") && !replay.contains("F5 SAVE"),
        "a replay is spectator-only and cannot save its world"
    );
    assert!(replay.contains("WASD PAN"), "the camera stays available");
    assert!(paused.contains("ESC RESUME"));
}
