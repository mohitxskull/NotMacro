use std::fs;
use std::path::Path;

use super::{Camera2D, DrawCommand};
use glam::{Vec2, Vec4};

/// Every `.glsl` file under `crates/engine/shaders`, sorted by name.
///
/// Scanned from disk rather than listed by hand, so a newly added shader
/// cannot silently escape validation.
fn all_shaders() -> Vec<(String, String)> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("shaders");
    let mut paths: Vec<_> = fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", directory.display()))
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "glsl")
        })
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no shader sources found");
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .expect("shader path has a file name")
                .to_string_lossy()
                .into_owned();
            let source = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
            (name, source)
        })
        .collect()
}

/// The source of the shader file called `name`.
fn shader(name: &str) -> String {
    all_shaders()
        .into_iter()
        .find_map(|(candidate, source)| (candidate == name).then_some(source))
        .unwrap_or_else(|| panic!("shader {name} is missing"))
}

/// `(type, name)` pairs of one declaration keyword (`in`, `out`, `uniform`).
///
/// Deliberately a line-oriented reader rather than a GLSL parser: the shaders
/// keep one declaration per line, and this is enough to catch the mismatch
/// class we care about (renamed or retyped varyings, typo'd uniforms).
fn declarations(source: &str, keyword: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for raw in source.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        let Some(statement) = line.strip_suffix(';') else {
            continue;
        };
        let tokens: Vec<&str> = statement.split_whitespace().collect();
        let Some(position) = tokens.iter().position(|token| *token == keyword) else {
            continue;
        };
        let (Some(kind), Some(name)) = (tokens.get(position + 1), tokens.get(position + 2)) else {
            continue;
        };
        found.push((kind.to_string(), name.to_string()));
    }
    found
}

/// Every fragment input must exist as a vertex output with the same type.
fn assert_varyings_match(vertex: &str, fragment: &str) {
    let outputs = declarations(vertex, "out");
    for (kind, name) in declarations(fragment, "in") {
        assert!(
            outputs.contains(&(kind.clone(), name.clone())),
            "fragment input `{kind} {name}` has no matching vertex output"
        );
    }
}

/// String arguments passed to `call` in Rust source (e.g. uniform names).
fn quoted_arguments(source: &str, call: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut rest = source;
    while let Some(index) = rest.find(call) {
        rest = &rest[index + call.len()..];
        let Some(open) = rest.find('"') else {
            break;
        };
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else {
            break;
        };
        arguments.push(after[..close].to_string());
        rest = &after[close + 1..];
    }
    arguments
}

/// Rust and GLSL must agree on the uniform set, in both directions.
///
/// Rust asking for a name the shader does not declare is a typo; a shader
/// declaring a uniform Rust never sets is worse, because it silently defaults
/// to zero. The scanner is also asserted to find something, so a refactor that
/// changes the call spelling cannot turn this test into a no-op.
fn assert_uniforms_declared(rust_source: &str, shaders: &[String]) {
    let requested = quoted_arguments(rust_source, "get_uniform_location(");
    assert!(
        !requested.is_empty(),
        "uniform scanner found no `get_uniform_location` calls; it no longer matches the Rust source"
    );
    let declared: Vec<String> = shaders
        .iter()
        .flat_map(|source| declarations(source, "uniform"))
        .map(|(_, name)| name)
        .collect();
    for name in &requested {
        assert!(
            declared.contains(name),
            "Rust asks for uniform `{name}` but no paired shader declares it"
        );
    }
    for name in &declared {
        assert!(
            requested.contains(name),
            "shader declares uniform `{name}` but Rust never sets it (it would silently default to 0)"
        );
    }
}

#[test]
fn shader_sources_are_versioned_and_have_an_entry_point() {
    for (name, source) in all_shaders() {
        assert!(
            source.trim_start().starts_with("#version 330 core"),
            "{name} does not target GLSL 330 core"
        );
        assert!(source.contains("void main()"), "{name} has no main()");
    }
}

