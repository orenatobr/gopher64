//! Runs a graphics task with the high level code instead of the emulated RSP.
//!
//! Only tasks the high level code can do entirely are taken: a microcode of the F3DEX2 family and
//! a display list without lighting, texture generation, fog, clipping or commands it does not
//! know. Every other task goes to the emulated RSP as before. It is opt-in
//! (`GOPHER64_HLE_RUN=1`) and needs the software RDP, because the words it builds are fed to that
//! one directly.

use super::gfx;
use super::task::{Family, M_GFXTASK, OsTask};
use crate::device::{self, Device};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// How many tasks were run here and how many went to the emulated RSP, for the report.
// 32 bit counters: the PowerPC target of the Wii U has no 64 bit atomics.
pub static RAN: AtomicU32 = AtomicU32::new(0);
pub static DECLINED: AtomicU32 = AtomicU32::new(0);

/// Set when a task was run here and the RSP break event has not delivered its end yet. The break
/// event raises the "task done" signal, as the real microcode does right before it breaks.
pub static END_PENDING: AtomicBool = AtomicBool::new(false);

/// `OS_TASK_YIELDED`: the task was started before and is being resumed.
const TASK_YIELDED: u32 = 1;

/// Turned on by the front end (the Wii U menu settings).
static SETTING: AtomicBool = AtomicBool::new(false);

/// Lets the front end switch the high level run on or off.
pub fn set_enabled(on: bool) {
    SETTING.store(on, Ordering::Relaxed);
}

/// Whether the high level run is on: the front end asked for it, or `GOPHER64_HLE_RUN` is set.
pub fn enabled() -> bool {
    static ENV: OnceLock<bool> = OnceLock::new();
    SETTING.load(Ordering::Relaxed)
        || *ENV.get_or_init(|| std::env::var_os("GOPHER64_HLE_RUN").is_some())
}

/// Tasks run by the high level code and tasks left to the emulated RSP, for the performance log.
pub fn counts() -> (u32, u32) {
    (
        RAN.load(Ordering::Relaxed),
        DECLINED.load(Ordering::Relaxed),
    )
}

/// Rough CPU cycles the real RSP would take: a base, and a share per command word. The game only
/// sees when the task ends, so this keeps its timing in the same range.
fn emulated_cycles(stream_words: usize) -> u64 {
    2_000 + stream_words as u64 * 24
}

/// Tries to run the task the RSP was just started on. Returns true when it did, in which case the
/// RSP must not run; the end of the task is already scheduled.
pub fn try_run(device: &mut Device) -> bool {
    if !enabled() {
        return false;
    }
    let task = OsTask::from_dmem(&device.rsp.mem[..0x1000]);
    if task.ty != M_GFXTASK || task.flags & TASK_YIELDED != 0 {
        return false;
    }
    let name = task.ucode_name(&device.rdram.mem);
    let family = OsTask::family(&name);
    if !matches!(family, Family::F3dex2 | Family::F3dex) {
        DECLINED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let run = gfx::run(&device.rdram.mem, family, task.data_ptr);
    if !run.unsupported.none() || run.stream.is_empty() {
        DECLINED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let bytes = run.stream.len() as u32 * 4;
    if !device::rdp::run_injected(device, &run.stream, task.output_buff, bytes) {
        DECLINED.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    // The RSP "finishes" after a while: the break event halts it and raises its interrupt.
    END_PENDING.store(true, Ordering::Relaxed);
    device.rsp.cpu.broken = true;
    device::events::create_event(
        device,
        device::events::EVENT_TYPE_SP,
        emulated_cycles(run.stream.len()),
    );
    let ran = RAN.fetch_add(1, Ordering::Relaxed) + 1;
    if ran <= 3 || ran.is_multiple_of(500) {
        eprintln!(
            "[hle-run] tasks run by the high level code: {ran}, left to the emulated RSP: {}",
            DECLINED.load(Ordering::Relaxed)
        );
    }
    true
}
