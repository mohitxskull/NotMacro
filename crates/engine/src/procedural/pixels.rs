//! Small in-memory RGBA pixel drawing helpers shared by the generators.

use image::{Rgba, RgbaImage};

/// Writes one pixel, ignoring coordinates outside the image.
#[inline]
pub fn put(img: &mut RgbaImage, x: u32, y: u32, rgba: [u8; 4]) {
    if x < img.width() && y < img.height() {
        img.put_pixel(x, y, Rgba(rgba));
    }
}

/// Copies `src` into `dst` with its top-left corner at `(dx, dy)`.
pub fn blit(dst: &mut RgbaImage, src: &RgbaImage, dx: u32, dy: u32) {
    for y in 0..src.height() {
        for x in 0..src.width() {
            let p = *src.get_pixel(x, y);
            put(dst, dx + x, dy + y, p.0);
        }
    }
}

/// Fills a circle of radius `r` centred at `(cx, cy)`.
///
/// The radius and coordinates are widened to `i64` (a large radius squares
/// past `i32::MAX`), and the scan is clipped to the image, so the cost depends
/// on the image size rather than on the radius.
pub fn filled_circle(img: &mut RgbaImage, cx: i32, cy: i32, r: i32, color: [u8; 4]) {
    if r < 0 {
        return;
    }
    let r = i64::from(r);
    let cx = i64::from(cx);
    let cy = i64::from(cy);
    let r2 = r * r;
    let x0 = (cx - r).max(0);
    let x1 = (cx + r).min(i64::from(img.width().saturating_sub(1)));
    let y0 = (cy - r).max(0);
    let y1 = (cy + r).min(i64::from(img.height().saturating_sub(1)));
    if x0 > x1 || y0 > y1 {
        return;
    }
    for y in y0..=y1 {
        for x in x0..=x1 {
            let dx = x - cx;
            let dy = y - cy;
            if dx * dx + dy * dy <= r2 {
                // Clipped above, so both fit the image's `u32` coordinates.
                put(img, x as u32, y as u32, color);
            }
        }
    }
}

/// Fills the inclusive rectangle `(x0, y0)..=(x1, y1)`.
pub fn filled_rect(img: &mut RgbaImage, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            put(img, x as u32, y as u32, color);
        }
    }
}

/// Draws a line from `(x0, y0)` to `(x1, y1)` with the given thickness.
pub fn thick_line(
    img: &mut RgbaImage,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    thickness: i32,
    color: [u8; 4],
) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
        let y = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
        let h = thickness / 2;
        filled_rect(img, x - h, y - h, x + h, y + h, color);
    }
}

#[cfg(test)]
mod tests {
    use image::RgbaImage;

    use super::filled_circle;

    #[test]
    fn large_radius_does_not_overflow_and_fills_the_image() {
        let mut img = RgbaImage::new(4, 4);
        let color = [10, 20, 30, 255];
        // 100_000 squared overflows i32; the old code panicked in debug builds.
        filled_circle(&mut img, 2, 2, 100_000, color);
        assert!(img.pixels().all(|pixel| pixel.0 == color));
    }

    #[test]
    fn circle_is_clipped_to_the_image_and_respects_its_radius() {
        let mut img = RgbaImage::new(8, 8);
        let color = [1, 2, 3, 255];
        filled_circle(&mut img, 3, 3, 2, color);
        // Centre and a point inside the radius are filled.
        assert_eq!(img.get_pixel(3, 3).0, color);
        assert_eq!(img.get_pixel(5, 3).0, color);
        // A corner outside the circle stays untouched.
        assert_eq!(img.get_pixel(7, 7).0, [0, 0, 0, 0]);

        // A negative radius draws nothing (not even the centre pixel).
        let mut img = RgbaImage::new(8, 8);
        filled_circle(&mut img, 3, 3, -2, color);
        assert!(img.pixels().all(|pixel| pixel.0 == [0, 0, 0, 0]));
        // Radius zero is exactly the centre pixel.
        filled_circle(&mut img, 3, 3, 0, color);
        assert_eq!(img.get_pixel(3, 3).0, color);
    }
}
