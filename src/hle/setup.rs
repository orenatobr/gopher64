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
    triangle_words(vertices, None, tile).map(|t| t.edges)
}

/// The words of a triangle command that this module can build.
#[derive(Clone, Debug, PartialEq)]
pub struct Words {
    pub edges: [u32; 8],
    /// The shade block (16 words), when colours were given.
    pub shade: Option<[u32; 16]>,
}

/// One attribute plane in the RDP's s15.16 form: value at the top row, and its slopes.
fn plane(base: f64, dx: f64, de: f64, dy: f64) -> [i32; 4] {
    [base, dx, de, dy].map(|v| {
        (v * 65536.0)
            .round()
            .clamp(-2_147_483_648.0, 2_147_483_647.0) as i32
    })
}

/// Packs four channels of a plane into the shade block layout: integer halves in words 0 to 3,
/// 8 to 11 and fractions in 4 to 7, 12 to 15 (`r`, `g` share a word, `b`, `a` the next).
fn pack_shade(channels: [[i32; 4]; 4]) -> [u32; 16] {
    let [r, g, b, a] = channels;
    let int = |v: i32| ((v >> 16) as u32) & 0xFFFF;
    let frac = |v: i32| (v as u32) & 0xFFFF;
    let mut w = [0u32; 16];
    // Quantity k: 0 base, 1 dx, 2 de, 3 dy. Integer words come in pairs (r g) and (b a).
    for k in 0..4 {
        let (int_at, frac_at) = match k {
            0 => (0, 4),
            1 => (2, 6),
            2 => (8, 12),
            _ => (10, 14),
        };
        w[int_at] = (int(r[k]) << 16) | int(g[k]);
        w[int_at + 1] = (int(b[k]) << 16) | int(a[k]);
        w[frac_at] = (frac(r[k]) << 16) | frac(g[k]);
        w[frac_at + 1] = (frac(b[k]) << 16) | frac(a[k]);
    }
    w
}

/// Builds the edge words and, given the colour of each vertex (0 to 255 per channel, in the same
/// order as `vertices`), the shade block.
pub fn triangle_words(
    vertices: [Point; 3],
    colors: Option<[[f64; 4]; 3]>,
    tile: u32,
) -> Option<Words> {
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
    let edges = [
        (0xC8 << 24) | (u32::from(flip) << 23) | ((tile & 7) << 16) | (yl as u32 & 0x3FFF),
        ((ym as u32 & 0x3FFF) << 16) | (yh as u32 & 0x3FFF),
        fx(x2),
        fx(dxl),
        fx(xh),
        fx(dxh),
        fx(xm),
        fx(dxm),
    ];
    let shade = colors.map(|colors| {
        let c = order.map(|i| colors[i]);
        let area = (x2 - x1) * (yc - ya) - (x3 - x1) * (yb - ya);
        let channels: [[i32; 4]; 4] = std::array::from_fn(|k| {
            if area == 0.0 {
                return plane(c[0][k], 0.0, 0.0, 0.0);
            }
            let (d2, d3) = (c[1][k] - c[0][k], c[2][k] - c[0][k]);
            let dx = (d2 * (yc - ya) - d3 * (yb - ya)) / area;
            let dy = (d3 * (x2 - x1) - d2 * (x3 - x1)) / area;
            // The plane is anchored at (XH, YH), which is not the vertex when XH was moved.
            // The RDP adds half a level so that truncating the interpolated value rounds it.
            // It is anchored at (XH, the pixel row of the top vertex), so it moves with both X
            // and Y: the value on the long edge on that row.
            plane(
                c[0][k] + 0.5 + dx * (xh - x1) + dy * back,
                dx,
                dy + dx * dxh,
                dy,
            )
        });
        pack_shade(channels)
    });
    Some(Words { edges, shade })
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
    fn a_colour_plane_has_the_right_base_and_slopes() {
        // Red goes 0 at the top vertex (10, 0) to 255 at the bottom (10, 20): 12.75 per row.
        let c = [[0.0; 4], [0.0; 4], [255.0, 0.0, 0.0, 255.0]];
        let w = triangle_words([(10.0, 0.0), (20.0, 10.0), (10.0, 20.0)], Some(c), 0).unwrap();
        let s = w.shade.unwrap();
        assert_eq!(s[0] >> 16, 0); // R base, integer part
        let dy = ((s[10] & 0xFFFF_0000) | (s[14] >> 16)) as i32;
        assert_eq!(dy, (12.75 * 65536.0) as i32); // DrDy
        // Alpha is 0, 0, 255 across the vertices just like red, so it has the same slope in y.
        let dady = ((s[11] << 16) | (s[15] & 0xFFFF)) as i32;
        assert_eq!(dady, (12.75 * 65536.0) as i32);
        // Red is 0 at (10, 0) and at (20, 10), so the plane must fall by 12.75 per pixel in x.
        let drdx = ((s[2] & 0xFFFF_0000) | (s[6] >> 16)) as i32;
        assert_eq!(drdx, (-12.75 * 65536.0) as i32);
    }

    #[test]
    fn the_colour_base_is_taken_on_the_pixel_row_of_the_top_vertex() {
        // The top vertex is 0.75 of a row below its pixel row (y = 4.75). Red depends on y only,
        // 62 per row: 100, 162 and 224 at y = 4.75, 5.75 and 6.75. On the row above, the long
        // edge sits at 100 - 0.75 * 62, plus the half level that makes truncation round.
        let c = [[100.0; 4], [162.0; 4], [224.0; 4]];
        let w = triangle_words([(0.0, 4.75), (10.0, 5.75), (0.0, 6.75)], Some(c), 0).unwrap();
        let s = w.shade.unwrap();
        let base = ((s[0] & 0xFFFF_0000) | (s[4] >> 16)) as i32;
        assert_eq!(base, ((100.0 + 0.5 - 0.75 * 62.0) * 65536.0) as i32);
    }

    #[test]
    fn a_flat_colour_has_no_slopes() {
        let c = [[10.0, 20.0, 30.0, 255.0]; 3];
        let w = triangle_words([(0.0, 0.0), (10.0, 10.0), (0.0, 20.0)], Some(c), 0).unwrap();
        let s = w.shade.unwrap();
        assert_eq!(s[0], (10 << 16) | 20);
        assert_eq!(s[1], (30 << 16) | 255);
        // The half level that makes truncation round sits in the fraction words.
        assert_eq!(s[4], (0x8000 << 16) | 0x8000);
        assert!(s[2..4].iter().chain(&s[6..16]).all(|w| *w == 0));
    }

    #[test]
    fn the_tile_goes_in_word_zero() {
        let w = edge_words([(0.0, 0.0), (10.0, 10.0), (0.0, 20.0)], 5).unwrap();
        assert_eq!((w[0] >> 16) & 7, 5);
    }
}
