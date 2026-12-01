//! Frame output for the TV and the GamePad through `OSScreen`.
//!
//! `OSScreen` hands out plain linear 32-bit framebuffers, so no GPU command stream or shader is
//! needed: the software RDP renders on the CPU and the result is copied here.

use crate::gui::{canvas::Canvas, settings::Scaling};
use crate::softrdp::Frame;
use cafe_sys::coreinit::{
    cache,
    screen::{self, Screen},
};
use std::alloc::{Layout, alloc_zeroed};

pub const TV_WIDTH: usize = 1280;
pub const TV_HEIGHT: usize = 720;

/// One `0xRRGGBBAA` pixel.
pub type Color = u32;

pub const BLACK: Color = 0x0000_00FF;

pub fn init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(init_once);
}

fn init_once() {
    // SAFETY: one-time OSScreen set up; the buffers live for the rest of the process.
    unsafe {
        screen::init();
        // Both buffers must be set before the first flip: the system presents the TV and the
        // GamePad together, and a screen without a buffer makes it read address 0.
        for which in [Screen::Tv, Screen::Drc] {
            let size = screen::get_buffer_size(which) as usize;
            println!("OSScreen {which:?}: buffer size {size} bytes");
            let layout = Layout::from_size_align(size, 0x100).expect("screen buffer layout");
            let buffer = alloc_zeroed(layout);
            assert!(!buffer.is_null(), "out of memory for the screen buffer");
            cache::dc_flush_range(buffer.cast(), size as u32);
            screen::set_buffer(which, buffer.cast());
            screen::enable(which, cafe_sys::ffi::TRUE);
        }
        for which in [Screen::Tv, Screen::Drc] {
            screen::clear_buffer(which, BLACK);
            screen::flip_buffers(which);
        }
    }
}

pub fn clear(which: Screen, color: Color) {
    // SAFETY: OSScreen was initialised by `init`.
    unsafe { screen::clear_buffer(which, color) };
}

pub fn put_pixel(which: Screen, x: u32, y: u32, color: Color) {
    // SAFETY: OSScreen clips out-of-range coordinates itself.
    unsafe { screen::put_pixel(which, x, y, color) };
}

pub fn flip(which: Screen) {
    // SAFETY: OSScreen was initialised by `init`.
    unsafe { screen::flip_buffers(which) };
}

pub const DRC_WIDTH: usize = 854;
pub const DRC_HEIGHT: usize = 480;

/// Pushes a finished menu canvas (1280x720) to both screens: 1:1 on the TV, scaled to 2/3 on the
/// GamePad.
pub fn present_canvas(canvas: &Canvas) {
    clear(Screen::Tv, BLACK);
    for y in 0..canvas.height.min(TV_HEIGHT) {
        let row = y * canvas.width;
        for x in 0..canvas.width.min(TV_WIDTH) {
            put_pixel(Screen::Tv, x as u32, y as u32, canvas.pixels[row + x]);
        }
    }
    flip(Screen::Tv);

    clear(Screen::Drc, BLACK);
    for y in 0..DRC_HEIGHT {
        let row = (y * 3 / 2) * canvas.width;
        for x in 0..DRC_WIDTH {
            put_pixel(
                Screen::Drc,
                x as u32,
                y as u32,
                canvas.pixels[row + x * 3 / 2],
            );
        }
    }
    flip(Screen::Drc);
}

/// Draws `frame` on the TV with the chosen scaling, then flips.
pub fn present_game(frame: &Frame, scaling: Scaling, overlay: Option<&Canvas>) {
    if frame.width == 0 || frame.height == 0 {
        return;
    }
    let (x0, y0, out_w, out_h) = scaling.fit_rect(
        frame.width as usize,
        frame.height as usize,
        TV_WIDTH,
        TV_HEIGHT,
    );
    clear(Screen::Tv, BLACK);
    for y in 0..out_h {
        let src_row = (y * frame.height as usize / out_h) * frame.width as usize;
        for x in 0..out_w {
            let color = frame.pixels[src_row + x * frame.width as usize / out_w];
            put_pixel(Screen::Tv, (x0 + x) as u32, (y0 + y) as u32, color);
        }
    }
    if let Some(overlay) = overlay {
        for y in 0..overlay.height {
            for x in 0..overlay.width {
                put_pixel(
                    Screen::Tv,
                    (24 + x) as u32,
                    (20 + y) as u32,
                    overlay.pixels[y * overlay.width + x],
                );
            }
        }
    }
    flip(Screen::Tv);
}
