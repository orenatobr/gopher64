//! Process life cycle and controller input for Cafe OS.
//!
//! `ProcUI` tells the app when the HOME menu takes the foreground or the console is shutting
//! down; ignoring it gets the app killed instead of closed cleanly. `VPAD` reads the GamePad.

use cafe_sys::{coreinit, proc_ui, vpad};
use std::sync::atomic::{AtomicBool, Ordering};

static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Called by ProcUI when the system asks the app to save before it is moved to the background.
unsafe extern "C" fn save_done() {
    // SAFETY: plain system call with no arguments.
    unsafe { coreinit::foreground::ready_to_release() };
}

pub fn init() {
    // SAFETY: one-time system initialisation, called from the main thread before anything else.
    unsafe {
        proc_ui::init(Some(save_done));
    }
}

/// Pumps ProcUI messages. Returns `false` once the app has to exit.
pub fn running() -> bool {
    if EXIT_REQUESTED.load(Ordering::Relaxed) {
        return false;
    }
    loop {
        // SAFETY: ProcUI was initialised by `init`.
        let status = unsafe { proc_ui::process_messages(cafe_sys::ffi::TRUE) };
        if status == proc_ui::Status::EXITING {
            EXIT_REQUESTED.store(true, Ordering::Relaxed);
            return false;
        } else if status == proc_ui::Status::RELEASE_FOREGROUND {
            // SAFETY: allowed while releasing the foreground.
            unsafe { proc_ui::draw_done_release() };
        }
        // The blocking call only waits while the app is in the background, so reaching this
        // point means it is in the foreground (or on its way out, handled above).
        return true;
    }
}

pub fn request_exit() {
    EXIT_REQUESTED.store(true, Ordering::Relaxed);
}

/// Buttons as bit flags, same layout as the GamePad (`vpad::Button`).
#[derive(Clone, Copy, Default)]
pub struct Pad {
    pub hold: u32,
    pub trigger: u32,
    pub left: (f32, f32),
    pub right: (f32, f32),
}

pub fn read_pad() -> Pad {
    let mut status = core::mem::MaybeUninit::<vpad::Status>::zeroed();
    let mut error = vpad::Error::SUCCESS;
    // SAFETY: `status` is a zeroed, writable `Status`; one sample is requested.
    let read =
        unsafe { vpad::read(vpad::Channel::C0, status.as_mut_ptr(), 1, &mut error) };
    if read < 1 || error != vpad::Error::SUCCESS {
        return Pad::default();
    }
    // SAFETY: VPADRead filled the sample (it returned one).
    let status = unsafe { status.assume_init() };
    Pad {
        hold: status.hold.0,
        trigger: status.trigger.0,
        left: (status.left_stick.x, status.left_stick.y),
        right: (status.right_stick.x, status.right_stick.y),
    }
}
