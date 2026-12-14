//! Importance scale for sounds competing for the fixed voice pool.
//!
//! When all [`MAX_VOICES`] voices are busy, a new sound may only steal a voice
//! whose effective priority is **not higher** than its own. Importance always
//! dominates distance, so a UI sound is never stolen to make room for a world
//! sound, however far away the UI sound is. Within one importance level,
//! proximity to the listener decides (nearer voices are harder to steal).
//!
//! [`MAX_VOICES`]: super::voice::MAX_VOICES

/// Background ambience: the easiest sounds to steal.
pub const AMBIENT: u8 = 0;
/// Ordinary world sound effects (the default for [`Audio::play_sfx`]).
///
/// [`Audio::play_sfx`]: crate::audio::Audio::play_sfx
pub const WORLD: u8 = 1;
/// UI feedback and other must-hear sounds.
pub const CRITICAL: u8 = 2;

/// Highest defined level; larger values are clamped to this.
pub const MAX: u8 = CRITICAL;

/// Priority used by [`Audio::play_sfx`] when none is given.
///
/// [`Audio::play_sfx`]: crate::audio::Audio::play_sfx
pub const DEFAULT: u8 = WORLD;
