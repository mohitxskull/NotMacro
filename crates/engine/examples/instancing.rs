//! 10k-entity instancing benchmark for the NotMacro renderer.
//!
//! This is a performance proof, not a game: it opens a window, animates a
//! configurable number of coloured rectangles across the visible area, and
//! prints smoothed frame statistics once per second.
//!
//! Everything is drawn as [`DrawCommand::Rect`], so every command shares the
//! renderer's 1x1 white texture. `Renderer::flush` sorts by `(layer, texture)`
//! and issues one instanced draw per contiguous group, which means the number
//! of draw calls equals the number of distinct layers used here. Entities are
//! assigned round-robin to a handful of layers to demonstrate that a large
//! entity count collapses into very few instanced draw calls.
//!
//! # Usage
//!
//! ```text
//! cargo run --release --example instancing -p notmacro-engine
//! cargo run --release --example instancing -p notmacro-engine -- --entities 50000
//! ```
//!
//! Press Escape or close the window to exit.

use std::error::Error;
use std::time::Instant;

use notmacro_engine::prelude::Engine;
use notmacro_engine::renderer::{Camera2D, DrawCommand, Renderer};
use notmacro_engine::resources::Resources;

/// Entity count used when `--entities` is not supplied.
const DEFAULT_ENTITIES: usize = 10_000;

/// Number of distinct layers entities are spread across. Because all
/// rectangles share one texture, this is also the expected draw-call count.
const LAYERS: i32 = 4;

const TAU: f32 = std::f32::consts::TAU;

/// Fixed seed so every run of the benchmark is byte-for-byte reproducible.
const SEED: u64 = 0x9E37_79B9_7F4A_7C15;

fn main() -> Result<(), Box<dyn Error>> {
    let config = match parse_args() {
        Ok(ParsedArgs::Help) => {
            print_usage();
            return Ok(());
        }
        Ok(ParsedArgs::Run(config)) => config,
        Err(message) => {
            eprintln!("bench: {message}");
            print_usage();
            std::process::exit(2);
        }
    };

    let mut engine = Engine::new()?;
    // This example is a benchmark: pace it high, then remove the pacing cap and
    // vsync so the renderer, not the display, is the measured limit.
    engine.set_frame_rate(240.0);
    engine.set_vsync(false);
    engine.set_uncapped(true);
    engine.run_with_teardown(
        move |engine| Bench::new(engine, config),
        |engine, bench| bench.frame(engine),
        |engine, bench| {
            let gl = engine.context().gl_context();
            let Bench {
                renderer,
                mut resources,
                ..
            } = bench;
            let renderer_teardown = renderer.destroy(&gl, &mut resources);
            let resources_teardown = resources.destroy_all(gl.glow());
            // Keep both `#[must_use]` tokens alive until the context is gone.
            let _teardown = (renderer_teardown, resources_teardown);
        },
    )?;
    Ok(())
}

fn print_usage() {
    println!("NotMacro instancing benchmark");
    println!();
    println!("Usage: bench [--entities N]");
    println!();
    println!("  --entities N   animated rectangles to draw (default {DEFAULT_ENTITIES})");
    println!("  -h, --help     show this help");
    println!();
    println!("Press Escape or close the window to exit.");
}

/// Command-line configuration.
struct Config {
    entities: usize,
}

enum ParsedArgs {
    Run(Config),
    Help,
}

fn parse_args() -> Result<ParsedArgs, String> {
    let mut entities = DEFAULT_ENTITIES;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--entities" => {
                let value = args.next().ok_or("--entities requires a value")?;
                entities = value
                    .parse::<usize>()
                    .map_err(|_| format!("invalid entity count: {value}"))?;
            }
            "-h" | "--help" => return Ok(ParsedArgs::Help),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if entities == 0 {
        return Err("entity count must be at least 1".to_string());
    }
    Ok(ParsedArgs::Run(Config { entities }))
}

/// One animated rectangle. Only the immutable base parameters are stored;
/// position, size and rotation are derived from the elapsed time each frame.
struct Entity {
    base_x: f32,
    base_y: f32,
    size: f32,
    /// Angular speed of the animation, radians per second.
    speed: f32,
    /// Rotation speed multiplier.
    spin: f32,
    /// Per-entity phase offset so entities do not animate in lockstep.
    phase: f32,
    /// How far the entity drifts from its base position, in pixels.
    amplitude: f32,
    color: [f32; 4],
    layer: i32,
}

/// State created once on the first frame and handed to every frame callback.
struct Bench {
    resources: Resources,
    renderer: Renderer,
    camera: Camera2D,
    entities: Vec<Entity>,
    /// Distinct `(layer, texture)` groups the renderer will draw. All commands
    /// are `Rect`s sharing the white texture, so this is the layer count.
    batch_count: usize,
    start: Instant,
    last_frame: Instant,
    /// Exponential moving average of the frame duration, in seconds.
    smoothed_frame: f32,
    /// Seconds accumulated since the last statistics print.
    window_time: f32,
}

