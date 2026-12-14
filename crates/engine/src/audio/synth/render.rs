//! Per-sample stereo mixdown of one callback block.

use crate::audio::spatial::{soft_clip, ECHO_LEN};

use super::SynthEngine;

impl SynthEngine {
    /// Render one stereo frame (one sample per channel) and return `(left, right)`.
    ///
    /// [`SynthEngine::begin_block`] must have cached this block's per-voice and
    /// per-bus gains first; this loop only reads those cached values.
    pub(crate) fn render_frame(&mut self) -> (f32, f32) {
        let mut rng = self.rng;
        let mut mix_l = 0.0f32;
        let mut mix_r = 0.0f32;

        for voice in &mut self.voices {
            // xorshift32 — deterministic white noise, no allocation.
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let noise = if rng == 0 {
                0.0
            } else {
                (rng as f32 / u32::MAX as f32) * 2.0 - 1.0
            };

            if !voice.active {
                continue;
            }
            let sample = voice.tick(noise);
            if sample == 0.0 {
                continue;
            }

            // Distance gain, pan and bus gain were all cached in `begin_block`.
            mix_l += sample * voice.left_gain;
            mix_r += sample * voice.right_gain;
        }

        // Procedural ambience bed: a low drone plus a filtered noise wash.
        // Steady state is smoothed toward the per-block target so toggling
        // `set_ambience` never clicks.
        let smoothing = (1.0 / (self.sample_rate * 0.5)).clamp(0.0, 1.0);
        self.ambience_level += (self.ambience_target - self.ambience_level) * smoothing;
        // Always consume one noise sample so voice noise stays deterministic.
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let ambience_noise = if rng == 0 {
            0.0
        } else {
            (rng as f32 / u32::MAX as f32) * 2.0 - 1.0
        };
        if self.ambience_level > 1e-5 {
            self.ambience_phase += 55.0 / self.sample_rate;
            if self.ambience_phase >= 1.0 {
                self.ambience_phase -= 1.0;
            }
            let tau = std::f32::consts::TAU;
            let drone = (self.ambience_phase * tau).sin() * 0.6
                + (self.ambience_phase * tau * 2.0).sin() * 0.25;
            // One-pole low pass turns white noise into a soft wind-like bed.
            self.ambience_noise += (ambience_noise - self.ambience_noise) * 0.0015;
            let bed = (drone * 0.10 + self.ambience_noise * 0.35) * self.ambience_level;
            mix_l += bed * self.ambient_gain;
            mix_r += bed * self.ambient_gain;
        }
        self.rng = rng;

        // Short feedback echo. The delay lines are pre-allocated in `new`, so
        // this is a fixed-size ring-buffer access — no allocation in the callback.
        let idx = self.echo_idx;
        let delayed_l = self.echo_l[idx];
        let delayed_r = self.echo_r[idx];
        const WET: f32 = 0.22;
        const FEEDBACK: f32 = 0.28;
        let out_l = mix_l + delayed_l * WET;
        let out_r = mix_r + delayed_r * WET;
        self.echo_l[idx] = mix_l + delayed_l * FEEDBACK;
        self.echo_r[idx] = mix_r + delayed_r * FEEDBACK;
        self.echo_idx = (idx + 1) % ECHO_LEN;

        // Gentle master gain plus a soft clip to keep integer/float formats safe.
        const MASTER: f32 = 0.8;
        (soft_clip(out_l * MASTER), soft_clip(out_r * MASTER))
    }
}
