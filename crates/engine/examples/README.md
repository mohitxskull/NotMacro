# Engine examples

Run any of these with `cargo run --release --example <name> -p notmacro-engine`.

## `instancing` - 10k-entity instancing demo

A standalone performance proof for the instanced 2D renderer. It opens a
window, animates a configurable number of coloured rectangles across the
visible area, and prints smoothed statistics once per second.

```text
cargo run --release --example instancing -p notmacro-engine
cargo run --release --example instancing -p notmacro-engine -- --entities 50000
```

Options:

- `--entities N` - number of animated rectangles (default `10000`)
- `-h`, `--help` - show usage

Reported each second:

- smoothed FPS and frame time (ms), via an exponential moving average
- entities rendered
- draw-call estimate: distinct `(layer, texture)` groups produced by
  `Renderer::flush` (all rectangles share the white texture, so this equals the
  number of layers in use)
- entities per batch

Entities are assigned round-robin to four layers, so 10k entities collapse
into four instanced draw calls. Press Escape or close the window to exit.

## `animation` - headless sprite animation

Exercises the `anim` module without a window or GPU. It builds a looping
`AnimationClip`, steps an `Animator` past one full pass (printing the frame
selected on each tick) and populates a named `AnimationSet`.

```text
cargo run --example animation -p notmacro-engine
```

## `post_processing` - full-screen post-processing

Opens a window and drives the `renderer::post` path end to end: the scene is
drawn into an off-screen render target and resolved through a `PostProcess`
pass that cycles between three `PostSettings` configurations (strong vignette;
warm grade with extra bloom; raised exposure, saturation and contrast) every
two seconds.

```text
cargo run --example post_processing -p notmacro-engine
```

Close the window to exit.

## Benchmarks

Microbenchmarks are not examples. They live in `benches/` and use `criterion`
(a dev-dependency only, never linked into the engine or game):

- `crates/engine/benches/microbench.rs` -
  `cargo bench -p notmacro-engine --features bench`
- `crates/game/benches/microbench.rs` - `cargo bench -p notmacro-game`

Regression tracking is done by `cargo xtask bench-check`, which compares the
criterion medians against `xtask/bench-baseline.json` and fails above a
configurable threshold (see `xtask/README.md`).
