# Engine examples

## `bench` - 10k-entity instancing benchmark

A standalone performance proof for the instanced 2D renderer. It opens a
window, animates a configurable number of coloured rectangles across the
visible area, and prints smoothed statistics once per second.

```text
cargo run --release --example bench -p notmacro-engine
cargo run --release --example bench -p notmacro-engine -- --entities 50000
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

## `anim_demo` - headless sprite animation

Exercises the `anim` module without a window or GPU. It builds a looping
`AnimationClip`, steps an `Animator` past one full pass (printing the frame
selected on each tick) and populates a named `AnimationSet`.

```text
cargo run --example anim_demo -p notmacro-engine
```

## `microbench_engine` - headless primitive microbenchmarks

Dependency-free (`std::time` only, no criterion) timings for the engine's hot
headless primitives: deterministic state hashing, index-addressed parallel map,
tick-driven animation frame selection and sectioned-save encode/decode. Each
case prints its name, iteration count and nanoseconds per operation.

```text
cargo run --release --example microbench_engine -p notmacro-engine
```

## `post_demo` - full-screen post-processing

Opens a window and drives the `renderer::post` path end to end: the scene is
drawn into an off-screen render target and resolved through a `PostProcess`
pass that cycles between vignette, tint and palette-swap effects every two
seconds.

```text
cargo run --example post_demo -p notmacro-engine
```

Close the window to exit.
