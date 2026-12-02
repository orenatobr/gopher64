//! Rectangles and triangles written into RDRAM.
//!
//! Fill mode is done. Texture rectangles and triangles are decoded but not drawn yet.

use super::cmd::Scissor;
use super::mem::Rdram;
use super::state::State;

/// FILL_RECTANGLE. In fill mode both scissor edges are inclusive on the right and bottom, the
/// same as parallel-rdp (`mark_primitive`).
pub fn fill_rectangle(st: &State, ram: &mut Rdram, w1: u32, w2: u32) {
    let sc = Scissor::from_words(st.scissor);
    let xl = ((w1 >> 12) & 0xFFF) as i32 >> 2;
    let yl = (w1 & 0xFFF) as i32 >> 2;
    let xh = ((w2 >> 12) & 0xFFF) as i32 >> 2;
    let yh = (w2 & 0xFFF) as i32 >> 2;
    let x0 = xh.max(sc.xh);
    let x1 = xl.min(sc.xl);
    let y0 = yh.max(sc.yh);
    let y1 = yl.min(sc.y_last);
    if x1 < x0 || y1 < y0 {
        return;
    }

    let size = (st.color_image[0] >> 19) & 3;
    let width = (st.color_image[0] & 0x3FF) + 1;
    let base = st.color_image[1] & 0xFF_FFFF;
    let color = st.fill_color;
    let bytes_per_pixel = [1, 1, 2, 4][size as usize];
    for y in y0..=y1 {
        let row = base.wrapping_add(y as u32 * width * bytes_per_pixel);
        match size {
            // 4-bit colour buffers are not valid for fill mode.
            0 => {}
            1 => {
                for x in x0..=x1 {
                    let shift = 8 * (3 - (x as u32 & 3));
                    ram.set_byte(row.wrapping_add(x as u32), (color >> shift) as u8);
                }
            }
            2 => {
                let mut x = x0;
                while x <= x1 {
                    let addr = row.wrapping_add(x as u32 * 2);
                    // Even pixel takes the upper half of the fill colour, odd the lower half.
                    if x & 1 == 0 && x < x1 {
                        ram.set_word(addr, color);
                        x += 2;
                    } else {
                        let half = if x & 1 == 0 {
                            color >> 16
                        } else {
                            color & 0xFFFF
                        };
                        ram.set_half(addr, half as u16);
                        x += 1;
                    }
                }
            }
            _ => {
                for x in x0..=x1 {
                    ram.set_word(row.wrapping_add(x as u32 * 4), color);
                }
            }
        }
    }
}

/// TEXTURE_RECTANGLE and its flipped form. Not implemented yet.
pub fn texture_rectangle(_st: &mut State, _ram: &mut Rdram, _w1: u32, _w2: u32, _flip: bool) {}

/// The eight triangle commands. Not implemented yet.
pub fn triangle(_st: &mut State, _ram: &mut Rdram, _op: u32, _w: &[u32]) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// 320-pixel wide 16-bit colour buffer at 0x1000, full scissor, fill colour 0xF801F801 (red).
    fn setup(size: u32) -> (State, Vec<u8>) {
        let st = State {
            color_image: [(size << 19) | 319, 0x1000],
            scissor: [0, (320 << 14) | (240 << 2)],
            other_modes: [3 << 20, 0],
            fill_color: 0xF801_F801,
            ..State::default()
        };
        (st, vec![0u8; 0x10_0000])
    }

    /// FILL_RECTANGLE words for the inclusive pixel box (xh, yh)..=(xl, yl), 10.2 fixed point.
    fn rect(xl: u32, yl: u32, xh: u32, yh: u32) -> (u32, u32) {
        (((xl * 4) << 12) | (yl * 4), ((xh * 4) << 12) | (yh * 4))
    }

    #[test]
    fn fill_rect_16bit_is_inclusive_and_interleaves_halves() {
        let (st, mut mem) = setup(2);
        let mut ram = Rdram::new(&mut mem);
        // x 1..=2, y 1..=1.
        let (w1, w2) = rect(2, 1, 1, 1);
        fill_rectangle(&st, &mut ram, w1, w2);
        assert_eq!(ram.half(0x1000 + 320 * 2 + 2), 0xF801);
        assert_eq!(ram.half(0x1000 + 320 * 2 + 4), 0xF801);
        assert_eq!(ram.half(0x1000 + 320 * 2), 0x0000);
        assert_eq!(ram.half(0x1000 + 320 * 2 + 6), 0x0000);
    }

    #[test]
    fn fill_rect_32bit_writes_whole_pixels() {
        let (mut st, mut mem) = setup(3);
        st.fill_color = 0x11_22_33_FF;
        let mut ram = Rdram::new(&mut mem);
        // x 0..=2 on row 0.
        let (w1, w2) = rect(2, 0, 0, 0);
        fill_rectangle(&st, &mut ram, w1, w2);
        assert_eq!(ram.word(0x1000), 0x1122_33FF);
        assert_eq!(ram.word(0x1000 + 4), 0x1122_33FF);
        assert_eq!(ram.word(0x1000 + 8), 0x1122_33FF);
        assert_eq!(ram.word(0x1000 + 12), 0);
    }

    #[test]
    fn fill_rect_is_clipped_by_the_scissor() {
        let (mut st, mut mem) = setup(2);
        // Scissor YL = 4 quarter pixels (exclusive), so only row 0 is inside.
        st.scissor = [0, (320 << 14) | 4];
        let mut ram = Rdram::new(&mut mem);
        let (w1, w2) = rect(8, 8, 0, 0);
        fill_rectangle(&st, &mut ram, w1, w2);
        assert_eq!(ram.half(0x1000), 0xF801);
        assert_eq!(ram.half(0x1000 + 320 * 2), 0);
    }
}
