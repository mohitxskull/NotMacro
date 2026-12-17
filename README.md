# NotMacro

NotMacro is a **desktop-only, deterministic, high-entity-count, procedural 2D
simulation engine** written in Rust. The included game is a playable RTS
vertical slice: 3,000 units fight, you select them and issue move orders, and
everything you see and hear is generated at runtime.

There are no runtime asset files: nothing is loaded from disk. Sprites, terrain
tiles, the bitmap font, the map and the audio are all synthesized from code and
seeded randomness, then uploaded to the GPU once. The same seed always produces
the same world and the same simulation result.

## No runtime assets

Nothing is ever loaded from disk at runtime. Content is generated in memory at
startup (the GLSL shader sources are the only asset-like files, and they are
embedded into the binary at compile time with `include_str!`):

- `procedural/` packs generated sprites, tileable terrain and a 5x7 font into
  one atlas texture and caches it on the GPU.
- `crates/game/src/world/` generates the 256x256 tile map and both armies from a
  seeded RNG.
- `audio/` synthesizes every sound effect with oscillators and envelopes.

The only image dependency (`image`, with default features off) is used as an
in-memory pixel buffer, never to load files. This keeps the binary self-contained
and the output reproducible.

## Stack

| Crate | Version | Role |
| --- | --- | --- |
| winit | 0.30 | Window and event loop |
| glutin | 0.32 | OpenGL context / surface |
| glow | 0.18 | Safe-ish OpenGL bindings |
| glam | 0.34 | Vector / matrix math |
| slotmap | 1.1 | Generational GPU resource handles |
| hecs | 0.11 | Entity-component storage |
| cpal | 0.18 | Audio output |
| rand | 0.10 | Seeded randomness (`rand_chacha` for determinism) |

## Running

```sh
cargo run -p notmacro-game            # debug build (slower; use release for smooth play)
cargo run -p notmacro-game --release  # recommended: 3,000 units + instanced rendering
```

A 1280x720 window opens, generates the atlas and map, and starts the match.

The workspace declares a minimum supported Rust version of **1.89**
(`rust-version`); the `msrv` CI job is the check for it. `Cargo.lock` is
committed so a checkout builds the same dependency graph.

## Controls

| Input | Action |
| --- | --- |
| `W` `A` `S` `D` / arrow keys | Pan the camera |
| `+` / `-` (or mouse wheel) | Zoom, anchored at the cursor |
| Left-drag | Select player units inside the rectangle |
| Right-click | Order selected units to move there |
| `Shift` + right-click | Attack-move selected units |
| `1` / `2` | Queue infantry / tank |
| `X` | Stop selected units |
| `Esc` or `P` | Pause / resume (`Esc` also exits a replay) |
| `F2` | Toggle particles |
| `F3` | Toggle the debug overlay and profile panel |
| `F4` | Toggle lighting |
| `I` | Toggle integer scaling |
| `F5` / `F9` | Save / load the current game |
| `F6` | Export the recorded replay |
| `R` | Replay the finished match (game-over screen) |

The control help line follows the current screen (live play, replay or
paused). `F3` toggles the debug overlay (top-left: FPS, live entity count,
simulation tick, projectile count and zoom) together with the per-system
profile panel.

## Tests

```sh
cargo test --workspace
```

Besides unit tests for the clock, ECS ordering, camera math and procedural
generation, the suite includes `same_seed_produces_identical_checksum`, which
runs the full game headlessly twice from the same seed and asserts the final
state hashes match. `combat_produces_events_and_casualties` confirms the
simulation actually fights and loses units.

CI (`.github/workflows/ci.yml`) runs `fmt --check`, `clippy -D warnings`,
`cargo test --workspace`, `cargo doc`, `cargo bench --no-run`, a 1.89 MSRV job,
the `#[ignore]`d determinism soak and checkpoint fuzz, a cross-platform
determinism run (Ubuntu and Windows, see `.github/workflows/determinism.yml`), 30-second cargo-fuzz smoke runs, Miri over the pure-Rust modules,
`cargo deny` and the benchmark regression check. `crates/engine/tests/` holds
the structural guards (file-size budget and module reachability) and
property-style integration tests over the public API.

## Benchmarks

```sh
cargo bench -p notmacro-engine --features bench
cargo bench -p notmacro-game
cargo xtask bench-check            # compare against the committed baseline
cargo xtask bench-check --threshold 20
```