impl Bench {
    /// Build the renderer and the deterministic entity set.
    ///
    /// Runs inside `run_with`'s setup closure, i.e. on the first frame with
    /// the GL context current, which is where GPU resources must be created.
    fn new(engine: &mut Engine, config: Config) -> Self {
        let size = engine.context().window().inner_size();
        let width = size.width.max(1) as f32;
        let height = size.height.max(1) as f32;

        let mut resources = Resources::new();
        let renderer = Renderer::new(&engine.context().gl_context(), &mut resources)
            .unwrap_or_else(|error| {
                eprintln!("bench: failed to create renderer: {error}");
                std::process::exit(1);
            });

        let entities = generate_entities(config.entities, width, height);

        // Count the draw groups flush() will produce: distinct layers, since
        // every command uses the same (white) texture.
        let mut layers: Vec<i32> = entities.iter().map(|entity| entity.layer).collect();
        layers.sort_unstable();
        layers.dedup();

        let now = Instant::now();
        Self {
            resources,
            renderer,
            camera: Camera2D::default(),
            entities,
            batch_count: layers.len(),
            start: now,
            last_frame: now,
            smoothed_frame: 0.0,
            window_time: 0.0,
        }
    }

    /// Submit and draw one animated frame, then update the smoothed statistics.
    fn frame(&mut self, engine: &mut Engine) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;

        let elapsed = self.start.elapsed().as_secs_f32();
        let size = engine.context().window().inner_size();
        self.renderer
            .set_viewport(size.width.max(1) as f32, size.height.max(1) as f32);
        self.renderer.set_camera(self.camera);

        for entity in &self.entities {
            let phase = elapsed * entity.speed + entity.phase;
            let wave = phase.sin();
            let scale = 0.75 + 0.35 * wave.abs();
            self.renderer.submit(DrawCommand::Rect {
                x: entity.base_x + wave * entity.amplitude,
                y: entity.base_y + (phase * 0.7).cos() * entity.amplitude * 0.6,
                w: entity.size * scale,
                h: entity.size * scale,
                rotation: phase * entity.spin,
                color: entity.color,
                layer: entity.layer,
            });
        }

        self.renderer.flush(engine.context().gl(), &self.resources);
        self.resources.flush_deletions(engine.context().gl());

        // Exponential moving average keeps the readout stable while remaining
        // responsive to real changes in frame time.
        self.smoothed_frame = if self.smoothed_frame == 0.0 {
            dt
        } else {
            self.smoothed_frame * 0.9 + dt * 0.1
        };

        self.window_time += dt;
        if self.window_time >= 1.0 {
            self.window_time -= 1.0;
            self.report(engine);
        }
    }

    /// Print one line of statistics and mirror it in the window title.
    fn report(&self, engine: &mut Engine) {
        let frame_seconds = self.smoothed_frame.max(1.0e-6);
        let fps = 1.0 / frame_seconds;
        let entities = self.entities.len();
        let batches = self.batch_count.max(1);
        let per_batch = entities / batches;

        println!(
            "[bench] fps {:>7.1} | frame {:>6.2} ms | entities {:>7} | batches {:>2} | entities/batch {:>7}",
            fps,
            frame_seconds * 1000.0,
            entities,
            batches,
            per_batch,
        );

        let title =
            format!("NotMacro bench | {fps:.0} fps | {entities} entities | {batches} batches");
        engine.context().window().set_title(&title);
    }
}

/// Build a deterministic set of entities spread across the visible world area.
///
/// The default camera is centred on the origin with a zoom of 1, so the visible
/// area is `[-width/2, width/2] x [-height/2, height/2]` (world Y points down).
fn generate_entities(count: usize, width: f32, height: f32) -> Vec<Entity> {
    let mut rng = Rng::new(SEED);
    let half_width = width * 0.5;
    let half_height = height * 0.5;

    (0..count)
        .map(|index| Entity {
            base_x: rng.range(-half_width, half_width),
            base_y: rng.range(-half_height, half_height),
            size: rng.range(2.0, 8.0),
            speed: rng.range(0.4, 1.6),
            spin: rng.range(-1.0, 1.0),
            phase: rng.range(0.0, TAU),
            amplitude: rng.range(8.0, 40.0),
            color: color_for(index),
            layer: (index % LAYERS as usize) as i32,
        })
        .collect()
}

/// Cheap deterministic colour ramp: golden-ratio hue stepping keeps adjacent
/// entities visually distinct.
fn color_for(index: usize) -> [f32; 4] {
    let hue = (index as f32 * 0.618_034) % 1.0;
    hsv_to_rgb(hue, 0.6, 0.95, 0.85)
}

/// Convert HSV (all components in `0..=1`) to an RGBA array.
fn hsv_to_rgb(hue: f32, saturation: f32, value: f32, alpha: f32) -> [f32; 4] {
    let sector = hue * 6.0;
    let index = sector.floor();
    let fraction = sector - index;
    let p = value * (1.0 - saturation);
    let q = value * (1.0 - saturation * fraction);
    let t = value * (1.0 - saturation * (1.0 - fraction));
    let (red, green, blue) = match index as i32 % 6 {
        0 => (value, t, p),
        1 => (q, value, p),
        2 => (p, value, t),
        3 => (p, q, value),
        4 => (t, p, value),
        _ => (value, p, q),
    };
    [red, green, blue, alpha]
}

/// Tiny xorshift64* generator so the example stays dependency-free.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }

    /// Uniform float in `[0, 1)`.
    fn next_f32(&mut self) -> f32 {
        self.next_u32() as f32 / (u32::MAX as f32 + 1.0)
    }

    /// Uniform float in `[min, max)`.
    fn range(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next_f32()
    }
}
