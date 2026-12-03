//! Triangle setup: turns three screen vertices into the first eight words of an RDP triangle
//! command (the edge walk, without shade, texture or depth).
//!
//! Layout, as the software RDP decodes it: word 0 holds the flip bit, the tile and `YL`; word 1
//! holds `YM` and `YH`; then `XL` and its slope (the lower edge, which starts at `YM`), `XH` and its
//! slope (the long edge, from `YH`) and `XM` and its slope (the middle edge, also from `YH`).
//! Coordinates are s15.16 pixels, Y is s11.2, and slopes are pixels of X per pixel row.

/// A screen position in pixels.
pub type Point = (f64, f64);

/// Fixed point 16.16.
fn fx(v: f64) -> u32 {
    (v * 65536.0)
        .round()
        .clamp(-2_147_483_648.0, 2_147_483_647.0) as i32 as u32
}

/// A Y coordinate in the RDP's s11.2 format, 14 bits.
pub fn quant(y: f64) -> i32 {
    // The RSP truncates the vertex Y to quarter pixels; rounding is 0.25 of a row too low or high
    // on about three quarters of the vertices.
    (y * 4.0).floor() as i32
}

fn y14(y: f64) -> i32 {
    quant(y).clamp(-4096, 4095)
}

/// Builds the eight edge words for the triangle with these vertices, or `None` when it has no
/// height (the RDP would draw nothing).
///
/// `tile` goes in word 0 as the microcode puts it. Vertices need not be sorted.
pub fn edge_words(vertices: [Point; 3], tile: u32) -> Option<[u32; 8]> {
    // The RSP truncates both coordinates to quarter pixels before it builds the edges.
    let quarter = |v: f64| (v * 4.0).floor() / 4.0;
    let mut order = [0usize, 1, 2];
    order.sort_by_key(|i| (y14(vertices[*i].1), *i));
    let v = order.map(|i| (quarter(vertices[i].0), f64::from(y14(vertices[i].1)) / 4.0));
    let [(x1, ya), (x2, yb), (x3, yc)] = v;
    let (yh, ym, yl) = (y14(ya), y14(yb), y14(yc));
    if yh == yl {
        return None;
    }
    let slope = |xa: f64, ya: f64, xb: f64, yb: f64| {
        if yb == ya { 0.0 } else { (xb - xa) / (yb - ya) }
    };
    let dxh = slope(x1, ya, x3, yc);
    let dxm = slope(x1, ya, x2, yb);
    let dxl = slope(x2, yb, x3, yc);
    // XH and XM are the edges' X on the pixel row that holds the top vertex, which is up to
    // three quarters of a row above it. XL is the lower edge's X at the middle vertex itself.
    let back = f64::from(yh >> 2) - ya;
    let (xh, xm) = (x1 + dxh * back, x1 + dxm * back);
    // Which side the long edge is on at the middle vertex.
    let flip = x1 + dxh * (yb - ya) < x2;
    Some([
        (0xC8 << 24) | (u32::from(flip) << 23) | ((tile & 7) << 16) | (yl as u32 & 0x3FFF),
        ((ym as u32 & 0x3FFF) << 16) | (yh as u32 & 0x3FFF),
        fx(x2),
        fx(dxl),
        fx(xh),
        fx(dxh),
        fx(xm),
        fx(dxm),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sext(v: u32, bits: u32) -> i32 {
        ((v << (32 - bits)) as i32) >> (32 - bits)
    }

    #[test]
    fn a_right_triangle_has_the_expected_edges() {
        // Top at (10, 0), middle at (20, 10), bottom at (10, 20).
        let w = edge_words([(10.0, 0.0), (20.0, 10.0), (10.0, 20.0)], 0).unwrap();
        assert_eq!(sext(w[0], 14), 80); // YL in quarter pixels
        assert_eq!(sext(w[1] >> 16, 14), 40); // YM
        assert_eq!(sext(w[1], 14), 0); // YH
        assert_eq!(w[4], 10 << 16); // XH
        assert_eq!(w[5], 0); // the long edge is vertical
        assert_eq!(w[6], 10 << 16); // XM starts at the top as well
        assert_eq!(w[7] as i32, 1 << 16); // the middle edge moves 1 pixel per row
        assert_eq!(w[2], 20 << 16); // XL starts at the middle vertex
        assert_eq!(w[3] as i32, -(1 << 16)); // and comes back at 1 pixel per row
        // The long edge (x = 10) is to the left of the middle vertex (x = 20).
        assert_ne!(w[0] & 0x80_0000, 0);
    }

    #[test]
    fn the_flip_bit_follows_which_side_the_long_edge_is_on() {
        let left = edge_words([(10.0, 0.0), (20.0, 10.0), (10.0, 20.0)], 0).unwrap();
        let right = edge_words([(10.0, 0.0), (0.0, 10.0), (10.0, 20.0)], 0).unwrap();
        assert_ne!(left[0] & 0x80_0000, 0);
        assert_eq!(right[0] & 0x80_0000, 0);
    }

    #[test]
    fn vertices_are_sorted_by_height_and_a_flat_triangle_is_dropped() {
        let a = edge_words([(0.0, 20.0), (10.0, 0.0), (20.0, 10.0)], 0).unwrap();
        let b = edge_words([(10.0, 0.0), (20.0, 10.0), (0.0, 20.0)], 0).unwrap();
        assert_eq!(a, b);
        assert!(edge_words([(0.0, 5.0), (10.0, 5.0), (20.0, 5.0)], 0).is_none());
    }

    #[test]
    fn coordinates_are_truncated_to_quarter_pixels() {
        // x = 10.3 becomes 10.25 and y = 0.0 stays; an exact quarter is kept.
        let w = edge_words([(10.3, 0.0), (20.0, 10.0), (10.3, 20.0)], 0).unwrap();
        assert_eq!(w[4], (10 << 16) | 0x4000); // XH = 10.25
        // Truncation, not rounding: y = 3.99 is 15 quarters, not 16.
        let w = edge_words([(0.0, 3.99), (10.0, 10.0), (0.0, 20.0)], 0).unwrap();
        assert_eq!(w[1] & 0x3FFF, 15);
    }

    #[test]
    fn xh_and_xm_sit_on_the_pixel_row_of_the_top_vertex_and_xl_on_the_middle_vertex() {
        // The top vertex is 0.75 of a row below its pixel row (y = 4.75). The long edge runs
        // x = 0 to x = 10 over 10 rows, a slope of 1 pixel per row, so on the row above it is
        // 0.75 pixel to the left of the vertex.
        let w = edge_words([(0.0, 4.75), (4.0, 9.75), (10.0, 14.75)], 0).unwrap();
        assert_eq!(w[4] as i32, (-0.75 * 65536.0) as i32); // XH
        assert_eq!(w[6] as i32, (-0.8 * 0.75 * 65536.0) as i32 - 1); // XM, slope 0.8, rounded
        assert_eq!(w[2], 4 << 16); // XL is the middle vertex itself
    }

    #[test]
    fn the_tile_goes_in_word_zero() {
        let w = edge_words([(0.0, 0.0), (10.0, 10.0), (0.0, 20.0)], 5).unwrap();
        assert_eq!((w[0] >> 16) & 7, 5);
    }
}