The benchmarks use `criterion`, a **dev-dependency only** (the engine and game
binaries stay free of it). `cargo xtask bench-save` refreshes
`xtask/bench-baseline.json`; CI fails when a median regresses by more than the
threshold (default 15%). See `xtask/README.md`.

## Determinism

All simulation state is integer based; floating point appears only in the
render/audio-facing views. The clock is a fixed 60 Hz tick with an
**integer-nanosecond accumulator** (elapsed time is converted to nanoseconds
once), so tick boundaries do not drift. Randomness comes from a seeded
`ChaCha20` generator whose **full state is serialisable** - stream position and
draw counter included - and systems use keyed per-system/per-entity streams
instead of a shared global RNG. Entity iteration and removal are sorted, and
entities carry **game-owned stable ids** rather than reused runtime handles, so
archetype layout never affects the result.

The **full-state checksum** covers the authoritative state: the RNG stream
position, fog bitmaps, buffered commands with their scheduled ticks, identity
counter and every component that affects future behaviour. Saves are
**state snapshots** in a sectioned container (sim clock/RNG, entities, economy,
fog, commands), not replay-based, so a restored game resumes bit-for-bit. Given
the same seed and inputs, two runs produce identical checksums.

### Golden checksums

`crates/game/tests/golden_checksums.rs` runs one canonical headless game (seed
`7`, 600 ticks) and compares `tick -> checksum` pairs against
`crates/game/tests/golden/checksums.txt`. The same test runs on Ubuntu and
Windows in CI, so a platform-dependent result fails instead of silently
diverging.

Regenerate the fixture after an intentional simulation change:

```sh
NOTMACRO_UPDATE_GOLDEN=1 cargo test -p notmacro-game --test golden_checksums
```

On PowerShell: `$env:NOTMACRO_UPDATE_GOLDEN = "1"; cargo test -p notmacro-game --test golden_checksums`.
Review the diff before committing it: the golden file is the determinism
contract, not an output to accept blindly.

## Layout

This is a Cargo workspace with two crates. The dependency direction is
engine ← game: the engine crate knows nothing about the RTS.

- `crates/engine/` — the generic engine library (no game code).
  - `src/lib.rs` — the facade: module declarations and the curated `prelude`.
  - `src/runtime/` — `Engine` (`engine_state`), window/GL context and frame
    pacing (`engine`), and the winit event loop (`app`).
  - `src/context.rs` — `Context` (window, GL context, input) and `InputState`.
  - `src/resources/` — generational GPU resource arena with deferred deletion.
  - `src/sim/` — fixed-tick clock, seeded RNG state, cadence and state hashing.
  - `src/ecs/` — deterministic facade over `hecs`.
  - `src/rng.rs` — keyed per-system/per-entity random streams.
  - `src/anim.rs` — tick-driven sprite animation clips, animators and sets.
  - `src/jobs/` — deterministic job graph and parallel map.
  - `src/particles/` — particle emitters, particles and the update system.
  - `src/profiler.rs` — opt-in RAII CPU profiler for development.
  - `src/audio/` — procedural synthesizer on `cpal` (`device`, `synth`, `voice`,
    `bus`, `presets`, `spatial`, `priority`, `sfx`).
  - `src/procedural/` — in-memory content bakery: atlas packing, sprites, font
    and pixel helpers.
  - `src/renderer/` — batched instanced 2D renderer: `batch/`, `camera`,
    `lighting`, `post/`, `sprite_shaders` and `texture_array`.
  - `src/persistence/` — save files, deterministic replays and sectioned
    containers (`codec`, `replay`, `sectioned/`, `snapshot`).
  - `examples/` — `instancing`, `animation` and `post_processing`;
    microbenchmarks live in `benches/`.
  - `tests/` - workspace-level guards (file-size budget, module reachability)
    and property-style integration tests over the public API.
- `crates/game/` — the first game (RTS) and the binary; depends on `notmacro-engine`.
  - `src/main.rs` / `src/app/` — the playable binary: engine setup, frame loop,
    screens, HUD, input, overlays, rendering (`render/`) and persistence UI.
  - `src/lib.rs` / `src/world/` — the library surface and the RTS rules: map,
    armies and buildings, pathfinding, combat, fog, economy, production, AI
    (`ai/`), scheduling, commands, persistence and state checksums.
  - `benches/` — dependency-free microbenchmarks.

## Roadmap

- Optional `wgpu` backend as a feature flag (deferred; OpenGL 3.3 core today).
- Procedural music and richer SFX layering (deferred).

Deterministic saves and input replays have shipped: `persistence` provides
`SaveFile`, `Replay` and the sectioned container format.
