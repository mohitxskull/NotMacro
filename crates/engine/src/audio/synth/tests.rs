//! Block gain caching, priority and ambience coverage for the synth engine.

use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use crate::audio::bus::SharedBusGains;
use crate::audio::effects::{distance_gain, stereo_gains};
use crate::audio::sfx;
use crate::audio::voice::Voice;
use crate::audio::{AudioBus, AudioEvent};

use super::SynthEngine;

fn engine_with(bus_gains: Arc<SharedBusGains>, ambience: Arc<AtomicU32>) -> SynthEngine {
    SynthEngine::new(48_000.0, 2, bus_gains, ambience)
}

fn engine() -> SynthEngine {
    engine_with(Arc::new(SharedBusGains::new()), Arc::new(AtomicU32::new(0)))
}

fn event(bus: AudioBus) -> AudioEvent {
    AudioEvent {
        x: 3.0,
        y: 4.0,
        kind: sfx::ZAP,
        priority: 1,
        bus,
    }
}

fn active_voice(engine: &SynthEngine) -> &Voice {
    engine
        .voices
        .iter()
        .find(|voice| voice.active)
        .expect("an active voice")
}

#[test]
fn block_gain_matches_per_sample_reference() {
    let mut engine = engine();
    engine.play_event(event(AudioBus::Sfx), 0.0, 0.0);
    engine.begin_block(0.0, 0.0);

    let voice = active_voice(&engine);
    let (dx, dy) = (voice.x, voice.y);
    let volume = distance_gain(dx * dx + dy * dy);
    let (expected_l, expected_r) = stereo_gains(dx, volume, false);

    assert!((voice.left_gain - expected_l).abs() < 1e-6);
    assert!((voice.right_gain - expected_r).abs() < 1e-6);

    // The per-sample reference is the same function evaluated every sample;
    // inside one block the cached values are exactly it.
    for _ in 0..64 {
        let volume = distance_gain(dx * dx + dy * dy);
        let (left, right) = stereo_gains(dx, volume, false);
        assert_eq!(voice.left_gain, left);
        assert_eq!(voice.right_gain, right);
    }
}

#[test]
fn bus_gain_changes_apply_at_the_next_block() {
    let shared = Arc::new(SharedBusGains::new());
    let mut engine = engine_with(Arc::clone(&shared), Arc::new(AtomicU32::new(0)));
    engine.play_event(event(AudioBus::Sfx), 0.0, 0.0);
    engine.begin_block(0.0, 0.0);
    let before = active_voice(&engine).left_gain;

    shared.set(AudioBus::Sfx, 0.5);
    // Still the cached value from the current block.
    assert_eq!(active_voice(&engine).left_gain, before);

    engine.begin_block(0.0, 0.0);
    let after = active_voice(&engine).left_gain;
    assert!((after - before * 0.5).abs() < 1e-6);
}

#[test]
fn master_gain_scales_voice_output() {
    let shared = Arc::new(SharedBusGains::new());
    let mut engine = engine_with(Arc::clone(&shared), Arc::new(AtomicU32::new(0)));
    engine.play_event(event(AudioBus::Sfx), 0.0, 0.0);
    engine.begin_block(0.0, 0.0);
    let before = active_voice(&engine).left_gain;

    shared.set(AudioBus::Master, 0.25);
    engine.begin_block(0.0, 0.0);
    let after = active_voice(&engine).left_gain;
    assert!((after - before * 0.25).abs() < 1e-6);
}

#[test]
fn bus_does_not_change_priority() {
    let mut sfx_engine = engine();
    sfx_engine.play_event(event(AudioBus::Sfx), 0.0, 0.0);
    let mut ui_engine = engine();
    ui_engine.play_event(event(AudioBus::Ui), 0.0, 0.0);

    assert_eq!(
        active_voice(&sfx_engine).priority,
        active_voice(&ui_engine).priority
    );
}

#[test]
fn ambience_only_sounds_when_enabled() {
    let mut silent = engine();
    silent.begin_block(0.0, 0.0);
    let mut silent_energy = 0.0;
    for _ in 0..4_800 {
        let (left, right) = silent.render_frame();
        silent_energy += left.abs() + right.abs();
    }
    assert_eq!(silent_energy, 0.0);

    let mut ambient = engine_with(Arc::new(SharedBusGains::new()), Arc::new(AtomicU32::new(1)));
    ambient.begin_block(0.0, 0.0);
    let mut energy = 0.0;
    for _ in 0..4_800 {
        let (left, right) = ambient.render_frame();
        energy += left.abs() + right.abs();
    }
    assert!(energy > 0.0);
}
