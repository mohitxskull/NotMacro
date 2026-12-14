//! Playable NotMacro binary: window + procedural atlas + instanced RTS slice.
//!
//! Everything is generated at runtime; no asset files are ever loaded. The
//! world is drawn in **world pixels**: one map tile is 32 pixels, while the
//! simulation stores positions in tile units. Tile coordinates are only
//! converted to pixels at the render/audio boundary.

mod app;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    app::run()
}
