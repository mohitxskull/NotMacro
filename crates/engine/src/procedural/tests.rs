use super::atlas::ShelfPacker;
use super::font::{glyph_image, GlyphTable, FONT, GLYPH_H, GLYPH_W};
use super::UvRect;

#[test]
fn glyph_generation_is_deterministic() {
    assert_eq!(
        glyph_image(&FONT[0].1).as_raw(),
        glyph_image(&FONT[0].1).as_raw()
    );
}

#[test]
fn font_glyph_has_expected_size() {
    assert_eq!(glyph_image(&FONT[0].1).dimensions(), (GLYPH_W, GLYPH_H));
}

#[test]
fn glyph_table_indexes_by_ascii_code() {
    let uv = UvRect {
        u: 0.1,
        v: 0.2,
        du: 0.3,
        dv: 0.4,
    };
    let mut table = GlyphTable::new();
    table.insert('A', uv);
    assert_eq!(table.glyph('A'), Some(uv));
    assert_eq!(table.char_uv('A'), Some((0.1, 0.2, 0.3, 0.4)));
    assert_eq!(table.glyph('B'), None);
    // Outside the dense ASCII range: ignored on insert, missing on lookup.
    table.insert('é', uv);
    assert_eq!(table.glyph('é'), None);
}

#[test]
fn shelf_packer_wraps_shelves() {
    let mut p = ShelfPacker::new(64);
    assert_eq!(p.push(32, 32), (0, 0));
    assert_eq!(p.push(32, 32), (32, 0));
    assert_eq!(p.push(32, 32), (0, 32));
    assert_eq!(p.height(), 64);
}
