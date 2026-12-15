//! Windowed post-processing demo: renders into an off-screen target and
//! resolves it through [`PostProcess`] with cycling [`PostSettings`].
//!
//! This exercises the [`notmacro_engine::renderer::post`] path end to end: the
//! scene is drawn into a [`notmacro_engine::resources::RenderTarget`] and a
//! full-screen triangle applies the bloom/composite chain before presenting to
//! the window.
//!
//! ```text
//! cargo run --example post_processing -p notmacro-engine
//! ```
//!
//! Close the window to exit.

use std::error::Error;
use std::time::Instant;

use notmacro_engine::prelude::Engine;
use notmacro_engine::renderer::{Camera2D, DrawCommand, PostProcess, PostSettings, Renderer};
use notmacro_engine::resources::Resources;

const TAU: f32 = std::f32::consts::TAU;

fn main() -> Result<(), Box<dyn Error>> {
    let engine = Engine::new()?;
    engine.run_with_teardown(
        Demo::new,
        |engine, demo| demo.frame(engine),
        |engine, demo| demo.destroy(engine),
    )?;
    Ok(())
}

/// GPU state created once on the first frame and reused every frame.
struct Demo {
    resources: Resources,
    renderer: Renderer,
    post: PostProcess,
    camera: Camera2D,
    start: Instant,
}

impl Demo {
    /// Runs inside `run_with_teardown`'s setup closure, i.e. with the GL
    /// context current, which is where GPU resources must be created.
    fn new(engine: &mut Engine) -> Self {
        let size = engine.context().window().inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        let mut resources = Resources::new();
        let renderer = Renderer::new(&engine.context().gl_context(), &mut resources)
            .unwrap_or_else(|error| {
                eprintln!("post_processing: failed to create renderer: {error}");
                std::process::exit(1);
            });
        let post = PostProcess::new(
            &engine.context().gl_context(),
            &mut resources,
            width,
            height,
        )
        .unwrap_or_else(|error| {
            eprintln!("post_processing: failed to create post-process pass: {error}");
            std::process::exit(1);
        });

        Self {
            resources,
            renderer,
            post,
            camera: Camera2D::default(),
            start: Instant::now(),
        }
    }

    fn frame(&mut self, engine: &mut Engine) {
        let size = engine.context().window().inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        // Keep the off-screen target in step with the window.
        if self.post.size() != (width, height) {
            self.post.resize(
                &engine.context().gl_context(),
                &mut self.resources,
                width,
                height,
            );
        }

        self.renderer.set_viewport(width as f32, height as f32);
        self.renderer.set_camera(self.camera);

        let elapsed = self.start.elapsed().as_secs_f32();

        // Rotate through a few chain configurations every two seconds.
        let settings = [
            PostSettings::default().with_vignette(0.75),
            PostSettings::default()
                .with_grade([1.0, 0.65, 0.45])
                .with_bloom_strength(1.2),
            PostSettings::default()
                .with_exposure(1.4)
                .with_saturation(1.3)
                .with_contrast(1.1),
        ];
        self.post
            .set_settings(settings[(elapsed / 2.0) as usize % settings.len()]);

        // Draw the scene into the off-screen target...
        self.post.begin(&engine.context().gl_context());
        for i in 0..6 {
            let phase = elapsed * 0.6 + i as f32 * TAU / 6.0;
            self.renderer.submit(DrawCommand::Rect {
                x: phase.cos() * 220.0,
                y: phase.sin() * 140.0,
                w: 80.0,
                h: 80.0,
                rotation: phase,
                color: [0.3 + 0.1 * i as f32, 0.7, 0.9 - 0.1 * i as f32, 1.0],
                layer: i,
            });
        }
        self.renderer.flush(engine.context().gl(), &self.resources);

        // ...then resolve it to the window through the selected effect.
        self.post.end_and_apply(
            &engine.context().gl_context(),
            &self.resources,
            width,
            height,
        );
        self.resources.flush_deletions(engine.context().gl());
    }

    /// Runs after the event loop stops, while the GL context can still be made
    /// current, so GPU objects are released deterministically.
    fn destroy(self, engine: &mut Engine) {
        let gl = engine.context().gl_context();
        let Demo {
            mut resources,
            renderer,
            post,
            ..
        } = self;
        post.destroy(&gl, &mut resources);
        let renderer_teardown = renderer.destroy(&gl, &mut resources);
        let resources_teardown = resources.destroy_all(gl.glow());
        // Keep both `#[must_use]` tokens alive until the context is gone.
        let _teardown = (renderer_teardown, resources_teardown);
    }
}
