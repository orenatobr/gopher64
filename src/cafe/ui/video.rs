#![allow(non_camel_case_types)]
//! Video for the core, backed by the software RDP and `OSScreen`.
//!
//! The function names and signatures match the desktop `ui::video`, which wraps `parallel-rdp`.

use crate::softrdp::{GfxInfo, SoftRdp};
use crate::{cafe, device, ui};
use std::sync::{Mutex, Once};

pub type MESSAGE_LENGTH = u32;
pub const MESSAGE_LENGTH_MESSAGE_VERY_SHORT: MESSAGE_LENGTH = 500;
pub const MESSAGE_LENGTH_MESSAGE_SHORT: MESSAGE_LENGTH = 3000;
pub const MESSAGE_LENGTH_MESSAGE_LONG: MESSAGE_LENGTH = 6000;

static RDP: Mutex<Option<SoftRdp>> = Mutex::new(None);
static DISPLAY_INIT: Once = Once::new();

fn gfx_info(device: &mut device::Device) -> GfxInfo {
    GfxInfo {
        rdram: device.rdram.mem.as_mut_ptr(),
        rdram_size: device.rdram.size,
        dmem: device.rsp.mem.as_mut_ptr(),
        dpc_current: &mut device.rdp.regs_dpc[device::rdp::DPC_CURRENT_REG],
        dpc_start: &mut device.rdp.regs_dpc[device::rdp::DPC_START_REG],
        dpc_end: &mut device.rdp.regs_dpc[device::rdp::DPC_END_REG],
        dpc_status: &mut device.rdp.regs_dpc[device::rdp::DPC_STATUS_REG],
        pal: device.cart.pal,
    }
}

fn with_rdp<R>(f: impl FnOnce(&mut SoftRdp) -> R) -> Option<R> {
    RDP.lock().unwrap().as_mut().map(f)
}

pub fn init(device: &mut device::Device, _netplay: bool) {
    DISPLAY_INIT.call_once(cafe::display::init);
    let info = gfx_info(device);
    *RDP.lock().unwrap() = Some(SoftRdp::new(info));
}

pub fn close(_ui: &ui::Ui) {
    *RDP.lock().unwrap() = None;
}

pub fn update_screen() {
    with_rdp(|rdp| cafe::display::present_tv(rdp.frame()));
}

pub fn render_frame() {
    with_rdp(|rdp| rdp.render_frame());
}

pub fn state_size() -> usize {
    with_rdp(|rdp| rdp.state_size()).unwrap_or(0)
}

pub fn save_state(rdp_state: *mut u8) {
    with_rdp(|rdp| {
        // SAFETY: the caller sized the buffer with `state_size`.
        let out = unsafe { std::slice::from_raw_parts_mut(rdp_state, rdp.state_size()) };
        rdp.save_state(out);
    });
}

pub fn idle() {}

pub fn load_state(device: &mut device::Device, rdp_state: *const u8, rdp_state_len: usize) {
    let info = gfx_info(device);
    let registers = device.vi.regs;
    with_rdp(|rdp| {
        rdp.set_gfx_info(info);
        // SAFETY: the caller passes a buffer of `rdp_state_len` bytes.
        rdp.load_state(unsafe { std::slice::from_raw_parts(rdp_state, rdp_state_len) });
        for (reg, value) in registers.iter().enumerate() {
            rdp.set_vi_register(reg as u32, *value);
        }
    });
}

pub fn pause_loop(_ui: &mut ui::Ui, _frame_time: f64) {}

/// Polls the system once per frame. Returns `(speed limiter toggled, paused)`.
pub fn check_callback(device: &mut device::Device) -> (bool, bool) {
    device.cpu.running = cafe::platform::running();
    (false, false)
}

pub fn set_register(reg: u32, value: u32) {
    with_rdp(|rdp| rdp.set_vi_register(reg, value));
}

pub fn process_rdp_list(now: u64) -> u64 {
    with_rdp(|rdp| rdp.process_commands(now)).unwrap_or(0)
}

pub fn translate_rdp_busy_until(old_count: u64, new_count: u64) {
    with_rdp(|rdp| rdp.translate_busy_until(old_count, new_count));
}

// The software RDP runs commands synchronously, so there is never a pending access to wait for.
pub fn check_rdram_read(_address: u32, _length: u32) {}

pub fn check_rdram_write(_address: u32, _length: u32) {}

pub fn onscreen_message(message: &str, _milliseconds: MESSAGE_LENGTH) {
    println!("[osd] {message}");
}
