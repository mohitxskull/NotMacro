use super::{Camera2D, DrawCommand};
use glam::{Vec2, Vec4};

/// Every embedded GLSL stage, for the structural checks below.
const ALL_SHADERS: &[&str] = &[
    include_str!("../../shaders/sprite.vert.glsl"),
    include_str!("../../shaders/sprite.frag.glsl"),
    include_str!("../../shaders/array.frag.glsl"),
    include_str!("../../shaders/light.vert.glsl"),
    include_str!("../../shaders/light.frag.glsl"),
    include_str!("../../shaders/apply.vert.glsl"),
    include_str!("../../shaders/apply.frag.glsl"),
    include_str!("../../shaders/post.vert.glsl"),
    include_str!("../../shaders/bright.frag.glsl"),
    include_str!("../../shaders/blur.frag.glsl"),
    include_str!("../../shaders/composite.frag.glsl"),
];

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

/// Every uniform the Rust side asks for must be declared in one of `shaders`.
fn assert_uniforms_declared(rust_source: &str, shaders: &[&str]) {
    let declared: Vec<String> = shaders
        .iter()
        .flat_map(|source| declarations(source, "uniform"))
        .map(|(_, name)| name)
        .collect();
    for name in quoted_arguments(rust_source, "get_uniform_location(") {
        assert!(
            declared.contains(&name),
            "Rust asks for uniform `{name}` but no paired shader declares it"
        );
    }
}

#[test]
fn shader_sources_are_versioned_and_have_an_entry_point() {
    for source in ALL_SHADERS {
        assert!(
            source.trim_start().starts_with("#version 330 core"),
            "shader does not target GLSL 330 core"
        );
        assert!(source.contains("void main()"), "shader has no main()");
    }
}

#[test]
fn shader_varyings_match_between_stages() {
    assert_varyings_match(
        include_str!("../../shaders/sprite.vert.glsl"),
        include_str!("../../shaders/sprite.frag.glsl"),
    );
    assert_varyings_match(
        include_str!("../../shaders/sprite.vert.glsl"),
        include_str!("../../shaders/array.frag.glsl"),
    );
    assert_varyings_match(
        include_str!("../../shaders/light.vert.glsl"),
        include_str!("../../shaders/light.frag.glsl"),
    );
    assert_varyings_match(
        include_str!("../../shaders/apply.vert.glsl"),
        include_str!("../../shaders/apply.frag.glsl"),
    );
    assert_varyings_match(
        include_str!("../../shaders/post.vert.glsl"),
        include_str!("../../shaders/bright.frag.glsl"),
    );
    assert_varyings_match(
        include_str!("../../shaders/post.vert.glsl"),
        include_str!("../../shaders/blur.frag.glsl"),
    );
    assert_varyings_match(
        include_str!("../../shaders/post.vert.glsl"),
        include_str!("../../shaders/composite.frag.glsl"),
    );
}

#[test]
fn rust_uniform_names_exist_in_the_shaders() {
    assert_uniforms_declared(
        include_str!("draw.rs"),
        &[
            include_str!("../../shaders/sprite.vert.glsl"),
            include_str!("../../shaders/sprite.frag.glsl"),
            include_str!("../../shaders/array.frag.glsl"),
        ],
    );
    assert_uniforms_declared(
        include_str!("lighting/passes.rs"),
        &[
            include_str!("../../shaders/light.vert.glsl"),
            include_str!("../../shaders/light.frag.glsl"),
            include_str!("../../shaders/apply.vert.glsl"),
            include_str!("../../shaders/apply.frag.glsl"),
        ],
    );
    assert_uniforms_declared(
        include_str!("post/chain/programs.rs"),
        &[
            include_str!("../../shaders/post.vert.glsl"),
            include_str!("../../shaders/bright.frag.glsl"),
            include_str!("../../shaders/blur.frag.glsl"),
            include_str!("../../shaders/composite.frag.glsl"),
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