#[test]
fn shader_varyings_match_between_stages() {
    assert_varyings_match(&shader("sprite.vert.glsl"), &shader("sprite.frag.glsl"));
    assert_varyings_match(&shader("sprite.vert.glsl"), &shader("array.frag.glsl"));
    assert_varyings_match(&shader("light.vert.glsl"), &shader("light.frag.glsl"));
    assert_varyings_match(&shader("apply.vert.glsl"), &shader("apply.frag.glsl"));
    for fragment in ["bright.frag.glsl", "blur.frag.glsl", "composite.frag.glsl"] {
        assert_varyings_match(&shader("post.vert.glsl"), &shader(fragment));
    }
}

#[test]
fn rust_uniform_names_match_the_shaders() {
    assert_uniforms_declared(
        include_str!("draw.rs"),
        &[
            shader("sprite.vert.glsl"),
            shader("sprite.frag.glsl"),
            shader("array.frag.glsl"),
        ],
    );
    assert_uniforms_declared(
        include_str!("lighting/passes.rs"),
        &[
            shader("light.vert.glsl"),
            shader("light.frag.glsl"),
            shader("apply.vert.glsl"),
            shader("apply.frag.glsl"),
        ],
    );
    assert_uniforms_declared(
        include_str!("post/chain/programs.rs"),
        &[
            shader("post.vert.glsl"),
            shader("bright.frag.glsl"),
            shader("blur.frag.glsl"),
            shader("composite.frag.glsl"),
        ],
    );
}

#[test]
fn camera_screen_round_trip() {
    let mut cam = Camera2D::new(Vec2::new(123.5, -47.25), 2.5);
    cam.set_rotation(0.7);
    let (w, h) = (1280.0, 720.0);
    let world = Vec2::new(321.0, 88.0);
    let screen = cam.world_to_screen(world, w, h);
    let back = cam.screen_to_world(screen.x, screen.y, w, h);
    assert!((back.x - world.x).abs() < 1.0e-3);
    assert!((back.y - world.y).abs() < 1.0e-3);
}

#[test]
fn camera_centre_maps_to_clip_origin() {
    let cam = Camera2D::new(Vec2::new(50.0, 50.0), 3.0);
    let vp = cam.view_projection(800.0, 600.0);
    let clip = vp * Vec4::new(50.0, 50.0, 0.0, 1.0);
    assert!(clip.x.abs() < 1.0e-4, "clip.x = {}", clip.x);
    assert!(clip.y.abs() < 1.0e-4, "clip.y = {}", clip.y);
}

#[test]
fn lod_threshold_values() {
    let lod = |zoom| Camera2D::new(Vec2::ZERO, zoom).lod();
    assert_eq!(lod(10.0), 0);
    assert_eq!(lod(0.75), 0);
    assert_eq!(lod(0.749), 1);
    assert_eq!(lod(0.35), 1);
    assert_eq!(lod(0.349), 2);
    assert_eq!(lod(0.1), 2);
}

#[test]
fn lod_thresholds_are_monotonic() {
    // Zooming in must never increase the LOD level.
    let mut previous = Camera2D::new(Vec2::ZERO, 0.01).lod();
    let mut zoom = 0.01f32;
    while zoom <= 4.0 {
        let current = Camera2D::new(Vec2::ZERO, zoom).lod();
        assert!(
            current <= previous,
            "lod rose from {previous} to {current} at zoom {zoom}"
        );
        previous = current;
        zoom += 0.01;
    }
}

#[test]
fn lod_detail_convention() {
    // Finest detail is dropped first as the camera zooms out.
    assert!(DrawCommand::visible_at_lod(0, 2));
    assert!(DrawCommand::visible_at_lod(1, 1));
    assert!(!DrawCommand::visible_at_lod(2, 1));
    assert!(DrawCommand::visible_at_lod(2, 0));
    assert!(DrawCommand::visible_at_lod(0, 0));
}
