//! VI scanout: turns the framebuffer at VI_ORIGIN into a 0xRRGGBBAA image.
//!
//! Only the common case is handled: 16-bit (RGBA 5551) and 32-bit (RGBA 8888) buffers, one
//! output pixel per framebuffer pixel, gamma and anti-aliasing filters skipped. The output size
//! comes from the horizontal scale, which is 320 wide for the usual NTSC setup.

use super::Frame;
use super::mem::Rdram;

const VI_STATUS: usize = 0;
const VI_ORIGIN: usize = 1;
const VI_WIDTH: usize = 2;
const VI_H_START: usize = 9;
const VI_X_SCALE: usize = 12;

const BLACK: u32 = 0x0000_00FF;

/// Fills `frame` from the registers in `vi` and the framebuffer in `ram`.
pub fn render(vi: &[u32; 14], ram: &Rdram, pal: bool, frame: &mut Frame) {
    let default_height = if pal { 288 } else { 240 };
    let width = output_width(vi[VI_H_START], vi[VI_X_SCALE]);
    let height = default_height;

    frame.width = width;
    frame.height = height;
    frame.pixels.clear();
    frame.pixels.resize((width * height) as usize, BLACK);

    let kind = vi[VI_STATUS] & 3;
    if kind < 2 {
        // Blanked: the TV shows black.
        return;
    }
    let origin = vi[VI_ORIGIN] & 0xFF_FFFF;
    let stride = vi[VI_WIDTH] & 0xFFF;
    if stride == 0 {
        return;
    }
    let src_w = stride.min(width);
    let src_h = height;
    for y in 0..src_h {
        let row = origin.wrapping_add(y * stride * (if kind == 3 { 4 } else { 2 }));
        let dst = &mut frame.pixels[(y * width) as usize..((y + 1) * width) as usize];
        for x in 0..src_w {
            dst[x as usize] = if kind == 3 {
                ram.word(row.wrapping_add(x * 4)) | 0xFF
            } else {
                rgb5551(ram.half(row.wrapping_add(x * 2)))
            };
        }
    }
}

/// Output width from the horizontal window and the X scale (2.10 fixed point), 320 by default.
fn output_width(h_start: u32, x_scale: u32) -> u32 {
    let start = (h_start >> 16) & 0x3FF;
    let end = h_start & 0x3FF;
    let scale = x_scale & 0xFFF;
    if end <= start || scale == 0 {
        return 320;
    }
    let w = ((end - start) * scale) >> 10;
    if (1..=640).contains(&w) { w } else { 320 }
}

/// RGBA 5551 to 0xRRGGBBAA, expanding each 5-bit channel to 8 bits.
#[inline]
fn rgb5551(v: u16) -> u32 {
    let expand = |c: u32| (c << 3) | (c >> 2);
    let r = expand(u32::from(v >> 11) & 31);
    let g = expand(u32::from(v >> 6) & 31);
    let b = expand(u32::from(v >> 1) & 31);
    (r << 24) | (g << 16) | (b << 8) | 0xFF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb5551_expands_channels() {
        assert_eq!(rgb5551(0xFFFF), 0xFF_FF_FF_FF);
        assert_eq!(rgb5551(0xF801), 0xFF_00_00_FF);
        assert_eq!(rgb5551(0x0000), 0x00_00_00_FF);
    }

    #[test]
    fn width_follows_the_scale() {
        // NTSC style window 0x6C..0x2EC (640 source pixels) at 0.5 scale gives 320.
        assert_eq!(output_width((0x6C << 16) | 0x2EC, 0x200), 320);
        assert_eq!(output_width(0, 0), 320);
    }
}
