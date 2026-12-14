use super::{Camera2D, DrawCommand};
use glam::{Vec2, Vec4};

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
