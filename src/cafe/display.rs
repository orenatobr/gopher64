//! Frame output for the TV and the GamePad through `OSScreen`.
//!
//! `OSScreen` hands out plain linear 32-bit framebuffers, so no GPU command stream or shader is
//! needed: the software RDP renders on the CPU and the result is copied here.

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

/// Draws `frame` centred on the TV, scaled by the largest integer that fits.
pub fn present_tv(frame: &Frame) {
    if frame.width == 0 || frame.height == 0 {
        return;
    }
    let scale = (TV_WIDTH / frame.width as usize)
        .min(TV_HEIGHT / frame.height as usize)
        .max(1);
    let out_w = frame.width as usize * scale;
    let out_h = frame.height as usize * scale;
    let x0 = (TV_WIDTH.saturating_sub(out_w)) / 2;
    let y0 = (TV_HEIGHT.saturating_sub(out_h)) / 2;

    clear(Screen::Tv, BLACK);
    for y in 0..out_h {
        let src_row = (y / scale) * frame.width as usize;
        for x in 0..out_w {
            let color = frame.pixels[src_row + x / scale];
            put_pixel(Screen::Tv, (x0 + x) as u32, (y0 + y) as u32, color);
        }
    }
    flip(Screen::Tv);
}
